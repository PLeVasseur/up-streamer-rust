// SPDX-License-Identifier: Apache-2.0
//! QEMU smoke for `up-streamer-core` covering carrier construction, admission
//! precedence, placement, retention, eviction, kernel-owned submit custody,
//! release by ordinal, loss accounting, watchdog, generic `ForwardDriver`
//! over two `CompactBus` transports, and exhaustive sweeps under `no_std`.
//! Executed only under emulation (`QEMU_EMULATED_ONLY`).

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};
use up_core::frame::{AdmissionPath, TransportOrigin};
use up_core::profiles::CompactBus;
use up_core::{
    EncodingId, FrameMetaRef, LeaseEvidence, LoanAccessClass, RefusalCode, ReleaseOutcome,
    RouteDirection, RouteSetup, RouteSpec, Rx, TopicAddress, Tx, UAttributesRef, UCode,
    UMessageType, UPriority, UUri, WireFormatId, UUID,
};
use up_streamer_core::{
    failure_disposition, retry_disposition, victim_cause, AttemptKey, CarrierBody, CarrierLeg,
    CarrierPlacement, CoverageChange, EncodingFilter, FailedSubmit, ForwardAttempt,
    ForwardDisposition, ForwardDriver, ForwardError, ForwardQueue, ForwardReport, ForwardRoute,
    ForwardStep, ForwardingBinding, LoanAccess, LossCounters, MetadataEvidence, MetadataSource,
    NativeIdentity, OpaqueCarrier, OverflowStrategy, PayloadPolicy, ProtectionClaim, QueueCapacity,
    QueueError, QueuePolicy, ReservationError, RetryCodes, RetryPolicy, ReverseReservation,
    RouteAdmission, RouteClosure, RouteConfigError, RouteDescriptor, RouteError, RouteGate,
    RouteLimits, RoutePath, SettlementState, SubmitFinish, SubmitStart, UStreamerKernel,
    ValidatedStreamerConfig, WatchdogError, WorkerWatchdog,
};

type Config = ValidatedStreamerConfig<2, 8, 4, 2, 2>;
type Kernel = UStreamerKernel<2, 8, 4, 2, 2>;
type Descriptor = RouteDescriptor<2, 2>;
type Route = ForwardRoute<2, 2>;

const CREATED_1000: u64 = 1000 << 16 | 0x7000;

struct DriverSmokeBss {
    in_use: AtomicBool,
    ingress: UnsafeCell<CompactBus<2, 64>>,
    egress: UnsafeCell<CompactBus<2, 64>>,
}

// SAFETY: Single-threaded bare-metal smoke test gated by `in_use`.
unsafe impl Sync for DriverSmokeBss {}

static DRIVER_BSS: DriverSmokeBss = DriverSmokeBss {
    in_use: AtomicBool::new(false),
    ingress: UnsafeCell::new(CompactBus::<2, 64>::EMPTY),
    egress: UnsafeCell::new(CompactBus::<2, 64>::EMPTY),
};

fn topic(service: u16) -> UUri {
    match UUri::local(service, 1, 1, 0x8001) {
        Ok(uri) => uri,
        Err(_) => unreachable!("valid local topic"),
    }
}

fn refused(code: UCode) -> RefusalCode {
    match RefusalCode::from_code(code) {
        Some(status) => status,
        None => unreachable!("not a success code"),
    }
}

fn unavailable() -> RefusalCode {
    refused(UCode::Unavailable)
}

fn internal() -> RefusalCode {
    refused(UCode::Internal)
}

fn submit(status: RefusalCode, has_room: bool, fuel: u8) -> FailedSubmit {
    FailedSubmit {
        status,
        has_room,
        fuel,
    }
}

const fn evidence() -> MetadataEvidence {
    MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Claimed)
}

fn serialized(length: u64) -> CarrierBody {
    CarrierBody::Serialized {
        encoding: 1,
        length,
    }
}

