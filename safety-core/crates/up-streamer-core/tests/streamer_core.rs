// SPDX-License-Identifier: Apache-2.0
#![cfg(test)]

//! Admission precedence, placement, retention, eviction, retry and accounting.

use up_core::{
    EncodingId, LeaseEvidence, LoanAccessClass, RefusalCode, TopicAddress, UAttributesRef, UCode,
    UMessageType, UPriority, UUri, UUID,
};
use up_streamer_core::{
    failure_disposition, retry_disposition, victim_cause, AttemptKey, CarrierBody, CarrierLeg,
    CarrierPlacement, CoverageChange, EncodingFilter, FailedSubmit, ForwardAttempt,
    ForwardDisposition, ForwardError, ForwardQueue, ForwardReport, ForwardRoute, LoanAccess,
    LossCounters, MetadataEvidence, MetadataSource, NativeIdentity, OpaqueCarrier,
    OverflowStrategy, PayloadPolicy, ProtectionClaim, QueueCapacity, QueueError, QueuePolicy,
    ReservationError, RetryCodes, RetryPolicy, ReverseReservation, RouteAdmission, RouteClosure,
    RouteConfigError, RouteDescriptor, RouteError, RouteGate, RouteLimits, RoutePath,
    SettlementState, SubmitFinish, SubmitStart, UStreamerKernel, ValidatedStreamerConfig,
    WatchdogError, WorkerWatchdog,
};

type Config = ValidatedStreamerConfig<2, 8, 4, 2, 2>;
type Kernel = UStreamerKernel<2, 8, 4, 2, 2>;
type Descriptor = RouteDescriptor<2, 2>;
type Route = ForwardRoute<2, 2>;

/// Creation at 1000 ms.
const CREATED_1000: u64 = 1000 << 16 | 0x7000;

fn topic(service: u16) -> UUri {
    UUri::local(service, 1, 1, 0x8001).expect("concrete topic")
}

fn refused(code: UCode) -> RefusalCode {
    match RefusalCode::from_code(code) {
        Some(status) => status,
        None => panic!("not a success code"),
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
    MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Claimed)
}

fn publish_attrs<'a>(source: &'a UUri, ttl_ms: u32) -> UAttributesRef<'a> {
    UAttributesRef::publish(
        UUID::from_words(CREATED_1000, 1 << 63),
        TopicAddress::new(source).expect("topic"),
    )
    .expect("valid id")
    .with_ttl(ttl_ms)
}

fn serialized(length: u64) -> CarrierBody {
    CarrierBody::Serialized {
        encoding: 1,
        length,
    }
}

fn carrier_with(
    source: &UUri,
    ttl_ms: u32,
    body: CarrierBody,
    meta: MetadataEvidence,
) -> OpaqueCarrier {
    let mut attrs = publish_attrs(source, ttl_ms);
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
            let len = u32::try_from(length).expect("u32 length");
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
            let ext = u32::try_from(extent).expect("u32 extent");
            let init = u32::try_from(initialized).expect("u32 initialized");
            (
                Some(ext),
                Some(representation),
                LeaseEvidence {
                    payload_base: 64,
                    payload_align: 64,
                    extent: init.max(ext),
                    initialized_len: init,
                    generation: 1,
                    access_class: LoanAccessClass::Held,
                },
            )
        }
    };
    OpaqueCarrier::from_ingress(&attrs, source, payload_len, native_repr, lease, meta)
        .expect("reference carrier")
}

fn carrier(service: u16, ttl_ms: u32, body: CarrierBody) -> OpaqueCarrier {
    let src = topic(service);
    carrier_with(&src, ttl_ms, body, evidence())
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
    ForwardRoute::new(descriptor).expect("reference route")
}

fn deploy<const L: usize>(routes: [Descriptor; L]) -> Result<Config, RouteConfigError> {
    let mut config = Config::new();
    for descriptor in routes {
        config.add_route(descriptor)?;
    }
    Ok(config)
}

fn kernel<const L: usize>(routes: [Descriptor; L]) -> Kernel {
    Kernel::new(deploy(routes).expect("reference deployment"))
}

#[test]
fn carrier_rejects_unrecognizable_headers_and_leases() {
    let src = topic(1);
    let absent_lease = LeaseEvidence {
        payload_base: 0,
        payload_align: 64,
        extent: 0,
        initialized_len: 0,
        generation: 0,
        access_class: LoanAccessClass::Held,
    };
    let mut attrs = publish_attrs(&src, 50);
    for bad_id in [
        None,
        Some(UUID::NIL),
        Some(UUID::from_words((1000 << 16) | 0x4000, 1 << 63)),
        Some(UUID::from_words(CREATED_1000, 0xc000_0000_0000_0000)),
    ] {
        attrs.id = bad_id;
        assert_eq!(
            OpaqueCarrier::from_ingress(&attrs, &src, None, None, absent_lease, evidence()),
            Err(ForwardError::Malformed)
        );
    }

    let c = carrier(5, 0, serialized(3));
    assert!(*c.source() == topic(5) && c.created_ms() == 1000 && c.body() == serialized(3));
    assert!(c.body().size() == 3 && c.body().is_present() && !CarrierBody::Absent.is_present());
    let loan = CarrierBody::Loaned {
        representation: 9,
        extent: 40,
        initialized: 40,
    };
    assert!(loan.size() == 40 && carrier(5, 0, loan).header_width() == 6 && c.header_width() == 6);
}

