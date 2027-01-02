// SPDX-License-Identifier: Apache-2.0
//! `up-elf-check` probe for `up-streamer-core`.
//!
//! Linked, through opaque inputs: every public function and method of the crate
//! (carrier, config, routing, queue, forwarding, watchdog, and generic
//! `ForwardDriver` over `up_core::profiles::CompactBus`), every handwritten
//! `PartialEq`, and `LossCounters::default`.
//!
//! All large deployment/transport containers reside in zero-initialized `.bss`
//! (`0 B .data`) behind an atomic single-entry guard so worst-case call-graph
//! stack remains strictly within `4,096 B` across all 5 bare-metal ISAs.
#![deny(unsafe_op_in_unsafe_fn)]

use core::cell::UnsafeCell;
use core::hint::black_box;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicBool, Ordering};
use up_core::frame::{AdmissionPath, TransportOrigin};
use up_core::profiles::CompactBus;
use up_core::{
    EncodingId, FrameMetaRef, LeaseEvidence, LoanAccessClass, RefusalCode, RouteDirection,
    RouteSetup, RouteSpec, Rx, TopicAddress, Tx, UAttributesRef, UCode, UUri, WireFormatId, UUID,
};
use up_streamer_core::{
    failure_disposition, retry_disposition, victim_cause, CarrierBody, CarrierLeg, CoverageChange,
    EncodingFilter, FailedSubmit, ForwardAttempt, ForwardDriver, ForwardError, ForwardQueue,
    ForwardReport, ForwardRoute, ForwardingBinding, LoanAccess, LossCounters, MetadataEvidence,
    MetadataSource, NativeIdentity, OpaqueCarrier, OverflowStrategy, PayloadPolicy,
    ProtectionClaim, QueueCapacity, QueuePolicy, RetryCodes, RetryPolicy, ReverseReservation,
    RouteClosure, RouteDescriptor, RouteGate, RouteLimits, RoutePath, SettlementState,
    UStreamerKernel, ValidatedStreamerConfig, WorkerWatchdog,
};

type Config = ValidatedStreamerConfig<2, 4, 2, 2, 2>;
type Kernel = UStreamerKernel<2, 4, 2, 2, 2>;

const TOPIC_5: UUri = match UUri::local(5, 1, 1, 0x8001) {
    Ok(uri) => uri,
    Err(_) => UUri::any(),
};
const TOPIC_6: UUri = match UUri::local(6, 1, 1, 0x8001) {
    Ok(uri) => uri,
    Err(_) => UUri::any(),
};

struct AuditStorage {
    config: MaybeUninit<Config>,
    kernel: MaybeUninit<Kernel>,
    queue: MaybeUninit<ForwardQueue<4>>,
    frame: MaybeUninit<OpaqueCarrier>,
    ingress: CompactBus<2, 64>,
    egress: CompactBus<2, 64>,
}

impl AuditStorage {
    const EMPTY: Self = Self {
        config: MaybeUninit::zeroed(),
        kernel: MaybeUninit::zeroed(),
        queue: MaybeUninit::zeroed(),
        frame: MaybeUninit::zeroed(),
        ingress: CompactBus::<2, 64>::EMPTY,
        egress: CompactBus::<2, 64>::EMPTY,
    };
}

struct BssVault {
    in_use: AtomicBool,
    storage: UnsafeCell<AuditStorage>,
}

// SAFETY: Access to `storage` is exclusively gated by `in_use.swap(true, AcqRel)` on a single
// bare-metal audit entry with no concurrent preemption.
unsafe impl Sync for BssVault {}

static AUDIT_BSS: BssVault = BssVault {
    in_use: AtomicBool::new(false),
    storage: UnsafeCell::new(AuditStorage::EMPTY),
};

fn with_bss<F>(f: F)
where
    F: FnOnce(&mut AuditStorage),
{
    if AUDIT_BSS.in_use.swap(true, Ordering::AcqRel) {
        return;
    }
    // SAFETY: `in_use` transitioned `false -> true`, granting exclusive mutable access until
    // released with `Ordering::Release` below.
    let storage = unsafe { &mut *AUDIT_BSS.storage.get() };
    f(storage);
    AUDIT_BSS.in_use.store(false, Ordering::Release);
}

#[inline(never)]
fn evidence(layout: u32) -> MetadataEvidence {
    if black_box(true) {
        MetadataEvidence::reused(layout, CoverageChange::Unchanged, ProtectionClaim::Claimed)
    } else if black_box(false) {
        MetadataEvidence::converted(
            layout,
            CoverageChange::Changed,
            CoverageChange::Unchanged,
            ProtectionClaim::Claimed,
        )
    } else {
        MetadataEvidence::unsupported(layout)
    }
}

