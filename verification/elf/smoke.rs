// SPDX-License-Identifier: Apache-2.0
//! QEMU smoke for up-streamer-core C3 covers selected integration scenarios (admission precedence,
//! placement, retention, eviction, settlement and release by ordinal, retry, loss accounting and
//! filter identities, kernel routing and the worker watchdog) ported to a no_std `check(name, ok)`
//! callback, plus small exhaustive sweeps of cause equality, buckets and counters, retry sets,
//! expiry boundaries, the bounded queue and release identity, and a third deployment size.
//! Executed only under emulation (QEMU_EMULATED_ONLY).

use up_core::{RefusalCode, UCode, UUID};
use up_streamer_core::{
    failure_disposition, retry_disposition, victim_cause, AttemptKey, CarrierBody, CarrierHeader,
    CarrierLeg, CarrierPlacement, ConversionEvidence, CoverageChange, EgressDecoding,
    EncodingFilter, EnvelopeCheck, FailedSubmit, ForwardAttempt, ForwardDisposition, ForwardError,
    ForwardQueue, ForwardReport, ForwardRoute, LoanAccess, LossCounters, MetadataEvidence,
    MetadataReuse, MetadataSource, NativeIdentity, OpaqueCarrier, OverflowStrategy, PayloadPolicy,
    ProtectionClaim, QueueCapacity, QueueError, QueuePolicy, ReservationError, RetryCodes,
    RetryPolicy, ReverseReservation, RouteAdmission, RouteClosure, RouteConfigError,
    RouteDescriptor, RouteError, RouteGate, RouteLimits, RoutePath, SettlementState,
    UStreamerKernel, ValidatedStreamerConfig, WatchdogError, WorkerWatchdog,
};

/// The parent slice's fixed sizes, now one deployment's choice.
type Config = ValidatedStreamerConfig<2, 8, 4, 2, 2>;
type Kernel = UStreamerKernel<2, 8, 4, 2, 2>;
type Descriptor = RouteDescriptor<2, 2>;
type Route = ForwardRoute<2, 2>;

/// Creation at 1000 ms.
const CREATED_1000: u64 = 1000 << 16 | 0x7000;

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

fn evidence() -> MetadataEvidence {
    MetadataEvidence {
        reuse: MetadataReuse::Eligible,
        raw_decoding: EgressDecoding::Exact,
        raw_coverage: CoverageChange::Unchanged,
        conversion: ConversionEvidence::Absent,
        declared_change: CoverageChange::Unchanged,
        claim: ProtectionClaim::Claimed,
        layout: 0,
    }
}

fn header(source: u64, ttl_ms: u32) -> CarrierHeader {
    CarrierHeader {
        source,
        id: UUID::from_words(CREATED_1000, 1 << 63),
        ttl_ms,
        envelope: EnvelopeCheck::Valid,
        fields: 6,
        token_length: 0,
    }
}

fn serialized(length: u64) -> CarrierBody {
    CarrierBody::Serialized {
        encoding: 1,
        length,
    }
}

fn carrier(source: u64, ttl_ms: u32, body: CarrierBody) -> OpaqueCarrier {
    match OpaqueCarrier::new(header(source, ttl_ms), body, evidence()) {
        Ok(carrier) => carrier,
        Err(_) => unreachable!("reference carrier"),
    }
}

