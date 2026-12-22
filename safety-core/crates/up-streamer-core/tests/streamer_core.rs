// SPDX-License-Identifier: Apache-2.0
#![cfg(test)]

//! Admission precedence, placement, retention, eviction, retry and accounting.

use up_streamer_core::{
    failure_disposition, retry_disposition, victim_cause, AttemptKey, CarrierBody, CarrierHeader,
    CarrierLeg, CarrierPlacement, ConversionEvidence, CoverageChange, EgressDecoding,
    EncodingFilter, EnvelopeCheck, ForwardAttempt, ForwardDisposition, ForwardQueue, ForwardReport,
    ForwardRoute, LoanAccess, LossCounters, MetadataEvidence, MetadataReuse, MetadataSource,
    OpaqueCarrier, OverflowStrategy, ProtectionClaim, QueueCapacity, RetryCodes,
    ReverseReservation, RouteAdmission, RouteClosure, RouteDescriptor, RouteGate, SettlementState,
    StreamerError, UStreamerKernel, ValidatedStreamerConfig, WorkerLane, WorkerWatchdog,
};

const UNAVAILABLE: u8 = 14;
const INTERNAL: u8 = 13;
/// Creation at 1000 ms in the top 48 bits of the UUID.
const ID_HIGH: u64 = 1000 << 16;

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
        id_high: ID_HIGH,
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

fn descriptor(id: u32, source: u64) -> RouteDescriptor {
    RouteDescriptor {
        id,
        source,
        ingress: CarrierLeg::Slot,
        egress: CarrierLeg::Slot,
        loan_access: LoanAccess::Held,
        output_layout: 0,
        representation: Some(9),
        encoding_filter: None,
        max_payload: 64,
        max_token: 8,
        envelope_fields: 12,
        retention: 2,
        retries: 1,
        transient: RetryCodes::new([UNAVAILABLE; 4]),
        eligible: RetryCodes::new([UNAVAILABLE; 4]),
        overflow: OverflowStrategy::Oldest,
        capacity: 8,
        monitors: [7, 8],
        monitor_count: 1,
    }
}

fn route(descriptor: RouteDescriptor) -> ForwardRoute {
    match ForwardRoute::new(descriptor) {
        Ok(route) => route,
        Err(_) => unreachable!("reference route"),
    }
}

fn kernel(primary: RouteDescriptor, secondary: Option<RouteDescriptor>) -> UStreamerKernel {
    match ValidatedStreamerConfig::new(primary, secondary) {
        Ok(config) => UStreamerKernel::new(config),
        Err(_) => unreachable!("reference deployment"),
    }
}

#[test]
fn carrier_rejects_unrecognizable_headers() {
    let mut short = header(1, 0);
    short.fields = 4;
    let mut long = header(1, 0);
    long.fields = 13;
    assert!(
        OpaqueCarrier::new(short, CarrierBody::Absent, evidence()).err()
            == Some(StreamerError::Malformed)
    );
    assert!(
        OpaqueCarrier::new(long, CarrierBody::Absent, evidence()).err()
            == Some(StreamerError::Malformed)
    );
    let c = carrier(5, 0, serialized(3));
    assert!(c.source() == 5 && c.created_ms() == 1000 && c.body() == serialized(3));
    assert!(c.body().size() == 3 && c.body().is_present() && !CarrierBody::Absent.is_present());
    let loan = CarrierBody::Loaned {
        representation: 9,
        extent: 40,
        initialized: 40,
    };
    assert!(loan.size() == 40 && carrier(5, 0, loan).header_width() == 7 && c.header_width() == 6);
}

#[test]
fn expiry_precedence_and_boundaries() {
    let c = carrier(1, 50, CarrierBody::Absent);
    assert!(c.expiry(None) == Some(StreamerError::ClockUnreadable));
    assert!(c.expiry(Some(1050)).is_none());
    assert!(c.expiry(Some(1051)) == Some(StreamerError::Expired));
    assert!(carrier(1, 0, CarrierBody::Absent).expiry(None).is_none());
}