#[inline(never)]
fn descriptor(id: u32, source: &UUri) -> RouteDescriptor<2, 2> {
    let codes = RetryCodes::new().including(black_box(UCode::Unavailable));
    let native = Some(NativeIdentity {
        name: 9,
        encoding: 1,
        alignment: 8,
    });
    RouteDescriptor {
        id,
        source: source.clone(),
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
            encoding_filter: Some(EncodingFilter {
                filter: 3,
                accepted: [Some(1), Some(2)],
            }),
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
            capacity: 4,
            overflow: OverflowStrategy::Oldest,
        },
        monitors: [Some(7), None],
    }
}

#[no_mangle]
#[inline(never)]
pub fn audit_carrier(slot: &mut MaybeUninit<OpaqueCarrier>, wall: Option<u64>) -> bool {
    let id = UUID::from_words(black_box((1000 << 16) | 0x7000), black_box(1 << 63));
    let Ok(topic) = TopicAddress::new(&TOPIC_5) else {
        return false;
    };
    let Ok(attrs) = UAttributesRef::publish(id, topic) else {
        return false;
    };
    let attrs = attrs.with_ttl(black_box(50)).with_encoding(EncodingId(1));
    let lease = LeaseEvidence {
        payload_base: black_box(64),
        payload_align: 64,
        extent: 16,
        initialized_len: 8,
        generation: 1,
        access_class: LoanAccessClass::Held,
    };
    let body = black_box(CarrierBody::Serialized {
        encoding: 1,
        length: 3,
    });
    let _ = black_box(body.size());
    let _ = black_box(body.is_present());
    let _ = black_box(body == CarrierBody::Absent);
    match black_box(OpaqueCarrier::from_ingress(
        &attrs,
        &TOPIC_5,
        black_box(Some(3)),
        black_box(None),
        lease,
        evidence(black_box(0)),
    )) {
        Ok(c) => {
            let _ = black_box(c.source());
            let _ = black_box(c.body());
            let _ = black_box(c.created_ms());
            let _ = black_box(c.header_width());
            let _ = black_box(c.check_expiry(wall));
            slot.write(c);
            true
        }
        Err(e) => {
            let _ = black_box(e == ForwardError::Malformed);
            false
        }
    }
}

#[no_mangle]
#[inline(never)]
pub fn audit_route(id: u32, frame: &OpaqueCarrier, wall: Option<u64>, closure: RouteClosure) {
    let codes = black_box(RetryCodes::new().including(black_box(UCode::Internal)));
    let _ = black_box(codes.contains(black_box(UCode::Unavailable)));
    if let Ok(r) = black_box(ForwardRoute::new(descriptor(id, &TOPIC_5))) {
        let _ = black_box(r.id());
        let _ = black_box(r.source());
        let _ = black_box(r.loan_access());
        let _ = black_box(r.declared_native());
        let _ = black_box(r.retries());
        let _ = black_box(r.reserves(frame));
        let _ = black_box(r.check_body(&frame.body()));
        let _ = black_box(r.check_limits(frame));
        let _ = black_box(r.check_frame(frame, RouteGate::Open, wall));
        if let Ok(p) = black_box(r.admit(frame, RouteGate::Open, wall)) {
            let _ = black_box(p == black_box(p));
        }
        let _ = black_box(r.declares(closure));
        let _ = black_box(ForwardAttempt::plan(
            &r,
            black_box(3),
            black_box(1),
            &frame.body(),
        ));
        if let Some(status) = RefusalCode::from_code(black_box(UCode::Unavailable)) {
            let submit = FailedSubmit {
                status,
                has_room: black_box(true),
                fuel: black_box(1),
            };
            let d = black_box(retry_disposition(&r, submit));
            let _ = black_box(d == black_box(d));
            let _ = black_box(failure_disposition(
                &r,
                frame,
                RouteGate::Closed,
                wall,
                submit,
            ));
        }
        let _ = black_box(victim_cause(frame, black_box(RouteGate::Open), wall));
    }
}