#[test]
fn expiry_precedence_and_boundaries() {
    let c = carrier(1, 50, CarrierBody::Absent);
    assert!(c.check_expiry(None) == Err(ForwardError::ClockUnreadable));
    assert!(c.check_expiry(Some(1050)).is_ok());
    assert!(c.check_expiry(Some(1051)) == Err(ForwardError::Expired));
    assert!(carrier(1, 0, CarrierBody::Absent)
        .check_expiry(None)
        .is_ok());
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
    assert!(
        ForwardError::Failed {
            status: refused(UCode::NotFound)
        } != ForwardError::Failed {
            status: refused(UCode::Aborted)
        }
    );
    assert!(
        ForwardError::EncodingDenied { filter: 2 } == ForwardError::EncodingDenied { filter: 2 }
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
    assert!(
        ForwardDisposition::Retain
            != ForwardDisposition::Discard {
                cause: ForwardError::Full
            }
    );
    assert!(RouteAdmission::Unreserved != RouteAdmission::Deferred { route: 1 });
}

#[test]
fn route_validation_bounds() {
    let mut d = descriptor(1, 1);
    d.queue.capacity = 1;
    assert!(ForwardRoute::new(d).err() == Some(RouteConfigError::RetentionExceedsCapacity));
    let mut d = descriptor(1, 1);
    d.source = UUri::any();
    assert!(ForwardRoute::new(d).err() == Some(RouteConfigError::InvalidSource));
    let mut d = descriptor(1, 1);
    d.queue.retention = 5;
    assert!(deploy([d]).err() == Some(RouteConfigError::RetentionExceedsStorage));
    let mut d = descriptor(1, 1);
    d.queue.capacity = 9;
    assert!(deploy([d]).err() == Some(RouteConfigError::CapacityExceedsStorage));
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
    assert!(r.check_body(&good).is_ok() && r.check_body(&CarrierBody::Absent).is_ok());
    assert!(r.check_body(&short) == Err(ForwardError::LoanRejected));
    assert!(r.check_body(&foreign) == Err(ForwardError::LoanRejected));
    let mut d = descriptor(1, 1);
    d.payload.encoding_filter = Some(EncodingFilter {
        filter: 6,
        accepted: [Some(2), Some(3)],
    });
    let filtered = route(d);
    assert!(filtered.check_body(&serialized(1)) == Err(ForwardError::EncodingDenied { filter: 6 }));
    let ok = CarrierBody::Serialized {
        encoding: 3,
        length: 1,
    };
    assert!(filtered.check_body(&ok).is_ok());
}

#[test]
fn limits_follow_the_fixed_order() {
    let src1 = topic(1);
    let r = route(descriptor(1, 1));
    assert!(r.reserves(&carrier(1, 0, CarrierBody::Absent)));
    assert!(!r.reserves(&carrier(2, 0, CarrierBody::Absent)));
    assert!(r.check_limits(&carrier(2, 0, CarrierBody::Absent)) == Err(ForwardError::Unreserved));

    // Invalid envelope (Publish with request_id set) fails EnvelopeUnrepresentable.
    let mut bad_attrs = publish_attrs(&src1, 0);
    bad_attrs.request_id = Some(UUID::from_words(CREATED_1000, 1 << 63));
    let absent_lease = LeaseEvidence {
        payload_base: 0,
        payload_align: 64,
        extent: 0,
        initialized_len: 0,
        generation: 0,
        access_class: LoanAccessClass::Held,
    };
    let bad = OpaqueCarrier::from_ingress(&bad_attrs, &src1, None, None, absent_lease, evidence())
        .expect("constructible carrier with invalid envelope");
    assert!(r.check_limits(&bad) == Err(ForwardError::EnvelopeUnrepresentable));

    let unsupported = carrier_with(
        &src1,
        0,
        CarrierBody::Absent,
        MetadataEvidence::unsupported(0),
    );
    assert!(r.check_limits(&unsupported) == Err(ForwardError::MetadataUnsupported));
    assert!(r.check_limits(&carrier(1, 0, serialized(65))) == Err(ForwardError::PayloadTooLarge));

    // Request with a 9-byte token passes envelope validation and hits TokenTooLong.
    let req_source = UUri::local(1, 1, 1, 0).expect("reply source");
    let req_sink = UUri::local(2, 1, 1, 1).expect("method sink");
    let req_attrs = UAttributesRef {
        kind: Some(UMessageType::Request),
        id: Some(UUID::from_words(CREATED_1000, 1 << 63)),
        source: Some(&req_source),
        sink: Some(&req_sink),
        priority: UPriority::CS4.to_i32(),
        ttl: 50,
        permission_level: None,
        token: Some(b"123456789"),
        request_id: None,
        commstatus: None,
        traceparent: None,
        encoding: None,
    };
    let mut req_desc = descriptor(1, 1);
    req_desc.source = req_source.clone();
    let req_route = route(req_desc);
    let long = OpaqueCarrier::from_ingress(
        &req_attrs,
        &req_source,
        None,
        None,
        absent_lease,
        evidence(),
    )
    .expect("valid request carrier");
    assert!(req_route.check_limits(&long) == Err(ForwardError::TokenTooLong));
    assert!(r.check_limits(&carrier(1, 0, serialized(64))).is_ok());
}

#[test]
fn refusal_and_admission_placement() {
    let src1 = topic(1);
    let r = route(descriptor(1, 1));
    let c = carrier(1, 10, serialized(4));
    assert!(r.check_frame(&c, RouteGate::Open, None) == Err(ForwardError::ClockUnreadable));
    assert!(r.check_frame(&c, RouteGate::Closed, Some(1000)) == Err(ForwardError::Gated));
    assert!(r.check_frame(&c, RouteGate::Closed, Some(2000)) == Err(ForwardError::Expired));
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

    let converted_meta = MetadataEvidence::converted(
        3,
        CoverageChange::Unchanged,
        CoverageChange::Changed,
        ProtectionClaim::Claimed,
    );
    let converted = carrier_with(&src1, 0, CarrierBody::Absent, converted_meta);
    let p = r
        .admit(&converted, RouteGate::Open, None)
        .expect("sound conversion");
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
    let codes = RetryCodes::new()
        .including(UCode::Unavailable)
        .including(UCode::Internal);
    assert!(codes.contains(UCode::Unavailable) && codes.contains(UCode::Internal));
    assert!(!codes.contains(UCode::NotFound) && !RetryCodes::new().contains(UCode::Ok));
}

#[test]
fn queue_parks_in_order_and_refuses_when_full() {
    assert!(ForwardQueue::<4>::new(5).err() == Some(RouteConfigError::RetentionExceedsStorage));
    let mut q = ForwardQueue::<4>::new(2).expect("bounded retention");
    let c = carrier(1, 0, CarrierBody::Absent);
    assert!(q.is_empty() && q.retention() == 2 && q.has_room(7));
    assert!(q.park(7, &c).is_ok() && q.park(8, &c).is_ok());
    assert!(q.len() == 2 && q.contains(8) && !q.has_room(9) && q.has_room(7));
    assert!(q.park(9, &c) == Err(QueueError::Full));
    assert!(q.oldest_parked() == Some(7));
    assert!(q.park(7, &c).is_ok() && q.oldest_parked() == Some(8));
    assert!(q.mark_invoked(8).is_ok() && q.stage(8) == Some(SettlementState::Invoked));
    assert!(q.oldest_parked() == Some(7) && q.carrier(7).is_some() && q.carrier(1).is_none());
    assert!(q.mark_invoked(3) == Err(QueueError::NotRetained));
    assert!(q.remove(7).is_ok() && q.remove(7) == Err(QueueError::NotRetained));
    assert!(q.len() == 1 && q.stage(7).is_none());
}

#[test]
fn retry_preserves_the_pending_frame_at_capacity() -> Result<(), Box<dyn core::error::Error>> {
    let r = route(descriptor(7, 10));
    let original = carrier(10, 50, serialized(3));
    let no_deadline = carrier(10, 0, serialized(3));
    let mut q = ForwardQueue::<2>::new(2)?;
    q.park(13, &original)?;
    q.park(14, &no_deadline)?;
    q.mark_invoked(13)?;
    let failed = submit(unavailable(), q.has_room(13), 1);
    assert_eq!(
        failure_disposition(&r, &original, RouteGate::Open, Some(1020), failed),
        ForwardDisposition::Retain
    );

    q.park(13, &no_deadline)?;
    assert_eq!((q.len(), q.oldest_parked()), (2, Some(14)));
    assert_eq!(q.stage(13), Some(SettlementState::Parked));
    let retained = q.carrier(13).ok_or(QueueError::NotRetained)?;
    assert_eq!(retained, &original);
    assert_eq!(retained.check_expiry(Some(1050)), Ok(()));
    assert_eq!(
        retained.check_expiry(Some(1051)),
        Err(ForwardError::Expired)
    );
    assert_eq!(
        victim_cause(retained, RouteGate::Open, Some(1051)),
        ForwardError::Expired
    );
    assert_eq!(no_deadline.check_expiry(Some(1051)), Ok(()));

    q.mark_invoked(14)?;
    q.park(14, &no_deadline)?;
    assert_eq!((q.len(), q.oldest_parked()), (2, Some(13)));
    assert_eq!(q.carrier(14), Some(&no_deadline));
    q.remove(13)?;
    assert_eq!((q.len(), q.oldest_parked()), (1, Some(14)));
    q.remove(14)?;
    assert!(q.is_empty());
    q.park(13, &no_deadline)?;
    assert_eq!(q.carrier(13), Some(&no_deadline));
    Ok(())
}

#[test]
fn reverse_reservation_is_single_owner() {
    let mut r = ReverseReservation::vacant();
    assert!(r.owner().is_none() && r.claim(3).is_ok() && r.owner() == Some(3));
    assert!(r.claim(4) == Err(ReservationError::Occupied));
    assert!(r.release(4) == Err(ReservationError::NotOwner));
    assert!(r.release(3).is_ok() && r.owner().is_none());
}

#[test]
fn retry_and_failure_dispositions() {
    let r = route(descriptor(1, 1));
    assert!(retry_disposition(&r, submit(unavailable(), true, 1)) == ForwardDisposition::Retain);
    assert!(
        retry_disposition(&r, submit(unavailable(), false, 1))
            == ForwardDisposition::Discard {
                cause: ForwardError::RetentionFull {
                    status: unavailable()
                }
            }
    );
    assert!(
        retry_disposition(&r, submit(unavailable(), true, 0))
            == ForwardDisposition::Discard {
                cause: ForwardError::Failed {
                    status: unavailable()
                }
            }
    );
    let c = carrier(1, 10, CarrierBody::Absent);
    assert!(
        failure_disposition(
            &r,
            &c,
            RouteGate::Open,
            Some(5000),
            submit(internal(), true, 1)
        ) == ForwardDisposition::Discard {
            cause: ForwardError::Expired
        }
    );
    assert!(
        failure_disposition(
            &r,
            &c,
            RouteGate::Closed,
            Some(1000),
            submit(internal(), true, 1)
        ) == ForwardDisposition::Discard {
            cause: ForwardError::GatedFailed { status: internal() }
        }
    );
    assert!(
        failure_disposition(
            &r,
            &c,
            RouteGate::Open,
            Some(1000),
            submit(unavailable(), true, 1)
        ) == ForwardDisposition::Retain
    );
    assert!(victim_cause(&c, RouteGate::Open, None) == ForwardError::ClockUnreadable);
    assert!(victim_cause(&c, RouteGate::Closed, Some(1000)) == ForwardError::Gated);
    assert!(victim_cause(&c, RouteGate::Open, Some(1000)) == ForwardError::Full);
}

#[test]
fn reports_and_buckets() {
    assert!(ForwardReport::Success.failure_status().is_none());
    assert!(
        ForwardReport::Failure {
            status: refused(UCode::NotFound)
        }
        .failure_status()
            == Some(refused(UCode::NotFound))
    );
    assert!(ForwardReport::AckLost.failure_status() == Some(refused(UCode::Unknown)));
    let bucket = ForwardError::Failed {
        status: refused(UCode::Unknown),
    };
    assert!(
        ForwardError::GatedFailed {
            status: refused(UCode::Aborted)
        }
        .bucket()
            == bucket
    );
    assert!(
        ForwardError::RetentionFull {
            status: refused(UCode::Aborted)
        }
        .bucket()
            == bucket
    );
    assert!(ForwardError::Gated.bucket() == ForwardError::Gated);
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
    d.path.egress = CarrierLeg::Bytes;
    let bytes = ForwardAttempt::plan(&route(d), 4, 1, &serialized(2));
    assert!(bytes.loan.is_none() && bytes.copies == 0);
}

#[test]
fn loss_counters_saturate_per_bucket() {
    let mut l = LossCounters::default();
    assert!(l.record(ForwardError::Failed {
        status: refused(UCode::NotFound)
    }));
    assert!(l.record(ForwardError::GatedFailed {
        status: refused(UCode::Aborted)
    }));
    assert!(
        l.count(ForwardError::RetentionFull {
            status: refused(UCode::Internal)
        }) == 2
    );
    assert!(!l.has_overflowed(ForwardError::Failed {
        status: refused(UCode::NotFound)
    }));
    let mut fresh = LossCounters::new(None);
    assert!(fresh.record(ForwardError::Expired));
    assert!(fresh.count(ForwardError::Expired) == 1 && fresh.count(ForwardError::Gated) == 0);
}

#[test]
fn loss_counters_keep_filter_identities() {
    let mut l = LossCounters::new(Some(6));
    assert!(l.record(ForwardError::EncodingDenied { filter: 6 }));
    assert!(l.count(ForwardError::EncodingDenied { filter: 6 }) == 1);
    assert!(l.count(ForwardError::EncodingDenied { filter: 7 }) == 0);
    assert!(!l.record(ForwardError::EncodingDenied { filter: 7 }));
    assert!(
        l.count(ForwardError::EncodingDenied { filter: 7 }) == 0
            && l.count(ForwardError::EncodingDenied { filter: 6 }) == 1
            && !l.has_overflowed(ForwardError::EncodingDenied { filter: 7 })
    );
    let mut unbound = LossCounters::new(None);
    assert!(!unbound.record(ForwardError::EncodingDenied { filter: 6 }));
    assert!(unbound.count(ForwardError::EncodingDenied { filter: 6 }) == 0);
    let mut d = descriptor(1, 10);
    d.payload.encoding_filter = Some(EncodingFilter {
        filter: 6,
        accepted: [Some(2), Some(3)],
    });
    let mut k = kernel([d]);
    assert!(matches!(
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
    ));
    assert!(matches!(
        k.losses(1), Ok(l) if l.count(ForwardError::EncodingDenied { filter: 6 }) == 1
            && l.count(ForwardError::EncodingDenied { filter: 7 }) == 0
    ));
    assert!(matches!(
        k.ingest(
            &carrier(10, 0, CarrierBody::Absent),
            QueueCapacity::Available,
            None
        ),
        RouteAdmission::Admitted { ordinal: 1, .. }
    ));
    let other = ForwardError::EncodingDenied { filter: 7 };
    assert!(k.discard(1, 1, other) == Err(RouteError::ForeignCause));
    assert!(k.awaiting_release(1) == Ok(1) && k.occupied(1) == Ok(2));
    assert!(k
        .discard(1, 1, ForwardError::EncodingDenied { filter: 6 })
        .is_ok());
    assert!(matches!(
        k.losses(1), Ok(l) if l.count(ForwardError::EncodingDenied { filter: 6 }) == 2
            && l.count(other) == 0
    ));
}

#[test]
fn config_refuses_duplicates() {
    let refusal = |second| deploy([descriptor(1, 10), second]).err();
    assert!(refusal(descriptor(1, 11)) == Some(RouteConfigError::DuplicateId));
    assert!(refusal(descriptor(2, 10)) == Some(RouteConfigError::DuplicateSource));
    let mut bad = descriptor(2, 11);
    bad.queue.retention = 9;
    assert!(refusal(bad) == Some(RouteConfigError::RetentionExceedsCapacity));
    let config = deploy([descriptor(1, 10), descriptor(2, 11)]).expect("distinct routes");
    assert!(matches!(config.route(1), Some(r) if r.id() == 1));
    assert!(matches!(config.route(2), Some(r) if r.id() == 2) && config.route(3).is_none());
}

#[test]
fn kernel_routes_counts_and_defers() {
    let mut k = kernel([descriptor(1, 10), descriptor(2, 20)]);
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
    assert!(
        k.unreserved() == 1
            && !k.unreserved_has_overflowed()
            && k.has_internal_fault(1) == Ok(false)
            && k.has_internal_fault(9) == Err(RouteError::UnknownRoute)
            && k.occupied(1) == Ok(0)
            && k.occupied(9) == Err(RouteError::UnknownRoute)
    );
    assert!(k.ingest(&c, QueueCapacity::Leave, None) == RouteAdmission::Deferred { route: 2 });
    match k.ingest(&c, QueueCapacity::Available, None) {
        RouteAdmission::Admitted {
            route: 2,
            ordinal: 0,
            ..
        } => {}
        _ => panic!("admitted"),
    }
    assert!(k.occupied(2) == Ok(1) && k.forwarded(2, 0).is_ok() && k.occupied(2) == Ok(0));
    assert!(k.forwarded(2, 0) == Err(RouteError::NotLive));
    assert!(k.forwarded(5, 0) == Err(RouteError::UnknownRoute));
}

#[test]
fn kernel_refuses_and_releases() {
    let mut k = kernel([descriptor(1, 10)]);
    let big = carrier(10, 0, serialized(1000));
    assert!(matches!(
        k.ingest(&big, QueueCapacity::Available, None),
        RouteAdmission::Refused {
            route: 1,
            ordinal: 0,
            cause: ForwardError::PayloadTooLarge
        }
    ));
    assert!(k.awaiting_release(1) == Ok(1) && k.occupied(1) == Ok(1));
    assert!(matches!(k.losses(1), Ok(l) if l.count(ForwardError::PayloadTooLarge) == 1));
    assert!(k.release(1, 1) == Err(RouteError::NotAwaitingRelease));
    assert!(k.release(1, 0).is_ok());
    assert!(k.release(1, 0) == Err(RouteError::NotAwaitingRelease));
    assert!(k.release(3, 0) == Err(RouteError::UnknownRoute) && k.occupied(1) == Ok(0));
    match k.ingest(
        &carrier(10, 0, CarrierBody::Absent),
        QueueCapacity::Available,
        None,
    ) {
        RouteAdmission::Admitted { ordinal: 1, .. } => {}
        _ => panic!("admitted"),
    }
    assert!(k.discard(1, 1, ForwardError::Expired).is_ok() && k.awaiting_release(1) == Ok(1));
    assert!(k.discard(1, 1, ForwardError::Expired) == Err(RouteError::NotLive));
    assert!(k.discard(4, 1, ForwardError::Expired) == Err(RouteError::UnknownRoute));
}

#[test]
fn kernel_gate_latches_first_closure() {
    let mut k = kernel([descriptor(1, 10), descriptor(2, 20)]);
    assert!(k.gate(1) == Ok(RouteGate::Open) && k.closure(1) == Ok(None));
    assert!(
        k.close(
            1,
            RouteClosure::Tripped {
                monitor: 1,
                condition: 8
            }
        ) == Err(RouteError::UndeclaredClosure)
    );
    assert!(k.close(9, RouteClosure::Disabled) == Err(RouteError::UnknownRoute));
    assert!(
        k.close(
            2,
            RouteClosure::Tripped {
                monitor: 0,
                condition: 7
            }
        ) == Ok(RouteClosure::Tripped {
            monitor: 0,
            condition: 7
        })
    );
    assert!(
        k.close(2, RouteClosure::Disabled)
            == k.closure(2).map(|c| c.unwrap_or(RouteClosure::Disabled))
    );
    assert!(
        k.closure(2)
            == Ok(Some(RouteClosure::Tripped {
                monitor: 0,
                condition: 7
            }))
    );
    assert!(k.gate(2) == Ok(RouteGate::Closed) && k.gate(9) == Err(RouteError::UnknownRoute));
    assert!(matches!(
        k.ingest(
            &carrier(20, 0, CarrierBody::Absent),
            QueueCapacity::Available,
            None
        ),
        RouteAdmission::Refused {
            cause: ForwardError::Gated,
            ..
        }
    ));
}

#[test]
fn kernel_parks_and_evicts_oldest() {
    let mut k = kernel([descriptor(1, 10)]);
    let c = carrier(10, 0, CarrierBody::Absent);
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { ordinal: 0, .. }
    ));
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Parked { ordinal: 1, .. }
    ));
    assert!(k.retained(1) == Ok(2) && k.retained(2) == Err(RouteError::UnknownRoute));
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Full, None),
        RouteAdmission::Evicted {
            ordinal: 2,
            victim: 0,
            victim_cause: ForwardError::Full,
            ..
        }
    ));
    assert!(k.retained(1) == Ok(2) && k.awaiting_release(1) == Ok(1) && k.occupied(1) == Ok(3));
    assert!(matches!(
        k.losses(1),
        Ok(l) if l.count(ForwardError::Full) == 1
            && l.count(ForwardError::Expired) == 0
            && !l.has_overflowed(ForwardError::Full)
    ));
    assert_eq!(k.release(1, 0), Ok(()));
    assert_eq!(k.release(1, 0), Err(RouteError::NotAwaitingRelease));
    assert!(matches!(k.losses(1), Ok(l) if l.count(ForwardError::Full) == 1));
    let mut newest = descriptor(1, 10);
    newest.queue.overflow = OverflowStrategy::Newest;
    let mut k = kernel([newest]);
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
            cause: ForwardError::Full,
            ..
        }
    ));
    assert!(k.forwarded(1, 0).is_ok() && k.retained(1) == Ok(1));
    assert_eq!(k.release(1, 2), Ok(()));
    assert_eq!(k.release(1, 2), Err(RouteError::NotAwaitingRelease));
    assert!(matches!(
        k.losses(1),
        Ok(l) if l.count(ForwardError::Full) == 1
            && l.count(ForwardError::Expired) == 0
    ));
}

