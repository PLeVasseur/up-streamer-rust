// SPDX-License-Identifier: Apache-2.0

//! Generic, allocation-free safety forwarding driver over any ingress
//! [`up_core::Rx`] and egress [`up_core::Tx`] transport pair.
//!
//! The driver binds no concrete transport implementation, performs zero heap
//! allocation, forbids `unsafe`, enforces single-copy payload transfer
//! (`copy_payload_into` on [`LoanAccessClass::SourceAccess`] routes without
//! ever invoking [`Rx::payload`]; direct single copy from [`Rx::payload`] on
//! [`LoanAccessClass::Held`] cross-pool routes), preserves original encoded
//! metadata bytes on reuse, reserves egress capacity from `meta.payload_len()`
//! rather than backing loan capacity `LeaseEvidence.extent`, settles
//! [`CommitExposure`] fail-closed (never retrying [`CommitExposure::Uncertain`]),
//! checks every [`Tx::abort`] and kernel `discard`/`release` transition,
//! asserts admitted route identity matches [`ForwardingBinding::route_id`],
//! surfaces destructive-dequeue capacity drops as [`ForwardStep::DeferredLost`],
//! preserves both the frame step outcome and any [`Rx::release`] failure, and
//! treats any returned foreign token in [`up_core::lease::LeaseError`] as an
//! internal custody fault that halts [`ForwardDriver::drain`].
//!
//! # Returned-token fault rule
//!
//! [`ForwardDriver`] only ever returns an [`RxLease`] to the same ingress
//! transport `I` that yielded it from [`Rx::poll`], and only ever commits or
//! aborts a [`TxReservation`] on the same egress transport `E` that yielded it
//! from [`Tx::reserve`]. Receiving `Some(token)` from
//! [`up_core::lease::LeaseError::into_token`] therefore indicates an internal
//! transport custody fault rather than a retryable condition; the driver
//! inspects the returned token, cleans up kernel slot state without issuing
//! another `reserve`, and stops the drain with a foreign-token fault.

use crate::carrier::{
    LoanAccess, MetadataEvidence, MetadataSource, OpaqueCarrier, ProtectionClaim,
};
use crate::forwarding::{ForwardError, ForwardReport};
use crate::queue::QueueCapacity;
use crate::routing::{RouteAdmission, RouteError, SubmitFinish, SubmitStart, UStreamerKernel};
use crate::CarrierPlacement;
use up_core::frame::DrainMark;
use up_core::lease::{LeaseError, RxLease, TxReservation};
use up_core::{
    CommitExposure, FrameMetaRef, LoanAccessClass, RefusalCode, ReleaseOutcome, RouteHandle, Rx,
    Tx, UStatusCode,
};

/// Static binding pairing one configured kernel route with its ingress receive
/// handle, egress transmit handle, and checked route-scoped metadata evidence.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct ForwardingBinding {
    /// Route identity configured in [`UStreamerKernel`].
    pub route_id: u32,
    /// Prepared receive route handle on the ingress transport.
    pub ingress: RouteHandle,
    /// Prepared transmit route handle on the egress transport.
    pub egress: RouteHandle,
    /// Checked metadata reuse or conversion evidence for this route.
    pub metadata: MetadataEvidence,
    /// Declared native representation identifier when forwarding loaned native
    /// payloads, or `None` for absent or serialized payloads.
    pub native_representation: Option<u64>,
}

/// Which linear-lease custody operation reported an unexpected foreign token.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash))]
pub enum LeaseOp {
    /// [`Rx::release`] on the ingress transport.
    IngressRelease,
    /// [`Tx::commit`] on the egress transport.
    EgressCommit,
    /// [`Tx::abort`] on the egress transport.
    EgressAbort,
}

#[cfg(not(charon))]
impl core::fmt::Display for LeaseOp {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::IngressRelease => "ingress release",
            Self::EgressCommit => "egress commit",
            Self::EgressAbort => "egress abort",
        })
    }
}

/// Failure reported by [`Rx::release`] on a polled ingress [`RxLease`].
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash))]
pub struct ReleaseFailure {
    /// Actionable status code from [`LeaseError::status`] (fails closed to
    /// [`UStatusCode::UNKNOWN`] when `exposure` is [`CommitExposure::Uncertain`]).
    pub status: UStatusCode,
    /// Exposure reported by [`LeaseError::exposure`].
    pub exposure: CommitExposure,
    /// `true` when [`LeaseError::into_token`] returned an intact foreign token,
    /// indicating an internal ingress custody fault.
    pub returned_foreign_token: bool,
}

impl ReleaseFailure {
    fn from_lease_error(err: LeaseError<RxLease>) -> Self {
        let exposure = err.exposure();
        let status = err.status();
        let returned_foreign_token = match err.into_token() {
            Some(token) => {
                // Stated returned-token rule: the driver only releases leases
                // polled from `self.ingress`, so a returned token cannot be
                // routed to another transport and is surfaced as an internal
                // custody fault (`returned_foreign_token = true`) that stops
                // `drain`.
                let _ = (token.origin(), token.slot(), token.generation());
                true
            }
            None => false,
        };
        Self {
            status,
            exposure,
            returned_foreign_token,
        }
    }
}

#[cfg(not(charon))]
impl core::fmt::Display for ReleaseFailure {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.returned_foreign_token {
            write!(
                f,
                "ingress release returned foreign token ({}, {})",
                self.status, self.exposure
            )
        } else {
            write!(
                f,
                "ingress release failed ({}, {})",
                self.status, self.exposure
            )
        }
    }
}

#[cfg(not(charon))]
impl core::error::Error for ReleaseFailure {}