/// The filter check and handwritten equalities that no other probe calls directly.
#[no_mangle]
#[inline(never)]
pub fn audit_values(encoding: u16, closure: RouteClosure) {
    let filter = black_box(EncodingFilter {
        filter: 3,
        accepted: [Some(1), Some(2)],
    });
    let _ = black_box(filter.accepts(encoding));
    let _ = black_box(
        closure
            == black_box(RouteClosure::Tripped {
                monitor: 0,
                condition: 7,
            }),
    );
    let _ = black_box(black_box(RouteGate::Open) == black_box(RouteGate::Closed));
    let _ = black_box(black_box(CarrierLeg::Bytes) == black_box(CarrierLeg::Slot));
    let _ = black_box(black_box(LoanAccess::Held) == black_box(LoanAccess::Invalid));
    let _ = black_box(black_box(ProtectionClaim::Claimed) == black_box(ProtectionClaim::Unclaimed));
    let _ = black_box(black_box(MetadataSource::Reused) == black_box(MetadataSource::Converted));
    let _ = black_box(
        black_box(NativeIdentity {
            name: 9,
            encoding: 1,
            alignment: 8,
        }) == black_box(NativeIdentity {
            name: 9,
            encoding: 2,
            alignment: 8,
        }),
    );
}

#[no_mangle]
#[inline(never)]
pub fn audit_deployment(config: &mut Config) {
    let _ = black_box(config.add_route(descriptor(black_box(1), &TOPIC_5)));
    let _ = black_box(config.add_route(descriptor(black_box(2), &TOPIC_6)));
    let _ = black_box(config.route(black_box(1)).is_some());
}

#[no_mangle]
#[inline(never)]
pub fn audit_kernel(k: &mut Kernel, frame: &OpaqueCarrier, wall: Option<u64>, cause: ForwardError) {
    let _ = black_box(k.route(1).is_some());
    let _ = black_box(k.route_for(frame));
    let a = black_box(k.ingest(frame, black_box(QueueCapacity::Full), wall));
    let _ = black_box(a == black_box(a));
    let _ = black_box(k.oldest_parked(1));
    let _ = black_box(k.parked_carrier(1, 0).is_ok());
    let _ = black_box(k.start_submit(1, 0, frame, wall));
    let _ = black_box(k.finish_submit(1, 0, frame, ForwardReport::Success, wall));
    let _ = black_box(k.close(black_box(1), RouteClosure::Disabled));
    let _ = black_box(k.forwarded(black_box(1), black_box(0)));
    let _ = black_box(k.discard(black_box(2), black_box(0), cause));
    let _ = black_box(k.release(black_box(2), black_box(0)));
    let _ = black_box(k.unreserved());
    let _ = black_box(k.unreserved_has_overflowed());
    let _ = black_box(k.has_internal_fault(1));
    let _ = black_box(k.occupied(1));
    let _ = black_box(k.awaiting_release(1));
    let _ = black_box(k.gate(1));
    let _ = black_box(k.closure(1));
    if let Ok(losses) = k.losses(1) {
        let _ = black_box(losses.count(cause));
    }
    let _ = black_box(k.retained(1));
}

#[no_mangle]
#[inline(never)]
pub fn audit_driver(
    k: &mut Kernel,
    ingress: &mut CompactBus<2, 64>,
    egress: &mut CompactBus<2, 64>,
) {
    ingress.clear_all();
    egress.clear_all();
    let _ = ingress.bind_origin(TransportOrigin(1));
    let _ = egress.bind_origin(TransportOrigin(2));
    let Ok(setup) = RouteSetup::new(
        AdmissionPath::DirectTrustedSealed,
        RouteDirection::Bidirectional,
        64,
        64,
    ) else {
        return;
    };
    let spec = RouteSpec::new(&TOPIC_6, None, WireFormatId(1));
    let (Ok(in_h), Ok(out_h)) = (ingress.prepare_tx(spec, setup), egress.prepare_tx(spec, setup))
    else {
        return;
    };
    let id = UUID::from_words(black_box((1000 << 16) | 0x7000), black_box(1 << 63));
    if let Ok(topic) = TopicAddress::new(&TOPIC_6) {
        if let Ok(attrs) = UAttributesRef::publish(id, topic) {
            let attrs = attrs.with_encoding(EncodingId(1));
            if let Ok(meta) = FrameMetaRef::for_len(&attrs, Some(4), WireFormatId(1)) {
                if let Ok(tx) = ingress.reserve(in_h, &meta, Some(b"meta")) {
                    if let Ok(slot) = ingress.slot_mut(&tx) {
                        if let Some(dst) = slot.get_mut(..4) {
                            dst.copy_from_slice(b"test");
                        }
                    }
                    let _ = ingress.commit(tx, Some(4));
                }
            }
        }
    }
    let binding = ForwardingBinding {
        route_id: 2,
        ingress: in_h,
        egress: out_h,
        metadata: MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed),
        native_representation: None,
    };
    let mark = ingress.drain_mark();
    let mut driver = ForwardDriver::new(k, ingress, egress);
    let _ = black_box(driver.forward_one(binding, mark, black_box(Some(1000))));
    let _ = black_box(driver.drain(binding, mark, black_box(2), black_box(Some(1000))));
}

