// SPDX-License-Identifier: Apache-2.0
#![cfg(test)]

//! Compile-time and run-time contract of the public API. Every public type is
//! listed here by hand; add a new one in the same change that exports it.

use core::error::Error;
use core::fmt::{Debug, Display};
use core::hash::Hash;
use core::mem::size_of;
use up_core::profiles::CompactBus;
use up_core::{
    CommitExposure, EncodingId, LeaseEvidence, LoanAccessClass, RefusalCode, TopicAddress,
    UAttributesRef, UCode, UStatusCode, UUri, UUID,
};
use up_streamer_core::{
    AttemptKey, CarrierBody, CarrierLeg, CarrierPlacement, CoverageChange, DrainError,
    DrainSummary, DriverError, EncodingFilter, FailedSubmit, ForwardAttempt, ForwardDisposition,
    ForwardDriver, ForwardError, ForwardQueue, ForwardReport, ForwardRoute, ForwardStep,
    ForwardingBinding, LeaseOp, LoanAccess, LossCounters, MetadataEvidence, MetadataSource,
    NativeIdentity, OpaqueCarrier, OverflowStrategy, PayloadPolicy, ProtectionClaim, QueueCapacity,
    QueueError, QueuePolicy, ReleaseFailure, ReservationError, RetryCodes, RetryPolicy,
    ReverseReservation, RouteAdmission, RouteClosure, RouteConfigError, RouteDescriptor,
    RouteError, RouteGate, RouteLimits, RoutePath, SettlementState, StepFault, StepOutcome,
    SubmitFinish, SubmitStart, UStreamerKernel, ValidatedStreamerConfig, WatchdogError,
    WorkerWatchdog,
};

/// Fails to compile unless each type meets every listed bound.
macro_rules! assert_impl {
    ($($ty:ty),+ $(,)? => $($bound:tt)+) => {
        const _: () = {
            const fn check<T: $($bound)+>() {}
            $(check::<$ty>();)+
        };
    };
}

/// Fails to compile (E0283 or E0790) if a type implements the trait: two
/// blanket impls then apply and `_` is ambiguous.
macro_rules! assert_not_impl {
    ($($ty:ty),+ $(,)? => $bound:path) => {
        $(const _: () = {
            trait Ambiguous<Tag> {
                fn check() {}
            }
            struct Implemented;
            impl<T: ?Sized> Ambiguous<()> for T {}
            impl<T: ?Sized + $bound> Ambiguous<Implemented> for T {}
            let _ = <$ty as Ambiguous<_>>::check;
        };)+
    };
}

/// Fails to compile unless each type is `Copy` and no larger than the budget.
macro_rules! assert_small_copy {
    ($($ty:ty),+ $(,)? => $max_bytes:expr) => {
        const _: () = {
            const fn check<T: Copy>() {
                assert!(size_of::<T>() <= $max_bytes);
            }
            $(check::<$ty>();)+
        };
    };
}

type Config = ValidatedStreamerConfig<2, 8, 4, 2, 2>;
type Kernel = UStreamerKernel<2, 8, 4, 2, 2>;
type SampleDriver<'a> = ForwardDriver<'a, CompactBus<2, 64>, CompactBus<2, 64>, 2, 8, 4, 2, 2>;