#[test]
fn equality_is_structural() {
    assert!(CarrierLeg::Bytes == CarrierLeg::Bytes && CarrierLeg::Bytes != CarrierLeg::Slot);
    assert!(
        LoanAccess::Held != LoanAccess::Invalid
            && LoanAccess::SourceAccess == LoanAccess::SourceAccess
    );
    assert!(ProtectionClaim::Claimed != ProtectionClaim::Unclaimed);
    assert!(MetadataSource::Reused != MetadataSource::Converted);
    assert!(StreamerError::Failed { status: 3 } != StreamerError::Failed { status: 4 });
    assert!(
        StreamerError::EncodingDenied { filter: 2 } == StreamerError::EncodingDenied { filter: 2 }
    );
    assert!(SettlementState::Parked != SettlementState::Invoked);
    assert!(QueueCapacity::Full != QueueCapacity::Leave);
    assert!(RouteGate::Open != RouteGate::Closed);
    assert!(
        RouteClosure::Tripped {
            monitor: 0,
            condition: 7
        } != RouteClosure::Disabled
    );
    assert!(WorkerLane::Primary != WorkerLane::Secondary);
    assert!(
        ForwardDisposition::Retain
            != ForwardDisposition::Discard {
                cause: StreamerError::Full
            }
    );
    assert!(RouteAdmission::Unreserved != RouteAdmission::Deferred { route: 1 });
}

#[test]
fn route_validation_bounds() {
    let mut d = descriptor(1, 1);
    d.retention = 5;
    d.capacity = 9;
    assert!(ForwardRoute::new(d).err() == Some(StreamerError::InvalidRoute));
    let mut d = descriptor(1, 1);
    d.monitor_count = 3;
    assert!(ForwardRoute::new(d).err() == Some(StreamerError::InvalidRoute));
    let mut d = descriptor(1, 1);
    d.capacity = 1;
    assert!(ForwardRoute::new(d).err() == Some(StreamerError::InvalidRoute));
    let mut d = descriptor(1, 1);
    d.capacity = 9;
    assert!(ForwardRoute::new(d).err() == Some(StreamerError::InvalidRoute));
    let r = route(descriptor(4, 1));
    assert!(r.id() == 4 && r.retries() == 1);
}

#[test]
fn payload_checks_loans_and_filters() {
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
    assert!(r.check_body(&good).is_none() && r.check_body(&CarrierBody::Absent).is_none());
    assert!(r.check_body(&short) == Some(StreamerError::LoanRejected));
    assert!(r.check_body(&foreign) == Some(StreamerError::LoanRejected));
    let mut d = descriptor(1, 1);
    d.encoding_filter = Some(EncodingFilter {
        filter: 6,
        accepted: [2, 3],
    });
    let filtered = route(d);
    assert!(
        filtered.check_body(&serialized(1)) == Some(StreamerError::EncodingDenied { filter: 6 })
    );
    let ok = CarrierBody::Serialized {
        encoding: 3,
        length: 1,
    };
    assert!(filtered.check_body(&ok).is_none());
}

#[test]
fn limits_follow_the_fixed_order() {
    let r = route(descriptor(1, 1));
    assert!(r.reserves(&carrier(1, 0, CarrierBody::Absent)));
    assert!(!r.reserves(&carrier(2, 0, CarrierBody::Absent)));
    assert!(r.limits(&carrier(2, 0, CarrierBody::Absent)) == Some(StreamerError::Unreserved));
    let mut h = header(1, 0);
    h.envelope = EnvelopeCheck::Invalid;
    let bad = match OpaqueCarrier::new(h, CarrierBody::Absent, evidence()) {
        Ok(c) => c,
        Err(_) => unreachable!("well-sized header"),
    };
    assert!(r.limits(&bad) == Some(StreamerError::EnvelopeUnrepresentable));
    let mut m = evidence();
    m.raw_decoding = EgressDecoding::Mismatch;
    let unsupported = match OpaqueCarrier::new(header(1, 0), CarrierBody::Absent, m) {
        Ok(c) => c,
        Err(_) => unreachable!("well-sized header"),
    };
    assert!(r.limits(&unsupported) == Some(StreamerError::MetadataUnsupported));
    assert!(r.limits(&carrier(1, 0, serialized(65))) == Some(StreamerError::PayloadTooLarge));
    let mut t = header(1, 0);
    t.token_length = 9;
    let long = match OpaqueCarrier::new(t, CarrierBody::Absent, evidence()) {
        Ok(c) => c,
        Err(_) => unreachable!("well-sized header"),
    };
    assert!(r.limits(&long) == Some(StreamerError::TokenTooLong));
    assert!(r.limits(&carrier(1, 0, serialized(64))).is_none());
}

