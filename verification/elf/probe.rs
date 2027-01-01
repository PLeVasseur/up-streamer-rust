// SPDX-License-Identifier: Apache-2.0
//! `up-elf-check` probe for up-streamer-core.
//!
//! Linked, through opaque inputs: every public function and method of the crate (carrier, config,
//! routing, queue, forwarding and watchdog modules), every handwritten `PartialEq` and
//! `LossCounters::default`.
//!
//! Not linked on purpose: `Debug`, `Display` and `Error`; the derived `PartialEq`, `Clone`, `Hash`,
//! `Ord` and `Default` impls; and `ValidatedStreamerConfig::default`, which only calls `new`.
//! Host tests cover the error text and the derived equality.
//!
//! Sizes: a deployment of two routes with four forward slots, two retained reservations, two
//! monitors and two filtered encodings each, plus one queue of four and one watchdog of three
//! shares. Stack use grows with those sizes, so the audited bound is the bound of this
//! instantiation. The audit and smoke images both use the target compiler builtins.

use core::hint::black_box;
use up_core::{RefusalCode, UCode, UUID};
use up_streamer_core::{
    failure_disposition, retry_disposition, victim_cause, CarrierBody, CarrierHeader, CarrierLeg,
    ConversionEvidence, CoverageChange, EgressDecoding, EncodingFilter, EnvelopeCheck,
    FailedSubmit, ForwardAttempt, ForwardError, ForwardQueue, ForwardReport, ForwardRoute,
    LoanAccess, LossCounters, MetadataEvidence, MetadataReuse, MetadataSource, NativeIdentity,
    OpaqueCarrier, OverflowStrategy, PayloadPolicy, ProtectionClaim, QueueCapacity, QueuePolicy,
    RetryCodes, RetryPolicy, ReverseReservation, RouteClosure, RouteDescriptor, RouteGate,
    RouteLimits, RoutePath, SettlementState, UStreamerKernel, ValidatedStreamerConfig,
    WorkerWatchdog,
};

type Config = ValidatedStreamerConfig<2, 4, 2, 2, 2>;
type Kernel = UStreamerKernel<2, 4, 2, 2, 2>;

fn evidence(layout: u32) -> MetadataEvidence {
    MetadataEvidence {
        reuse: MetadataReuse::Eligible,
        raw_decoding: EgressDecoding::Exact,
        raw_coverage: CoverageChange::Unchanged,
        conversion: ConversionEvidence::Present {
            decoding: EgressDecoding::Exact,
            coverage: CoverageChange::Changed,
        },
        declared_change: CoverageChange::Unchanged,
        claim: ProtectionClaim::Claimed,
        layout,
    }
}

fn descriptor(id: u32, source: u64) -> RouteDescriptor<2, 2> {
    let codes = RetryCodes::new().including(black_box(UCode::Unavailable));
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
pub fn audit_carrier(source: u64, wall: Option<u64>, body: CarrierBody) -> Option<OpaqueCarrier> {
    let header = CarrierHeader {
        source,
        id: UUID::from_words(black_box((1000 << 16) | 0x7000), black_box(1 << 63)),
        ttl_ms: black_box(50),
        envelope: EnvelopeCheck::Valid,
        fields: black_box(6),
        token_length: black_box(2),
    };
    let _ = black_box(body.size());
    let _ = black_box(body.is_present());
    let _ = black_box(body == CarrierBody::Absent);
    match black_box(OpaqueCarrier::new(header, body, evidence(black_box(0)))) {
        Ok(c) => {
            let _ = black_box(c.source());
            let _ = black_box(c.body());
            let _ = black_box(c.created_ms());
            let _ = black_box(c.header_width());
            let _ = black_box(c.check_expiry(wall));
            Some(c)
        }
        Err(e) => {
            let _ = black_box(e == ForwardError::Malformed);
            None
        }
    }
}

#[no_mangle]
pub fn audit_route(id: u32, frame: &OpaqueCarrier, wall: Option<u64>, closure: RouteClosure) {
    let codes = black_box(RetryCodes::new().including(black_box(UCode::Internal)));
    let _ = black_box(codes.contains(black_box(UCode::Unavailable)));
    if let Ok(r) = black_box(ForwardRoute::new(descriptor(id, 5))) {
        let _ = black_box(r.id());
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

/// The filter check and the handwritten equalities that no other probe calls directly.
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

/// Setup runs once, before any frame, in its own frame of the call graph.
#[no_mangle]
#[inline(never)]
pub fn audit_deployment(config: &mut Config) {
    let _ = black_box(config.add_route(descriptor(black_box(1), black_box(5))));
    let _ = black_box(config.add_route(descriptor(black_box(2), black_box(6))));
    let _ = black_box(config.route(black_box(1)).is_some());
}

#[no_mangle]
#[inline(never)]
pub fn audit_kernel(k: &mut Kernel, frame: &OpaqueCarrier, wall: Option<u64>, cause: ForwardError) {
    let _ = black_box(k.route_for(frame));
    let a = black_box(k.ingest(frame, black_box(QueueCapacity::Full), wall));
    let _ = black_box(a == black_box(a));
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
pub fn audit_queue(frame: &OpaqueCarrier, ordinal: u64) {
    if let Ok(mut q) = black_box(ForwardQueue::<4>::new(black_box(4))) {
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
    }
    let _ = black_box(QueueCapacity::Leave == black_box(QueueCapacity::Full));
    let mut r = ReverseReservation::vacant();
    let _ = black_box(r.claim(ordinal));
    let _ = black_box(r.owner());
    let _ = black_box(r.release(ordinal));
}

#[no_mangle]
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
pub fn audit_session(frame: &OpaqueCarrier) {
    let mut config = Config::new();
    audit_deployment(&mut config);
    let mut kernel = Kernel::new(config);
    audit_kernel(
        &mut kernel,
        frame,
        black_box(None),
        black_box(ForwardError::Expired),
    );
}

/// Entry driven by the harness runtime; `black_box` keeps every probe live.
pub fn up_audit_entry() {
    let body = black_box(CarrierBody::Serialized {
        encoding: 1,
        length: 3,
    });
    if let Some(frame) = audit_carrier(black_box(5), black_box(Some(1000)), body) {
        audit_route(
            black_box(1),
            &frame,
            black_box(Some(1000)),
            black_box(RouteClosure::Disabled),
        );
        audit_session(&frame);
        audit_queue(&frame, black_box(7));
    }
    audit_values(black_box(2), black_box(RouteClosure::Disabled));
    audit_forwarding(
        black_box(ForwardError::Gated),
        black_box(ForwardReport::AckLost),
    );
}