fn carrier_with(
    service: u16,
    ttl_ms: u32,
    body: CarrierBody,
    meta: MetadataEvidence,
) -> OpaqueCarrier {
    let src = topic(service);
    let id = UUID::from_words(CREATED_1000, 1 << 63);
    let topic_addr = match TopicAddress::new(&src) {
        Ok(t) => t,
        Err(_) => unreachable!("topic"),
    };
    let mut attrs = match UAttributesRef::publish(id, topic_addr) {
        Ok(a) => a.with_ttl(ttl_ms),
        Err(_) => unreachable!("valid v7"),
    };
    let (payload_len, native_repr, lease) = match body {
        CarrierBody::Absent => (
            None,
            None,
            LeaseEvidence {
                payload_base: 0,
                payload_align: 64,
                extent: 0,
                initialized_len: 0,
                generation: 0,
                access_class: LoanAccessClass::Held,
            },
        ),
        CarrierBody::Serialized { encoding, length } => {
            attrs.encoding = Some(EncodingId(encoding));
            let len = match u32::try_from(length) {
                Ok(n) => n,
                Err(_) => unreachable!("u32 len"),
            };
            (
                Some(len),
                None,
                LeaseEvidence {
                    payload_base: 64,
                    payload_align: 64,
                    extent: len,
                    initialized_len: len,
                    generation: 1,
                    access_class: LoanAccessClass::Held,
                },
            )
        }
        CarrierBody::Loaned {
            representation,
            extent,
            initialized,
        } => {
            let ext = match u32::try_from(extent) {
                Ok(n) => n,
                Err(_) => unreachable!("u32 ext"),
            };
            let init = match u32::try_from(initialized) {
                Ok(n) => n,
                Err(_) => unreachable!("u32 init"),
            };
            (
                Some(ext),
                Some(representation),
                LeaseEvidence {
                    payload_base: 64,
                    payload_align: 64,
                    extent: if init >= ext { init } else { ext },
                    initialized_len: init,
                    generation: 1,
                    access_class: LoanAccessClass::Held,
                },
            )
        }
    };
    match OpaqueCarrier::from_ingress(&attrs, &src, payload_len, native_repr, lease, meta) {
        Ok(c) => c,
        Err(_) => unreachable!("reference carrier"),
    }
}

fn carrier(service: u16, ttl_ms: u32, body: CarrierBody) -> OpaqueCarrier {
    carrier_with(service, ttl_ms, body, evidence())
}

fn descriptor(id: u32, service: u16) -> Descriptor {
    let codes = RetryCodes::new().including(UCode::Unavailable);
    let native = Some(NativeIdentity {
        name: 9,
        encoding: 1,
        alignment: 8,
    });
    RouteDescriptor {
        id,
        source: topic(service),
        path: RoutePath {
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: native,
            egress_native: native,
            loan_access: LoanAccess::Held,
            output_layout: 0,
        },
        payload: PayloadPolicy {
            declared_native: native,
            encoding_filter: None,
        },
        limits: RouteLimits {
            max_payload: 64,
            max_token: 8,
            envelope_fields: 12,
        },
        retry: RetryPolicy {
            retries: 1,
            transient: codes,
            eligible: codes,
        },
        queue: QueuePolicy {
            retention: 2,
            capacity: 8,
            overflow: OverflowStrategy::Oldest,
        },
        monitors: [Some(7), None],
    }
}

fn route(descriptor: Descriptor) -> Route {
    match ForwardRoute::new(descriptor) {
        Ok(route) => route,
        Err(_) => unreachable!("reference route"),
    }
}

fn deploy<const L: usize>(routes: [Descriptor; L]) -> Result<Config, RouteConfigError> {
    let mut config = Config::new();
    for descriptor in routes {
        config.add_route(descriptor)?;
    }
    Ok(config)
}

fn kernel<const L: usize>(routes: [Descriptor; L]) -> Kernel {
    match deploy(routes) {
        Ok(config) => Kernel::new(config),
        Err(_) => unreachable!("reference deployment"),
    }
}