/// Frame-processing outcome independent of ingress lease release.
///
/// Preserved inside [`DriverError::IngressRelease`] so a failing
/// [`Rx::release`] never erases whether the frame was already committed on
/// egress (including route, ordinal, attempts, payload length, and placement),
/// settled with uncertain commit exposure, rejected, refused, lost at capacity,
/// or discarded.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub enum StepOutcome {
    /// Frame was admitted, copied at most once, committed on egress, and
    /// settled forwarded in the kernel. Callers must NOT treat a subsequent
    /// ingress release failure as a retryable pre-exposure send error.
    Forwarded {
        /// Kernel route identity.
        route: u32,
        /// Settled occurrence ordinal.
        ordinal: u64,
        /// Transmit attempts executed (`>= 1`).
        attempts: u32,
        /// Forwarded payload byte length (`None` when absent).
        payload_bytes: Option<u32>,
        /// Checked egress placement planned by the kernel.
        placement: CarrierPlacement,
    },
    /// Egress commit failed with [`CommitExposure::Uncertain`]. The driver
    /// never retried, settled fail-closed as uncertain exposure, and released
    /// the kernel slot.
    UncertainCommit {
        /// Kernel route identity.
        route: u32,
        /// Settled occurrence ordinal.
        ordinal: u64,
        /// Transmit attempts executed (`>= 1`).
        attempts: u32,
        /// Cause recorded in route loss counters.
        cause: ForwardError,
    },
    /// Ingress carrier construction refused the polled frame before kernel
    /// admission.
    RejectedAtIngress {
        /// Refusal cause from [`OpaqueCarrier::from_ingress`].
        cause: ForwardError,
    },
    /// Kernel refused the frame during admission and its kernel slot was
    /// released.
    Refused {
        /// Kernel route identity.
        route: u32,
        /// Released occurrence ordinal.
        ordinal: u64,
        /// Selected refusal cause.
        cause: ForwardError,
    },
    /// No kernel route reserved the frame's source address.
    Unreserved,
    /// Kernel deferred admission due to route capacity or ordinal exhaustion.
    /// Because [`Rx::poll`] already dequeued the frame and releasing the
    /// ingress lease discards it without incrementing kernel loss counters,
    /// this outcome explicitly surfaces the frame as lost at the driver
    /// boundary.
    DeferredLost {
        /// Kernel route identity.
        route: u32,
    },
    /// Admitted frame was discarded at submit start or after a non-exposed
    /// egress failure exhausted retries, and its kernel slot was released.
    Discarded {
        /// Kernel route identity.
        route: u32,
        /// Released occurrence ordinal.
        ordinal: u64,
        /// Transmit attempts executed.
        attempts: u32,
        /// Selected refusal cause.
        cause: ForwardError,
    },
}

#[cfg(not(charon))]
fn hash_placement<H: core::hash::Hasher>(p: &CarrierPlacement, state: &mut H) {
    use core::hash::Hash;
    p.layout.hash(state);
    let meta_tag: u8 = match p.metadata {
        MetadataSource::Reused => 0,
        MetadataSource::Converted => 1,
    };
    meta_tag.hash(state);
    p.rebuilt.hash(state);
    let claim_tag: u8 = match p.claim {
        crate::ProtectionClaim::Claimed => 0,
        crate::ProtectionClaim::Unclaimed => 1,
    };
    claim_tag.hash(state);
    let access_tag: u8 = match p.read_access {
        None => 0,
        Some(LoanAccess::Held) => 1,
        Some(LoanAccess::SourceAccess) => 2,
        Some(LoanAccess::Invalid) => 3,
    };
    access_tag.hash(state);
    let dest_tag: u8 = match p.destination {
        crate::CarrierLeg::Bytes => 0,
        crate::CarrierLeg::Slot => 1,
    };
    dest_tag.hash(state);
    p.copies.hash(state);
}

#[cfg(not(charon))]
impl core::hash::Hash for StepOutcome {
    #[inline]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        match self {
            Self::Forwarded {
                route,
                ordinal,
                attempts,
                payload_bytes,
                placement,
            } => {
                0u8.hash(state);
                route.hash(state);
                ordinal.hash(state);
                attempts.hash(state);
                payload_bytes.hash(state);
                hash_placement(placement, state);
            }
            Self::UncertainCommit {
                route,
                ordinal,
                attempts,
                cause,
            } => {
                1u8.hash(state);
                route.hash(state);
                ordinal.hash(state);
                attempts.hash(state);
                cause.hash(state);
            }
            Self::RejectedAtIngress { cause } => {
                2u8.hash(state);
                cause.hash(state);
            }
            Self::Refused {
                route,
                ordinal,
                cause,
            } => {
                3u8.hash(state);
                route.hash(state);
                ordinal.hash(state);
                cause.hash(state);
            }
            Self::Unreserved => 4u8.hash(state),
            Self::DeferredLost { route } => {
                5u8.hash(state);
                route.hash(state);
            }
            Self::Discarded {
                route,
                ordinal,
                attempts,
                cause,
            } => {
                6u8.hash(state);
                route.hash(state);
                ordinal.hash(state);
                attempts.hash(state);
                cause.hash(state);
            }
        }
    }
}

impl StepOutcome {
    const fn with_release(self, ingress_release: ReleaseOutcome) -> ForwardStep {
        match self {
            StepOutcome::Forwarded {
                route,
                ordinal,
                attempts,
                payload_bytes,
                placement,
            } => ForwardStep::Forwarded {
                route,
                ordinal,
                attempts,
                payload_bytes,
                placement,
                ingress_release,
            },
            StepOutcome::UncertainCommit {
                route,
                ordinal,
                attempts,
                cause,
            } => ForwardStep::UncertainCommit {
                route,
                ordinal,
                attempts,
                cause,
                ingress_release,
            },
            StepOutcome::RejectedAtIngress { cause } => ForwardStep::RejectedAtIngress {
                cause,
                ingress_release,
            },
            StepOutcome::Refused {
                route,
                ordinal,
                cause,
            } => ForwardStep::Refused {
                route,
                ordinal,
                cause,
                ingress_release,
            },
            StepOutcome::Unreserved => ForwardStep::Unreserved { ingress_release },
            StepOutcome::DeferredLost { route } => ForwardStep::DeferredLost {
                route,
                ingress_release,
            },
            StepOutcome::Discarded {
                route,
                ordinal,
                attempts,
                cause,
            } => ForwardStep::Discarded {
                route,
                ordinal,
                attempts,
                cause,
                ingress_release,
            },
        }
    }
}