fn loss_buckets() -> [ForwardError; 14] {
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
        ForwardError::Failed { status: internal() },
    ]
}

fn loss_kernel() -> Kernel {
    let mut d = descriptor(1, 10);
    d.payload.encoding_filter = Some(EncodingFilter {
        filter: 6,
        accepted: [Some(1), None],
    });
    d.queue.retention = 1;
    kernel([d])
}

fn assert_losses(k: &Kernel, charged: Option<ForwardError>) -> Result<(), RouteError> {
    let losses = k.losses(1)?;
    for bucket in loss_buckets() {
        assert_eq!(
            losses.count(bucket),
            u32::from(charged == Some(bucket)),
            "{bucket:?}"
        );
        assert!(!losses.has_overflowed(bucket), "{bucket:?}");
    }
    Ok(())
}

#[test]
fn eviction_charges_only_the_victims_bucket() -> Result<(), RouteError> {
    let victim = carrier(10, 50, CarrierBody::Absent);
    let newcomer = carrier(10, 0, CarrierBody::Absent);
    for (wall, expected) in [
        (Some(1050), ForwardError::Full),
        (Some(1051), ForwardError::Expired),
        (None, ForwardError::ClockUnreadable),
    ] {
        let mut k = loss_kernel();
        assert!(matches!(
            k.ingest(&victim, QueueCapacity::Full, Some(1000)),
            RouteAdmission::Parked { ordinal: 0, .. }
        ));
        assert_losses(&k, None)?;
        assert!(matches!(
            k.ingest(&newcomer, QueueCapacity::Full, wall),
            RouteAdmission::Evicted {
                ordinal: 1, victim: 0, victim_cause, ..
            } if victim_cause == expected
        ));
        assert_losses(&k, Some(expected))?;
        k.release(1, 0)?;
        k.forwarded(1, 1)?;
        assert_losses(&k, Some(expected))?;
    }
    Ok(())
}

