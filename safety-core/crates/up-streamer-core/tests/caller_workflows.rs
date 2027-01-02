// SPDX-License-Identifier: Apache-2.0
#![cfg(test)]

//! Downstream caller workflows, with public imports only: normal use, a
//! refusal then a retry, capacities other than the default, an absent against
//! an empty payload, downstream composition, and monitor setup.

use core::error::Error;
use std::collections::{BTreeMap, HashMap};
use up_core::{
    EncodingId, LeaseEvidence, LoanAccessClass, RefusalCode, TopicAddress, UAttributesRef, UCode,
    UUri, UUID,
};
use up_streamer_core::{
    failure_disposition, AttemptKey, CarrierBody, CarrierLeg, CoverageChange, EncodingFilter,
    FailedSubmit, ForwardAttempt, ForwardDisposition, ForwardError, ForwardReport, ForwardRoute,
    LoanAccess, LossCounters, MetadataEvidence, OpaqueCarrier, OverflowStrategy, PayloadPolicy,
    ProtectionClaim, QueueCapacity, QueuePolicy, RetryCodes, RetryPolicy, RouteAdmission,
    RouteClosure, RouteConfigError, RouteDescriptor, RouteError, RouteGate, RouteLimits, RoutePath,
    SubmitFinish, SubmitStart, UStreamerKernel, ValidatedStreamerConfig, WorkerWatchdog,
};

fn topic(service: u16) -> UUri {
    UUri::local(service, 1, 1, 0x8001).expect("concrete topic")
}

fn descriptor<const M: usize, const E: usize>(
    id: u32,
    source: UUri,
    retention: usize,
    capacity: usize,
) -> RouteDescriptor<M, E> {
    let transient = RetryCodes::new().including(UCode::Unavailable);
    RouteDescriptor {
        id,
        source,
        path: RoutePath {
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: None,
            egress_native: None,
            loan_access: LoanAccess::Held,
            output_layout: 0,
        },
        payload: PayloadPolicy {
            declared_native: None,
            encoding_filter: None,
        },
        limits: RouteLimits {
            max_payload: 64,
            max_token: 8,
            envelope_fields: 12,
        },
        retry: RetryPolicy {
            retries: 1,
            transient,
            eligible: transient,
        },
        queue: QueuePolicy {
            retention,
            capacity,
            overflow: OverflowStrategy::Oldest,
        },
        monitors: [None; M],
    }
}

fn frame(source: &UUri, body: CarrierBody) -> Result<OpaqueCarrier, ForwardError> {
    let id = UUID::from_words(1000 << 16 | 0x7000, 1 << 63);
    let mut attrs = UAttributesRef::publish(id, TopicAddress::new(source).expect("topic"))
        .expect("valid id")
        .with_ttl(50);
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
    let evidence =
        MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed);
    OpaqueCarrier::from_ingress(&attrs, source, payload_len, native_repr, lease, evidence)
}

/// Caller 1: route one frame from ingress to a settled transfer via kernel custody.
#[test]
fn normal_use() -> Result<(), Box<dyn Error>> {
    let src = topic(10);
    let mut config = ValidatedStreamerConfig::<2, 8, 4, 1, 1>::new();
    config.add_route(descriptor(1, src.clone(), 2, 8))?;
    let mut kernel = UStreamerKernel::new(config);
    let frame = frame(&src, CarrierBody::Absent)?;
    let taken = kernel.ingest(&frame, QueueCapacity::Available, Some(1000));
    let RouteAdmission::Admitted { route, ordinal, .. } = taken else {
        return Err(format!("{taken:?}").into());
    };
    assert!(matches!(
        kernel.start_submit(route, ordinal, &frame, Some(1000))?,
        SubmitStart::Invoked { attempt: 0, .. }
    ));
    assert_eq!(
        kernel.finish_submit(route, ordinal, &frame, ForwardReport::Success, Some(1000))?,
        SubmitFinish::Forwarded
    );
    assert_eq!(kernel.occupied(route)?, 0);
    Ok(())
}