// Every public type.
assert_impl!(
    AttemptKey, CarrierBody, CarrierLeg, CarrierPlacement, CoverageChange, DrainError,
    DrainSummary, DriverError, EncodingFilter<2>, FailedSubmit, ForwardAttempt, ForwardDisposition,
    ForwardError, ForwardQueue<4>, ForwardReport, ForwardRoute<2, 2>, ForwardStep,
    ForwardingBinding, LeaseOp, LoanAccess, LossCounters, MetadataEvidence, MetadataSource,
    NativeIdentity, OpaqueCarrier, OverflowStrategy, PayloadPolicy<2>, ProtectionClaim,
    QueueCapacity, QueueError, QueuePolicy, ReleaseFailure, ReservationError, RetryCodes,
    RetryPolicy, ReverseReservation, RouteAdmission, RouteClosure, RouteConfigError,
    RouteDescriptor<2, 2>, RouteError, RouteGate, RouteLimits, RoutePath, SettlementState,
    StepFault, StepOutcome, SubmitFinish, SubmitStart, Kernel, Config, WatchdogError,
    WorkerWatchdog<2>
    => Send + Sync + Debug + PartialEq + Eq
);
assert_impl!(SampleDriver<'_> => Send + Sync + Debug);
assert_impl!(AttemptKey => Hash + Ord);
assert_impl!(
    DrainError, DriverError, ForwardError, QueueError, ReleaseFailure, ReservationError,
    RouteConfigError, RouteError, StepFault, WatchdogError
    => Display + Error + Hash + Send + Sync + 'static
);
assert_impl!(LeaseOp, StepOutcome => Hash);
assert_impl!(
    EncodingFilter<2>, OpaqueCarrier, PayloadPolicy<2>, RouteDescriptor<2, 2>, ForwardRoute<2, 2>
    => Clone
);
assert_impl!(Config, DrainSummary, LossCounters, RetryCodes => Default);

// Values and small enums.
assert_small_copy!(
    AttemptKey, CarrierBody, CarrierLeg, CarrierPlacement, CoverageChange, DrainSummary,
    DriverError, FailedSubmit, ForwardAttempt, ForwardDisposition, ForwardError, ForwardReport,
    ForwardStep, ForwardingBinding, LeaseOp, LoanAccess, MetadataEvidence, MetadataSource,
    NativeIdentity, OverflowStrategy, ProtectionClaim, QueueCapacity, QueueError, QueuePolicy,
    ReleaseFailure, ReservationError, RetryCodes, RetryPolicy, RouteAdmission, RouteClosure,
    RouteConfigError, RouteError, RouteGate, RouteLimits, RoutePath, SettlementState, StepFault,
    StepOutcome, SubmitFinish, SubmitStart, WatchdogError
    => 64
);
assert_small_copy!(DrainError => 128);

// `OpaqueCarrier` owns a concrete `UUri` (`140 B`), so it is `Clone` and not `Copy`.
assert_not_impl!(OpaqueCarrier => Copy);

// State machines: a copy could settle, release or grant the same thing twice.
assert_not_impl!(
    Kernel, Config, ForwardQueue<4>, LossCounters, ReverseReservation, WorkerWatchdog<2>,
    SampleDriver<'_>
    => Copy
);
assert_not_impl!(
    Kernel, Config, ForwardQueue<4>, LossCounters, ReverseReservation, WorkerWatchdog<2>,
    SampleDriver<'_>
    => Clone
);
// Containers sized by the caller are never copied by an assignment.
assert_not_impl!(
    EncodingFilter<2>, PayloadPolicy<2>, RouteDescriptor<2, 2>, ForwardRoute<2, 2> => Copy
);

// Release and submit custody: every transition names an ordinal.
const _: fn(&mut Kernel, u32, u64) -> Result<(), RouteError> = Kernel::release;
const _: fn(&mut Kernel, u32, u64) -> Result<(), RouteError> = Kernel::forwarded;
const _: fn(&mut Kernel, u32, u64, ForwardError) -> Result<(), RouteError> = Kernel::discard;
type StartSubmitFn =
    fn(&mut Kernel, u32, u64, &OpaqueCarrier, Option<u64>) -> Result<SubmitStart, RouteError>;
type FinishSubmitFn = fn(
    &mut Kernel,
    u32,
    u64,
    &OpaqueCarrier,
    ForwardReport,
    Option<u64>,
) -> Result<SubmitFinish, RouteError>;
const _: StartSubmitFn = Kernel::start_submit;
const _: FinishSubmitFn = Kernel::finish_submit;
const _: fn(&mut ReverseReservation, u64) -> Result<(), ReservationError> =
    ReverseReservation::release;
// Views borrow the container instead of copying out of it.
const _: for<'a> fn(&'a Kernel, u32) -> Result<&'a LossCounters, RouteError> = Kernel::losses;
const _: for<'a> fn(&'a Kernel, u32) -> Option<&'a ForwardRoute<2, 2>> = Kernel::route;
const _: for<'a> fn(&'a Kernel, u32, u64) -> Result<Option<&'a OpaqueCarrier>, RouteError> =
    Kernel::parked_carrier;
const _: for<'a> fn(&'a ForwardQueue<4>, u64) -> Option<&'a OpaqueCarrier> = ForwardQueue::carrier;
// Latch observers.
const _: fn(&Kernel) -> bool = Kernel::unreserved_has_overflowed;
const _: fn(&Kernel, u32) -> Result<bool, RouteError> = Kernel::has_internal_fault;
// Checks report the cause as an `Err`.
const _: fn(&OpaqueCarrier, Option<u64>) -> Result<(), ForwardError> = OpaqueCarrier::check_expiry;
const _: fn(&ForwardRoute<2, 2>, &OpaqueCarrier) -> Result<(), ForwardError> =
    ForwardRoute::check_limits;

fn topic(service: u16) -> UUri {
    UUri::local(service, 1, 1, 0x8001).expect("concrete topic")
}