#[test]
fn refusal_and_admission_placement() {
    let r = route(descriptor(1, 1));
    let c = carrier(1, 10, serialized(4));
    assert!(r.refusal(&c, RouteGate::Open, None) == Some(StreamerError::ClockUnreadable));
    assert!(r.refusal(&c, RouteGate::Closed, Some(1000)) == Some(StreamerError::Gated));
    assert!(r.refusal(&c, RouteGate::Closed, Some(2000)) == Some(StreamerError::Expired));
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
    assert!(placement == Ok(expected));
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
    assert!(p.metadata == MetadataSource::Converted && p.rebuilt);
    assert!(p.claim == ProtectionClaim::Unclaimed && p.copies == 0);
}

#[test]
fn declared_closures() {
    let r = route(descriptor(1, 1));
    assert!(r.declares(RouteClosure::Disabled));
    assert!(r.declares(RouteClosure::Tripped {
        monitor: 0,
        condition: 7
    }));
    assert!(!r.declares(RouteClosure::Tripped {
        monitor: 0,
        condition: 8
    }));
    assert!(!r.declares(RouteClosure::Tripped {
        monitor: 1,
        condition: 8
    }));
}

#[test]
fn retry_codes_membership() {
    let codes = RetryCodes::new([UNAVAILABLE, INTERNAL, 200, 200]);
    assert!(codes.contains(UNAVAILABLE) && codes.contains(INTERNAL));
    assert!(!codes.contains(200) && !codes.contains(3));
}

#[test]
fn queue_parks_in_order_and_refuses_when_full() {
    assert!(ForwardQueue::new(5).err() == Some(StreamerError::InvalidRoute));
    let mut q = match ForwardQueue::new(2) {
        Ok(q) => q,
        Err(_) => unreachable!("bounded retention"),
    };
    let c = carrier(1, 0, CarrierBody::Absent);
    assert!(q.is_empty() && q.retention() == 2 && q.has_room(7));
    assert!(q.park(7, c).is_ok() && q.park(8, c).is_ok());
    assert!(q.len() == 2 && q.contains(8) && !q.has_room(9) && q.has_room(7));
    assert!(q.park(9, c) == Err(StreamerError::Full));
    assert!(q.oldest_parked() == Some(7));
    assert!(q.park(7, c).is_ok() && q.oldest_parked() == Some(8));
    assert!(q.mark_invoked(8).is_ok() && q.stage(8) == Some(SettlementState::Invoked));
    assert!(q.oldest_parked() == Some(7) && q.carrier(7).is_some() && q.carrier(1).is_none());
    assert!(q.mark_invoked(3) == Err(StreamerError::NothingPending));
    assert!(q.remove(7).is_ok() && q.remove(7) == Err(StreamerError::NothingPending));
    assert!(q.len() == 1 && q.stage(7).is_none());
}

#[test]
fn reverse_reservation_is_single_owner() {
    let mut r = ReverseReservation::vacant();
    assert!(r.owner().is_none() && r.claim(3).is_ok() && r.owner() == Some(3));
    assert!(r.claim(4) == Err(StreamerError::Full));
    assert!(r.release(4) == Err(StreamerError::NothingPending));
    assert!(r.release(3).is_ok() && r.owner().is_none());
}