#[test]
fn loss_history() -> Result<(), RouteError> {
    let frame = carrier(10, 0, CarrierBody::Absent);
    for cause in loss_buckets() {
        let mut k = loss_kernel();
        assert!(matches!(
            k.ingest(&frame, QueueCapacity::Available, None),
            RouteAdmission::Admitted { ordinal: 0, .. }
        ));
        assert_losses(&k, None)?;
        k.forwarded(1, 0)?;
        assert_losses(&k, None)?;
        assert!(matches!(
            k.ingest(&frame, QueueCapacity::Available, None),
            RouteAdmission::Admitted { ordinal: 1, .. }
        ));
        k.discard(1, 1, cause)?;
        assert_losses(&k, Some(cause))?;
        assert_eq!(k.close(1, RouteClosure::Disabled)?, RouteClosure::Disabled);
        assert_losses(&k, Some(cause))?;
        k.release(1, 1)?;
        assert_losses(&k, Some(cause))?;
    }
    Ok(())
}

#[test]
fn kernel_settles_only_live_occurrences() {
    let mut k = kernel([descriptor(1, 10)]);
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
    assert!(k.forwarded(1, 0).is_ok() && k.occupied(1) == Ok(2) && k.retained(1) == Ok(1));
    assert!(k.forwarded(1, 0) == Err(RouteError::NotLive));
    assert!(k.discard(1, 0, ForwardError::Expired) == Err(RouteError::NotLive));
    assert!(k.forwarded(1, 9) == Err(RouteError::NotLive));
    assert!(k.occupied(1) == Ok(2) && k.retained(1) == Ok(1) && k.awaiting_release(1) == Ok(0));
    assert!(k.discard(1, 2, ForwardError::Expired).is_ok());
    assert!(k.discard(1, 2, ForwardError::Expired) == Err(RouteError::NotLive));
    assert!(k.forwarded(1, 2) == Err(RouteError::NotLive));
    assert!(matches!(k.losses(1), Ok(l) if l.count(ForwardError::Expired) == 1));
    assert!(k.occupied(1) == Ok(2) && k.awaiting_release(1) == Ok(1) && k.retained(1) == Ok(1));
    assert!(k.forwarded(1, 1).is_ok() && k.retained(1) == Ok(0) && k.occupied(1) == Ok(1));
    assert!(k.release(1, 2).is_ok() && k.occupied(1) == Ok(0));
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
    assert!(k.forwarded(1, 3) == Err(RouteError::NotLive));
    assert!(k.forwarded(1, 4).is_ok() && k.forwarded(1, 5).is_ok());
    assert!(k.occupied(1) == Ok(1) && k.awaiting_release(1) == Ok(1) && k.retained(1) == Ok(0));
}