/// Caller 2: two discards, a stale and a wrong ordinal, then the right ones.
#[test]
fn refusal_then_retry() -> Result<(), Box<dyn Error>> {
    let src1 = topic(10);
    let src2 = topic(20);
    let mut config = ValidatedStreamerConfig::<2, 8, 4, 1, 1>::new();
    config.add_route(descriptor(1, src1.clone(), 2, 8))?;
    let too_wide = config.add_route(descriptor(2, src2.clone(), 2, 9));
    assert_eq!(too_wide, Err(RouteConfigError::CapacityExceedsStorage));
    config.add_route(descriptor(2, src2, 2, 8))?;

    let mut kernel = UStreamerKernel::new(config);
    let frame = frame(&src1, CarrierBody::Absent)?;
    for _ in 0..3 {
        let _ = kernel.ingest(&frame, QueueCapacity::Available, Some(1000));
    }
    kernel.discard(1, 0, ForwardError::Expired)?;
    kernel.discard(1, 2, ForwardError::Expired)?;

    // Ordinal 1 is live, 2 of route 2 was never taken, 9 does not exist.
    assert_eq!(kernel.release(1, 1), Err(RouteError::NotAwaitingRelease));
    assert_eq!(kernel.release(2, 2), Err(RouteError::NotAwaitingRelease));
    assert_eq!(kernel.release(1, 9), Err(RouteError::NotAwaitingRelease));
    assert_eq!(
        (kernel.occupied(1)?, kernel.awaiting_release(1)?),
        (3, 2),
        "a refused release changes nothing"
    );
    kernel.release(1, 2)?;
    // A second release of 2 must not release 0.
    assert_eq!(kernel.release(1, 2), Err(RouteError::NotAwaitingRelease));
    assert_eq!(kernel.awaiting_release(1)?, 1);
    kernel.release(1, 0)?;
    assert_eq!((kernel.occupied(1)?, kernel.awaiting_release(1)?), (1, 0));
    Ok(())
}

/// Caller 3: capacities the parent slice could not express, and zero.
#[test]
fn other_capacities() -> Result<(), Box<dyn Error>> {
    // Five routes, forty slots, twenty retained, three monitors, four encodings.
    let mut config = ValidatedStreamerConfig::<5, 40, 20, 3, 4>::new();
    for id in 0..5u16 {
        let mut route = descriptor(u32::from(id), topic(id + 10), 20, 40);
        route.monitors = [Some(7), Some(8), Some(9)];
        route.payload.encoding_filter = Some(EncodingFilter {
            filter: 1,
            accepted: [Some(1), Some(2), Some(3), Some(4)],
        });
        config.add_route(route)?;
    }
    assert_eq!(
        config.add_route(descriptor(9, topic(9), 0, 1)),
        Err(RouteConfigError::DeploymentFull)
    );
    let mut kernel = UStreamerKernel::new(config);
    let src14 = topic(14);
    let frame = frame(&src14, CarrierBody::Absent)?;
    for _ in 0..40 {
        let _ = kernel.ingest(&frame, QueueCapacity::Full, Some(1000));
    }
    assert_eq!((kernel.retained(4)?, kernel.occupied(4)?), (20, 40));
    let next = kernel.ingest(&frame, QueueCapacity::Full, Some(1000));
    assert_eq!(next, RouteAdmission::Deferred { route: 4 });

    // Pass-through: no retention, no monitor, no filter.
    let mut config = ValidatedStreamerConfig::<1, 1, 0, 0, 0>::new();
    config.add_route(descriptor(1, src14, 0, 1))?;
    let mut kernel = UStreamerKernel::new(config);
    let refused = kernel.ingest(&frame, QueueCapacity::Full, Some(1000));
    assert!(matches!(
        refused,
        RouteAdmission::Refused {
            ordinal: 0,
            cause: ForwardError::Full,
            ..
        }
    ));

    // No route at all.
    let mut idle = UStreamerKernel::new(ValidatedStreamerConfig::<0, 0, 0, 0, 0>::new());
    let unreserved = idle.ingest(&frame, QueueCapacity::Available, None);
    assert_eq!(
        (unreserved, idle.unreserved()),
        (RouteAdmission::Unreserved, 1)
    );

    let mut pass = WorkerWatchdog::new([1; 5]);
    for share in 0..5 {
        pass.charge(share)?;
    }
    assert!(pass.is_exhausted() && WorkerWatchdog::new([]).is_exhausted());
    Ok(())
}

/// Caller 4: an absent payload is not an empty one.
#[test]
fn absent_is_not_empty() -> Result<(), Box<dyn Error>> {
    let src = topic(10);
    let empty = CarrierBody::Serialized {
        encoding: 1,
        length: 0,
    };
    let mut config = ValidatedStreamerConfig::<1, 4, 1, 0, 1>::new();
    config.add_route(descriptor(1, src.clone(), 1, 4))?;
    let mut kernel = UStreamerKernel::new(config);
    let mut copies = Vec::new();
    for body in [CarrierBody::Absent, empty] {
        let frame = frame(&src, body)?;
        assert_eq!((frame.body(), frame.body().size()), (body, 0));
        match kernel.ingest(&frame, QueueCapacity::Available, Some(1000)) {
            RouteAdmission::Admitted { placement, .. } => copies.push(placement.copies),
            other => return Err(format!("{other:?}").into()),
        }
    }
    assert_eq!(copies, [0, 1], "an empty payload is still placed");
    Ok(())
}