#[test]
fn retry_and_failure_dispositions() {
    let r = route(descriptor(1, 1));
    assert!(retry_disposition(&r, UNAVAILABLE, true, 1) == ForwardDisposition::Retain);
    assert!(
        retry_disposition(&r, UNAVAILABLE, false, 1)
            == ForwardDisposition::Discard {
                cause: StreamerError::RetentionFull {
                    status: UNAVAILABLE
                }
            }
    );
    assert!(
        retry_disposition(&r, UNAVAILABLE, true, 0)
            == ForwardDisposition::Discard {
                cause: StreamerError::Failed {
                    status: UNAVAILABLE
                }
            }
    );
    let c = carrier(1, 10, CarrierBody::Absent);
    assert!(
        failure_disposition(&r, &c, RouteGate::Open, Some(5000), INTERNAL, true, 1)
            == ForwardDisposition::Discard {
                cause: StreamerError::Expired
            }
    );
    assert!(
        failure_disposition(&r, &c, RouteGate::Closed, Some(1000), INTERNAL, true, 1)
            == ForwardDisposition::Discard {
                cause: StreamerError::GatedFailed { status: INTERNAL }
            }
    );
    assert!(
        failure_disposition(&r, &c, RouteGate::Open, Some(1000), UNAVAILABLE, true, 1)
            == ForwardDisposition::Retain
    );
    assert!(victim_cause(&c, RouteGate::Open, None) == StreamerError::ClockUnreadable);
    assert!(victim_cause(&c, RouteGate::Closed, Some(1000)) == StreamerError::Gated);
    assert!(victim_cause(&c, RouteGate::Open, Some(1000)) == StreamerError::Full);
}

#[test]
fn reports_and_buckets() {
    assert!(ForwardReport::Success.failure_status().is_none());
    assert!(ForwardReport::Failure { status: 5 }.failure_status() == Some(5));
    assert!(ForwardReport::AckLost.failure_status() == Some(UNAVAILABLE));
    let bucket = StreamerError::Failed { status: 2 };
    assert!(StreamerError::GatedFailed { status: 9 }.bucket() == bucket);
    assert!(StreamerError::RetentionFull { status: 9 }.bucket() == bucket);
    assert!(StreamerError::Gated.bucket() == StreamerError::Gated);
}

#[test]
fn attempt_plans_fresh_loans() {
    let r = route(descriptor(3, 1));
    let a = ForwardAttempt::plan(&r, 4, 1, &serialized(2));
    assert!(a.copies == 1);
    assert!(matches!(
        a.loan,
        Some(AttemptKey {
            route: 3,
            ordinal: 4,
            attempt: 1
        })
    ));
    assert!(ForwardAttempt::plan(&r, 4, 1, &CarrierBody::Absent).copies == 0);
    let mut d = descriptor(3, 1);
    d.egress = CarrierLeg::Bytes;
    let bytes = ForwardAttempt::plan(&route(d), 4, 1, &serialized(2));
    assert!(bytes.loan.is_none() && bytes.copies == 0);
}

#[test]
fn loss_counters_saturate_per_bucket() {
    let mut l = LossCounters::default();
    assert!(l.record(StreamerError::Failed { status: 3 }));
    assert!(l.record(StreamerError::GatedFailed { status: 4 }));
    assert!(!l.record(StreamerError::InvalidRoute));
    assert!(l.count(StreamerError::RetentionFull { status: 0 }) == 2);
    assert!(
        l.count(StreamerError::InvalidRoute) == 0
            && !l.has_overflowed(StreamerError::Failed { status: 1 })
    );
    let mut fresh = LossCounters::new(None);
    assert!(fresh.record(StreamerError::Expired));
    assert!(fresh.count(StreamerError::Expired) == 1 && fresh.count(StreamerError::Gated) == 0);
}