/// Transport, custody, or kernel fault encountered while polling, inspecting,
/// routing, or transmitting a frame (before ingress lease release).
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash))]
pub enum StepFault {
    /// Polling the ingress transport failed.
    IngressPoll(UStatusCode),
    /// Inspecting the polled ingress lease failed before kernel admission;
    /// no kernel ordinal was admitted and the lease was still released (or its
    /// release failure was preserved in [`DriverError::IngressRelease`]).
    IngressInspect(UStatusCode),
    /// Inspecting the polled ingress lease (`meta` or `metadata_bytes`) failed
    /// after kernel admission; the admitted kernel ordinal was discarded and
    /// released (recording a route loss), and the ingress lease was released.
    IngressInspectAfterAdmission {
        /// Kernel route identity.
        route: u32,
        /// Discarded occurrence ordinal.
        ordinal: u64,
        /// Transmit attempts started before the fault.
        attempts: u32,
        /// Failure status reported by the ingress transport.
        status: UStatusCode,
    },
    /// Reading or copying payload bytes from the polled ingress lease
    /// (`payload` or `copy_payload_into`) failed after kernel admission; the
    /// egress reservation was aborted cleanly without retrying under egress
    /// failure policy, the admitted kernel ordinal was discarded and released,
    /// and the ingress lease was released.
    IngressRead {
        /// Kernel route identity.
        route: u32,
        /// Discarded occurrence ordinal.
        ordinal: u64,
        /// Transmit attempts started before the ingress read failed (`>= 1`).
        attempts: u32,
        /// Failure status reported by the ingress transport (or
        /// [`UStatusCode::DATA_LOSS`] on payload length or presence mismatch).
        status: UStatusCode,
    },
    /// A kernel route or ordinal transition returned a [`RouteError`].
    Kernel(RouteError),
    /// Kernel admitted or reported a route identity different from
    /// [`ForwardingBinding::route_id`]; the frame was never forwarded onto
    /// [`ForwardingBinding::egress`].
    RouteMismatch {
        /// Route identity configured on the binding.
        expected: u32,
        /// Route identity reported by [`UStreamerKernel::ingest`].
        actual: u32,
    },
    /// Kernel returned an unreachable transition answer (for example
    /// [`SubmitFinish::Forwarded`] after an uncertain or failed commit, or
    /// `Parked`/`Evicted` on [`QueueCapacity::Available`]).
    UnexpectedKernelState,
    /// Egress [`Tx::abort`] failed after a pre-commit failure. No further
    /// transmit attempt was started while the reservation remained unresolved,
    /// and an [`CommitExposure::Uncertain`] abort failure was settled
    /// fail-closed as uncertain in the kernel.
    EgressAbort {
        /// Kernel route identity.
        route: u32,
        /// Occurrence ordinal settled/discarded in the kernel.
        ordinal: u64,
        /// Transmit attempts started before the abort failed (`>= 1`).
        attempts: u32,
        /// Actionable status code from [`LeaseError::status`].
        status: UStatusCode,
        /// Exposure reported by [`LeaseError::exposure`].
        exposure: CommitExposure,
    },
    /// A transport returned an intact foreign token via
    /// [`LeaseError::into_token`] for a token issued by that same transport
    /// instance (internal custody fault).
    ForeignToken {
        /// Operation that returned the foreign token.
        op: LeaseOp,
        /// Actionable status code from [`LeaseError::status`].
        status: UStatusCode,
        /// Exposure reported by [`LeaseError::exposure`].
        exposure: CommitExposure,
    },
}

#[cfg(not(charon))]
impl core::fmt::Display for StepFault {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::IngressPoll(code) => write!(f, "ingress poll failed: {code}"),
            Self::IngressInspect(code) => write!(f, "ingress lease inspection failed: {code}"),
            Self::IngressInspectAfterAdmission {
                route,
                ordinal,
                attempts,
                status,
            } => write!(
                f,
                "ingress lease inspection failed after admission on route {route} ordinal {ordinal} after {attempts} attempt(s): {status}"
            ),
            Self::IngressRead {
                route,
                ordinal,
                attempts,
                status,
            } => write!(
                f,
                "ingress payload read failed on route {route} ordinal {ordinal} after {attempts} attempt(s): {status}"
            ),
            Self::Kernel(err) => write!(f, "kernel state error: {err}"),
            Self::RouteMismatch { expected, actual } => write!(
                f,
                "kernel route mismatch: expected route {expected}, got route {actual}"
            ),
            Self::UnexpectedKernelState => {
                f.write_str("kernel returned an unreachable transition answer")
            }
            Self::EgressAbort {
                route,
                ordinal,
                attempts,
                status,
                exposure,
            } => write!(
                f,
                "egress abort failed on route {route} ordinal {ordinal} after {attempts} attempt(s): {status} ({exposure})"
            ),
            Self::ForeignToken {
                op,
                status,
                exposure,
            } => write!(
                f,
                "internal custody fault: {op} returned foreign token ({status}, {exposure})"
            ),
        }
    }
}

#[cfg(not(charon))]
impl core::error::Error for StepFault {}

/// Error returned by [`ForwardDriver::forward_one`].
///
/// When [`Rx::release`] fails on a polled ingress lease, the driver never
/// drops the frame's processing result: [`DriverError::IngressRelease`]
/// preserves both `step` (`Ok(StepOutcome)` or `Err(StepFault)`) and `release`
/// ([`ReleaseFailure`]).
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash))]
pub enum DriverError {
    /// A step fault occurred while polling or forwarding, and any polled
    /// ingress lease was released cleanly.
    Step(StepFault),
    /// Releasing the polled ingress lease failed. Both the frame's step
    /// outcome/fault and the release failure are preserved.
    IngressRelease {
        /// Frame processing outcome or fault prior to ingress lease release.
        step: Result<StepOutcome, StepFault>,
        /// Failure reported by [`Rx::release`], including whether a foreign
        /// token was returned.
        release: ReleaseFailure,
    },
}