fn descriptor(id: u32, source: u64) -> Descriptor {
    let codes = RetryCodes::new().including(UCode::Unavailable);
    let native = Some(NativeIdentity {
        name: 9,
        encoding: 1,
        alignment: 8,
    });
    RouteDescriptor {
        id,
        source,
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
    let mut short = header(1, 0);
    short.fields = 4;
    let mut long = header(1, 0);
    long.fields = 13;
    let mut nil_id = header(1, 50);
    nil_id.id = UUID::NIL;
    let mut v4_id = header(1, 50);
    v4_id.id = UUID::from_words((1000 << 16) | 0x4000, 1 << 63);
    check(
        "carrier_rejects_unrecognizable_headers",
        OpaqueCarrier::new(short, CarrierBody::Absent, evidence()).err()
            == Some(ForwardError::Malformed),
    );
    check(
        "carrier_rejects_unrecognizable_headers",
        OpaqueCarrier::new(long, CarrierBody::Absent, evidence()).err()
            == Some(ForwardError::Malformed),
    );
    check(
        "carrier_rejects_non_uprotocol_uuid",
        OpaqueCarrier::new(nil_id, CarrierBody::Absent, evidence()).err()
            == Some(ForwardError::Malformed)
            && OpaqueCarrier::new(v4_id, CarrierBody::Absent, evidence()).err()
                == Some(ForwardError::Malformed),
    );
    let c = carrier(5, 0, serialized(3));
    check(
        "carrier_rejects_unrecognizable_headers",
        c.source() == 5 && c.created_ms() == 1000 && c.body() == serialized(3),
    );
    check(
        "carrier_rejects_unrecognizable_headers",
        c.body().size() == 3 && c.body().is_present() && !CarrierBody::Absent.is_present(),
    );
    let loan = CarrierBody::Loaned {
        representation: 9,
        extent: 40,
        initialized: 40,
    };
    check(
        "carrier_rejects_unrecognizable_headers",
        loan.size() == 40 && carrier(5, 0, loan).header_width() == 7 && c.header_width() == 6,
    );
}

fn expiry_precedence_and_boundaries(check: &mut dyn FnMut(&'static str, bool)) {
    let c = carrier(1, 50, CarrierBody::Absent);
    check(
        "expiry_precedence_and_boundaries",
        c.check_expiry(None) == Err(ForwardError::ClockUnreadable),
    );
    check(
        "expiry_precedence_and_boundaries",
        c.check_expiry(Some(1050)).is_ok(),
    );
    check(
        "expiry_precedence_and_boundaries",
        c.check_expiry(Some(1051)) == Err(ForwardError::Expired),
    );
    check(
        "expiry_precedence_and_boundaries",
        carrier(1, 0, CarrierBody::Absent)
            .check_expiry(None)
            .is_ok(),
    );
}

fn equality_is_structural(check: &mut dyn FnMut(&'static str, bool)) {
    check(
        "equality_is_structural",
        CarrierLeg::Bytes == CarrierLeg::Bytes && CarrierLeg::Bytes != CarrierLeg::Slot,
    );
    check(
        "equality_is_structural",
        LoanAccess::Held != LoanAccess::Invalid
            && LoanAccess::SourceAccess == LoanAccess::SourceAccess,
    );
    check(
        "equality_is_structural",
        ProtectionClaim::Claimed != ProtectionClaim::Unclaimed,
    );
    check(
        "equality_is_structural",
        MetadataSource::Reused != MetadataSource::Converted,
    );
    check(
        "equality_is_structural",
        ForwardError::Failed {
            status: refused(UCode::NotFound),
        } != ForwardError::Failed {
            status: refused(UCode::Aborted),
        },
    );
    check(
        "equality_is_structural",
        ForwardError::EncodingDenied { filter: 2 } == ForwardError::EncodingDenied { filter: 2 },
    );
    check(
        "equality_is_structural",
        SettlementState::Parked != SettlementState::Invoked,
    );
    check(
        "equality_is_structural",
        QueueCapacity::Full != QueueCapacity::Leave,
    );
    check(
        "equality_is_structural",
        RouteGate::Open != RouteGate::Closed,
    );
    check(
        "equality_is_structural",
        RouteClosure::Tripped {
            monitor: 0,
            condition: 7,
        } != RouteClosure::Disabled,
    );
    check(
        "equality_is_structural",
        ForwardDisposition::Retain
            != ForwardDisposition::Discard {
                cause: ForwardError::Full,
            },
    );
    check(
        "equality_is_structural",
        RouteAdmission::Unreserved != RouteAdmission::Deferred { route: 1 },
    );
}

fn route_validation_bounds(check: &mut dyn FnMut(&'static str, bool)) {
    let mut d = descriptor(1, 1);
    d.queue.capacity = 1;
    check(
        "route_validation_bounds",
        ForwardRoute::new(d).err() == Some(RouteConfigError::RetentionExceedsCapacity),
    );
    let mut d = descriptor(1, 1);
    d.queue.retention = 5;
    check(
        "route_validation_bounds",
        deploy([d]).err() == Some(RouteConfigError::RetentionExceedsStorage),
    );
    let mut d = descriptor(1, 1);
    d.queue.capacity = 9;
    check(
        "route_validation_bounds",
        deploy([d]).err() == Some(RouteConfigError::CapacityExceedsStorage),
    );
    let r = route(descriptor(4, 1));
    check("route_validation_bounds", r.id() == 4 && r.retries() == 1);
}

fn payload_checks_loans_and_filters(check: &mut dyn FnMut(&'static str, bool)) {
    let r = route(descriptor(1, 1));
    let good = CarrierBody::Loaned {
        representation: 9,
        extent: 8,
        initialized: 8,
    };
    let short = CarrierBody::Loaned {
        representation: 9,
        extent: 8,
        initialized: 7,
    };
    let foreign = CarrierBody::Loaned {
        representation: 3,
        extent: 8,
        initialized: 8,
    };
    check(
        "payload_checks_loans_and_filters",
        r.check_body(&good).is_ok() && r.check_body(&CarrierBody::Absent).is_ok(),
    );
    check(
        "payload_checks_loans_and_filters",
        r.check_body(&short) == Err(ForwardError::LoanRejected),
    );
    check(
        "payload_checks_loans_and_filters",
        r.check_body(&foreign) == Err(ForwardError::LoanRejected),
    );
    let mut d = descriptor(1, 1);
    d.payload.encoding_filter = Some(EncodingFilter {
        filter: 6,
        accepted: [Some(2), Some(3)],
    });
    let filtered = route(d);
    check(
        "payload_checks_loans_and_filters",
        filtered.check_body(&serialized(1)) == Err(ForwardError::EncodingDenied { filter: 6 }),
    );
    let ok = CarrierBody::Serialized {
        encoding: 3,
        length: 1,
    };
    check(
        "payload_checks_loans_and_filters",
        filtered.check_body(&ok).is_ok(),
    );
}

fn limits_follow_the_fixed_order(check: &mut dyn FnMut(&'static str, bool)) {
    let r = route(descriptor(1, 1));
    check(
        "limits_follow_the_fixed_order",
        r.reserves(&carrier(1, 0, CarrierBody::Absent)),
    );
    check(
        "limits_follow_the_fixed_order",
        !r.reserves(&carrier(2, 0, CarrierBody::Absent)),
    );
    check(
        "limits_follow_the_fixed_order",
        r.check_limits(&carrier(2, 0, CarrierBody::Absent)) == Err(ForwardError::Unreserved),
    );
    let mut h = header(1, 0);
    h.envelope = EnvelopeCheck::Invalid;
    let bad = match OpaqueCarrier::new(h, CarrierBody::Absent, evidence()) {
        Ok(c) => c,
        Err(_) => unreachable!("well-sized header"),
    };
    check(
        "limits_follow_the_fixed_order",
        r.check_limits(&bad) == Err(ForwardError::EnvelopeUnrepresentable),
    );
    let mut m = evidence();
    m.raw_decoding = EgressDecoding::Mismatch;
    let unsupported = match OpaqueCarrier::new(header(1, 0), CarrierBody::Absent, m) {
        Ok(c) => c,
        Err(_) => unreachable!("well-sized header"),
    };
    check(
        "limits_follow_the_fixed_order",
        r.check_limits(&unsupported) == Err(ForwardError::MetadataUnsupported),
    );
    check(
        "limits_follow_the_fixed_order",
        r.check_limits(&carrier(1, 0, serialized(65))) == Err(ForwardError::PayloadTooLarge),
    );
    let mut t = header(1, 0);
    t.token_length = 9;
    let long = match OpaqueCarrier::new(t, CarrierBody::Absent, evidence()) {
        Ok(c) => c,
        Err(_) => unreachable!("well-sized header"),
    };
    check(
        "limits_follow_the_fixed_order",
        r.check_limits(&long) == Err(ForwardError::TokenTooLong),
    );
    check(
        "limits_follow_the_fixed_order",
        r.check_limits(&carrier(1, 0, serialized(64))).is_ok(),
    );
}

fn refusal_and_admission_placement(check: &mut dyn FnMut(&'static str, bool)) {
    let r = route(descriptor(1, 1));
    let c = carrier(1, 10, serialized(4));
    check(
        "refusal_and_admission_placement",
        r.check_frame(&c, RouteGate::Open, None) == Err(ForwardError::ClockUnreadable),
    );
    check(
        "refusal_and_admission_placement",
        r.check_frame(&c, RouteGate::Closed, Some(1000)) == Err(ForwardError::Gated),
    );
    check(
        "refusal_and_admission_placement",
        r.check_frame(&c, RouteGate::Closed, Some(2000)) == Err(ForwardError::Expired),
    );
    let placement = r.admit(&c, RouteGate::Open, Some(1000));
    let expected = CarrierPlacement {
        layout: 0,
        metadata: MetadataSource::Reused,
        rebuilt: false,
        claim: ProtectionClaim::Claimed,
        read_access: None,
        destination: CarrierLeg::Slot,
        copies: 1,
    };
    check("refusal_and_admission_placement", placement == Ok(expected));
    let mut m = evidence();
    m.raw_coverage = CoverageChange::Changed;
    m.conversion = ConversionEvidence::Present {
        decoding: EgressDecoding::Exact,
        coverage: CoverageChange::Unchanged,
    };
    m.declared_change = CoverageChange::Changed;
    m.layout = 3;
    let converted = match OpaqueCarrier::new(header(1, 0), CarrierBody::Absent, m) {
        Ok(c) => c,
        Err(_) => unreachable!("well-sized header"),
    };
    let p = match r.admit(&converted, RouteGate::Open, None) {
        Ok(p) => p,
        Err(_) => unreachable!("sound conversion"),
    };
    check(
        "refusal_and_admission_placement",
        p.metadata == MetadataSource::Converted && p.rebuilt,
    );
    check(
        "refusal_and_admission_placement",
        p.claim == ProtectionClaim::Unclaimed && p.copies == 0,
    );
}

fn declared_closures(check: &mut dyn FnMut(&'static str, bool)) {
    let r = route(descriptor(1, 1));
    check("declared_closures", r.declares(RouteClosure::Disabled));
    check(
        "declared_closures",
        r.declares(RouteClosure::Tripped {
            monitor: 0,
            condition: 7,
        }),
    );
    check(
        "declared_closures",
        !r.declares(RouteClosure::Tripped {
            monitor: 0,
            condition: 8,
        }),
    );
    check(
        "declared_closures",
        !r.declares(RouteClosure::Tripped {
            monitor: 1,
            condition: 8,
        }),
    );
}

fn retry_codes_membership(check: &mut dyn FnMut(&'static str, bool)) {
    let codes = RetryCodes::new()
        .including(UCode::Unavailable)
        .including(UCode::Internal);
    check(
        "retry_codes_membership",
        codes.contains(UCode::Unavailable) && codes.contains(UCode::Internal),
    );
    check(
        "retry_codes_membership",
        !codes.contains(UCode::NotFound) && !RetryCodes::new().contains(UCode::Ok),
    );
}

fn queue_parks_in_order_and_refuses_when_full(check: &mut dyn FnMut(&'static str, bool)) {
    check(
        "queue_parks_in_order_and_refuses_when_full",
        ForwardQueue::<4>::new(5).err() == Some(RouteConfigError::RetentionExceedsStorage),
    );
    let mut q = match ForwardQueue::<4>::new(2) {
        Ok(q) => q,
        Err(_) => unreachable!("bounded retention"),
    };
    let c = carrier(1, 0, CarrierBody::Absent);
    check(
        "queue_parks_in_order_and_refuses_when_full",
        q.is_empty() && q.retention() == 2 && q.has_room(7),
    );
    check(
        "queue_parks_in_order_and_refuses_when_full",
        q.park(7, &c).is_ok() && q.park(8, &c).is_ok(),
    );
    check(
        "queue_parks_in_order_and_refuses_when_full",
        q.len() == 2 && q.contains(8) && !q.has_room(9) && q.has_room(7),
    );
    check(
        "queue_parks_in_order_and_refuses_when_full",
        q.park(9, &c) == Err(QueueError::Full),
    );
    check(
        "queue_parks_in_order_and_refuses_when_full",
        q.oldest_parked() == Some(7),
    );
    check(
        "queue_parks_in_order_and_refuses_when_full",
        q.park(7, &c).is_ok() && q.oldest_parked() == Some(8),
    );
    check(
        "queue_parks_in_order_and_refuses_when_full",
        q.mark_invoked(8).is_ok() && q.stage(8) == Some(SettlementState::Invoked),
    );
    check(
        "queue_parks_in_order_and_refuses_when_full",
        q.oldest_parked() == Some(7) && q.carrier(7).is_some() && q.carrier(1).is_none(),
    );
    check(
        "queue_parks_in_order_and_refuses_when_full",
        q.mark_invoked(3) == Err(QueueError::NotRetained),
    );
    check(
        "queue_parks_in_order_and_refuses_when_full",
        q.remove(7).is_ok() && q.remove(7) == Err(QueueError::NotRetained),
    );
    check(
        "queue_parks_in_order_and_refuses_when_full",
        q.len() == 1 && q.stage(7).is_none(),
    );
}

fn reverse_reservation_is_single_owner(check: &mut dyn FnMut(&'static str, bool)) {
    let mut r = ReverseReservation::vacant();
    check(
        "reverse_reservation_is_single_owner",
        r.owner().is_none() && r.claim(3).is_ok() && r.owner() == Some(3),
    );
    check(
        "reverse_reservation_is_single_owner",
        r.claim(4) == Err(ReservationError::Occupied),
    );
    check(
        "reverse_reservation_is_single_owner",
        r.release(4) == Err(ReservationError::NotOwner),
    );
    check(
        "reverse_reservation_is_single_owner",
        r.release(3).is_ok() && r.owner().is_none(),
    );
}

fn retry_and_failure_dispositions(check: &mut dyn FnMut(&'static str, bool)) {
    let r = route(descriptor(1, 1));
    check(
        "retry_and_failure_dispositions",
        retry_disposition(&r, submit(unavailable(), true, 1)) == ForwardDisposition::Retain,
    );
    check(
        "retry_and_failure_dispositions",
        retry_disposition(&r, submit(unavailable(), false, 1))
            == ForwardDisposition::Discard {
                cause: ForwardError::RetentionFull {
                    status: unavailable(),
                },
            },
    );
    check(
        "retry_and_failure_dispositions",
        retry_disposition(&r, submit(unavailable(), true, 0))
            == ForwardDisposition::Discard {
                cause: ForwardError::Failed {
                    status: unavailable(),
                },
            },
    );
    let c = carrier(1, 10, CarrierBody::Absent);
    check(
        "retry_and_failure_dispositions",
        failure_disposition(
            &r,
            &c,
            RouteGate::Open,
            Some(5000),
            submit(internal(), true, 1),
        ) == ForwardDisposition::Discard {
            cause: ForwardError::Expired,
        },
    );
    check(
        "retry_and_failure_dispositions",
        failure_disposition(
            &r,
            &c,
            RouteGate::Closed,
            Some(1000),
            submit(internal(), true, 1),
        ) == ForwardDisposition::Discard {
            cause: ForwardError::GatedFailed { status: internal() },
        },
    );
    check(
        "retry_and_failure_dispositions",
        failure_disposition(
            &r,
            &c,
            RouteGate::Open,
            Some(1000),
            submit(unavailable(), true, 1),
        ) == ForwardDisposition::Retain,
    );
    check(
        "retry_and_failure_dispositions",
        victim_cause(&c, RouteGate::Open, None) == ForwardError::ClockUnreadable,
    );
    check(
        "retry_and_failure_dispositions",
        victim_cause(&c, RouteGate::Closed, Some(1000)) == ForwardError::Gated,
    );
    check(
        "retry_and_failure_dispositions",
        victim_cause(&c, RouteGate::Open, Some(1000)) == ForwardError::Full,
    );
}

fn reports_and_buckets(check: &mut dyn FnMut(&'static str, bool)) {
    check(
        "reports_and_buckets",
        ForwardReport::Success.failure_status().is_none(),
    );
    check(
        "reports_and_buckets",
        ForwardReport::Failure {
            status: refused(UCode::NotFound),
        }
        .failure_status()
            == Some(refused(UCode::NotFound)),
    );
    check(
        "reports_and_buckets",
        ForwardReport::AckLost.failure_status() == Some(refused(UCode::Unknown)),
    );
    let bucket = ForwardError::Failed {
        status: refused(UCode::Unknown),
    };
    check(
        "reports_and_buckets",
        ForwardError::GatedFailed {
            status: refused(UCode::Aborted),
        }
        .bucket()
            == bucket,
    );
    check(
        "reports_and_buckets",
        ForwardError::RetentionFull {
            status: refused(UCode::Aborted),
        }
        .bucket()
            == bucket,
    );
    check(
        "reports_and_buckets",
        ForwardError::Gated.bucket() == ForwardError::Gated,
    );
}

fn attempt_plans_fresh_loans(check: &mut dyn FnMut(&'static str, bool)) {
    let r = route(descriptor(3, 1));
    let a = ForwardAttempt::plan(&r, 4, 1, &serialized(2));
    check("attempt_plans_fresh_loans", a.copies == 1);
    check(
        "attempt_plans_fresh_loans",
        matches!(
            a.loan,
            Some(AttemptKey {
                route: 3,
                ordinal: 4,
                attempt: 1
            })
        ),
    );
    check(
        "attempt_plans_fresh_loans",
        ForwardAttempt::plan(&r, 4, 1, &CarrierBody::Absent).copies == 0,
    );
    let mut d = descriptor(3, 1);
    d.path.egress = CarrierLeg::Bytes;
    let bytes = ForwardAttempt::plan(&route(d), 4, 1, &serialized(2));
    check(
        "attempt_plans_fresh_loans",
        bytes.loan.is_none() && bytes.copies == 0,
    );
}

fn loss_counters_saturate_per_bucket(check: &mut dyn FnMut(&'static str, bool)) {
    let mut l = LossCounters::default();
    check(
        "loss_counters_saturate_per_bucket",
        l.record(ForwardError::Failed {
            status: refused(UCode::NotFound),
        }),
    );
    check(
        "loss_counters_saturate_per_bucket",
        l.record(ForwardError::GatedFailed {
            status: refused(UCode::Aborted),
        }),
    );
    check(
        "loss_counters_saturate_per_bucket",
        l.count(ForwardError::RetentionFull {
            status: refused(UCode::Internal),
        }) == 2,
    );
    check(
        "loss_counters_saturate_per_bucket",
        !l.has_overflowed(ForwardError::Failed {
            status: refused(UCode::NotFound),
        }),
    );
    let mut fresh = LossCounters::new(None);
    check(
        "loss_counters_saturate_per_bucket",
        fresh.record(ForwardError::Expired),
    );
    check(
        "loss_counters_saturate_per_bucket",
        fresh.count(ForwardError::Expired) == 1 && fresh.count(ForwardError::Gated) == 0,
    );
}

fn loss_counters_keep_filter_identities(check: &mut dyn FnMut(&'static str, bool)) {
    let mut l = LossCounters::new(Some(6));
    check(
        "loss_counters_keep_filter_identities",
        l.record(ForwardError::EncodingDenied { filter: 6 }),
    );
    check(
        "loss_counters_keep_filter_identities",
        l.count(ForwardError::EncodingDenied { filter: 6 }) == 1,
    );
    check(
        "loss_counters_keep_filter_identities",
        l.count(ForwardError::EncodingDenied { filter: 7 }) == 0,
    );
    check(
        "loss_counters_keep_filter_identities",
        !l.record(ForwardError::EncodingDenied { filter: 7 }),
    );
    check(
        "loss_counters_keep_filter_identities",
        l.count(ForwardError::EncodingDenied { filter: 7 }) == 0
            && l.count(ForwardError::EncodingDenied { filter: 6 }) == 1
            && !l.has_overflowed(ForwardError::EncodingDenied { filter: 7 }),
    );
    let mut unbound = LossCounters::new(None);
    check(
        "loss_counters_keep_filter_identities",
        !unbound.record(ForwardError::EncodingDenied { filter: 6 }),
    );
    check(
        "loss_counters_keep_filter_identities",
        unbound.count(ForwardError::EncodingDenied { filter: 6 }) == 0,
    );
    let mut d = descriptor(1, 10);
    d.payload.encoding_filter = Some(EncodingFilter {
        filter: 6,
        accepted: [Some(2), Some(3)],
    });
    let mut k = kernel([d]);
    check(
        "loss_counters_keep_filter_identities",
        matches!(
            k.ingest(
                &carrier(10, 0, serialized(3)),
                QueueCapacity::Available,
                None
            ),
            RouteAdmission::Refused {
                ordinal: 0,
                cause: ForwardError::EncodingDenied { filter: 6 },
                ..
            }
        ),
    );
    check(
        "loss_counters_keep_filter_identities",
        matches!(
            k.losses(1), Ok(l) if l.count(ForwardError::EncodingDenied { filter: 6 }) == 1
                && l.count(ForwardError::EncodingDenied { filter: 7 }) == 0
        ),
    );
    check(
        "loss_counters_keep_filter_identities",
        matches!(
            k.ingest(
                &carrier(10, 0, CarrierBody::Absent),
                QueueCapacity::Available,
                None
            ),
            RouteAdmission::Admitted { ordinal: 1, .. }
        ),
    );
    let other = ForwardError::EncodingDenied { filter: 7 };
    check(
        "loss_counters_keep_filter_identities",
        k.discard(1, 1, other) == Err(RouteError::ForeignCause),
    );
    check(
        "loss_counters_keep_filter_identities",
        k.awaiting_release(1) == Ok(1) && k.occupied(1) == Ok(2),
    );
    check(
        "loss_counters_keep_filter_identities",
        k.discard(1, 1, ForwardError::EncodingDenied { filter: 6 })
            .is_ok(),
    );
    check(
        "loss_counters_keep_filter_identities",
        matches!(
            k.losses(1), Ok(l) if l.count(ForwardError::EncodingDenied { filter: 6 }) == 2
                && l.count(other) == 0
        ),
    );
}

fn config_refuses_duplicates(check: &mut dyn FnMut(&'static str, bool)) {
    let refusal = |second| deploy([descriptor(1, 10), second]).err();
    check(
        "config_refuses_duplicates",
        refusal(descriptor(1, 11)) == Some(RouteConfigError::DuplicateId),
    );
    check(
        "config_refuses_duplicates",
        refusal(descriptor(2, 10)) == Some(RouteConfigError::DuplicateSource),
    );
    let mut bad = descriptor(2, 11);
    bad.queue.retention = 9;
    check(
        "config_refuses_duplicates",
        refusal(bad) == Some(RouteConfigError::RetentionExceedsCapacity),
    );
    let config = match deploy([descriptor(1, 10), descriptor(2, 11)]) {
        Ok(config) => config,
        Err(_) => unreachable!("distinct routes"),
    };
    check(
        "config_refuses_duplicates",
        matches!(config.route(1), Some(r) if r.id() == 1),
    );
    check(
        "config_refuses_duplicates",
        matches!(config.route(2), Some(r) if r.id() == 2) && config.route(3).is_none(),
    );
}

fn kernel_routes_counts_and_defers(check: &mut dyn FnMut(&'static str, bool)) {
    let mut k = kernel([descriptor(1, 10), descriptor(2, 20)]);
    let c = carrier(20, 0, CarrierBody::Absent);
    check(
        "kernel_routes_counts_and_defers",
        k.route_for(&c) == Some(2) && k.route_for(&carrier(30, 0, CarrierBody::Absent)).is_none(),
    );
    check(
        "kernel_routes_counts_and_defers",
        k.ingest(
            &carrier(30, 0, CarrierBody::Absent),
            QueueCapacity::Available,
            None,
        ) == RouteAdmission::Unreserved,
    );
    check(
        "kernel_routes_counts_and_defers",
        k.unreserved() == 1
            && !k.unreserved_has_overflowed()
            && k.has_internal_fault(1) == Ok(false)
            && k.has_internal_fault(9) == Err(RouteError::UnknownRoute)
            && k.occupied(1) == Ok(0)
            && k.occupied(9) == Err(RouteError::UnknownRoute),
    );
    check(
        "kernel_routes_counts_and_defers",
        k.ingest(&c, QueueCapacity::Leave, None) == RouteAdmission::Deferred { route: 2 },
    );
    match k.ingest(&c, QueueCapacity::Available, None) {
        RouteAdmission::Admitted {
            route: 2,
            ordinal: 0,
            ..
        } => {}
        _ => unreachable!("admitted"),
    }
    check(
        "kernel_routes_counts_and_defers",
        k.occupied(2) == Ok(1) && k.forwarded(2, 0).is_ok() && k.occupied(2) == Ok(0),
    );
    check(
        "kernel_routes_counts_and_defers",
        k.forwarded(2, 0) == Err(RouteError::NotLive),
    );
    check(
        "kernel_routes_counts_and_defers",
        k.forwarded(5, 0) == Err(RouteError::UnknownRoute),
    );
}

fn kernel_refuses_and_releases(check: &mut dyn FnMut(&'static str, bool)) {
    let mut k = kernel([descriptor(1, 10)]);
    let big = carrier(10, 0, serialized(1000));
    check(
        "kernel_refuses_and_releases",
        matches!(
            k.ingest(&big, QueueCapacity::Available, None),
            RouteAdmission::Refused {
                route: 1,
                ordinal: 0,
                cause: ForwardError::PayloadTooLarge
            }
        ),
    );
    check(
        "kernel_refuses_and_releases",
        k.awaiting_release(1) == Ok(1) && k.occupied(1) == Ok(1),
    );
    check(
        "kernel_refuses_and_releases",
        matches!(k.losses(1), Ok(l) if l.count(ForwardError::PayloadTooLarge) == 1),
    );
    check(
        "kernel_refuses_and_releases",
        k.release(1, 1) == Err(RouteError::NotAwaitingRelease),
    );
    check("kernel_refuses_and_releases", k.release(1, 0).is_ok());
    check(
        "kernel_refuses_and_releases",
        k.release(1, 0) == Err(RouteError::NotAwaitingRelease),
    );
    check(
        "kernel_refuses_and_releases",
        k.release(3, 0) == Err(RouteError::UnknownRoute) && k.occupied(1) == Ok(0),
    );
    match k.ingest(
        &carrier(10, 0, CarrierBody::Absent),
        QueueCapacity::Available,
        None,
    ) {
        RouteAdmission::Admitted { ordinal: 1, .. } => {}
        _ => unreachable!("admitted"),
    }
    check(
        "kernel_refuses_and_releases",
        k.discard(1, 1, ForwardError::Expired).is_ok() && k.awaiting_release(1) == Ok(1),
    );
    check(
        "kernel_refuses_and_releases",
        k.discard(1, 1, ForwardError::Expired) == Err(RouteError::NotLive),
    );
    check(
        "kernel_refuses_and_releases",
        k.discard(4, 1, ForwardError::Expired) == Err(RouteError::UnknownRoute),
    );
}

fn kernel_gate_latches_first_closure(check: &mut dyn FnMut(&'static str, bool)) {
    let mut k = kernel([descriptor(1, 10), descriptor(2, 20)]);
    check(
        "kernel_gate_latches_first_closure",
        k.gate(1) == Ok(RouteGate::Open) && k.closure(1) == Ok(None),
    );
    check(
        "kernel_gate_latches_first_closure",
        k.close(
            1,
            RouteClosure::Tripped {
                monitor: 1,
                condition: 8,
            },
        ) == Err(RouteError::UndeclaredClosure),
    );
    check(
        "kernel_gate_latches_first_closure",
        k.close(9, RouteClosure::Disabled) == Err(RouteError::UnknownRoute),
    );
    check(
        "kernel_gate_latches_first_closure",
        k.close(
            2,
            RouteClosure::Tripped {
                monitor: 0,
                condition: 7,
            },
        ) == Ok(RouteClosure::Tripped {
            monitor: 0,
            condition: 7,
        }),
    );
    check(
        "kernel_gate_latches_first_closure",
        k.close(2, RouteClosure::Disabled)
            == k.closure(2).map(|c| c.unwrap_or(RouteClosure::Disabled)),
    );
    check(
        "kernel_gate_latches_first_closure",
        k.closure(2)
            == Ok(Some(RouteClosure::Tripped {
                monitor: 0,
                condition: 7,
            })),
    );
    check(
        "kernel_gate_latches_first_closure",
        k.gate(2) == Ok(RouteGate::Closed) && k.gate(9) == Err(RouteError::UnknownRoute),
    );
    check(
        "kernel_gate_latches_first_closure",
        matches!(
            k.ingest(
                &carrier(20, 0, CarrierBody::Absent),
                QueueCapacity::Available,
                None
            ),
            RouteAdmission::Refused {
                cause: ForwardError::Gated,
                ..
            }
        ),
    );
}

fn kernel_parks_and_evicts_oldest(check: &mut dyn FnMut(&'static str, bool)) {
    let mut k = kernel([descriptor(1, 10)]);
    let c = carrier(10, 0, CarrierBody::Absent);
    check(
        "kernel_parks_and_evicts_oldest",
        matches!(
            k.ingest(&c, QueueCapacity::Full, None),
            RouteAdmission::Parked { ordinal: 0, .. }
        ),
    );
    check(
        "kernel_parks_and_evicts_oldest",
        matches!(
            k.ingest(&c, QueueCapacity::Full, None),
            RouteAdmission::Parked { ordinal: 1, .. }
        ),
    );
    check(
        "kernel_parks_and_evicts_oldest",
        k.retained(1) == Ok(2) && k.retained(2) == Err(RouteError::UnknownRoute),
    );
    check(
        "kernel_parks_and_evicts_oldest",
        matches!(
            k.ingest(&c, QueueCapacity::Full, None),
            RouteAdmission::Evicted {
                ordinal: 2,
                victim: 0,
                victim_cause: ForwardError::Full,
                ..
            }
        ),
    );
    check(
        "kernel_parks_and_evicts_oldest",
        k.retained(1) == Ok(2) && k.awaiting_release(1) == Ok(1) && k.occupied(1) == Ok(3),
    );
    let mut newest = descriptor(1, 10);
    newest.queue.overflow = OverflowStrategy::Newest;
    let mut k = kernel([newest]);
    check(
        "kernel_parks_and_evicts_oldest",
        matches!(
            k.ingest(&c, QueueCapacity::Full, None),
            RouteAdmission::Parked { .. }
        ),
    );
    check(
        "kernel_parks_and_evicts_oldest",
        matches!(
            k.ingest(&c, QueueCapacity::Full, None),
            RouteAdmission::Parked { .. }
        ),
    );
    check(
        "kernel_parks_and_evicts_oldest",
        matches!(
            k.ingest(&c, QueueCapacity::Full, None),
            RouteAdmission::Refused {
                ordinal: 2,
                cause: ForwardError::Full,
                ..
            }
        ),
    );
    check(
        "kernel_parks_and_evicts_oldest",
        k.forwarded(1, 0).is_ok() && k.retained(1) == Ok(1),
    );
}

fn kernel_settles_only_live_occurrences(check: &mut dyn FnMut(&'static str, bool)) {
    let mut k = kernel([descriptor(1, 10)]);
    let c = carrier(10, 0, CarrierBody::Absent);
    for ordinal in 0..2 {
        check(
            "kernel_settles_only_live_occurrences",
            matches!(
                k.ingest(&c, QueueCapacity::Full, None),
                RouteAdmission::Parked { ordinal: o, .. } if o == ordinal
            ),
        );
    }
    check(
        "kernel_settles_only_live_occurrences",
        matches!(
            k.ingest(&c, QueueCapacity::Available, None),
            RouteAdmission::Admitted { ordinal: 2, .. }
        ),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.forwarded(1, 0).is_ok() && k.occupied(1) == Ok(2) && k.retained(1) == Ok(1),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.forwarded(1, 0) == Err(RouteError::NotLive),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.discard(1, 0, ForwardError::Expired) == Err(RouteError::NotLive),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.forwarded(1, 9) == Err(RouteError::NotLive),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.occupied(1) == Ok(2) && k.retained(1) == Ok(1) && k.awaiting_release(1) == Ok(0),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.discard(1, 2, ForwardError::Expired).is_ok(),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.discard(1, 2, ForwardError::Expired) == Err(RouteError::NotLive),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.forwarded(1, 2) == Err(RouteError::NotLive),
    );
    check(
        "kernel_settles_only_live_occurrences",
        matches!(k.losses(1), Ok(l) if l.count(ForwardError::Expired) == 1),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.occupied(1) == Ok(2) && k.awaiting_release(1) == Ok(1) && k.retained(1) == Ok(1),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.forwarded(1, 1).is_ok() && k.retained(1) == Ok(0) && k.occupied(1) == Ok(1),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.release(1, 2).is_ok() && k.occupied(1) == Ok(0),
    );
    check(
        "kernel_settles_only_live_occurrences",
        matches!(
            k.ingest(&c, QueueCapacity::Full, None),
            RouteAdmission::Parked { ordinal: 3, .. }
        ),
    );
    check(
        "kernel_settles_only_live_occurrences",
        matches!(
            k.ingest(&c, QueueCapacity::Full, None),
            RouteAdmission::Parked { ordinal: 4, .. }
        ),
    );
    check(
        "kernel_settles_only_live_occurrences",
        matches!(
            k.ingest(&c, QueueCapacity::Full, None),
            RouteAdmission::Evicted {
                ordinal: 5,
                victim: 3,
                ..
            }
        ),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.forwarded(1, 3) == Err(RouteError::NotLive),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.forwarded(1, 4).is_ok() && k.forwarded(1, 5).is_ok(),
    );
    check(
        "kernel_settles_only_live_occurrences",
        k.occupied(1) == Ok(1) && k.awaiting_release(1) == Ok(1) && k.retained(1) == Ok(0),
    );
}

fn kernel_capacity_bounds_takes(check: &mut dyn FnMut(&'static str, bool)) {
    let mut d = descriptor(1, 10);
    d.queue.capacity = 2;
    let mut k = kernel([d]);
    let c = carrier(10, 0, CarrierBody::Absent);
    check(
        "kernel_capacity_bounds_takes",
        matches!(
            k.ingest(&c, QueueCapacity::Available, None),
            RouteAdmission::Admitted { .. }
        ),
    );
    check(
        "kernel_capacity_bounds_takes",
        matches!(
            k.ingest(&c, QueueCapacity::Available, None),
            RouteAdmission::Admitted { .. }
        ),
    );
    check(
        "kernel_capacity_bounds_takes",
        k.ingest(&c, QueueCapacity::Available, None) == RouteAdmission::Deferred { route: 1 },
    );
}

fn watchdog_reserves_each_share(check: &mut dyn FnMut(&'static str, bool)) {
    let mut w = WorkerWatchdog::new([1, 2]);
    check(
        "watchdog_reserves_each_share",
        !w.is_exhausted() && w.charge(0).is_ok(),
    );
    check(
        "watchdog_reserves_each_share",
        w.charge(0) == Err(WatchdogError::BudgetSpent) && w.charge(1).is_ok(),
    );
    check(
        "watchdog_reserves_each_share",
        w.charge(1).is_ok() && w.is_exhausted(),
    );
    check(
        "watchdog_reserves_each_share",
        w.charge(1) == Err(WatchdogError::BudgetSpent) && w.spent(1) == Some(2),
    );
    check(
        "watchdog_reserves_each_share",
        w.charge(2) == Err(WatchdogError::UnknownShare) && w.spent(2).is_none(),
    );
    w.rearm();
    check(
        "watchdog_reserves_each_share",
        w.spent(0) == Some(0) && !w.is_exhausted(),
    );
    check(
        "watchdog_reserves_each_share",
        WorkerWatchdog::new([0, 0]).is_exhausted(),
    );
}

fn all_causes() -> [ForwardError; 16] {
    [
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
    ]
}

/// Equality is structural on all 16 x 16 cause pairs; one record bumps exactly one bucket and
/// reports that it counted; a denial by another filter (7) never shares filter 6's cell.
fn cause_sweeps(check: &mut dyn FnMut(&'static str, bool)) {
    let causes = all_causes();
    let foreign = ForwardError::EncodingDenied { filter: 7 };
    for (i, a) in causes.iter().enumerate() {
        for (j, b) in causes.iter().enumerate() {
            check("cause eq structural", (*a == *b) == (i == j));
        }
        check("bucket idempotent", a.bucket().bucket() == a.bucket());
        let mut l = LossCounters::new(Some(6));
        check("record counts its domain", l.covers(*a) && l.record(*a));
        for (j, b) in causes.iter().enumerate() {
            let same = j == i || (i >= 13 && j >= 13);
            check("record bumps one bucket", l.count(*b) == u32::from(same));
            check("record never overflows once", !l.has_overflowed(*b));
        }
        check(
            "foreign filter reads zero",
            l.count(foreign) == 0 && !l.has_overflowed(foreign),
        );
        check(
            "foreign filter is not counted",
            !l.record(foreign) && l.count(foreign) == 0,
        );
    }
    check(
        "status detail distinguishes",
        ForwardError::Failed {
            status: unavailable(),
        } != ForwardError::Failed { status: internal() }
            && ForwardError::EncodingDenied { filter: 1 }
                != ForwardError::EncodingDenied { filter: 2 }
            && ForwardError::Failed { status: internal() }
                != ForwardError::RetentionFull { status: internal() },
    );
}

/// Membership of all 17 codes in every set of two codes.
fn retry_sweep(check: &mut dyn FnMut(&'static str, bool)) {
    for a in 0..17 {
        for b in 0..17 {
            let (Some(x), Some(y)) = (UCode::from_i32(a), UCode::from_i32(b)) else {
                check("canonical code", false);
                return;
            };
            let set = RetryCodes::new().including(x).including(y);
            for c in 0..17 {
                let member = UCode::from_i32(c).is_some_and(|z| set.contains(z));
                check("retry set membership", member == (c == a || c == b));
            }
        }
    }
}

/// Expiry boundary: created 1000 ms, every ttl in 0..=40 and wall in 990..=1050.
fn expiry_sweep(check: &mut dyn FnMut(&'static str, bool)) {
    for ttl in 0..=40u32 {
        let c = carrier(1, ttl, CarrierBody::Absent);
        check(
            "unreadable clock",
            c.check_expiry(None).is_ok() == (ttl == 0),
        );
        for now in 990..=1050u64 {
            let want = if ttl == 0 || now <= 1000 + u64::from(ttl) {
                Ok(())
            } else {
                Err(ForwardError::Expired)
            };
            check("expiry boundary", c.check_expiry(Some(now)) == want);
        }
    }
}

/// Bounded queue against a reference list for every park/remove script of length 4 over
/// ordinals 0..3 with retention 2 (invocation is exercised by the oracle's queue scripts).
fn queue_sweep(check: &mut dyn FnMut(&'static str, bool)) {
    let c = carrier(1, 0, CarrierBody::Absent);
    for script in 0..(6u32.pow(4)) {
        let mut q = match ForwardQueue::<3>::new(2) {
            Ok(q) => q,
            Err(_) => unreachable!("bounded retention"),
        };
        let mut owners = [0u64; 4];
        let mut n = 0usize;
        let mut s = script;
        for _ in 0..4 {
            let op = s % 6;
            s /= 6;
            let i = u64::from(op % 3);
            let held = owners[..n].contains(&i);
            let mut m = 0;
            if held {
                for k in 0..n {
                    if owners[k] != i {
                        owners[m] = owners[k];
                        m += 1;
                    }
                }
            } else {
                m = n;
            }
            if op < 3 {
                let r = q.park(i, &c);
                if held || n < 2 {
                    check("park admits", r.is_ok());
                    owners[m] = i;
                    n = m + 1;
                } else {
                    check("park refuses full", r == Err(QueueError::Full));
                }
            } else {
                let r = q.remove(i);
                let want = if held {
                    Ok(())
                } else {
                    Err(QueueError::NotRetained)
                };
                check("remove releases its owner", r == want);
                n = m;
            }
            check("queue length", q.len() == n);
            check(
                "queue oldest",
                q.oldest_parked() == owners[..n].first().copied(),
            );
        }
    }
}

/// Release identity: for every pair of discarded ordinals among four taken ones, exactly the two
/// discarded ordinals can be released, once each, in either order.
fn release_sweep(check: &mut dyn FnMut(&'static str, bool)) {
    let c = carrier(10, 0, CarrierBody::Absent);
    for pair in 0..16u64 {
        let (first, second) = (pair % 4, pair / 4);
        if first == second {
            continue;
        }
        let mut k = kernel([descriptor(1, 10)]);
        for _ in 0..4 {
            let _ = k.ingest(&c, QueueCapacity::Available, None);
        }
        check(
            "discard first",
            k.discard(1, first, ForwardError::Expired).is_ok(),
        );
        check(
            "discard second",
            k.discard(1, second, ForwardError::Expired).is_ok(),
        );
        for ordinal in 0..6 {
            if ordinal != first && ordinal != second {
                let refused = k.release(1, ordinal) == Err(RouteError::NotAwaitingRelease);
                check("release refuses another ordinal", refused);
            }
        }
        check(
            "refused releases change nothing",
            k.awaiting_release(1) == Ok(2) && k.occupied(1) == Ok(4),
        );
        check("release second", k.release(1, second).is_ok());
        let stale = k.release(1, second) == Err(RouteError::NotAwaitingRelease);
        check(
            "release refuses a stale ordinal",
            stale && k.awaiting_release(1) == Ok(1),
        );
        check(
            "release first",
            k.release(1, first).is_ok() && k.awaiting_release(1) == Ok(0),
        );
        check("live occurrences stay", k.occupied(1) == Ok(2));
    }
}

/// Sizes other than the tests' own: three routes, two slots, no retention, no monitor or filter.
fn other_sizes(check: &mut dyn FnMut(&'static str, bool)) {
    let mut config = ValidatedStreamerConfig::<3, 2, 0, 0, 0>::new();
    for id in 0..3u32 {
        let d = descriptor(id, u64::from(id) + 10);
        let added = config.add_route(RouteDescriptor {
            id,
            source: d.source,
            path: d.path,
            payload: PayloadPolicy {
                declared_native: None,
                encoding_filter: None,
            },
            limits: d.limits,
            retry: d.retry,
            queue: QueuePolicy {
                retention: 0,
                capacity: 2,
                overflow: OverflowStrategy::Newest,
            },
            monitors: [],
        });
        check("third deployment size", added.is_ok());
    }
    let mut k = UStreamerKernel::new(config);
    for id in 0..3u32 {
        let c = carrier(u64::from(id) + 10, 0, CarrierBody::Absent);
        let refused = k.ingest(&c, QueueCapacity::Full, None);
        check(
            "pass-through refuses retention",
            matches!(
                refused,
                RouteAdmission::Refused {
                    cause: ForwardError::Full,
                    ..
                }
            ),
        );
        let taken = k.ingest(&c, QueueCapacity::Available, None);
        check(
            "pass-through admits",
            matches!(taken, RouteAdmission::Admitted { ordinal: 1, .. }),
        );
        let deferred = k.ingest(&c, QueueCapacity::Available, None);
        check(
            "capacity defers",
            deferred == RouteAdmission::Deferred { route: id },
        );
        check(
            "each route has its own slots",
            k.occupied(id) == Ok(2) && k.awaiting_release(id) == Ok(1),
        );
    }
}

pub fn up_smoke(check: &mut dyn FnMut(&'static str, bool)) {
    carrier_rejects_unrecognizable_headers(check);
    expiry_precedence_and_boundaries(check);
    equality_is_structural(check);
    route_validation_bounds(check);
    payload_checks_loans_and_filters(check);
    limits_follow_the_fixed_order(check);
    refusal_and_admission_placement(check);
    declared_closures(check);
    retry_codes_membership(check);
    queue_parks_in_order_and_refuses_when_full(check);
    reverse_reservation_is_single_owner(check);
    retry_and_failure_dispositions(check);
    reports_and_buckets(check);
    attempt_plans_fresh_loans(check);
    loss_counters_saturate_per_bucket(check);
    loss_counters_keep_filter_identities(check);
    config_refuses_duplicates(check);
    kernel_routes_counts_and_defers(check);
    kernel_refuses_and_releases(check);
    kernel_gate_latches_first_closure(check);
    kernel_parks_and_evicts_oldest(check);
    kernel_settles_only_live_occurrences(check);
    kernel_capacity_bounds_takes(check);
    watchdog_reserves_each_share(check);
    cause_sweeps(check);
    retry_sweep(check);
    expiry_sweep(check);
    queue_sweep(check);
    release_sweep(check);
    other_sizes(check);
}