#[test]
fn loss_counters_keep_filter_identities() {
    let mut l = LossCounters::new(Some(6));
    assert!(l.record(StreamerError::EncodingDenied { filter: 6 }));
    assert!(l.count(StreamerError::EncodingDenied { filter: 6 }) == 1);
    assert!(l.count(StreamerError::EncodingDenied { filter: 7 }) == 0);
    assert!(!l.record(StreamerError::EncodingDenied { filter: 7 }));
    assert!(
        l.count(StreamerError::EncodingDenied { filter: 7 }) == 0
            && l.count(StreamerError::EncodingDenied { filter: 6 }) == 1
            && !l.has_overflowed(StreamerError::EncodingDenied { filter: 7 })
    );
    let mut unbound = LossCounters::new(None);
    assert!(!unbound.record(StreamerError::EncodingDenied { filter: 6 }));
    assert!(unbound.count(StreamerError::EncodingDenied { filter: 6 }) == 0);
    let mut d = descriptor(1, 10);
    d.encoding_filter = Some(EncodingFilter {
        filter: 6,
        accepted: [2, 3],
    });
    let mut k = kernel(d, None);
    assert!(matches!(
        k.ingest(
            &carrier(10, 0, serialized(3)),
            QueueCapacity::Available,
            None
        ),
        RouteAdmission::Refused {
            ordinal: 0,
            cause: StreamerError::EncodingDenied { filter: 6 },
            ..
        }
    ));
    assert!(matches!(
        k.losses(1),
        Some(l) if l.count(StreamerError::EncodingDenied { filter: 6 }) == 1
            && l.count(StreamerError::EncodingDenied { filter: 7 }) == 0
    ));
    assert!(matches!(
        k.ingest(
            &carrier(10, 0, CarrierBody::Absent),
            QueueCapacity::Available,
            None
        ),
        RouteAdmission::Admitted { ordinal: 1, .. }
    ));
    let other = StreamerError::EncodingDenied { filter: 7 };
    assert!(k.discard(1, 1, other) == Err(StreamerError::InvalidRoute));
    assert!(k.discard(1, 1, StreamerError::NothingPending) == Err(StreamerError::InvalidRoute));
    assert!(k.awaiting_release(1) == Some(1) && k.occupied(1) == Some(2));
    assert!(k
        .discard(1, 1, StreamerError::EncodingDenied { filter: 6 })
        .is_ok());
    assert!(matches!(
        k.losses(1),
        Some(l) if l.count(StreamerError::EncodingDenied { filter: 6 }) == 2
            && l.count(other) == 0
    ));
}

#[test]
fn config_refuses_duplicates() {
    let a = descriptor(1, 10);
    assert!(
        ValidatedStreamerConfig::new(a, Some(descriptor(1, 11))).err()
            == Some(StreamerError::DuplicateRoute)
    );
    assert!(
        ValidatedStreamerConfig::new(a, Some(descriptor(2, 10))).err()
            == Some(StreamerError::DuplicateRoute)
    );
    let mut bad = descriptor(2, 11);
    bad.retention = 9;
    assert!(ValidatedStreamerConfig::new(a, Some(bad)).err() == Some(StreamerError::InvalidRoute));
    let config = match ValidatedStreamerConfig::new(a, Some(descriptor(2, 11))) {
        Ok(config) => config,
        Err(_) => unreachable!("distinct routes"),
    };
    assert!(config.primary().id() == 1 && matches!(config.secondary(), Some(r) if r.id() == 2));
}

