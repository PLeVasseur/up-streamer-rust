// SPDX-License-Identifier: Apache-2.0
//! QEMU smoke for up-streamer-core C2: the slice's 24 integration tests (admission precedence,
//! placement, retention, eviction, settlement liveness, retry, loss accounting and filter
//! identities, kernel routing and the worker watchdog) ported to a no_std `check(name, ok)` callback, plus small exhaustive sweeps of
//! cause equality, buckets and counters, expiry boundaries and the bounded queue.
//! Executed only under emulation (QEMU_EMULATED_ONLY).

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

fn carrier_rejects_unrecognizable_headers(check: &mut dyn FnMut(&'static str, bool)) {
    let mut short = header(1, 0);
    short.fields = 4;
    let mut long = header(1, 0);
    long.fields = 13;
    check("carrier_rejects_unrecognizable_headers", 
        OpaqueCarrier::new(short, CarrierBody::Absent, evidence()).err()
            == Some(StreamerError::Malformed)
    );
    check("carrier_rejects_unrecognizable_headers", 
        OpaqueCarrier::new(long, CarrierBody::Absent, evidence()).err()
            == Some(StreamerError::Malformed)
    );
    let c = carrier(5, 0, serialized(3));
    check("carrier_rejects_unrecognizable_headers", c.source() == 5 && c.created_ms() == 1000 && c.body() == serialized(3));
    check("carrier_rejects_unrecognizable_headers", c.body().size() == 3 && c.body().is_present() && !CarrierBody::Absent.is_present());
    let loan = CarrierBody::Loaned {
        representation: 9,
        extent: 40,
        initialized: 40,
    };
    check("carrier_rejects_unrecognizable_headers", loan.size() == 40 && carrier(5, 0, loan).header_width() == 7 && c.header_width() == 6);
}

fn expiry_precedence_and_boundaries(check: &mut dyn FnMut(&'static str, bool)) {
    let c = carrier(1, 50, CarrierBody::Absent);
    check("expiry_precedence_and_boundaries", c.expiry(None) == Some(StreamerError::ClockUnreadable));
    check("expiry_precedence_and_boundaries", c.expiry(Some(1050)).is_none());
    check("expiry_precedence_and_boundaries", c.expiry(Some(1051)) == Some(StreamerError::Expired));
    check("expiry_precedence_and_boundaries", carrier(1, 0, CarrierBody::Absent).expiry(None).is_none());
}

fn equality_is_structural(check: &mut dyn FnMut(&'static str, bool)) {
    check("equality_is_structural", CarrierLeg::Bytes == CarrierLeg::Bytes && CarrierLeg::Bytes != CarrierLeg::Slot);
    check("equality_is_structural", 
        LoanAccess::Held != LoanAccess::Invalid
            && LoanAccess::SourceAccess == LoanAccess::SourceAccess
    );
    check("equality_is_structural", ProtectionClaim::Claimed != ProtectionClaim::Unclaimed);
    check("equality_is_structural", MetadataSource::Reused != MetadataSource::Converted);
    check("equality_is_structural", StreamerError::Failed { status: 3 } != StreamerError::Failed { status: 4 });
    check("equality_is_structural", 
        StreamerError::EncodingDenied { filter: 2 } == StreamerError::EncodingDenied { filter: 2 }
    );
    check("equality_is_structural", SettlementState::Parked != SettlementState::Invoked);
    check("equality_is_structural", QueueCapacity::Full != QueueCapacity::Leave);
    check("equality_is_structural", RouteGate::Open != RouteGate::Closed);
    check("equality_is_structural", 
        RouteClosure::Tripped {
            monitor: 0,
            condition: 7
        } != RouteClosure::Disabled
    );
    check("equality_is_structural", WorkerLane::Primary != WorkerLane::Secondary);
    check("equality_is_structural", 
        ForwardDisposition::Retain
            != ForwardDisposition::Discard {
                cause: StreamerError::Full
            }
    );
    check("equality_is_structural", RouteAdmission::Unreserved != RouteAdmission::Deferred { route: 1 });
}

fn route_validation_bounds(check: &mut dyn FnMut(&'static str, bool)) {
    let mut d = descriptor(1, 1);
    d.retention = 5;
    d.capacity = 9;
    check("route_validation_bounds", ForwardRoute::new(d).err() == Some(StreamerError::InvalidRoute));
    let mut d = descriptor(1, 1);
    d.monitor_count = 3;
    check("route_validation_bounds", ForwardRoute::new(d).err() == Some(StreamerError::InvalidRoute));
    let mut d = descriptor(1, 1);
    d.capacity = 1;
    check("route_validation_bounds", ForwardRoute::new(d).err() == Some(StreamerError::InvalidRoute));
    let mut d = descriptor(1, 1);
    d.capacity = 9;
    check("route_validation_bounds", ForwardRoute::new(d).err() == Some(StreamerError::InvalidRoute));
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
    check("payload_checks_loans_and_filters", r.check_body(&good).is_none() && r.check_body(&CarrierBody::Absent).is_none());
    check("payload_checks_loans_and_filters", r.check_body(&short) == Some(StreamerError::LoanRejected));
    check("payload_checks_loans_and_filters", r.check_body(&foreign) == Some(StreamerError::LoanRejected));
    let mut d = descriptor(1, 1);
    d.encoding_filter = Some(EncodingFilter {
        filter: 6,
        accepted: [2, 3],
    });
    let filtered = route(d);
    check("payload_checks_loans_and_filters", 
        filtered.check_body(&serialized(1)) == Some(StreamerError::EncodingDenied { filter: 6 })
    );
    let ok = CarrierBody::Serialized {
        encoding: 3,
        length: 1,
    };
    check("payload_checks_loans_and_filters", filtered.check_body(&ok).is_none());
}

fn limits_follow_the_fixed_order(check: &mut dyn FnMut(&'static str, bool)) {
    let r = route(descriptor(1, 1));
    check("limits_follow_the_fixed_order", r.reserves(&carrier(1, 0, CarrierBody::Absent)));
    check("limits_follow_the_fixed_order", !r.reserves(&carrier(2, 0, CarrierBody::Absent)));
    check("limits_follow_the_fixed_order", r.limits(&carrier(2, 0, CarrierBody::Absent)) == Some(StreamerError::Unreserved));
    let mut h = header(1, 0);
    h.envelope = EnvelopeCheck::Invalid;
    let bad = match OpaqueCarrier::new(h, CarrierBody::Absent, evidence()) {
        Ok(c) => c,
        Err(_) => unreachable!("well-sized header"),
    };
    check("limits_follow_the_fixed_order", r.limits(&bad) == Some(StreamerError::EnvelopeUnrepresentable));
    let mut m = evidence();
    m.raw_decoding = EgressDecoding::Mismatch;
    let unsupported = match OpaqueCarrier::new(header(1, 0), CarrierBody::Absent, m) {
        Ok(c) => c,
        Err(_) => unreachable!("well-sized header"),
    };
    check("limits_follow_the_fixed_order", r.limits(&unsupported) == Some(StreamerError::MetadataUnsupported));
    check("limits_follow_the_fixed_order", r.limits(&carrier(1, 0, serialized(65))) == Some(StreamerError::PayloadTooLarge));
    let mut t = header(1, 0);
    t.token_length = 9;
    let long = match OpaqueCarrier::new(t, CarrierBody::Absent, evidence()) {
        Ok(c) => c,
        Err(_) => unreachable!("well-sized header"),
    };
    check("limits_follow_the_fixed_order", r.limits(&long) == Some(StreamerError::TokenTooLong));
    check("limits_follow_the_fixed_order", r.limits(&carrier(1, 0, serialized(64))).is_none());
}

fn refusal_and_admission_placement(check: &mut dyn FnMut(&'static str, bool)) {
    let r = route(descriptor(1, 1));
    let c = carrier(1, 10, serialized(4));
    check("refusal_and_admission_placement", r.refusal(&c, RouteGate::Open, None) == Some(StreamerError::ClockUnreadable));
    check("refusal_and_admission_placement", r.refusal(&c, RouteGate::Closed, Some(1000)) == Some(StreamerError::Gated));
    check("refusal_and_admission_placement", r.refusal(&c, RouteGate::Closed, Some(2000)) == Some(StreamerError::Expired));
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
    check("refusal_and_admission_placement", p.metadata == MetadataSource::Converted && p.rebuilt);
    check("refusal_and_admission_placement", p.claim == ProtectionClaim::Unclaimed && p.copies == 0);
}

fn declared_closures(check: &mut dyn FnMut(&'static str, bool)) {
    let r = route(descriptor(1, 1));
    check("declared_closures", r.declares(RouteClosure::Disabled));
    check("declared_closures", r.declares(RouteClosure::Tripped {
        monitor: 0,
        condition: 7
    }));
    check("declared_closures", !r.declares(RouteClosure::Tripped {
        monitor: 0,
        condition: 8
    }));
    check("declared_closures", !r.declares(RouteClosure::Tripped {
        monitor: 1,
        condition: 8
    }));
}

fn retry_codes_membership(check: &mut dyn FnMut(&'static str, bool)) {
    let codes = RetryCodes::new([UNAVAILABLE, INTERNAL, 200, 200]);
    check("retry_codes_membership", codes.contains(UNAVAILABLE) && codes.contains(INTERNAL));
    check("retry_codes_membership", !codes.contains(200) && !codes.contains(3));
}

fn queue_parks_in_order_and_refuses_when_full(check: &mut dyn FnMut(&'static str, bool)) {
    check("queue_parks_in_order_and_refuses_when_full", ForwardQueue::new(5).err() == Some(StreamerError::InvalidRoute));
    let mut q = match ForwardQueue::new(2) {
        Ok(q) => q,
        Err(_) => unreachable!("bounded retention"),
    };
    let c = carrier(1, 0, CarrierBody::Absent);
    check("queue_parks_in_order_and_refuses_when_full", q.is_empty() && q.retention() == 2 && q.has_room(7));
    check("queue_parks_in_order_and_refuses_when_full", q.park(7, c).is_ok() && q.park(8, c).is_ok());
    check("queue_parks_in_order_and_refuses_when_full", q.len() == 2 && q.contains(8) && !q.has_room(9) && q.has_room(7));
    check("queue_parks_in_order_and_refuses_when_full", q.park(9, c) == Err(StreamerError::Full));
    check("queue_parks_in_order_and_refuses_when_full", q.oldest_parked() == Some(7));
    check("queue_parks_in_order_and_refuses_when_full", q.park(7, c).is_ok() && q.oldest_parked() == Some(8));
    check("queue_parks_in_order_and_refuses_when_full", q.mark_invoked(8).is_ok() && q.stage(8) == Some(SettlementState::Invoked));
    check("queue_parks_in_order_and_refuses_when_full", q.oldest_parked() == Some(7) && q.carrier(7).is_some() && q.carrier(1).is_none());
    check("queue_parks_in_order_and_refuses_when_full", q.mark_invoked(3) == Err(StreamerError::NothingPending));
    check("queue_parks_in_order_and_refuses_when_full", q.remove(7).is_ok() && q.remove(7) == Err(StreamerError::NothingPending));
    check("queue_parks_in_order_and_refuses_when_full", q.len() == 1 && q.stage(7).is_none());
}

fn reverse_reservation_is_single_owner(check: &mut dyn FnMut(&'static str, bool)) {
    let mut r = ReverseReservation::vacant();
    check("reverse_reservation_is_single_owner", r.owner().is_none() && r.claim(3).is_ok() && r.owner() == Some(3));
    check("reverse_reservation_is_single_owner", r.claim(4) == Err(StreamerError::Full));
    check("reverse_reservation_is_single_owner", r.release(4) == Err(StreamerError::NothingPending));
    check("reverse_reservation_is_single_owner", r.release(3).is_ok() && r.owner().is_none());
}

fn retry_and_failure_dispositions(check: &mut dyn FnMut(&'static str, bool)) {
    let r = route(descriptor(1, 1));
    check("retry_and_failure_dispositions", retry_disposition(&r, UNAVAILABLE, true, 1) == ForwardDisposition::Retain);
    check("retry_and_failure_dispositions", 
        retry_disposition(&r, UNAVAILABLE, false, 1)
            == ForwardDisposition::Discard {
                cause: StreamerError::RetentionFull {
                    status: UNAVAILABLE
                }
            }
    );
    check("retry_and_failure_dispositions", 
        retry_disposition(&r, UNAVAILABLE, true, 0)
            == ForwardDisposition::Discard {
                cause: StreamerError::Failed {
                    status: UNAVAILABLE
                }
            }
    );
    let c = carrier(1, 10, CarrierBody::Absent);
    check("retry_and_failure_dispositions", 
        failure_disposition(&r, &c, RouteGate::Open, Some(5000), INTERNAL, true, 1)
            == ForwardDisposition::Discard {
                cause: StreamerError::Expired
            }
    );
    check("retry_and_failure_dispositions", 
        failure_disposition(&r, &c, RouteGate::Closed, Some(1000), INTERNAL, true, 1)
            == ForwardDisposition::Discard {
                cause: StreamerError::GatedFailed { status: INTERNAL }
            }
    );
    check("retry_and_failure_dispositions", 
        failure_disposition(&r, &c, RouteGate::Open, Some(1000), UNAVAILABLE, true, 1)
            == ForwardDisposition::Retain
    );
    check("retry_and_failure_dispositions", victim_cause(&c, RouteGate::Open, None) == StreamerError::ClockUnreadable);
    check("retry_and_failure_dispositions", victim_cause(&c, RouteGate::Closed, Some(1000)) == StreamerError::Gated);
    check("retry_and_failure_dispositions", victim_cause(&c, RouteGate::Open, Some(1000)) == StreamerError::Full);
}

fn reports_and_buckets(check: &mut dyn FnMut(&'static str, bool)) {
    check("reports_and_buckets", ForwardReport::Success.failure_status().is_none());
    check("reports_and_buckets", ForwardReport::Failure { status: 5 }.failure_status() == Some(5));
    check("reports_and_buckets", ForwardReport::AckLost.failure_status() == Some(UNAVAILABLE));
    let bucket = StreamerError::Failed { status: 2 };
    check("reports_and_buckets", StreamerError::GatedFailed { status: 9 }.bucket() == bucket);
    check("reports_and_buckets", StreamerError::RetentionFull { status: 9 }.bucket() == bucket);
    check("reports_and_buckets", StreamerError::Gated.bucket() == StreamerError::Gated);
}

fn attempt_plans_fresh_loans(check: &mut dyn FnMut(&'static str, bool)) {
    let r = route(descriptor(3, 1));
    let a = ForwardAttempt::plan(&r, 4, 1, &serialized(2));
    check("attempt_plans_fresh_loans", a.copies == 1);
    check("attempt_plans_fresh_loans", matches!(
        a.loan,
        Some(AttemptKey {
            route: 3,
            ordinal: 4,
            attempt: 1
        })
    ));
    check("attempt_plans_fresh_loans", ForwardAttempt::plan(&r, 4, 1, &CarrierBody::Absent).copies == 0);
    let mut d = descriptor(3, 1);
    d.egress = CarrierLeg::Bytes;
    let bytes = ForwardAttempt::plan(&route(d), 4, 1, &serialized(2));
    check("attempt_plans_fresh_loans", bytes.loan.is_none() && bytes.copies == 0);
}

fn loss_counters_saturate_per_bucket(check: &mut dyn FnMut(&'static str, bool)) {
    let mut l = LossCounters::default();
    check("loss_counters_saturate_per_bucket", l.record(StreamerError::Failed { status: 3 }));
    check("loss_counters_saturate_per_bucket", l.record(StreamerError::GatedFailed { status: 4 }));
    check("loss_counters_saturate_per_bucket", !l.record(StreamerError::InvalidRoute));
    check("loss_counters_saturate_per_bucket", l.count(StreamerError::RetentionFull { status: 0 }) == 2);
    check("loss_counters_saturate_per_bucket", 
        l.count(StreamerError::InvalidRoute) == 0
            && !l.has_overflowed(StreamerError::Failed { status: 1 })
    );
    let mut fresh = LossCounters::new(None);
    check("loss_counters_saturate_per_bucket", fresh.record(StreamerError::Expired));
    check("loss_counters_saturate_per_bucket", fresh.count(StreamerError::Expired) == 1 && fresh.count(StreamerError::Gated) == 0);
}

fn loss_counters_keep_filter_identities(check: &mut dyn FnMut(&'static str, bool)) {
    let mut l = LossCounters::new(Some(6));
    check("loss_counters_keep_filter_identities", l.record(StreamerError::EncodingDenied { filter: 6 }));
    check("loss_counters_keep_filter_identities", l.count(StreamerError::EncodingDenied { filter: 6 }) == 1);
    check("loss_counters_keep_filter_identities", l.count(StreamerError::EncodingDenied { filter: 7 }) == 0);
    check("loss_counters_keep_filter_identities", !l.record(StreamerError::EncodingDenied { filter: 7 }));
    check("loss_counters_keep_filter_identities", 
        l.count(StreamerError::EncodingDenied { filter: 7 }) == 0
            && l.count(StreamerError::EncodingDenied { filter: 6 }) == 1
            && !l.has_overflowed(StreamerError::EncodingDenied { filter: 7 })
    );
    let mut unbound = LossCounters::new(None);
    check("loss_counters_keep_filter_identities", !unbound.record(StreamerError::EncodingDenied { filter: 6 }));
    check("loss_counters_keep_filter_identities", unbound.count(StreamerError::EncodingDenied { filter: 6 }) == 0);
    let mut d = descriptor(1, 10);
    d.encoding_filter = Some(EncodingFilter {
        filter: 6,
        accepted: [2, 3],
    });
    let mut k = kernel(d, None);
    check("loss_counters_keep_filter_identities", matches!(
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
    check("loss_counters_keep_filter_identities", matches!(
        k.losses(1),
        Some(l) if l.count(StreamerError::EncodingDenied { filter: 6 }) == 1
            && l.count(StreamerError::EncodingDenied { filter: 7 }) == 0
    ));
    check("loss_counters_keep_filter_identities", matches!(
        k.ingest(
            &carrier(10, 0, CarrierBody::Absent),
            QueueCapacity::Available,
            None
        ),
        RouteAdmission::Admitted { ordinal: 1, .. }
    ));
    let other = StreamerError::EncodingDenied { filter: 7 };
    check("loss_counters_keep_filter_identities", k.discard(1, 1, other) == Err(StreamerError::InvalidRoute));
    check("loss_counters_keep_filter_identities", k.discard(1, 1, StreamerError::NothingPending) == Err(StreamerError::InvalidRoute));
    check("loss_counters_keep_filter_identities", k.awaiting_release(1) == Some(1) && k.occupied(1) == Some(2));
    check("loss_counters_keep_filter_identities", k
        .discard(1, 1, StreamerError::EncodingDenied { filter: 6 })
        .is_ok());
    check("loss_counters_keep_filter_identities", matches!(
        k.losses(1),
        Some(l) if l.count(StreamerError::EncodingDenied { filter: 6 }) == 2
            && l.count(other) == 0
    ));
}

fn config_refuses_duplicates(check: &mut dyn FnMut(&'static str, bool)) {
    let a = descriptor(1, 10);
    check("config_refuses_duplicates", 
        ValidatedStreamerConfig::new(a, Some(descriptor(1, 11))).err()
            == Some(StreamerError::DuplicateRoute)
    );
    check("config_refuses_duplicates", 
        ValidatedStreamerConfig::new(a, Some(descriptor(2, 10))).err()
            == Some(StreamerError::DuplicateRoute)
    );
    let mut bad = descriptor(2, 11);
    bad.retention = 9;
    check("config_refuses_duplicates", ValidatedStreamerConfig::new(a, Some(bad)).err() == Some(StreamerError::InvalidRoute));
    let config = match ValidatedStreamerConfig::new(a, Some(descriptor(2, 11))) {
        Ok(config) => config,
        Err(_) => unreachable!("distinct routes"),
    };
    check("config_refuses_duplicates", config.primary().id() == 1 && matches!(config.secondary(), Some(r) if r.id() == 2));
}

fn kernel_routes_counts_and_defers(check: &mut dyn FnMut(&'static str, bool)) {
    let mut k = kernel(descriptor(1, 10), Some(descriptor(2, 20)));
    let c = carrier(20, 0, CarrierBody::Absent);
    check("kernel_routes_counts_and_defers", 
        k.route_for(&c) == Some(2) && k.route_for(&carrier(30, 0, CarrierBody::Absent)).is_none()
    );
    check("kernel_routes_counts_and_defers", 
        k.ingest(
            &carrier(30, 0, CarrierBody::Absent),
            QueueCapacity::Available,
            None
        ) == RouteAdmission::Unreserved
    );
    check("kernel_routes_counts_and_defers", k.unreserved() == 1 && k.occupied(1) == Some(0) && k.occupied(9).is_none());
    check("kernel_routes_counts_and_defers", k.ingest(&c, QueueCapacity::Leave, None) == RouteAdmission::Deferred { route: 2 });
    match k.ingest(&c, QueueCapacity::Available, None) {
        RouteAdmission::Admitted {
            route: 2,
            ordinal: 0,
            ..
        } => {}
        _ => unreachable!("admitted"),
    }
    check("kernel_routes_counts_and_defers", k.occupied(2) == Some(1) && k.forwarded(2, 0).is_ok() && k.occupied(2) == Some(0));
    check("kernel_routes_counts_and_defers", k.forwarded(2, 0) == Err(StreamerError::NothingPending));
    check("kernel_routes_counts_and_defers", k.forwarded(5, 0) == Err(StreamerError::InvalidRoute));
}

fn kernel_refuses_and_releases(check: &mut dyn FnMut(&'static str, bool)) {
    let mut k = kernel(descriptor(1, 10), None);
    let big = carrier(10, 0, serialized(1000));
    check("kernel_refuses_and_releases", matches!(
        k.ingest(&big, QueueCapacity::Available, None),
        RouteAdmission::Refused {
            route: 1,
            ordinal: 0,
            cause: StreamerError::PayloadTooLarge
        }
    ));
    check("kernel_refuses_and_releases", k.awaiting_release(1) == Some(1) && k.occupied(1) == Some(1));
    check("kernel_refuses_and_releases", matches!(k.losses(1), Some(l) if l.count(StreamerError::PayloadTooLarge) == 1));
    check("kernel_refuses_and_releases", k.release(1).is_ok() && k.release(1) == Err(StreamerError::NothingPending));
    check("kernel_refuses_and_releases", k.release(3) == Err(StreamerError::InvalidRoute) && k.occupied(1) == Some(0));
    match k.ingest(
        &carrier(10, 0, CarrierBody::Absent),
        QueueCapacity::Available,
        None,
    ) {
        RouteAdmission::Admitted { ordinal: 1, .. } => {}
        _ => unreachable!("admitted"),
    }
    check("kernel_refuses_and_releases", k.discard(1, 1, StreamerError::Expired).is_ok() && k.awaiting_release(1) == Some(1));
    check("kernel_refuses_and_releases", k.discard(1, 1, StreamerError::Expired) == Err(StreamerError::NothingPending));
    check("kernel_refuses_and_releases", k.discard(4, 1, StreamerError::Expired) == Err(StreamerError::InvalidRoute));
}

fn kernel_gate_latches_first_closure(check: &mut dyn FnMut(&'static str, bool)) {
    let mut k = kernel(descriptor(1, 10), Some(descriptor(2, 20)));
    check("kernel_gate_latches_first_closure", k.gate(1) == Some(RouteGate::Open) && k.closure(1).is_none());
    check("kernel_gate_latches_first_closure", 
        k.close(
            1,
            RouteClosure::Tripped {
                monitor: 1,
                condition: 8
            }
        ) == Err(StreamerError::InvalidRoute)
    );
    check("kernel_gate_latches_first_closure", k.close(9, RouteClosure::Disabled) == Err(StreamerError::InvalidRoute));
    check("kernel_gate_latches_first_closure", 
        k.close(
            2,
            RouteClosure::Tripped {
                monitor: 0,
                condition: 7
            }
        ) == Ok(RouteGate::Closed)
    );
    check("kernel_gate_latches_first_closure", k.close(2, RouteClosure::Disabled) == Ok(RouteGate::Closed));
    check("kernel_gate_latches_first_closure", 
        k.closure(2)
            == Some(RouteClosure::Tripped {
                monitor: 0,
                condition: 7
            })
    );
    check("kernel_gate_latches_first_closure", k.gate(2) == Some(RouteGate::Closed) && k.gate(9).is_none());
    check("kernel_gate_latches_first_closure", matches!(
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

fn kernel_parks_and_evicts_oldest(check: &mut dyn FnMut(&'static str, bool)) {
    let mut k = kernel(descriptor(1, 10), None);
    let c = carrier(10, 0, CarrierBody::Absent);
    check("kernel_parks_and_evicts_oldest", matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { ordinal: 0, .. }
    ));
    check("kernel_parks_and_evicts_oldest", matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { ordinal: 1, .. }
    ));
    check("kernel_parks_and_evicts_oldest", k.retained(1) == Some(2) && k.retained(2).is_none());
    check("kernel_parks_and_evicts_oldest", matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Evicted {
            ordinal: 2,
            victim: 0,
            victim_cause: StreamerError::Full,
            ..
        }
    ));
    check("kernel_parks_and_evicts_oldest", 
        k.retained(1) == Some(2) && k.awaiting_release(1) == Some(1) && k.occupied(1) == Some(3)
    );
    let mut newest = descriptor(1, 10);
    newest.overflow = OverflowStrategy::Newest;
    let mut k = kernel(newest, None);
    check("kernel_parks_and_evicts_oldest", matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { .. }
    ));
    check("kernel_parks_and_evicts_oldest", matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { .. }
    ));
    check("kernel_parks_and_evicts_oldest", matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Refused {
            ordinal: 2,
            cause: StreamerError::Full,
            ..
        }
    ));
    check("kernel_parks_and_evicts_oldest", k.forwarded(1, 0).is_ok() && k.retained(1) == Some(1));
}

fn kernel_settles_only_live_occurrences(check: &mut dyn FnMut(&'static str, bool)) {
    let mut k = kernel(descriptor(1, 10), None);
    let c = carrier(10, 0, CarrierBody::Absent);
    for ordinal in 0..2 {
        check("kernel_settles_only_live_occurrences", matches!(
            k.ingest(&c, QueueCapacity::Full, None),
            RouteAdmission::Parked { ordinal: o, .. } if o == ordinal
        ));
    }
    check("kernel_settles_only_live_occurrences", matches!(
        k.ingest(&c, QueueCapacity::Available, None),
        RouteAdmission::Admitted { ordinal: 2, .. }
    ));
    check("kernel_settles_only_live_occurrences", k.forwarded(1, 0).is_ok() && k.occupied(1) == Some(2) && k.retained(1) == Some(1));
    check("kernel_settles_only_live_occurrences", k.forwarded(1, 0) == Err(StreamerError::NothingPending));
    check("kernel_settles_only_live_occurrences", k.discard(1, 0, StreamerError::Expired) == Err(StreamerError::NothingPending));
    check("kernel_settles_only_live_occurrences", k.forwarded(1, 9) == Err(StreamerError::NothingPending));
    check("kernel_settles_only_live_occurrences", 
        k.occupied(1) == Some(2) && k.retained(1) == Some(1) && k.awaiting_release(1) == Some(0)
    );
    check("kernel_settles_only_live_occurrences", k.discard(1, 2, StreamerError::Expired).is_ok());
    check("kernel_settles_only_live_occurrences", k.discard(1, 2, StreamerError::Expired) == Err(StreamerError::NothingPending));
    check("kernel_settles_only_live_occurrences", k.forwarded(1, 2) == Err(StreamerError::NothingPending));
    check("kernel_settles_only_live_occurrences", matches!(k.losses(1), Some(l) if l.count(StreamerError::Expired) == 1));
    check("kernel_settles_only_live_occurrences", 
        k.occupied(1) == Some(2) && k.awaiting_release(1) == Some(1) && k.retained(1) == Some(1)
    );
    check("kernel_settles_only_live_occurrences", k.forwarded(1, 1).is_ok() && k.retained(1) == Some(0) && k.occupied(1) == Some(1));
    check("kernel_settles_only_live_occurrences", k.release(1).is_ok() && k.occupied(1) == Some(0));
    check("kernel_settles_only_live_occurrences", matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { ordinal: 3, .. }
    ));
    check("kernel_settles_only_live_occurrences", matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { ordinal: 4, .. }
    ));
    check("kernel_settles_only_live_occurrences", matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Evicted {
            ordinal: 5,
            victim: 3,
            ..
        }
    ));
    check("kernel_settles_only_live_occurrences", k.forwarded(1, 3) == Err(StreamerError::NothingPending));
    check("kernel_settles_only_live_occurrences", k.forwarded(1, 4).is_ok() && k.forwarded(1, 5).is_ok());
    check("kernel_settles_only_live_occurrences", 
        k.occupied(1) == Some(1) && k.awaiting_release(1) == Some(1) && k.retained(1) == Some(0)
    );
}

fn kernel_capacity_bounds_takes(check: &mut dyn FnMut(&'static str, bool)) {
    let mut d = descriptor(1, 10);
    d.capacity = 2;
    let mut k = kernel(d, None);
    let c = carrier(10, 0, CarrierBody::Absent);
    check("kernel_capacity_bounds_takes", matches!(
        k.ingest(&c, QueueCapacity::Available, None),
        RouteAdmission::Admitted { .. }
    ));
    check("kernel_capacity_bounds_takes", matches!(
        k.ingest(&c, QueueCapacity::Available, None),
        RouteAdmission::Admitted { .. }
    ));
    check("kernel_capacity_bounds_takes", k.ingest(&c, QueueCapacity::Available, None) == RouteAdmission::Deferred { route: 1 });
}

fn watchdog_reserves_each_share(check: &mut dyn FnMut(&'static str, bool)) {
    let mut w = WorkerWatchdog::new(1, 2);
    check("watchdog_reserves_each_share", !w.is_exhausted() && w.charge(WorkerLane::Primary));
    check("watchdog_reserves_each_share", !w.charge(WorkerLane::Primary) && w.charge(WorkerLane::Secondary));
    check("watchdog_reserves_each_share", w.charge(WorkerLane::Secondary) && w.is_exhausted());
    check("watchdog_reserves_each_share", !w.charge(WorkerLane::Secondary) && w.spent(WorkerLane::Secondary) == 2);
    w.rearm();
    check("watchdog_reserves_each_share", w.spent(WorkerLane::Primary) == 0 && !w.is_exhausted());
    check("watchdog_reserves_each_share", WorkerWatchdog::new(0, 0).is_exhausted());
}

const ALL_CAUSES: [StreamerError; 19] = [
    StreamerError::Malformed,
    StreamerError::Expired,
    StreamerError::ClockUnreadable,
    StreamerError::Gated,
    StreamerError::Unreserved,
    StreamerError::LoanRejected,
    StreamerError::MetadataUnsupported,
    StreamerError::EncodingDenied { filter: 6 },
    StreamerError::PayloadTooLarge,
    StreamerError::TokenTooLong,
    StreamerError::EnvelopeUnrepresentable,
    StreamerError::RouteUnauthorized,
    StreamerError::Full,
    StreamerError::Failed { status: 14 },
    StreamerError::RetentionFull { status: 14 },
    StreamerError::GatedFailed { status: 13 },
    StreamerError::InvalidRoute,
    StreamerError::DuplicateRoute,
    StreamerError::NothingPending,
];

/// Equality is structural on all 19 x 19 cause pairs; one record bumps exactly one bucket and
/// reports whether it counted; a denial by another filter (7) never shares filter 6's cell.
fn cause_sweeps(check: &mut dyn FnMut(&'static str, bool)) {
    let foreign = StreamerError::EncodingDenied { filter: 7 };
    for (i, a) in ALL_CAUSES.iter().enumerate() {
        for (j, b) in ALL_CAUSES.iter().enumerate() {
            check("cause eq structural", (*a == *b) == (i == j));
        }
        check("bucket idempotent", a.bucket().bucket() == a.bucket());
        let mut l = LossCounters::new(Some(6));
        let config = i >= 16;
        check("record reports its domain", l.record(*a) == !config);
        let shared = (13..16).contains(&i);
        for (j, b) in ALL_CAUSES.iter().enumerate() {
            let same = j == i || (shared && (13..16).contains(&j));
            let want = u32::from(!config && same);
            check("record bumps one bucket", l.count(*b) == want);
            check("record never overflows once", !l.has_overflowed(*b));
        }
        check("foreign filter reads zero", l.count(foreign) == 0 && !l.has_overflowed(foreign));
        check("foreign filter is not counted", !l.record(foreign) && l.count(foreign) == 0);
    }
    check(
        "status detail distinguishes",
        StreamerError::Failed { status: 3 } != StreamerError::Failed { status: 4 }
            && StreamerError::EncodingDenied { filter: 1 } != StreamerError::EncodingDenied { filter: 2 }
            && StreamerError::Failed { status: 3 } != StreamerError::RetentionFull { status: 3 },
    );
}

/// Expiry boundary: created 1000 ms, every ttl in 0..=40 and wall in 990..=1050.
fn expiry_sweep(check: &mut dyn FnMut(&'static str, bool)) {
    for ttl in 0..=40u32 {
        let c = carrier(1, ttl, CarrierBody::Absent);
        check("unreadable clock", c.expiry(None).is_none() == (ttl == 0));
        for now in 990..=1050u64 {
            let want = if ttl == 0 || now <= 1000 + u64::from(ttl) {
                None
            } else {
                Some(StreamerError::Expired)
            };
            check("expiry boundary", c.expiry(Some(now)) == want);
        }
    }
}

/// Bounded queue against a reference list for every park/remove script of length 4 over
/// ordinals 0..3 with retention 2 (invocation is exercised by the oracle's queue scripts).
fn queue_sweep(check: &mut dyn FnMut(&'static str, bool)) {
    let c = carrier(1, 0, CarrierBody::Absent);
    for script in 0..(6u32.pow(4)) {
        let mut q = match ForwardQueue::new(2) {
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
            if op < 3 {
                let r = q.park(i, c);
                if held || n < 2 {
                    check("park admits", r.is_ok());
                    let mut m = 0;
                    for k in 0..n {
                        if owners[k] != i {
                            owners[m] = owners[k];
                            m += 1;
                        }
                    }
                    owners[m] = i;
                    n = m + 1;
                } else {
                    check("park refuses full", r == Err(StreamerError::Full));
                }
            } else {
                let r = q.remove(i);
                if held {
                    check("remove releases", r.is_ok());
                    let mut m = 0;
                    for k in 0..n {
                        if owners[k] != i {
                            owners[m] = owners[k];
                            m += 1;
                        }
                    }
                    n = m;
                } else {
                    check("remove missing", r == Err(StreamerError::NothingPending));
                }
            }
            check("queue length", usize::from(q.len()) == n);
            check("queue oldest", q.oldest_parked() == owners[..n].first().copied());
        }
    }
}

pub fn uvh_smoke(check: &mut dyn FnMut(&'static str, bool)) {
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
    expiry_sweep(check);
    queue_sweep(check);
}

/// Freestanding memory routines for the audited image: the platform runtime the safety core
/// requires (`memcpy`/`memset` and the ARM EABI `__aeabi_mem*` entry points). Outside the
/// production crate, which forbids unsafe code.
///
/// Each routine is a volatile byte loop. LLVM cannot turn a volatile loop back into a
/// `memcpy`/`memset` libcall, and no entry point calls another libcall-named symbol, so there is
/// no recursion and every routine is a leaf with a `.stack_sizes` record. Copies move each byte
/// as a `MaybeUninit<u8>`, so an uninitialized source byte (struct padding, the inactive part
/// of an enum) is copied as it is and never read as a `u8` value.
///
/// The entry points follow the C and ARM run-time ABI contracts their callers (compiler-emitted
/// aggregate moves and fills) rely on. Each is exported once per image (`#[no_mangle]`), and the
/// image is single-threaded.
#[allow(unsafe_code)]
#[deny(unsafe_op_in_unsafe_fn)]
pub mod uvh_mem {
    use core::mem::MaybeUninit;
    use core::ptr::{read_volatile, write_volatile};

    /// Copy `n` bytes from `src` to `dst`, preserving each byte's initialization state.
    ///
    /// # Safety
    ///
    /// `src` must be valid for reads and `dst` valid for writes of `n` bytes, the two ranges
    /// must not overlap, and no other access to either range may run during the copy.
    #[inline(always)]
    unsafe fn uvh_copy(dst: *mut u8, src: *const u8, n: usize) {
        let dst = dst.cast::<MaybeUninit<u8>>();
        let src = src.cast::<MaybeUninit<u8>>();
        let mut i = 0usize;
        while i < n {
            // SAFETY: `i < n`, so both offsets lie inside the ranges the caller guarantees
            // valid, and an in-bounds offset of an allocation fits in `isize`. `MaybeUninit<u8>`
            // has alignment 1 and every byte, initialized or not, is a valid value of it, so the
            // volatile read produces a valid value and the volatile write stores it unchanged.
            // The ranges do not overlap and nothing else accesses them, so no write clobbers a
            // byte that is read later.
            unsafe { write_volatile(dst.add(i), read_volatile(src.add(i))) };
            i = i.wrapping_add(1);
        }
    }

    /// Store `c` into each of the `n` bytes at `dst`.
    ///
    /// # Safety
    ///
    /// `dst` must be valid for writes of `n` bytes, and no other access to the range may run
    /// during the fill.
    #[inline(always)]
    unsafe fn uvh_fill(dst: *mut u8, c: u8, n: usize) {
        let mut i = 0usize;
        while i < n {
            // SAFETY: `i < n`, so the offset lies inside the range the caller guarantees valid
            // for writes; `u8` has alignment 1 and `c` is an initialized `u8`. The old byte is
            // never read.
            unsafe { write_volatile(dst.add(i), c) };
            i = i.wrapping_add(1);
        }
    }

    /// C `memcpy`: copy `n` bytes and return `dst`.
    ///
    /// # Safety
    ///
    /// As for [`uvh_copy`]: `src` readable and `dst` writable for `n` bytes, non-overlapping,
    /// with no concurrent access.
    #[no_mangle]
    pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
        // SAFETY: the caller upholds the `memcpy` contract, which is `uvh_copy`'s contract.
        unsafe { uvh_copy(dst, src, n) };
        dst
    }

    /// C `memset`: store the low byte of `c` into `n` bytes and return `dst`.
    ///
    /// # Safety
    ///
    /// As for [`uvh_fill`]: `dst` writable for `n` bytes, with no concurrent access.
    #[no_mangle]
    pub unsafe extern "C" fn memset(dst: *mut u8, c: i32, n: usize) -> *mut u8 {
        // SAFETY: the caller upholds the `memset` contract, which is `uvh_fill`'s contract.
        unsafe { uvh_fill(dst, c as u8, n) };
        dst
    }

    /// ARM EABI `__aeabi_memcpy` (and the 4- and 8-byte aligned variants): `memcpy` without
    /// a return value.
    ///
    /// # Safety
    ///
    /// As for [`memcpy`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memcpy(dst: *mut u8, src: *const u8, n: usize) {
        // SAFETY: the caller upholds the `memcpy` contract.
        unsafe { uvh_copy(dst, src, n) };
    }

    /// ARM EABI `__aeabi_memcpy4`; the extra alignment guarantee is not needed.
    ///
    /// # Safety
    ///
    /// As for [`memcpy`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memcpy4(dst: *mut u8, src: *const u8, n: usize) {
        // SAFETY: the caller upholds the `memcpy` contract.
        unsafe { uvh_copy(dst, src, n) };
    }

    /// ARM EABI `__aeabi_memcpy8`; the extra alignment guarantee is not needed.
    ///
    /// # Safety
    ///
    /// As for [`memcpy`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memcpy8(dst: *mut u8, src: *const u8, n: usize) {
        // SAFETY: the caller upholds the `memcpy` contract.
        unsafe { uvh_copy(dst, src, n) };
    }

    /// ARM EABI `__aeabi_memset`: length before value, no return value.
    ///
    /// # Safety
    ///
    /// As for [`memset`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memset(dst: *mut u8, n: usize, c: i32) {
        // SAFETY: the caller upholds the `memset` contract.
        unsafe { uvh_fill(dst, c as u8, n) };
    }

    /// ARM EABI `__aeabi_memset4`; the extra alignment guarantee is not needed.
    ///
    /// # Safety
    ///
    /// As for [`memset`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memset4(dst: *mut u8, n: usize, c: i32) {
        // SAFETY: the caller upholds the `memset` contract.
        unsafe { uvh_fill(dst, c as u8, n) };
    }

    /// ARM EABI `__aeabi_memset8`; the extra alignment guarantee is not needed.
    ///
    /// # Safety
    ///
    /// As for [`memset`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memset8(dst: *mut u8, n: usize, c: i32) {
        // SAFETY: the caller upholds the `memset` contract.
        unsafe { uvh_fill(dst, c as u8, n) };
    }

    /// ARM EABI `__aeabi_memclr`: `memset` with zero.
    ///
    /// # Safety
    ///
    /// As for [`memset`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memclr(dst: *mut u8, n: usize) {
        // SAFETY: the caller upholds the `memset` contract.
        unsafe { uvh_fill(dst, 0, n) };
    }

    /// ARM EABI `__aeabi_memclr4`; the extra alignment guarantee is not needed.
    ///
    /// # Safety
    ///
    /// As for [`memset`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memclr4(dst: *mut u8, n: usize) {
        // SAFETY: the caller upholds the `memset` contract.
        unsafe { uvh_fill(dst, 0, n) };
    }

    /// ARM EABI `__aeabi_memclr8`; the extra alignment guarantee is not needed.
    ///
    /// # Safety
    ///
    /// As for [`memset`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memclr8(dst: *mut u8, n: usize) {
        // SAFETY: the caller upholds the `memset` contract.
        unsafe { uvh_fill(dst, 0, n) };
    }
}