#[cfg(not(charon))]
impl core::fmt::Display for DriverError {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Step(fault) => write!(f, "{fault}"),
            Self::IngressRelease { step, release } => match step {
                Ok(StepOutcome::Forwarded {
                    route,
                    ordinal,
                    payload_bytes,
                    ..
                }) => match payload_bytes {
                    Some(len) => write!(
                        f,
                        "{release} after forwarding route {route} ordinal {ordinal} ({len} bytes)"
                    ),
                    None => write!(
                        f,
                        "{release} after forwarding route {route} ordinal {ordinal} (absent payload)"
                    ),
                },
                Ok(StepOutcome::UncertainCommit { route, ordinal, .. }) => write!(
                    f,
                    "{release} after uncertain commit on route {route} ordinal {ordinal}"
                ),
                Ok(StepOutcome::RejectedAtIngress { cause }) => {
                    write!(f, "{release} after ingress rejection ({cause})")
                }
                Ok(StepOutcome::Refused {
                    route,
                    ordinal,
                    cause,
                }) => write!(
                    f,
                    "{release} after kernel refusal on route {route} ordinal {ordinal} ({cause})"
                ),
                Ok(StepOutcome::Unreserved) => write!(f, "{release} after unreserved frame"),
                Ok(StepOutcome::DeferredLost { route }) => {
                    write!(f, "{release} after capacity loss on route {route}")
                }
                Ok(StepOutcome::Discarded {
                    route,
                    ordinal,
                    cause,
                    ..
                }) => write!(
                    f,
                    "{release} after discarding route {route} ordinal {ordinal} ({cause})"
                ),
                Err(fault) => write!(f, "{release} after step fault: {fault}"),
            },
        }
    }
}

#[cfg(not(charon))]
impl core::error::Error for DriverError {}

/// Observable outcome of forwarding at most one polled ingress frame when
/// ingress lease release succeeds cleanly.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub enum ForwardStep {
    /// No ready ingress frame was available below the drain mark.
    Empty,
    /// Frame was admitted, copied at most once, committed on egress, settled
    /// forwarded in the kernel, and its ingress lease released.
    Forwarded {
        /// Kernel route identity.
        route: u32,
        /// Settled occurrence ordinal.
        ordinal: u64,
        /// Transmit attempts executed (`>= 1`).
        attempts: u32,
        /// Forwarded payload byte length (`None` when absent).
        payload_bytes: Option<u32>,
        /// Checked egress placement planned by the kernel.
        placement: CarrierPlacement,
        /// Honest release disposition reported by the ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// Egress commit failed with [`CommitExposure::Uncertain`]. The driver
    /// never retried, settled fail-closed as uncertain exposure, released the
    /// kernel slot, and released the ingress lease.
    UncertainCommit {
        /// Kernel route identity.
        route: u32,
        /// Settled occurrence ordinal.
        ordinal: u64,
        /// Transmit attempts executed (`>= 1`).
        attempts: u32,
        /// Cause recorded in route loss counters.
        cause: ForwardError,
        /// Honest release disposition reported by the ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// Ingress carrier construction refused the polled frame before kernel
    /// admission. The ingress lease was released.
    RejectedAtIngress {
        /// Refusal cause from [`OpaqueCarrier::from_ingress`].
        cause: ForwardError,
        /// Honest release disposition reported by the ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// Kernel refused the frame during admission; its kernel slot and ingress
    /// lease were released.
    Refused {
        /// Kernel route identity.
        route: u32,
        /// Released occurrence ordinal.
        ordinal: u64,
        /// Selected refusal cause.
        cause: ForwardError,
        /// Honest release disposition reported by the ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// No kernel route reserved the frame's source address; the ingress lease
    /// was released.
    Unreserved {
        /// Honest release disposition reported by the ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// Kernel deferred admission due to route capacity or ordinal exhaustion;
    /// because [`Rx::poll`] already dequeued the frame and releasing the
    /// ingress lease discards it without incrementing kernel loss counters,
    /// this frame was lost at the driver boundary.
    DeferredLost {
        /// Kernel route identity.
        route: u32,
        /// Honest release disposition reported by the ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// Admitted frame was discarded at submit start or after a non-exposed
    /// egress failure exhausted retries; its kernel slot and ingress lease were
    /// released.
    Discarded {
        /// Kernel route identity.
        route: u32,
        /// Released occurrence ordinal.
        ordinal: u64,
        /// Transmit attempts executed.
        attempts: u32,
        /// Selected refusal cause.
        cause: ForwardError,
        /// Honest release disposition reported by the ingress transport.
        ingress_release: ReleaseOutcome,
    },
}

/// Counts collected across one bounded [`ForwardDriver::drain`] pass.
///
/// Always satisfies
/// `processed == forwarded + uncertain_commits + deferred_lost + not_forwarded`.
#[must_use]
#[derive(Copy, Clone, Default)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash))]
pub struct DrainSummary {
    /// Total settled frames processed (excluding empty poll and pre-settlement
    /// transport/kernel faults).
    pub processed: usize,
    /// Frames forwarded cleanly on egress.
    pub forwarded: usize,
    /// Frames terminated with [`CommitExposure::Uncertain`] (never retried).
    pub uncertain_commits: usize,
    /// Frames dequeued from ingress but lost because the kernel deferred
    /// admission due to capacity or ordinal exhaustion (not recorded in kernel
    /// loss counters).
    pub deferred_lost: usize,
    /// Frames rejected at ingress, refused, unreserved, or discarded.
    pub not_forwarded: usize,
}

impl DrainSummary {
    fn record_step(&mut self, step: ForwardStep) {
        match step {
            ForwardStep::Empty => {}
            ForwardStep::Forwarded { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.forwarded = self.forwarded.saturating_add(1);
            }
            ForwardStep::UncertainCommit { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.uncertain_commits = self.uncertain_commits.saturating_add(1);
            }
            ForwardStep::DeferredLost { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.deferred_lost = self.deferred_lost.saturating_add(1);
            }
            ForwardStep::RejectedAtIngress { .. }
            | ForwardStep::Refused { .. }
            | ForwardStep::Unreserved { .. }
            | ForwardStep::Discarded { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.not_forwarded = self.not_forwarded.saturating_add(1);
            }
        }
    }

    fn record_outcome(&mut self, outcome: StepOutcome) {
        match outcome {
            StepOutcome::Forwarded { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.forwarded = self.forwarded.saturating_add(1);
            }
            StepOutcome::UncertainCommit { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.uncertain_commits = self.uncertain_commits.saturating_add(1);
            }
            StepOutcome::DeferredLost { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.deferred_lost = self.deferred_lost.saturating_add(1);
            }
            StepOutcome::RejectedAtIngress { .. }
            | StepOutcome::Refused { .. }
            | StepOutcome::Unreserved
            | StepOutcome::Discarded { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.not_forwarded = self.not_forwarded.saturating_add(1);
            }
        }
    }

    fn record_fault(&mut self, fault: StepFault) {
        match fault {
            StepFault::EgressAbort {
                exposure: CommitExposure::Uncertain,
                ..
            }
            | StepFault::ForeignToken {
                op: LeaseOp::EgressCommit | LeaseOp::EgressAbort,
                exposure: CommitExposure::Uncertain,
                ..
            } => {
                self.processed = self.processed.saturating_add(1);
                self.uncertain_commits = self.uncertain_commits.saturating_add(1);
            }
            StepFault::EgressAbort {
                exposure: CommitExposure::NotExposed,
                ..
            }
            | StepFault::ForeignToken {
                op: LeaseOp::EgressCommit | LeaseOp::EgressAbort,
                exposure: CommitExposure::NotExposed,
                ..
            }
            | StepFault::IngressInspectAfterAdmission { .. }
            | StepFault::IngressRead { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.not_forwarded = self.not_forwarded.saturating_add(1);
            }
            StepFault::IngressPoll(_)
            | StepFault::IngressInspect(_)
            | StepFault::Kernel(_)
            | StepFault::RouteMismatch { .. }
            | StepFault::UnexpectedKernelState
            | StepFault::ForeignToken {
                op: LeaseOp::IngressRelease,
                ..
            } => {}
        }
    }

    fn record_error(&mut self, error: &DriverError) {
        match *error {
            DriverError::Step(fault) => self.record_fault(fault),
            DriverError::IngressRelease { step, .. } => match step {
                Ok(outcome) => self.record_outcome(outcome),
                Err(fault) => self.record_fault(fault),
            },
        }
    }
}

/// Partial drain counts preserved alongside the [`DriverError`] that stopped
/// [`ForwardDriver::drain`].
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash))]
pub struct DrainError {
    /// Counts for all frames settled before stopping (including a frame whose
    /// egress step completed before a failing ingress release).
    pub summary: DrainSummary,
    /// The fault that stopped the drain.
    pub error: DriverError,
}

#[cfg(not(charon))]
impl core::fmt::Display for DrainError {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "drain stopped after {} processed ({} forwarded, {} uncertain, {} capacity-lost, {} not-forwarded): {}",
            self.summary.processed,
            self.summary.forwarded,
            self.summary.uncertain_commits,
            self.summary.deferred_lost,
            self.summary.not_forwarded,
            self.error
        )
    }
}