#[test]
fn kernel_routes_counts_and_defers() {
    let mut k = kernel(descriptor(1, 10), Some(descriptor(2, 20)));
    let c = carrier(20, 0, CarrierBody::Absent);
    assert!(
        k.route_for(&c) == Some(2) && k.route_for(&carrier(30, 0, CarrierBody::Absent)).is_none()
    );
    assert!(
        k.ingest(
            &carrier(30, 0, CarrierBody::Absent),
            QueueCapacity::Available,
            None
        ) == RouteAdmission::Unreserved
    );
    assert!(k.unreserved() == 1 && k.occupied(1) == Some(0) && k.occupied(9).is_none());
    assert!(k.ingest(&c, QueueCapacity::Leave, None) == RouteAdmission::Deferred { route: 2 });
    match k.ingest(&c, QueueCapacity::Available, None) {
        RouteAdmission::Admitted {
            route: 2,
            ordinal: 0,
            ..
        } => {}
        _ => unreachable!("admitted"),
    }
    assert!(k.occupied(2) == Some(1) && k.forwarded(2, 0).is_ok() && k.occupied(2) == Some(0));
    assert!(k.forwarded(2, 0) == Err(StreamerError::NothingPending));
    assert!(k.forwarded(5, 0) == Err(StreamerError::InvalidRoute));
}

#[test]
fn kernel_refuses_and_releases() {
    let mut k = kernel(descriptor(1, 10), None);
    let big = carrier(10, 0, serialized(1000));
    assert!(matches!(
        k.ingest(&big, QueueCapacity::Available, None),
        RouteAdmission::Refused {
            route: 1,
            ordinal: 0,
            cause: StreamerError::PayloadTooLarge
        }
    ));
    assert!(k.awaiting_release(1) == Some(1) && k.occupied(1) == Some(1));
    assert!(matches!(k.losses(1), Some(l) if l.count(StreamerError::PayloadTooLarge) == 1));
    assert!(k.release(1).is_ok() && k.release(1) == Err(StreamerError::NothingPending));
    assert!(k.release(3) == Err(StreamerError::InvalidRoute) && k.occupied(1) == Some(0));
    match k.ingest(
        &carrier(10, 0, CarrierBody::Absent),
        QueueCapacity::Available,
        None,
    ) {
        RouteAdmission::Admitted { ordinal: 1, .. } => {}
        _ => unreachable!("admitted"),
    }
    assert!(k.discard(1, 1, StreamerError::Expired).is_ok() && k.awaiting_release(1) == Some(1));
    assert!(k.discard(1, 1, StreamerError::Expired) == Err(StreamerError::NothingPending));
    assert!(k.discard(4, 1, StreamerError::Expired) == Err(StreamerError::InvalidRoute));
}

#[test]
fn kernel_gate_latches_first_closure() {
    let mut k = kernel(descriptor(1, 10), Some(descriptor(2, 20)));
    assert!(k.gate(1) == Some(RouteGate::Open) && k.closure(1).is_none());
    assert!(
        k.close(
            1,
            RouteClosure::Tripped {
                monitor: 1,
                condition: 8
            }
        ) == Err(StreamerError::InvalidRoute)
    );
    assert!(k.close(9, RouteClosure::Disabled) == Err(StreamerError::InvalidRoute));
    assert!(
        k.close(
            2,
            RouteClosure::Tripped {
                monitor: 0,
                condition: 7
            }
        ) == Ok(RouteGate::Closed)
    );
    assert!(k.close(2, RouteClosure::Disabled) == Ok(RouteGate::Closed));
    assert!(
        k.closure(2)
            == Some(RouteClosure::Tripped {
                monitor: 0,
                condition: 7
            })
    );
    assert!(k.gate(2) == Some(RouteGate::Closed) && k.gate(9).is_none());
    assert!(matches!(
        k.ingest(
            &carrier(20, 0, CarrierBody::Absent),
            QueueCapacity::Available,
            None
        ),
        RouteAdmission::Refused {
            cause: StreamerError::Gated,
            ..
        }
    ));
}

#[test]
fn kernel_parks_and_evicts_oldest() {
    let mut k = kernel(descriptor(1, 10), None);
    let c = carrier(10, 0, CarrierBody::Absent);
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { ordinal: 0, .. }
    ));
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { ordinal: 1, .. }
    ));
    assert!(k.retained(1) == Some(2) && k.retained(2).is_none());
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Evicted {
            ordinal: 2,
            victim: 0,
            victim_cause: StreamerError::Full,
            ..
        }
    ));
    assert!(
        k.retained(1) == Some(2) && k.awaiting_release(1) == Some(1) && k.occupied(1) == Some(3)
    );
    let mut newest = descriptor(1, 10);
    newest.overflow = OverflowStrategy::Newest;
    let mut k = kernel(newest, None);
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { .. }
    ));
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { .. }
    ));
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Refused {
            ordinal: 2,
            cause: StreamerError::Full,
            ..
        }
    ));
    assert!(k.forwarded(1, 0).is_ok() && k.retained(1) == Some(1));
}

