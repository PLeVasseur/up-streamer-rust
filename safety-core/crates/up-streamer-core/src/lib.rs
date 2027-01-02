// SPDX-License-Identifier: Apache-2.0

//! Opaque, allocation-free uProtocol Streamer routing kernel and generic
//! safety forwarding driver.
//!
//! The kernel never decodes, transcodes or copies payload bytes. Ingress
//! frames are described exclusively through [`OpaqueCarrier::from_ingress`]
//! from borrowed [`up_core::UAttributesRef`], the route's concrete
//! [`up_core::UUri`], forwarded payload length, per-arrival
//! [`up_core::LeaseEvidence`], and checked [`MetadataEvidence`]. The generic
//! [`ForwardDriver`] composes [`UStreamerKernel`] over any [`up_core::Rx`] and
//! [`up_core::Tx`] pair with zero heap allocation and no concrete transport
//! dependency.
//!
//! # Capacities
//!
//! Every deployment capacity is a const generic, so a deployment names its own
//! sizes and nothing is allocated. [`UStreamerKernel`] takes them in this order:
//!
//! | Parameter | Storage for |
//! |---|---|
//! | `N` | routes |
//! | `S` | forward slots per route: live occurrences plus discarded ones awaiting release |
//! | `R` | retained reservations per route |
//! | `M` | monitors per route |
//! | `E` | encodings one filter admits |
//!
//! # Occurrences
//!
//! A taken frame gets an ordinal on its route. [`UStreamerKernel::start_submit`],
//! [`UStreamerKernel::finish_submit`], [`UStreamerKernel::forwarded`],
//! [`UStreamerKernel::discard`] and [`UStreamerKernel::release`] each name that
//! ordinal and refuse any other one without a change.
//!
//! # Example
//!
//! ```
//! use up_core::{
//!     LeaseEvidence, LoanAccessClass, TopicAddress, UAttributesRef, UCode, UUri, UUID,
//! };
//! use up_streamer_core::{
//!     CarrierLeg, CoverageChange, ForwardError, ForwardReport, LoanAccess, MetadataEvidence,
//!     OpaqueCarrier, OverflowStrategy, PayloadPolicy, ProtectionClaim, QueueCapacity,
//!     QueuePolicy, RetryCodes, RetryPolicy, RouteAdmission, RouteDescriptor, RouteError,
//!     RouteLimits, RoutePath, SubmitFinish, SubmitStart, UStreamerKernel,
//!     ValidatedStreamerConfig,
//! };
//!
//! // Three routes, sixteen forward slots, four of them retained, no monitor, one encoding.
//! type Config = ValidatedStreamerConfig<3, 16, 4, 0, 1>;
//!
//! let topic = UUri::local(0x10A, 1, 1, 0x8001).expect("concrete topic");
//! let transient = RetryCodes::new().including(UCode::Unavailable);
//! let mut config = Config::new();
//! config.add_route(RouteDescriptor {
//!     id: 1,
//!     source: topic.clone(),
//!     path: RoutePath {
//!         ingress: CarrierLeg::Slot,
//!         egress: CarrierLeg::Slot,
//!         ingress_native: None,
//!         egress_native: None,
//!         loan_access: LoanAccess::Held,
//!         output_layout: 0,
//!     },
//!     payload: PayloadPolicy { declared_native: None, encoding_filter: None },
//!     limits: RouteLimits { max_payload: 64, max_token: 8, envelope_fields: 12 },
//!     retry: RetryPolicy { retries: 1, transient, eligible: transient },
//!     queue: QueuePolicy { retention: 2, capacity: 8, overflow: OverflowStrategy::Oldest },
//!     monitors: [],
//! })?;
//! let mut kernel = UStreamerKernel::new(config);
//!
//! let id = UUID::from_words((1000 << 16) | 0x7000, 1 << 63);
//! let attrs = UAttributesRef::publish(id, TopicAddress::new(&topic).expect("topic"))
//!     .expect("valid id")
//!     .with_ttl(50);
//! let lease = LeaseEvidence {
//!     payload_base: 0,
//!     payload_align: 64,
//!     extent: 0,
//!     initialized_len: 0,
//!     generation: 0,
//!     access_class: LoanAccessClass::Held,
//! };
//! let evidence = MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed);
//! let frame = OpaqueCarrier::from_ingress(&attrs, &topic, None, None, lease, evidence)?;
//!
//! // Taken, started, settled forwarded, or discarded and released by ordinal exactly once.
//! let taken = kernel.ingest(&frame, QueueCapacity::Available, Some(1000));
//! assert!(matches!(taken, RouteAdmission::Admitted { route: 1, ordinal: 0, .. }));
//! assert!(matches!(
//!     kernel.start_submit(1, 0, &frame, Some(1000))?,
//!     SubmitStart::Invoked { attempt: 0, .. }
//! ));
//! assert_eq!(
//!     kernel.finish_submit(1, 0, &frame, ForwardReport::Success, Some(1000))?,
//!     SubmitFinish::Forwarded
//! );
//! assert_eq!(kernel.release(1, 0), Err(RouteError::NotAwaitingRelease));
//! # Ok::<(), Box<dyn core::error::Error>>(())
//! ```

#![no_std]
#![forbid(unsafe_code)]
// `Debug` impls are compiled out for Charon, so the lint must be too.
#![cfg_attr(not(charon), deny(missing_debug_implementations))]

mod carrier;
mod config;
// Upstream Aeneas fails to translate `up_core::transport::Rx::recv` (default
// closure method on `up_core::Rx`), so the generic forwarding driver module is
// gated out under `--cfg charon` (`UNPROVED_IN_AENEAS`).
#[cfg(not(charon))]
mod driver;
mod forwarding;
mod queue;
mod routing;
mod slots;
mod watchdog;

pub use carrier::{
    CarrierBody, CarrierLeg, CarrierPlacement, CoverageChange, LoanAccess, MetadataEvidence,
    MetadataSource, NativeIdentity, OpaqueCarrier, ProtectionClaim,
};
pub use config::{
    EncodingFilter, OverflowStrategy, PayloadPolicy, QueuePolicy, RetryCodes, RetryPolicy,
    RouteConfigError, RouteDescriptor, RouteLimits, RoutePath,
};
#[cfg(not(charon))]
pub use driver::{
    DrainError, DrainSummary, DriverError, ForwardDriver, ForwardStep, ForwardingBinding, LeaseOp,
    ReleaseFailure, StepFault, StepOutcome,
};
pub use forwarding::{
    failure_disposition, retry_disposition, victim_cause, AttemptKey, FailedSubmit, ForwardAttempt,
    ForwardDisposition, ForwardError, ForwardReport, LossCounters, SettlementState,
};
pub use queue::{ForwardQueue, QueueCapacity, QueueError};
pub use routing::{
    ForwardRoute, ReservationError, ReverseReservation, RouteAdmission, RouteClosure, RouteError,
    RouteGate, SubmitFinish, SubmitStart, UStreamerKernel, ValidatedStreamerConfig,
};
pub use watchdog::{WatchdogError, WorkerWatchdog};