fn carrier(service: u16, body: CarrierBody) -> Result<OpaqueCarrier, ForwardError> {
    let source = topic(service);
    let mut attrs = UAttributesRef::publish(
        UUID::from_words(1000 << 16 | 0x7000, 1 << 63),
        TopicAddress::new(&source).expect("topic"),
    )
    .expect("valid id");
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
            let len = u32::try_from(length).expect("u32");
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
            let ext = u32::try_from(extent).expect("u32");
            let init = u32::try_from(initialized).expect("u32");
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
    OpaqueCarrier::from_ingress(&attrs, &source, payload_len, native_repr, lease, evidence)
}

fn route(id: u32, service: u16, retention: usize, capacity: usize) -> RouteDescriptor<2, 2> {
    RouteDescriptor {
        id,
        source: topic(service),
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
            encoding_filter: Some(EncodingFilter {
                filter: 6,
                accepted: [Some(2), None],
            }),
        },
        limits: RouteLimits {
            max_payload: 64,
            max_token: 8,
            envelope_fields: 12,
        },
        retry: RetryPolicy {
            retries: 1,
            transient: RetryCodes::new(),
            eligible: RetryCodes::new(),
        },
        queue: QueuePolicy {
            retention,
            capacity,
            overflow: OverflowStrategy::Oldest,
        },
        monitors: [Some(7), None],
    }
}

/// Two equal kernels after the same history: ordinal 0 live and parked,
/// 1 discarded, 2 forwarded.
fn kernel() -> Result<Kernel, Box<dyn Error>> {
    let mut config = Config::new();
    config.add_route(route(1, 10, 2, 8))?;
    config.add_route(route(2, 20, 2, 8))?;
    let mut kernel = Kernel::new(config);
    let frame = carrier(10, CarrierBody::Absent)?;
    let _ = kernel.ingest(&frame, QueueCapacity::Full, None);
    let _ = kernel.ingest(&frame, QueueCapacity::Available, None);
    let _ = kernel.ingest(&frame, QueueCapacity::Available, None);
    kernel.discard(1, 1, ForwardError::Expired)?;
    kernel.forwarded(1, 2)?;
    Ok(kernel)
}

/// Every refused transition leaves the whole kernel equal to an untouched one.
#[test]
fn refused_transitions_change_nothing() -> Result<(), Box<dyn Error>> {
    let untouched = kernel()?;
    let mut k = kernel()?;
    let frame = carrier(10, CarrierBody::Absent)?;
    assert_eq!(k, untouched);
    // Only ordinal 1 awaits release: 0 is live, 2 was forwarded, 3 never taken.
    for ordinal in [0, 2, 3, u64::MAX] {
        assert_eq!(k.release(1, ordinal), Err(RouteError::NotAwaitingRelease));
    }
    // Only ordinal 0 is live, and it is parked (not invoked).
    assert_eq!(
        k.finish_submit(1, 0, &frame, ForwardReport::Success, None),
        Err(RouteError::NotInvoked)
    );
    for ordinal in [1, 2, 3, u64::MAX] {
        assert_eq!(k.forwarded(1, ordinal), Err(RouteError::NotLive));
        assert_eq!(
            k.start_submit(1, ordinal, &frame, None),
            Err(RouteError::NotLive)
        );
        assert_eq!(
            k.finish_submit(1, ordinal, &frame, ForwardReport::Success, None),
            Err(RouteError::NotLive)
        );
        let discarded = k.discard(1, ordinal, ForwardError::Expired);
        assert_eq!(discarded, Err(RouteError::NotLive));
    }
    // The ordinals of one route mean nothing on another.
    assert_eq!(k.release(2, 1), Err(RouteError::NotAwaitingRelease));
    assert_eq!(k.release(3, 1), Err(RouteError::UnknownRoute));
    assert_eq!(k.forwarded(3, 0), Err(RouteError::UnknownRoute));
    assert_eq!(
        k.start_submit(3, 0, &frame, None),
        Err(RouteError::UnknownRoute)
    );
    assert_eq!(
        k.finish_submit(3, 0, &frame, ForwardReport::Success, None),
        Err(RouteError::UnknownRoute)
    );
    assert_eq!(
        k.discard(1, 0, ForwardError::EncodingDenied { filter: 7 }),
        Err(RouteError::ForeignCause)
    );
    let undeclared = RouteClosure::Tripped {
        monitor: 1,
        condition: 7,
    };
    assert_eq!(k.close(1, undeclared), Err(RouteError::UndeclaredClosure));
    assert_eq!(k, untouched);

    k.release(1, 1)?;
    assert_ne!(k, untouched);
    let released = k.release(1, 1);
    assert_eq!(released, Err(RouteError::NotAwaitingRelease));
    assert_eq!((k.occupied(1)?, k.awaiting_release(1)?), (1, 0));
    Ok(())
}