#[test]
fn kernel_settles_only_live_occurrences() {
    let mut k = kernel(descriptor(1, 10), None);
    let c = carrier(10, 0, CarrierBody::Absent);
    for ordinal in 0..2 {
        assert!(matches!(
            k.ingest(&c, QueueCapacity::Full, None),
            RouteAdmission::Parked { ordinal: o, .. } if o == ordinal
        ));
    }
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Available, None),
        RouteAdmission::Admitted { ordinal: 2, .. }
    ));
    assert!(k.forwarded(1, 0).is_ok() && k.occupied(1) == Some(2) && k.retained(1) == Some(1));
    assert!(k.forwarded(1, 0) == Err(StreamerError::NothingPending));
    assert!(k.discard(1, 0, StreamerError::Expired) == Err(StreamerError::NothingPending));
    assert!(k.forwarded(1, 9) == Err(StreamerError::NothingPending));
    assert!(
        k.occupied(1) == Some(2) && k.retained(1) == Some(1) && k.awaiting_release(1) == Some(0)
    );
    assert!(k.discard(1, 2, StreamerError::Expired).is_ok());
    assert!(k.discard(1, 2, StreamerError::Expired) == Err(StreamerError::NothingPending));
    assert!(k.forwarded(1, 2) == Err(StreamerError::NothingPending));
    assert!(matches!(k.losses(1), Some(l) if l.count(StreamerError::Expired) == 1));
    assert!(
        k.occupied(1) == Some(2) && k.awaiting_release(1) == Some(1) && k.retained(1) == Some(1)
    );
    assert!(k.forwarded(1, 1).is_ok() && k.retained(1) == Some(0) && k.occupied(1) == Some(1));
    assert!(k.release(1).is_ok() && k.occupied(1) == Some(0));
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { ordinal: 3, .. }
    ));
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { ordinal: 4, .. }
    ));
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Evicted {
            ordinal: 5,
            victim: 3,
            ..
        }
    ));
    assert!(k.forwarded(1, 3) == Err(StreamerError::NothingPending));
    assert!(k.forwarded(1, 4).is_ok() && k.forwarded(1, 5).is_ok());
    assert!(
        k.occupied(1) == Some(1) && k.awaiting_release(1) == Some(1) && k.retained(1) == Some(0)
    );
}

#[test]
fn kernel_capacity_bounds_takes() {
    let mut d = descriptor(1, 10);
    d.capacity = 2;
    let mut k = kernel(d, None);
    let c = carrier(10, 0, CarrierBody::Absent);
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Available, None),
        RouteAdmission::Admitted { .. }
    ));
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Available, None),
        RouteAdmission::Admitted { .. }
    ));
    assert!(k.ingest(&c, QueueCapacity::Available, None) == RouteAdmission::Deferred { route: 1 });
}

#[test]
fn watchdog_reserves_each_share() {
    let mut w = WorkerWatchdog::new(1, 2);
    assert!(!w.is_exhausted() && w.charge(WorkerLane::Primary));
    assert!(!w.charge(WorkerLane::Primary) && w.charge(WorkerLane::Secondary));
    assert!(w.charge(WorkerLane::Secondary) && w.is_exhausted());
    assert!(!w.charge(WorkerLane::Secondary) && w.spent(WorkerLane::Secondary) == 2);
    w.rearm();
    assert!(w.spent(WorkerLane::Primary) == 0 && !w.is_exhausted());
    assert!(WorkerWatchdog::new(0, 0).is_exhausted());
}