#[no_mangle]
#[inline(never)]
pub fn audit_queue(slot: &mut MaybeUninit<ForwardQueue<4>>, frame: &OpaqueCarrier, ordinal: u64) {
    if let Ok(queue) = black_box(ForwardQueue::<4>::new(black_box(4))) {
        let q = slot.write(queue);
        let _ = black_box(q.retention());
        let _ = black_box(q.park(ordinal, frame));
        let _ = black_box(q.len());
        let _ = black_box(q.is_empty());
        let _ = black_box(q.contains(ordinal));
        let _ = black_box(q.has_room(ordinal));
        let _ = black_box(q.stage(ordinal) == Some(SettlementState::Parked));
        let _ = black_box(q.carrier(ordinal).is_some());
        let _ = black_box(q.oldest_parked());
        let _ = black_box(q.mark_invoked(ordinal));
        let _ = black_box(q.remove(ordinal));
        // SAFETY: `slot` was initialized by `slot.write(queue)` above.
        unsafe { slot.assume_init_drop() };
    }
    let _ = black_box(QueueCapacity::Leave == black_box(QueueCapacity::Full));
    let mut r = ReverseReservation::vacant();
    let _ = black_box(r.claim(ordinal));
    let _ = black_box(r.owner());
    let _ = black_box(r.release(ordinal));
}

#[no_mangle]
#[inline(never)]
pub fn audit_forwarding(cause: ForwardError, report: ForwardReport) {
    let _ = black_box(cause.bucket());
    let _ = black_box(report.failure_status());
    let mut c = LossCounters::new(black_box(Some(6)));
    let _ = black_box(c.covers(cause));
    let _ = black_box(c.record(cause));
    let _ = black_box(c.count(cause));
    let _ = black_box(c.has_overflowed(cause));
    let _ = black_box(LossCounters::default());
    let _ = black_box(cause == black_box(ForwardError::Full));
    let mut w = WorkerWatchdog::new([black_box(2), black_box(1), black_box(0)]);
    let _ = black_box(w.charge(black_box(1)));
    let _ = black_box(w.is_exhausted());
    let _ = black_box(w.spent(black_box(0)));
    w.rearm();
    let _ = black_box(w);
}

#[no_mangle]
#[inline(never)]
pub fn audit_session(storage: &mut AuditStorage, frame_ready: bool) {
    let cfg = storage.config.write(Config::new());
    audit_deployment(cfg);
    // SAFETY: `storage.config` was initialized by `write` above and is consumed once here.
    let owned_cfg = unsafe { storage.config.assume_init_read() };
    let k = storage.kernel.write(Kernel::new(owned_cfg));
    if frame_ready {
        // SAFETY: `frame_ready` guarantees `storage.frame` was initialized by `audit_carrier`.
        let frame = unsafe { storage.frame.assume_init_ref() };
        audit_kernel(
            k,
            frame,
            black_box(None),
            black_box(ForwardError::Expired),
        );
        audit_driver(k, &mut storage.ingress, &mut storage.egress);
    }
    // SAFETY: `storage.kernel` was initialized by `write` above.
    unsafe { storage.kernel.assume_init_drop() };
}

/// Entry driven by the harness runtime; `black_box` keeps every probe live.
pub fn up_audit_entry() {
    with_bss(|storage| {
        let frame_ready = audit_carrier(&mut storage.frame, black_box(Some(1000)));
        if frame_ready {
            // SAFETY: `frame_ready` guarantees `storage.frame` was initialized by `audit_carrier`.
            let frame = unsafe { storage.frame.assume_init_ref() };
            audit_route(
                black_box(1),
                frame,
                black_box(Some(1000)),
                black_box(RouteClosure::Disabled),
            );
        }
        audit_session(storage, frame_ready);
        if frame_ready {
            // SAFETY: `frame_ready` guarantees `storage.frame` was initialized by `audit_carrier`.
            let frame = unsafe { storage.frame.assume_init_ref() };
            audit_queue(&mut storage.queue, frame, black_box(7));
            // SAFETY: `frame_ready` guarantees `storage.frame` is live until this drop.
            unsafe { storage.frame.assume_init_drop() };
        }
    });
    audit_values(black_box(2), black_box(RouteClosure::Disabled));
    audit_forwarding(
        black_box(ForwardError::Gated),
        black_box(ForwardReport::AckLost),
    );
}