#[test]
fn kernel_submit_custody_retries_and_exhaustion() -> Result<(), RouteError> {
    let mut k = kernel([descriptor(1, 10)]);
    let c = carrier(10, 50, serialized(4));
    assert!(matches!(
        k.ingest(&c, QueueCapacity::Available, Some(1000)),
        RouteAdmission::Admitted {
            route: 1,
            ordinal: 0,
            ..
        }
    ));
    assert_eq!(
        k.finish_submit(1, 0, &c, ForwardReport::Success, Some(1000)),
        Err(RouteError::NotInvoked)
    );
    assert!(matches!(
        k.start_submit(1, 0, &c, Some(1000))?,
        SubmitStart::Invoked { attempt: 0, .. }
    ));
    assert_eq!(
        k.start_submit(1, 0, &c, Some(1000)),
        Err(RouteError::AlreadyInvoked)
    );
    assert_eq!(
        k.finish_submit(
            1,
            0,
            &c,
            ForwardReport::Failure {
                status: unavailable()
            },
            Some(1000)
        )?,
        SubmitFinish::Retained
    );
    assert_eq!(k.retained(1)?, 1);
    assert_eq!(k.oldest_parked(1)?, Some(0));
    assert_eq!(k.parked_carrier(1, 0)?, Some(&c));
    assert!(matches!(
        k.start_submit(1, 0, &c, Some(1000))?,
        SubmitStart::Invoked { attempt: 1, .. }
    ));
    assert_eq!(k.oldest_parked(1)?, None);
    assert_eq!(
        k.finish_submit(
            1,
            0,
            &c,
            ForwardReport::Failure {
                status: unavailable()
            },
            Some(1000)
        )?,
        SubmitFinish::Discarded {
            cause: ForwardError::Failed {
                status: unavailable()
            }
        }
    );
    assert_eq!(k.awaiting_release(1)?, 1);
    k.release(1, 0)?;
    assert_eq!(k.occupied(1)?, 0);
    assert!(!k.has_internal_fault(1)?);
    Ok(())
}