/// A view a downstream crate returns from its own function.
fn losses_of<const N: usize, const S: usize, const R: usize>(
    kernel: &UStreamerKernel<N, S, R, 0, 1>,
    route: u32,
) -> Result<&LossCounters, RouteError> {
    kernel.losses(route)
}

/// Caller 5: `?` across error types, map keys and a returned view.
#[test]
fn downstream_composition() -> Result<(), Box<dyn Error>> {
    let src = topic(10);
    let mut config = ValidatedStreamerConfig::<1, 4, 1, 0, 1>::new();
    config.add_route(descriptor(1, src.clone(), 1, 4))?;
    let route = config.route(1).ok_or(RouteError::UnknownRoute)?.clone();
    let mut kernel = UStreamerKernel::new(config);
    let frame = frame(&src, CarrierBody::Absent)?;
    let _ = kernel.ingest(&frame, QueueCapacity::Available, Some(1000));

    let mut loans: HashMap<AttemptKey, &str> = HashMap::new();
    let mut order: BTreeMap<AttemptKey, u8> = BTreeMap::new();
    for attempt in 0..2 {
        let plan = ForwardAttempt::plan(&route, 0, attempt, &frame.body());
        let key = plan.loan.ok_or("slot leg must plan a loan generation")?;
        loans.insert(key, "loan");
        order.insert(key, plan.copies);
    }
    assert_eq!((loans.len(), order.len()), (2, 2));

    let status = ForwardReport::AckLost
        .failure_status()
        .ok_or("a lost acknowledgment decides a failure")?;
    assert_eq!(Some(status), RefusalCode::from_code(UCode::Unknown));
    let submit = FailedSubmit {
        status,
        has_room: false,
        fuel: 1,
    };
    let decision = failure_disposition(&route, &frame, RouteGate::Open, Some(1000), submit);
    let ForwardDisposition::Discard { cause } = decision else {
        return Err(format!("expected Discard disposition, got {decision:?}").into());
    };
    kernel.discard(1, 0, cause)?;
    assert_eq!(losses_of(&kernel, 1)?.count(cause), 1);
    assert_eq!(cause.to_string(), "next hop failed: UNKNOWN");
    kernel.release(1, 0)?;
    let refused: Box<dyn Error> = match kernel.release(1, 0) {
        Ok(()) => return Err("ordinal 0 was released twice".into()),
        Err(error) => error.into(),
    };
    assert_eq!(
        refused.to_string(),
        "the ordinal holds no storage awaiting release"
    );
    Ok(())
}

#[test]
fn monitor_setup_preserves_indices_and_rejects_gaps() -> Result<(), Box<dyn Error>> {
    for mask in 0..8 {
        let mut cfg = ValidatedStreamerConfig::<1, 3, 1, 3, 0>::new();
        let mut d = descriptor::<3, 0>(7, topic(10), 1, 3);
        d.monitors = [
            (mask & 1 != 0).then_some(41),
            (mask & 2 != 0).then_some(42),
            (mask & 4 != 0).then_some(43),
        ];
        let mut expected = d.monitors;
        if matches!(mask, 0 | 1 | 3 | 7) {
            assert!(ForwardRoute::new(d.clone()).is_ok());
            cfg.add_route(d)?;
        } else {
            assert_eq!(
                ForwardRoute::new(d.clone()),
                Err(RouteConfigError::SparseMonitors)
            );
            assert_eq!(
                cfg.add_route(d.clone()),
                Err(RouteConfigError::SparseMonitors)
            );
            assert_eq!(cfg, ValidatedStreamerConfig::new());
            expected = [Some(41), Some(42), None];
            d.monitors = expected;
            cfg.add_route(d)?;
        }
        let mut k = UStreamerKernel::new(cfg);
        for (monitor, condition) in [41, 42, 43].into_iter().enumerate().rev() {
            let closure = RouteClosure::Tripped { monitor, condition };
            if expected.contains(&Some(condition)) {
                assert_eq!(k.close(7, closure), Ok(closure));
                break;
            }
            assert_eq!(k.close(7, closure), Err(RouteError::UndeclaredClosure));
        }
    }
    let mut cfg = ValidatedStreamerConfig::<1, 3, 1, 0, 0>::new();
    cfg.add_route(descriptor(7, topic(10), 1, 3))?;
    let mut k = UStreamerKernel::new(cfg);
    assert_eq!(
        k.close(
            7,
            RouteClosure::Tripped {
                monitor: 0,
                condition: 42
            }
        ),
        Err(RouteError::UndeclaredClosure)
    );
    Ok(())
}
