// SPDX-License-Identifier: Apache-2.0

//! Opaque, allocation-free uProtocol Streamer routing and forwarding kernel.
//!
//! The kernel never decodes, transcodes or copies payload bytes. Bindings
//! describe each ingress carrier through an [`OpaqueCarrier`], and the kernel
//! decides admission, retention, eviction and retry from that description
//! alone. Concrete transports, wire codecs and storage stay in the shell.

#![no_std]
#![forbid(unsafe_code)]

pub mod carrier;
pub mod config;
pub mod forwarding;
pub mod queue;
pub mod routing;
pub mod watchdog;

pub use carrier::{
    CarrierBody, CarrierHeader, CarrierLeg, CarrierPlacement, ConversionEvidence, CoverageChange,
    EgressDecoding, EnvelopeCheck, LoanAccess, MetadataEvidence, MetadataReuse, MetadataSource,
    OpaqueCarrier, ProtectionClaim,
};
pub use config::{
    EncodingFilter, OverflowStrategy, RetryCodes, RouteDescriptor, ValidatedStreamerConfig,
};
pub use forwarding::{
    failure_disposition, retry_disposition, victim_cause, AttemptKey, ForwardAttempt,
    ForwardDisposition, ForwardReport, LossCounters, SettlementState, StreamerError,
};
pub use queue::{ForwardQueue, QueueCapacity, RETENTION_LIMIT};
pub use routing::{
    ForwardRoute, ReverseReservation, RouteAdmission, RouteClosure, RouteGate, UStreamerKernel,
    LIVE_LIMIT, MONITOR_LIMIT,
};
pub use watchdog::{WorkerLane, WorkerWatchdog};