#[test]
fn kernel_capacity_bounds_takes() {
    let mut d = descriptor(1, 10);
    d.queue.capacity = 2;
    let mut k = kernel([d]);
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
    let mut w = WorkerWatchdog::new([1, 2]);
    assert!(!w.is_exhausted() && w.charge(0).is_ok());
    assert!(w.charge(0) == Err(WatchdogError::BudgetSpent) && w.charge(1).is_ok());
    assert!(w.charge(1).is_ok() && w.is_exhausted());
    assert!(w.charge(1) == Err(WatchdogError::BudgetSpent) && w.spent(1) == Some(2));
    assert!(w.charge(2) == Err(WatchdogError::UnknownShare) && w.spent(2).is_none());
    w.rearm();
    assert!(w.spent(0) == Some(0) && !w.is_exhausted());
    assert!(WorkerWatchdog::new([0, 0]).is_exhausted());
}

#[test]
fn native_identity_enforces_no_transcoding_and_alignment() {
    let loan = CarrierBody::Loaned {
        representation: 9,
        extent: 8,
        initialized: 8,
    };
    let good_id = NativeIdentity {
        name: 9,
        encoding: 1,
        alignment: 8,
    };
    assert!(good_id == good_id);
    assert!(
        good_id
            != NativeIdentity {
                encoding: 2,
                ..good_id
            }
    );

    assert!(route(descriptor(1, 1)).check_body(&loan).is_ok());

    let mut bad_enc = descriptor(1, 1);
    bad_enc.path.egress_native = Some(NativeIdentity {
        encoding: 2,
        ..good_id
    });
    assert!(route(bad_enc).check_body(&loan) == Err(ForwardError::LoanRejected));

    let mut bad_align_diff = descriptor(1, 1);
    bad_align_diff.path.egress_native = Some(NativeIdentity {
        alignment: 16,
        ..good_id
    });
    assert!(route(bad_align_diff).check_body(&loan) == Err(ForwardError::LoanRejected));

    let zero_align = Some(NativeIdentity {
        alignment: 0,
        ..good_id
    });
    let mut bad_zero = descriptor(1, 1);
    bad_zero.payload.declared_native = zero_align;
    bad_zero.path.ingress_native = zero_align;
    bad_zero.path.egress_native = zero_align;
    assert!(route(bad_zero).check_body(&loan) == Err(ForwardError::LoanRejected));

    let mut undeclared = descriptor(1, 1);
    undeclared.payload.declared_native = None;
    assert!(route(undeclared).check_body(&loan) == Err(ForwardError::LoanRejected));

    let mut unbound = descriptor(1, 1);
    unbound.path.egress_native = None;
    let unbound_route = route(unbound);
    assert!(unbound_route.check_body(&loan) == Err(ForwardError::LoanRejected));
    assert!(unbound_route.check_body(&CarrierBody::Absent).is_ok());
    assert!(unbound_route.check_body(&serialized(8)).is_ok());

    let mut k_bad = kernel([descriptor(1, 10)]);
    let wrong_repr = carrier(
        10,
        0,
        CarrierBody::Loaned {
            representation: 99,
            extent: 8,
            initialized: 8,
        },
    );
    assert!(matches!(
        k_bad.ingest(&wrong_repr, QueueCapacity::Available, None),
        RouteAdmission::Refused {
            cause: ForwardError::LoanRejected,
            ..
        }
    ));
}

#[test]
fn ack_lost_does_not_retry_under_default_unavailable_policy() {
    let r = route(descriptor(1, 1));
    let lost_status = ForwardReport::AckLost
        .failure_status()
        .expect("AckLost decides a failure status");
    assert!(lost_status == refused(UCode::Unknown));
    assert!(
        retry_disposition(&r, submit(lost_status, true, 1))
            == ForwardDisposition::Discard {
                cause: ForwardError::Failed {
                    status: refused(UCode::Unknown)
                }
            }
    );
    let mut opt_in = descriptor(1, 1);
    opt_in.retry.transient = opt_in.retry.transient.including(UCode::Unknown);
    opt_in.retry.eligible = opt_in.retry.eligible.including(UCode::Unknown);
    assert!(
        retry_disposition(&route(opt_in), submit(lost_status, true, 1))
            == ForwardDisposition::Retain
    );
}