/// Every bound names itself, and a refused route leaves the deployment as it was.
#[test]
fn refused_routes_change_nothing() -> Result<(), Box<dyn Error>> {
    let deploy = || -> Result<Config, RouteConfigError> {
        let mut config = Config::new();
        config.add_route(route(1, 10, 4, 8))?;
        Ok(config)
    };
    let untouched = deploy()?;
    let mut config = deploy()?;
    let mut wildcard_route = route(2, 20, 4, 8);
    wildcard_route.source = UUri::any();
    for (descriptor, error) in [
        (
            route(2, 20, 4, 3),
            RouteConfigError::RetentionExceedsCapacity,
        ),
        (wildcard_route, RouteConfigError::InvalidSource),
        (
            route(2, 20, 5, 8),
            RouteConfigError::RetentionExceedsStorage,
        ),
        (route(2, 20, 4, 9), RouteConfigError::CapacityExceedsStorage),
        (route(1, 20, 4, 8), RouteConfigError::DuplicateId),
        (route(2, 10, 4, 8), RouteConfigError::DuplicateSource),
    ] {
        assert_eq!(config.add_route(descriptor), Err(error));
        assert_eq!(config, untouched);
    }
    config.add_route(route(2, 20, 4, 8))?;
    let full = config.add_route(route(3, 30, 4, 8));
    assert_eq!(full, Err(RouteConfigError::DeploymentFull));
    Ok(())
}

/// Capacities are the caller's choice, for every container.
#[test]
fn capacity_is_the_callers_choice() -> Result<(), Box<dyn Error>> {
    fn at<const R: usize>() -> Result<(), Box<dyn Error>> {
        let frame = carrier(1, CarrierBody::Absent)?;
        let mut queue = ForwardQueue::<R>::new(R)?;
        for ordinal in 0..u64::try_from(R)? {
            queue.park(ordinal, &frame)?;
        }
        assert_eq!(queue.len(), R);
        assert_eq!(queue.park(u64::MAX, &frame), Err(QueueError::Full));
        assert_eq!(queue.oldest_parked(), (R > 0).then_some(0));
        assert_eq!(
            ForwardQueue::<R>::new(R.saturating_add(1)).err(),
            Some(RouteConfigError::RetentionExceedsStorage)
        );
        let mut pass = WorkerWatchdog::new([1; R]);
        for share in 0..R {
            pass.charge(share)?;
        }
        assert!(pass.is_exhausted());
        assert_eq!(pass.charge(R), Err(WatchdogError::UnknownShare));
        Ok(())
    }
    at::<0>()?;
    at::<1>()?;
    at::<7>()?;
    at::<33>()
}

/// A retry set holds any number of codes, with no sentinel for "fewer".
#[test]
fn retry_codes_hold_every_code() {
    let all: Vec<UCode> = (0..=16).filter_map(UCode::from_i32).collect();
    assert_eq!(all.len(), 17);
    let mut full = RetryCodes::new();
    for (index, code) in all.iter().enumerate() {
        assert!(!full.contains(*code));
        full = full.including(*code);
        for (other, member) in all.iter().enumerate() {
            assert_eq!(full.contains(*member), other <= index);
        }
    }
    assert_eq!(full.including(UCode::Ok), full);
}

fn assert_text<T: Display + Error>(errors: &[T]) {
    for (index, error) in errors.iter().enumerate() {
        let text = error.to_string();
        assert!(!text.is_empty());
        let earlier = errors.iter().take(index);
        assert!(earlier.into_iter().all(|e| e.to_string() != text));
    }
}