#[cfg(not(charon))]
impl core::error::Error for DrainError {}

enum EgressAttemptError {
    IngressInspect(UStatusCode),
    IngressRead(UStatusCode),
    MetadataUnsupported,
    NotExposed(UStatusCode),
    Uncertain,
    AbortFailed {
        status: UStatusCode,
        exposure: CommitExposure,
    },
    ForeignToken {
        op: LeaseOp,
        status: UStatusCode,
        exposure: CommitExposure,
    },
}

const fn status_to_refusal(code: UStatusCode) -> RefusalCode {
    match code.refusal_code() {
        Some(refusal) => refusal,
        None => RefusalCode::INTERNAL,
    }
}

/// Generic allocation-free safety forwarding driver over any ingress [`Rx`]
/// and egress [`Tx`] transport pair.
#[must_use]
#[cfg_attr(not(charon), derive(Debug))]
pub struct ForwardDriver<
    'a,
    I: Rx,
    E: Tx,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> {
    kernel: &'a mut UStreamerKernel<N, S, R, M, ENC>,
    ingress: &'a mut I,
    egress: &'a mut E,
}

impl<
        'a,
        I: Rx,
        E: Tx,
        const N: usize,
        const S: usize,
        const R: usize,
        const M: usize,
        const ENC: usize,
    > ForwardDriver<'a, I, E, N, S, R, M, ENC>
{
    /// Bind `kernel` to an ingress [`Rx`] and egress [`Tx`] transport pair.
    pub fn new(
        kernel: &'a mut UStreamerKernel<N, S, R, M, ENC>,
        ingress: &'a mut I,
        egress: &'a mut E,
    ) -> Self {
        ForwardDriver {
            kernel,
            ingress,
            egress,
        }
    }

    /// Poll at most one ready frame on `binding.ingress` below `mark`, route
    /// and forward it through the kernel onto `binding.egress`, settle commit
    /// exposure, and unconditionally release the polled ingress lease.
    ///
    /// # Errors
    ///
    /// Returns [`DriverError::Step`] on ingress poll/inspection failure,
    /// kernel error, route mismatch, unreachable kernel answer, failed egress
    /// abort, or returned foreign token when ingress lease release succeeded.
    /// Returns [`DriverError::IngressRelease`] whenever [`Rx::release`] fails,
    /// preserving BOTH the completed [`StepOutcome`] (including committed
    /// ordinal and payload length, or settled uncertain commit) or
    /// [`StepFault`] AND the [`ReleaseFailure`].
    pub fn forward_one(
        &mut self,
        binding: ForwardingBinding,
        mark: DrainMark,
        wall: Option<u64>,
    ) -> Result<ForwardStep, DriverError> {
        // Validate route identity before destructive `Rx::poll` so an unknown
        // binding never consumes a queued frame from ingress.
        if self.kernel.route(binding.route_id).is_none() {
            return Err(DriverError::Step(StepFault::Kernel(
                RouteError::UnknownRoute,
            )));
        }
        let lease = match self.ingress.poll(binding.ingress, mark) {
            Ok(Some(lease)) => lease,
            Ok(None) => return Ok(ForwardStep::Empty),
            Err(status) => return Err(DriverError::Step(StepFault::IngressPoll(status))),
        };
        let step_result = self.forward_leased(&lease, binding, wall);
        match self.ingress.release(lease) {
            Ok(ingress_release) => match step_result {
                Ok(outcome) => Ok(outcome.with_release(ingress_release)),
                Err(fault) => Err(DriverError::Step(fault)),
            },
            Err(lease_err) => Err(DriverError::IngressRelease {
                step: step_result,
                release: ReleaseFailure::from_lease_error(lease_err),
            }),
        }
    }

    /// Forward up to `max_frames` ready frames below `mark` on `binding`.
    ///
    /// Stops early when `binding.ingress` returns empty or on the first
    /// [`DriverError`].
    ///
    /// # Errors
    ///
    /// Returns [`DrainError`] preserving BOTH the partial [`DrainSummary`]
    /// accumulated for earlier frames (and any completed step whose ingress
    /// release failed) AND the stopping [`DriverError`].
    pub fn drain(
        &mut self,
        binding: ForwardingBinding,
        mark: DrainMark,
        max_frames: usize,
        wall: Option<u64>,
    ) -> Result<DrainSummary, DrainError> {
        let mut summary = DrainSummary::default();
        if self.kernel.route(binding.route_id).is_none() {
            return Err(DrainError {
                summary,
                error: DriverError::Step(StepFault::Kernel(RouteError::UnknownRoute)),
            });
        }
        while summary.processed < max_frames {
            match self.forward_one(binding, mark, wall) {
                Ok(ForwardStep::Empty) => break,
                Ok(step) => summary.record_step(step),
                Err(error) => {
                    summary.record_error(&error);
                    return Err(DrainError { summary, error });
                }
            }
        }
        Ok(summary)
    }

    fn release_checked(&mut self, route: u32, ordinal: u64) -> Result<(), StepFault> {
        match self.kernel.release(route, ordinal) {
            Ok(()) => Ok(()),
            Err(err) => Err(StepFault::Kernel(err)),
        }
    }

    fn discard_and_release_checked(
        &mut self,
        route: u32,
        ordinal: u64,
        cause: ForwardError,
    ) -> Result<(), StepFault> {
        if let Err(err) = self.kernel.discard(route, ordinal, cause) {
            return Err(StepFault::Kernel(err));
        }
        self.release_checked(route, ordinal)
    }

    fn settle_uncertain_checked(
        &mut self,
        route: u32,
        ordinal: u64,
        carrier: &OpaqueCarrier,
        wall: Option<u64>,
    ) -> Result<ForwardError, StepFault> {
        // Uncertain commit exposure must never map to a retryable failure or
        // trigger a re-send, and an unreachable `Forwarded` answer fails closed.
        match self
            .kernel
            .finish_submit(route, ordinal, carrier, ForwardReport::AckLost, wall)
        {
            Ok(SubmitFinish::Discarded { cause }) => {
                self.release_checked(route, ordinal)?;
                Ok(cause)
            }
            Ok(SubmitFinish::Retained) => {
                // Even if a route misconfigured `Unknown` as retryable,
                // uncertain commit exposure never re-sends.
                let cause = ForwardError::Failed {
                    status: RefusalCode::UNKNOWN,
                };
                self.discard_and_release_checked(route, ordinal, cause)?;
                Ok(cause)
            }
            Ok(SubmitFinish::Forwarded) => Err(StepFault::UnexpectedKernelState),
            Err(err) => Err(StepFault::Kernel(err)),
        }
    }

    fn settle_terminal_failure_checked(
        &mut self,
        route: u32,
        ordinal: u64,
        carrier: &OpaqueCarrier,
        status: UStatusCode,
        wall: Option<u64>,
    ) -> Result<(), StepFault> {
        let refusal = status_to_refusal(status);
        let report = ForwardReport::Failure { status: refusal };
        match self
            .kernel
            .finish_submit(route, ordinal, carrier, report, wall)
        {
            Ok(SubmitFinish::Discarded { .. }) => self.release_checked(route, ordinal),
            Ok(SubmitFinish::Retained) => {
                let cause = ForwardError::Failed { status: refusal };
                self.discard_and_release_checked(route, ordinal, cause)
            }
            Ok(SubmitFinish::Forwarded) => Err(StepFault::UnexpectedKernelState),
            Err(err) => Err(StepFault::Kernel(err)),
        }
    }

    fn forward_leased(
        &mut self,
        lease: &RxLease,
        binding: ForwardingBinding,
        wall: Option<u64>,
    ) -> Result<StepOutcome, StepFault> {
        let (route_loan_access, route_retries, forwarded_len, lease_access, carrier_res) = {
            let route = match self.kernel.route(binding.route_id) {
                Some(route) => route,
                None => return Err(StepFault::Kernel(RouteError::UnknownRoute)),
            };
            let meta = match self.ingress.meta(lease) {
                Ok(meta) => meta,
                Err(status) => return Err(StepFault::IngressInspect(status)),
            };
            let lease_ev = match self.ingress.lease_evidence(lease) {
                Ok(ev) => ev,
                Err(status) => return Err(StepFault::IngressInspect(status)),
            };
            // Forwarded payload length comes strictly from `meta.payload_len()`,
            // never from the backing loan capacity `lease_ev.extent`.
            let forwarded_len = meta.payload_len();
            let carrier_res = OpaqueCarrier::from_ingress(
                meta.attributes(),
                route.source(),
                forwarded_len,
                binding.native_representation,
                lease_ev,
                binding.metadata,
            );
            (
                route.loan_access(),
                route.retries(),
                forwarded_len,
                lease_ev.access_class,
                carrier_res,
            )
        };
        let carrier = match carrier_res {
            Ok(carrier) => carrier,
            Err(cause) => return Ok(StepOutcome::RejectedAtIngress { cause }),
        };

        let (route, ordinal, placement) =
            match self.kernel.ingest(&carrier, QueueCapacity::Available, wall) {
                RouteAdmission::Admitted {
                    route,
                    ordinal,
                    placement,
                } => {
                    if route != binding.route_id {
                        self.discard_and_release_checked(
                            route,
                            ordinal,
                            ForwardError::RouteUnauthorized,
                        )?;
                        return Err(StepFault::RouteMismatch {
                            expected: binding.route_id,
                            actual: route,
                        });
                    }
                    (route, ordinal, placement)
                }
                RouteAdmission::Unreserved => return Ok(StepOutcome::Unreserved),
                RouteAdmission::Deferred { route } => {
                    if route != binding.route_id {
                        return Err(StepFault::RouteMismatch {
                            expected: binding.route_id,
                            actual: route,
                        });
                    }
                    return Ok(StepOutcome::DeferredLost { route });
                }
                RouteAdmission::Refused {
                    route,
                    ordinal,
                    cause,
                } => {
                    self.release_checked(route, ordinal)?;
                    if route != binding.route_id {
                        return Err(StepFault::RouteMismatch {
                            expected: binding.route_id,
                            actual: route,
                        });
                    }
                    return Ok(StepOutcome::Refused {
                        route,
                        ordinal,
                        cause,
                    });
                }
                RouteAdmission::Parked { route, ordinal, .. } => {
                    self.discard_and_release_checked(route, ordinal, ForwardError::Full)?;
                    return Err(StepFault::UnexpectedKernelState);
                }
                RouteAdmission::Evicted {
                    route,
                    ordinal,
                    victim,
                    ..
                } => {
                    self.release_checked(route, victim)?;
                    self.discard_and_release_checked(route, ordinal, ForwardError::Full)?;
                    return Err(StepFault::UnexpectedKernelState);
                }
            };

        // This opaque safety driver performs no wire metadata conversion and
        // cannot supply converted egress metadata bytes.
        if matches!(placement.metadata, MetadataSource::Converted) {
            self.discard_and_release_checked(route, ordinal, ForwardError::MetadataUnsupported)?;
            return Ok(StepOutcome::Discarded {
                route,
                ordinal,
                attempts: 0,
                cause: ForwardError::MetadataUnsupported,
            });
        }

        let use_source_access = matches!(lease_access, LoanAccessClass::SourceAccess)
            || matches!(route_loan_access, LoanAccess::SourceAccess);
        let max_attempts: u32 = (route_retries as u32).saturating_add(1);
        let mut attempts_done: u32 = 0;

        while attempts_done < max_attempts {
            match self.kernel.start_submit(route, ordinal, &carrier, wall) {
                Err(err) => return Err(StepFault::Kernel(err)),
                Ok(SubmitStart::Discarded { cause }) => {
                    self.release_checked(route, ordinal)?;
                    return Ok(StepOutcome::Discarded {
                        route,
                        ordinal,
                        attempts: attempts_done,
                        cause,
                    });
                }
                Ok(SubmitStart::Invoked { .. }) => {
                    attempts_done = attempts_done.saturating_add(1);
                }
            }

            match self.attempt_egress_send(
                lease,
                binding,
                forwarded_len,
                placement,
                use_source_access,
            ) {
                Ok(()) => {
                    match self.kernel.finish_submit(
                        route,
                        ordinal,
                        &carrier,
                        ForwardReport::Success,
                        wall,
                    ) {
                        Ok(SubmitFinish::Forwarded) => {
                            return Ok(StepOutcome::Forwarded {
                                route,
                                ordinal,
                                attempts: attempts_done,
                                payload_bytes: forwarded_len,
                                placement,
                            });
                        }
                        Ok(SubmitFinish::Discarded { cause }) => {
                            self.release_checked(route, ordinal)?;
                            return Ok(StepOutcome::Discarded {
                                route,
                                ordinal,
                                attempts: attempts_done,
                                cause,
                            });
                        }
                        Ok(SubmitFinish::Retained) => {
                            let cause = ForwardError::Failed {
                                status: RefusalCode::INTERNAL,
                            };
                            self.discard_and_release_checked(route, ordinal, cause)?;
                            return Err(StepFault::UnexpectedKernelState);
                        }
                        Err(err) => return Err(StepFault::Kernel(err)),
                    }
                }
                Err(EgressAttemptError::MetadataUnsupported) => {
                    self.discard_and_release_checked(
                        route,
                        ordinal,
                        ForwardError::MetadataUnsupported,
                    )?;
                    return Ok(StepOutcome::Discarded {
                        route,
                        ordinal,
                        attempts: attempts_done,
                        cause: ForwardError::MetadataUnsupported,
                    });
                }
                Err(EgressAttemptError::IngressInspect(status)) => {
                    let cause = ForwardError::Failed {
                        status: status_to_refusal(status),
                    };
                    self.discard_and_release_checked(route, ordinal, cause)?;
                    return Err(StepFault::IngressInspectAfterAdmission {
                        route,
                        ordinal,
                        attempts: attempts_done,
                        status,
                    });
                }
                Err(EgressAttemptError::IngressRead(status)) => {
                    let cause = ForwardError::Failed {
                        status: status_to_refusal(status),
                    };
                    self.discard_and_release_checked(route, ordinal, cause)?;
                    return Err(StepFault::IngressRead {
                        route,
                        ordinal,
                        attempts: attempts_done,
                        status,
                    });
                }
                Err(EgressAttemptError::Uncertain) => {
                    let cause = self.settle_uncertain_checked(route, ordinal, &carrier, wall)?;
                    return Ok(StepOutcome::UncertainCommit {
                        route,
                        ordinal,
                        attempts: attempts_done,
                        cause,
                    });
                }
                Err(EgressAttemptError::AbortFailed { status, exposure }) => {
                    match exposure {
                        CommitExposure::Uncertain => {
                            let _ =
                                self.settle_uncertain_checked(route, ordinal, &carrier, wall)?;
                        }
                        CommitExposure::NotExposed => {
                            self.settle_terminal_failure_checked(
                                route, ordinal, &carrier, status, wall,
                            )?;
                        }
                    }
                    return Err(StepFault::EgressAbort {
                        route,
                        ordinal,
                        attempts: attempts_done,
                        status,
                        exposure,
                    });
                }
                Err(EgressAttemptError::ForeignToken {
                    op,
                    status,
                    exposure,
                }) => {
                    match exposure {
                        CommitExposure::Uncertain => {
                            let _ =
                                self.settle_uncertain_checked(route, ordinal, &carrier, wall)?;
                        }
                        CommitExposure::NotExposed => {
                            self.settle_terminal_failure_checked(
                                route, ordinal, &carrier, status, wall,
                            )?;
                        }
                    }
                    return Err(StepFault::ForeignToken {
                        op,
                        status,
                        exposure,
                    });
                }
                Err(EgressAttemptError::NotExposed(status)) => {
                    let report = ForwardReport::Failure {
                        status: status_to_refusal(status),
                    };
                    match self
                        .kernel
                        .finish_submit(route, ordinal, &carrier, report, wall)
                    {
                        Ok(SubmitFinish::Retained) => {
                            // Kernel retained the occurrence; continue bounded retry loop.
                        }
                        Ok(SubmitFinish::Discarded { cause }) => {
                            self.release_checked(route, ordinal)?;
                            return Ok(StepOutcome::Discarded {
                                route,
                                ordinal,
                                attempts: attempts_done,
                                cause,
                            });
                        }
                        Ok(SubmitFinish::Forwarded) => {
                            return Err(StepFault::UnexpectedKernelState);
                        }
                        Err(err) => return Err(StepFault::Kernel(err)),
                    }
                }
            }
        }

        let cause = ForwardError::Failed {
            status: RefusalCode::INTERNAL,
        };
        self.discard_and_release_checked(route, ordinal, cause)?;
        Ok(StepOutcome::Discarded {
            route,
            ordinal,
            attempts: attempts_done,
            cause,
        })
    }

    fn abort_tx(&mut self, tx: TxReservation, fallback: EgressAttemptError) -> EgressAttemptError {
        match self.egress.abort(tx) {
            Ok(()) => fallback,
            Err(lease_err) => {
                let exposure = lease_err.exposure();
                let status = lease_err.status();
                if let Some(token) = lease_err.into_token() {
                    let _ = (token.origin(), token.slot(), token.generation());
                    return EgressAttemptError::ForeignToken {
                        op: LeaseOp::EgressAbort,
                        status,
                        exposure,
                    };
                }
                EgressAttemptError::AbortFailed { status, exposure }
            }
        }
    }

    fn attempt_egress_send(
        &mut self,
        lease: &RxLease,
        binding: ForwardingBinding,
        forwarded_len: Option<u32>,
        placement: CarrierPlacement,
        use_source_access: bool,
    ) -> Result<(), EgressAttemptError> {
        let tx = {
            let meta = match self.ingress.meta(lease) {
                Ok(meta) => meta,
                Err(status) => return Err(EgressAttemptError::IngressInspect(status)),
            };
            let encoded_meta = match placement.metadata {
                MetadataSource::Reused => match self.ingress.metadata_bytes(lease) {
                    Ok(Some(bytes)) => {
                        if bytes.is_empty() {
                            return Err(EgressAttemptError::MetadataUnsupported);
                        }
                        Some(bytes)
                    }
                    Ok(None) => {
                        // A `Reused + Claimed` placement requires raw ingress metadata
                        // bytes to forward unchanged; refuse structured-only fallback.
                        if matches!(placement.claim, ProtectionClaim::Claimed) {
                            return Err(EgressAttemptError::MetadataUnsupported);
                        }
                        None
                    }
                    Err(status) => return Err(EgressAttemptError::IngressInspect(status)),
                },
                MetadataSource::Converted => return Err(EgressAttemptError::MetadataUnsupported),
            };
            let reserve_len = match forwarded_len {
                Some(len) => Some(up_core::platform::u32_to_usize(len)),
                None => None,
            };
            let egress_meta =
                match FrameMetaRef::for_len(meta.attributes(), reserve_len, meta.wire_format()) {
                    Ok(egress_meta) => egress_meta,
                    Err(status) => return Err(EgressAttemptError::NotExposed(status)),
                };
            match self
                .egress
                .reserve(binding.egress, &egress_meta, encoded_meta)
            {
                Ok(tx) => tx,
                Err(status) => return Err(EgressAttemptError::NotExposed(status)),
            }
        };

        let written = match forwarded_len {
            None => None,
            Some(expected_len) => {
                let expected_usize = up_core::platform::u32_to_usize(expected_len);
                let dst = match self.egress.slot_mut(&tx) {
                    Ok(slot) => slot,
                    Err(status) => {
                        return Err(self.abort_tx(tx, EgressAttemptError::NotExposed(status)));
                    }
                };
                let target = match dst.get_mut(..expected_usize) {
                    Some(target) => target,
                    None => {
                        return Err(self.abort_tx(
                            tx,
                            EgressAttemptError::NotExposed(UStatusCode::RESOURCE_EXHAUSTED),
                        ));
                    }
                };
                if use_source_access {
                    // On `SourceAccess` routes, copy once via `copy_payload_into`
                    // into the exact forwarded-length prefix and never borrow
                    // `&[u8]` through `Rx::payload`.
                    match self.ingress.copy_payload_into(lease, target) {
                        Ok(Some(copied)) => {
                            if up_core::platform::usize_to_u32(copied) == Some(expected_len) {
                                Some(expected_len)
                            } else {
                                return Err(self.abort_tx(
                                    tx,
                                    EgressAttemptError::IngressRead(UStatusCode::DATA_LOSS),
                                ));
                            }
                        }
                        Ok(None) => {
                            return Err(self.abort_tx(
                                tx,
                                EgressAttemptError::IngressRead(UStatusCode::DATA_LOSS),
                            ));
                        }
                        Err(status) => {
                            return Err(self.abort_tx(tx, EgressAttemptError::IngressRead(status)));
                        }
                    }
                } else {
                    match self.ingress.payload(lease) {
                        Ok(Some(src)) => {
                            if up_core::platform::usize_to_u32(src.len()) != Some(expected_len) {
                                return Err(self.abort_tx(
                                    tx,
                                    EgressAttemptError::IngressRead(UStatusCode::DATA_LOSS),
                                ));
                            }
                            target.copy_from_slice(src);
                            Some(expected_len)
                        }
                        Ok(None) => {
                            return Err(self.abort_tx(
                                tx,
                                EgressAttemptError::IngressRead(UStatusCode::DATA_LOSS),
                            ));
                        }
                        Err(status) => {
                            return Err(self.abort_tx(tx, EgressAttemptError::IngressRead(status)));
                        }
                    }
                }
            }
        };

        match self.egress.commit(tx, written) {
            Ok(()) => Ok(()),
            Err(lease_err) => {
                let exposure = lease_err.exposure();
                let status = lease_err.status();
                if let Some(token) = lease_err.into_token() {
                    let _ = (token.origin(), token.slot(), token.generation());
                    return Err(EgressAttemptError::ForeignToken {
                        op: LeaseOp::EgressCommit,
                        status,
                        exposure,
                    });
                }
                match exposure {
                    CommitExposure::Uncertain => Err(EgressAttemptError::Uncertain),
                    CommitExposure::NotExposed => Err(EgressAttemptError::NotExposed(status)),
                }
            }
        }
    }
}