fn carrier_rejects_unrecognizable_headers(check: &mut dyn FnMut(&'static str, bool)) {
    let src = topic(1);
    let other = topic(2);
    let absent_lease = LeaseEvidence {
        payload_base: 0,
        payload_align: 64,
        extent: 0,
        initialized_len: 0,
        generation: 0,
        access_class: LoanAccessClass::Held,
    };
    let mut attrs = UAttributesRef {
        kind: Some(UMessageType::Publish),
        id: Some(UUID::NIL),
        source: Some(&src),
        sink: None,
        priority: UPriority::CS4.to_i32(),
        ttl: 50,
        permission_level: None,
        token: None,
        request_id: None,
        commstatus: None,
        traceparent: None,
        encoding: None,
    };
    check(
        "carrier_rejects_nil_uuid",
        OpaqueCarrier::from_ingress(&attrs, &src, None, None, absent_lease, evidence())
            == Err(ForwardError::Malformed),
    );
    attrs.id = Some(UUID::from_words((1000 << 16) | 0x4000, 1 << 63));
    check(
        "carrier_rejects_v4_uuid",
        OpaqueCarrier::from_ingress(&attrs, &src, None, None, absent_lease, evidence())
            == Err(ForwardError::Malformed),
    );
    attrs.id = Some(UUID::from_words(CREATED_1000, 1 << 63));
    check(
        "carrier_rejects_mismatched_source",
        OpaqueCarrier::from_ingress(&attrs, &other, None, None, absent_lease, evidence())
            == Err(ForwardError::Unreserved),
    );
    check(
        "carrier_rejects_null_base_on_present",
        OpaqueCarrier::from_ingress(&attrs, &src, Some(4), None, absent_lease, evidence())
            == Err(ForwardError::LoanRejected),
    );
    let c = carrier(5, 0, serialized(3));
    check(
        "carrier_fields_and_body",
        *c.source() == topic(5) && c.created_ms() == 1000 && c.body() == serialized(3),
    );
    check(
        "carrier_body_presence",
        c.body().size() == 3 && c.body().is_present() && !CarrierBody::Absent.is_present(),
    );
    let loan = CarrierBody::Loaned {
        representation: 9,
        extent: 40,
        initialized: 40,
    };
    check(
        "carrier_header_width",
        loan.size() == 40 && carrier(5, 0, loan).header_width() == 6 && c.header_width() == 6,
    );
}

fn expiry_precedence_and_boundaries(check: &mut dyn FnMut(&'static str, bool)) {
    let c = carrier(1, 50, CarrierBody::Absent);
    check(
        "expiry_clock_unreadable",
        c.check_expiry(None) == Err(ForwardError::ClockUnreadable),
    );
    check("expiry_at_deadline", c.check_expiry(Some(1050)).is_ok());
    check(
        "expiry_past_deadline",
        c.check_expiry(Some(1051)) == Err(ForwardError::Expired),
    );
    check(
        "expiry_zero_ttl_unbounded",
        carrier(1, 0, CarrierBody::Absent)
            .check_expiry(None)
            .is_ok(),
    );
}

fn equality_is_structural(check: &mut dyn FnMut(&'static str, bool)) {
    check(
        "equality_leg",
        CarrierLeg::Bytes == CarrierLeg::Bytes && CarrierLeg::Bytes != CarrierLeg::Slot,
    );
    check(
        "equality_access",
        LoanAccess::Held != LoanAccess::Invalid
            && LoanAccess::SourceAccess == LoanAccess::SourceAccess,
    );
    check(
        "equality_claim",
        ProtectionClaim::Claimed != ProtectionClaim::Unclaimed,
    );
    check(
        "equality_metadata_source",
        MetadataSource::Reused != MetadataSource::Converted,
    );
    check(
        "equality_forward_error",
        ForwardError::Failed {
            status: refused(UCode::NotFound),
        } != ForwardError::Failed {
            status: refused(UCode::Aborted),
        },
    );
    check(
        "equality_settlement_and_queue",
        SettlementState::Parked != SettlementState::Invoked
            && QueueCapacity::Full != QueueCapacity::Leave
            && RouteGate::Open != RouteGate::Closed
            && RouteClosure::Tripped {
                monitor: 0,
                condition: 7,
            } != RouteClosure::Disabled
            && ForwardDisposition::Retain
                != ForwardDisposition::Discard {
                    cause: ForwardError::Full,
                }
            && RouteAdmission::Unreserved != RouteAdmission::Deferred { route: 1 },
    );
}

fn route_validation_and_limits(check: &mut dyn FnMut(&'static str, bool)) {
    let mut d = descriptor(1, 1);
    d.queue.capacity = 1;
    check(
        "route_retention_exceeds_capacity",
        ForwardRoute::new(d).err() == Some(RouteConfigError::RetentionExceedsCapacity),
    );
    let mut d = descriptor(1, 1);
    d.source = UUri::any();
    check(
        "route_invalid_wildcard_source",
        ForwardRoute::new(d).err() == Some(RouteConfigError::InvalidSource),
    );
    let mut d = descriptor(1, 1);
    d.queue.retention = 5;
    check(
        "route_retention_exceeds_storage",
        deploy([d]).err() == Some(RouteConfigError::RetentionExceedsStorage),
    );
    let mut d = descriptor(1, 1);
    d.queue.capacity = 9;
    check(
        "route_capacity_exceeds_storage",
        deploy([d]).err() == Some(RouteConfigError::CapacityExceedsStorage),
    );

    let r = route(descriptor(1, 1));
    check("route_reserves", r.reserves(&carrier(1, 0, CarrierBody::Absent)));
    check(
        "route_unreserved",
        r.check_limits(&carrier(2, 0, CarrierBody::Absent)) == Err(ForwardError::Unreserved),
    );
    let unsupported = carrier_with(1, 0, CarrierBody::Absent, MetadataEvidence::unsupported(0));
    check(
        "route_metadata_unsupported",
        r.check_limits(&unsupported) == Err(ForwardError::MetadataUnsupported),
    );
    check(
        "route_payload_too_large",
        r.check_limits(&carrier(1, 0, serialized(65))) == Err(ForwardError::PayloadTooLarge),
    );
    check(
        "route_payload_at_limit",
        r.check_limits(&carrier(1, 0, serialized(64))).is_ok(),
    );

    let c = carrier(1, 10, serialized(4));
    let expected = CarrierPlacement {
        layout: 0,
        metadata: MetadataSource::Reused,
        rebuilt: false,
        claim: ProtectionClaim::Claimed,
        read_access: None,
        destination: CarrierLeg::Slot,
        copies: 1,
    };
    check(
        "route_admit_placement",
        r.admit(&c, RouteGate::Open, Some(1000)) == Ok(expected),
    );
    let conv = carrier_with(
        1,
        0,
        CarrierBody::Absent,
        MetadataEvidence::converted(
            3,
            CoverageChange::Unchanged,
            CoverageChange::Changed,
            ProtectionClaim::Claimed,
        ),
    );
    check(
        "route_admit_converted",
        matches!(
            r.admit(&conv, RouteGate::Open, None),
            Ok(p) if p.metadata == MetadataSource::Converted && p.rebuilt && p.claim == ProtectionClaim::Unclaimed
        ),
    );
}

fn kernel_custody_and_eviction(check: &mut dyn FnMut(&'static str, bool)) {
    let mut d = descriptor(1, 10);
    d.queue.retention = 1;
    d.queue.capacity = 2;
    let mut k = kernel([d]);
    let c = carrier(10, 50, serialized(4));
    check(
        "kernel_park_full",
        matches!(
            k.ingest(&c, QueueCapacity::Full, Some(1000)),
            RouteAdmission::Parked { ordinal: 0, .. }
        ),
    );
    check(
        "kernel_start_submit_protects_inflight",
        matches!(
            k.start_submit(1, 0, &c, Some(1000)),
            Ok(SubmitStart::Invoked { attempt: 0, .. })
        ) && k.oldest_parked(1) == Ok(None),
    );
    check(
        "kernel_refuses_second_rather_than_evict_inflight",
        k.ingest(&c, QueueCapacity::Full, Some(1000))
            == RouteAdmission::Refused {
                route: 1,
                ordinal: 1,
                cause: ForwardError::Full,
            },
    );
    check(
        "kernel_finish_submit_succeeds",
        k.finish_submit(1, 0, &c, ForwardReport::Success, Some(1000))
            == Ok(SubmitFinish::Forwarded)
            && k.release(1, 1) == Ok(())
            && k.occupied(1) == Ok(0)
            && k.has_internal_fault(1) == Ok(false),
    );

    // Retry retention and exhaustion via start_submit/finish_submit.
    check(
        "kernel_retry_cycle",
        matches!(
            k.ingest(&c, QueueCapacity::Available, Some(1000)),
            RouteAdmission::Admitted { ordinal: 2, .. }
        ) && matches!(
            k.start_submit(1, 2, &c, Some(1000)),
            Ok(SubmitStart::Invoked { attempt: 0, .. })
        ) && k.finish_submit(
            1,
            2,
            &c,
            ForwardReport::Failure {
                status: unavailable()
            },
            Some(1000),
        ) == Ok(SubmitFinish::Retained)
            && k.oldest_parked(1) == Ok(Some(2))
            && matches!(
                k.start_submit(1, 2, &c, Some(1000)),
                Ok(SubmitStart::Invoked { attempt: 1, .. })
            )
            && k.finish_submit(1, 2, &c, ForwardReport::AckLost, Some(1000))
                == Ok(SubmitFinish::Discarded {
                    cause: ForwardError::Failed {
                        status: RefusalCode::UNKNOWN,
                    },
                })
            && k.release(1, 2) == Ok(())
            && k.occupied(1) == Ok(0),
    );
}

fn driver_round_trip(check: &mut dyn FnMut(&'static str, bool)) {
    if DRIVER_BSS.in_use.swap(true, Ordering::AcqRel) {
        check("driver_bss_guard", false);
        return;
    }
    // SAFETY: Single-threaded bare-metal smoke test protected by `in_use`.
    let ingress = unsafe { &mut *DRIVER_BSS.ingress.get() };
    let egress = unsafe { &mut *DRIVER_BSS.egress.get() };
    ingress.clear_all();
    egress.clear_all();
    let _ = ingress.bind_origin(TransportOrigin(1));
    let _ = egress.bind_origin(TransportOrigin(2));

    let src = topic(10);
    let mut k = kernel([descriptor(1, 10)]);
    let Ok(setup_held) = RouteSetup::new(
        AdmissionPath::DirectTrustedSealed,
        RouteDirection::Bidirectional,
        64,
        64,
    ) else {
        check("driver_setup_held", false);
        DRIVER_BSS.in_use.store(false, Ordering::Release);
        return;
    };
    let Ok(setup_src) = RouteSetup::new(
        AdmissionPath::SnapshotUntrustedWriter,
        RouteDirection::Bidirectional,
        64,
        64,
    ) else {
        check("driver_setup_src", false);
        DRIVER_BSS.in_use.store(false, Ordering::Release);
        return;
    };
    let spec = RouteSpec::new(&src, None, WireFormatId(1));
    let (Ok(in_h), Ok(out_h)) = (
        ingress.prepare_tx(spec, setup_src),
        egress.prepare_tx(spec, setup_held),
    ) else {
        check("driver_prepare_routes", false);
        DRIVER_BSS.in_use.store(false, Ordering::Release);
        return;
    };

    let id = UUID::from_words(CREATED_1000, 1 << 63);
    let Ok(t_addr) = TopicAddress::new(&src) else {
        check("driver_topic", false);
        DRIVER_BSS.in_use.store(false, Ordering::Release);
        return;
    };
    let Ok(attrs) = UAttributesRef::publish(id, t_addr) else {
        check("driver_attrs", false);
        DRIVER_BSS.in_use.store(false, Ordering::Release);
        return;
    };
    let attrs = attrs.with_ttl(50).with_encoding(EncodingId(1));
    let Ok(meta) = FrameMetaRef::for_len(&attrs, Some(32), WireFormatId(1)) else {
        check("driver_meta", false);
        DRIVER_BSS.in_use.store(false, Ordering::Release);
        return;
    };
    let Ok(tx) = ingress.reserve(in_h, &meta, Some(b"raw-hdr")) else {
        check("driver_reserve", false);
        DRIVER_BSS.in_use.store(false, Ordering::Release);
        return;
    };
    if let Ok(slot) = ingress.slot_mut(&tx) {
        if let Some(dst) = slot.get_mut(..6) {
            dst.copy_from_slice(b"smoke!");
        }
    }
    check("driver_ingress_commit", ingress.commit(tx, Some(6)).is_ok());

    let binding = ForwardingBinding {
        route_id: 1,
        ingress: in_h,
        egress: out_h,
        metadata: evidence(),
        native_representation: None,
    };
    let mark = ingress.drain_mark();
    let step = ForwardDriver::new(&mut k, ingress, egress).forward_one(binding, mark, Some(1000));
    check(
        "driver_source_access_forwarded_len_6",
        matches!(
            step,
            Ok(ForwardStep::Forwarded {
                route: 1,
                ordinal: 0,
                attempts: 1,
                payload_bytes: Some(6),
                ingress_release: ReleaseOutcome::ExclusiveScrubbed,
                ..
            })
        ),
    );
    let out_mark = egress.drain_mark();
    if let Ok(Some(rx)) = egress.poll(out_h, out_mark) {
        check("driver_egress_payload", egress.payload(&rx) == Ok(Some(&b"smoke!"[..])));
        check(
            "driver_egress_metadata_preserved",
            egress.metadata_bytes(&rx) == Ok(Some(&b"raw-hdr"[..])),
        );
        check("driver_egress_release", egress.release(rx).is_ok());
    } else {
        check("driver_egress_poll", false);
    }
    check(
        "driver_zero_slot_leaks",
        ingress.free_slots() == 2
            && egress.free_slots() == 2
            && ingress.verify_free_slots_wiped()
            && egress.verify_free_slots_wiped()
            && k.occupied(1) == Ok(0)
            && k.awaiting_release(1) == Ok(0),
    );
    DRIVER_BSS.in_use.store(false, Ordering::Release);
}

fn queue_watchdog_and_dispositions(check: &mut dyn FnMut(&'static str, bool)) {
    let mut rev = ReverseReservation::vacant();
    check(
        "reverse_reservation",
        rev.claim(3).is_ok()
            && rev.claim(4) == Err(ReservationError::Occupied)
            && rev.release(4) == Err(ReservationError::NotOwner)
            && rev.release(3).is_ok()
            && rev.owner().is_none(),
    );

    let r = route(descriptor(3, 1));
    let plan = ForwardAttempt::plan(&r, 4, 1, &serialized(2));
    check(
        "attempt_plan",
        plan.copies == 1
            && plan.loan
                == Some(AttemptKey {
                    route: 3,
                    ordinal: 4,
                    attempt: 1,
                }),
    );
    check(
        "retry_and_failure_disposition",
        retry_disposition(&r, submit(unavailable(), true, 1)) == ForwardDisposition::Retain
            && retry_disposition(&r, submit(unavailable(), false, 1))
                == ForwardDisposition::Discard {
                    cause: ForwardError::RetentionFull {
                        status: unavailable(),
                    },
                }
            && failure_disposition(
                &r,
                &carrier(1, 10, CarrierBody::Absent),
                RouteGate::Open,
                Some(5000),
                submit(internal(), true, 1),
            ) == ForwardDisposition::Discard {
                cause: ForwardError::Expired,
            }
            && victim_cause(&carrier(1, 10, CarrierBody::Absent), RouteGate::Open, None)
                == ForwardError::ClockUnreadable,
    );

    let mut w = WorkerWatchdog::new([1, 2]);
    check(
        "watchdog",
        !w.is_exhausted()
            && w.charge(0).is_ok()
            && w.charge(0) == Err(WatchdogError::BudgetSpent)
            && w.charge(1).is_ok()
            && w.charge(1).is_ok()
            && w.is_exhausted()
            && w.charge(2) == Err(WatchdogError::UnknownShare),
    );
    w.rearm();
    check("watchdog_rearm", w.spent(0) == Some(0) && !w.is_exhausted());

    let mut l = LossCounters::new(Some(6));
    check(
        "loss_counters",
        l.record(ForwardError::EncodingDenied { filter: 6 })
            && !l.record(ForwardError::EncodingDenied { filter: 7 })
            && l.count(ForwardError::EncodingDenied { filter: 6 }) == 1
            && l.count(ForwardError::EncodingDenied { filter: 7 }) == 0,
    );

    let c = carrier(1, 0, CarrierBody::Absent);
    let mut q = match ForwardQueue::<3>::new(2) {
        Ok(q) => q,
        Err(_) => unreachable!("queue"),
    };
    check(
        "queue_ops",
        q.park(0, &c).is_ok()
            && q.park(1, &c).is_ok()
            && q.park(2, &c) == Err(QueueError::Full)
            && q.mark_invoked(0).is_ok()
            && q.stage(0) == Some(SettlementState::Invoked)
            && q.oldest_parked() == Some(1)
            && q.remove(0).is_ok()
            && q.remove(0) == Err(QueueError::NotRetained),
    );
}

fn cause_and_retry_sweeps(check: &mut dyn FnMut(&'static str, bool)) {
    let causes = [
        ForwardError::Malformed,
        ForwardError::Expired,
        ForwardError::ClockUnreadable,
        ForwardError::Gated,
        ForwardError::Unreserved,
        ForwardError::LoanRejected,
        ForwardError::MetadataUnsupported,
        ForwardError::EncodingDenied { filter: 6 },
        ForwardError::PayloadTooLarge,
        ForwardError::TokenTooLong,
        ForwardError::EnvelopeUnrepresentable,
        ForwardError::RouteUnauthorized,
        ForwardError::Full,
        ForwardError::Failed {
            status: unavailable(),
        },
        ForwardError::RetentionFull {
            status: unavailable(),
        },
        ForwardError::GatedFailed { status: internal() },
    ];
    for (i, a) in causes.iter().enumerate() {
        for (j, b) in causes.iter().enumerate() {
            check("cause eq structural", (*a == *b) == (i == j));
        }
        let mut l = LossCounters::new(Some(6));
        check("record counts its domain", l.covers(*a) && l.record(*a));
    }
    for a in 0..17 {
        if let Some(x) = UCode::from_i32(a) {
            let set = RetryCodes::new().including(x);
            check("retry membership", set.contains(x));
        }
    }
    let filter = EncodingFilter {
        filter: 6,
        accepted: [Some(2), Some(3)],
    };
    check("encoding filter", filter.accepts(2) && !filter.accepts(1));
}

pub fn up_smoke(check: &mut dyn FnMut(&'static str, bool)) {
    carrier_rejects_unrecognizable_headers(check);
    expiry_precedence_and_boundaries(check);
    equality_is_structural(check);
    route_validation_and_limits(check);
    kernel_custody_and_eviction(check);
    driver_round_trip(check);
    queue_watchdog_and_dispositions(check);
    cause_and_retry_sweeps(check);
}