#[test]
fn errors_display_distinct_text() {
    assert_text(&[
        RouteConfigError::RetentionExceedsCapacity,
        RouteConfigError::SparseMonitors,
        RouteConfigError::InvalidSource,
        RouteConfigError::RetentionExceedsStorage,
        RouteConfigError::CapacityExceedsStorage,
        RouteConfigError::DuplicateId,
        RouteConfigError::DuplicateSource,
        RouteConfigError::DeploymentFull,
    ]);
    assert_text(&[
        RouteError::UnknownRoute,
        RouteError::UndeclaredClosure,
        RouteError::NotLive,
        RouteError::NotAwaitingRelease,
        RouteError::ForeignCause,
        RouteError::AlreadyInvoked,
        RouteError::NotInvoked,
    ]);
    assert_text(&[
        StepFault::IngressPoll(UStatusCode::UNAVAILABLE),
        StepFault::IngressInspect(UStatusCode::FAILED_PRECONDITION),
        StepFault::IngressInspectAfterAdmission {
            route: 1,
            ordinal: 0,
            attempts: 1,
            status: UStatusCode::FAILED_PRECONDITION,
        },
        StepFault::IngressRead {
            route: 1,
            ordinal: 0,
            attempts: 1,
            status: UStatusCode::UNAVAILABLE,
        },
        StepFault::Kernel(RouteError::UnknownRoute),
        StepFault::RouteMismatch {
            expected: 1,
            actual: 2,
        },
        StepFault::UnexpectedKernelState,
        StepFault::EgressAbort {
            route: 1,
            ordinal: 0,
            attempts: 1,
            status: UStatusCode::INTERNAL,
            exposure: CommitExposure::NotExposed,
        },
        StepFault::ForeignToken {
            op: LeaseOp::EgressCommit,
            status: UStatusCode::FAILED_PRECONDITION,
            exposure: CommitExposure::NotExposed,
        },
    ]);
    assert_text(&[
        ReleaseFailure {
            status: UStatusCode::INTERNAL,
            exposure: CommitExposure::NotExposed,
            returned_foreign_token: false,
        },
        ReleaseFailure {
            status: UStatusCode::FAILED_PRECONDITION,
            exposure: CommitExposure::NotExposed,
            returned_foreign_token: true,
        },
    ]);
    assert_text(&[
        DriverError::Step(StepFault::IngressPoll(UStatusCode::UNAVAILABLE)),
        DriverError::Step(StepFault::IngressInspect(UStatusCode::FAILED_PRECONDITION)),
        DriverError::Step(StepFault::Kernel(RouteError::UnknownRoute)),
        DriverError::IngressRelease {
            step: Ok(StepOutcome::Unreserved),
            release: ReleaseFailure {
                status: UStatusCode::INTERNAL,
                exposure: CommitExposure::NotExposed,
                returned_foreign_token: false,
            },
        },
        DriverError::IngressRelease {
            step: Ok(StepOutcome::DeferredLost { route: 1 }),
            release: ReleaseFailure {
                status: UStatusCode::INTERNAL,
                exposure: CommitExposure::NotExposed,
                returned_foreign_token: false,
            },
        },
    ]);
    assert_text(&[
        DrainError {
            summary: DrainSummary::default(),
            error: DriverError::Step(StepFault::IngressPoll(UStatusCode::UNAVAILABLE)),
        },
        DrainError {
            summary: DrainSummary {
                processed: 1,
                forwarded: 1,
                uncertain_commits: 0,
                deferred_lost: 0,
                not_forwarded: 0,
            },
            error: DriverError::Step(StepFault::IngressPoll(UStatusCode::UNAVAILABLE)),
        },
    ]);
    assert_text(&[QueueError::Full, QueueError::NotRetained]);
    assert_text(&[ReservationError::Occupied, ReservationError::NotOwner]);
    assert_text(&[WatchdogError::UnknownShare, WatchdogError::BudgetSpent]);
    assert_text(&[
        ForwardError::Malformed,
        ForwardError::Expired,
        ForwardError::ClockUnreadable,
        ForwardError::Gated,
        ForwardError::Unreserved,
        ForwardError::LoanRejected,
        ForwardError::MetadataUnsupported,
        ForwardError::PayloadTooLarge,
        ForwardError::TokenTooLong,
        ForwardError::EnvelopeUnrepresentable,
        ForwardError::RouteUnauthorized,
        ForwardError::Full,
        ForwardError::EncodingDenied { filter: 6 },
        ForwardError::EncodingDenied { filter: u32::MAX },
    ]);
    let denied = ForwardError::EncodingDenied { filter: 6 };
    assert_eq!(
        denied.to_string(),
        "encoding filter 6 denies the representation"
    );
}

/// The status of a send failure is part of its text and is never success.
#[test]
fn send_failures_keep_their_status() {
    assert_eq!(RefusalCode::from_code(UCode::Ok), None);
    let mut errors = Vec::new();
    for code in [
        UCode::NotFound,
        UCode::Unavailable,
        UCode::FailedPrecondition,
    ] {
        if let Some(status) = RefusalCode::from_code(code) {
            for error in [
                ForwardError::Failed { status },
                ForwardError::RetentionFull { status },
                ForwardError::GatedFailed { status },
            ] {
                assert!(error.to_string().ends_with(code.as_str()));
                errors.push(error);
            }
        }
    }
    assert_eq!(errors.len(), 9);
    assert_text(&errors);
}
