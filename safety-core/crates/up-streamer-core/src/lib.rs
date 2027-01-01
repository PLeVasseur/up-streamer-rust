// SPDX-License-Identifier: Apache-2.0

//! Opaque, allocation-free uProtocol Streamer routing and forwarding kernel.
//!
//! The kernel never decodes, transcodes or copies payload bytes. Bindings
//! describe each ingress carrier through an [`OpaqueCarrier`], and the kernel
//! decides admission, retention, eviction and retry from that description
//! alone. Concrete transports, wire codecs and storage stay in the `qm/` workspace.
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
//! A taken frame gets an ordinal on its route. [`UStreamerKernel::forwarded`],
//! [`UStreamerKernel::discard`] and [`UStreamerKernel::release`] each name that
//! ordinal and refuse any other one without a change.
//!
//! # Example
//!
//! ```
//! use up_core::{UCode, UUID};
//! use up_streamer_core::{
//!     CarrierBody, CarrierHeader, CarrierLeg, ConversionEvidence, CoverageChange, EgressDecoding,
//!     EnvelopeCheck, ForwardError, LoanAccess, MetadataEvidence, MetadataReuse, OpaqueCarrier,
//!     OverflowStrategy, PayloadPolicy, ProtectionClaim, QueueCapacity, QueuePolicy, RetryCodes,
//!     RetryPolicy, RouteAdmission, RouteDescriptor, RouteError, RouteLimits, RoutePath,
//!     UStreamerKernel, ValidatedStreamerConfig,
//! };
//!
//! // Three routes, sixteen forward slots, four of them retained, no monitor, one encoding.
//! type Config = ValidatedStreamerConfig<3, 16, 4, 0, 1>;
//!
//! let transient = RetryCodes::new().including(UCode::Unavailable);
//! let mut config = Config::new();
//! config.add_route(RouteDescriptor {
//!     id: 1,
//!     source: 10,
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
//! let header = CarrierHeader {
//!     source: 10,
//!     id: UUID::from_words(1000 << 16 | 0x7000, 1 << 63),
//!     ttl_ms: 50,
//!     envelope: EnvelopeCheck::Valid,
//!     fields: 6,
//!     token_length: 0,
//! };
//! let evidence = MetadataEvidence {
//!     reuse: MetadataReuse::Eligible,
//!     raw_decoding: EgressDecoding::Exact,
//!     raw_coverage: CoverageChange::Unchanged,
//!     conversion: ConversionEvidence::Absent,
//!     declared_change: CoverageChange::Unchanged,
//!     claim: ProtectionClaim::Unclaimed,
//!     layout: 0,
//! };
//! let frame = OpaqueCarrier::new(header, CarrierBody::Absent, evidence)?;
//!
//! // Taken, discarded, then released by the same ordinal, exactly once.
//! let taken = kernel.ingest(&frame, QueueCapacity::Available, Some(1000));
//! assert!(matches!(taken, RouteAdmission::Admitted { route: 1, ordinal: 0, .. }));
//! kernel.discard(1, 0, ForwardError::Expired)?;
//! assert_eq!(kernel.release(1, 7), Err(RouteError::NotAwaitingRelease));
//! kernel.release(1, 0)?;
//! assert_eq!(kernel.release(1, 0), Err(RouteError::NotAwaitingRelease));
//! # Ok::<(), Box<dyn core::error::Error>>(())
//! ```

#![no_std]
#![forbid(unsafe_code)]
// `Debug` impls are compiled out for Charon, so the lint must be too.
#![cfg_attr(not(charon), deny(missing_debug_implementations))]

mod carrier;
mod config;
mod forwarding;
mod queue;
mod routing;
mod slots;
mod watchdog;

pub use carrier::{
    CarrierBody, CarrierHeader, CarrierLeg, CarrierPlacement, ConversionEvidence, CoverageChange,
    EgressDecoding, EnvelopeCheck, LoanAccess, MetadataEvidence, MetadataReuse, MetadataSource,
    NativeIdentity, OpaqueCarrier, ProtectionClaim,
};
pub use config::{
    EncodingFilter, OverflowStrategy, PayloadPolicy, QueuePolicy, RetryCodes, RetryPolicy,
    RouteConfigError, RouteDescriptor, RouteLimits, RoutePath,
};
pub use forwarding::{
    failure_disposition, retry_disposition, victim_cause, AttemptKey, FailedSubmit, ForwardAttempt,
    ForwardDisposition, ForwardError, ForwardReport, LossCounters, SettlementState,
};
pub use queue::{ForwardQueue, QueueCapacity, QueueError};
pub use routing::{
    ForwardRoute, ReservationError, ReverseReservation, RouteAdmission, RouteClosure, RouteError,
    RouteGate, UStreamerKernel, ValidatedStreamerConfig,
};
pub use watchdog::{WatchdogError, WorkerWatchdog};
