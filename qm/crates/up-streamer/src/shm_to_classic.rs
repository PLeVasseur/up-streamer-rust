// SPDX-License-Identifier: Apache-2.0

//! Generic SHM-to-Classic (`up_core::Rx -> up_rust::UTransport`) forwarding leg
//! (`UNPROVED_IN_AENEAS`).
//!
//! # Borrow-Scoped Custody and Async Boundary
//!
//! Single-worker SHM transports implement [`up_core::Rx`] without `Send`/`Sync`.
//! [`ShmToClassicDriver::forward_one`] is a synchronous function that executes
//! the complete SHM ingress phase **before returning [`ForwardOneFuture`]** and
//! before any `.await`:
//! 1. Validates [`ShmToClassicBinding`] (rejecting unknown routes and
//!    native-loan bindings/routes before calling [`Rx::poll`]).
//! 2. Polls [`Rx::poll`], inspects metadata and lease evidence, admits through
//!    [`UStreamerKernel`], copies out raw metadata and payload bytes
//!    (`copy_payload_into` on `SourceAccess` routes, `payload` copy on `Held`
//!    routes), and **unconditionally calls [`Rx::release`] synchronously before
//!    returning**.
//! 3. Verifies exact metadata round-trip preservation
//!    (`encode(decode(bytes)) == bytes`) and header consistency via the
//!    injected [`AttributesCodec`], constructs the owned [`UMessage`], and arms
//!    a private drop guard inside [`ForwardOneFuture`] immediately before first
//!    poll.
//!
//! [`ForwardOneFuture`] does **not** borrow the SHM ingress [`Rx`] or the
//! [`AttributesCodec`], so it is `Send + Unpin` even when `Rx` is `!Send + !Sync`.
//! It exclusively borrows `&mut UStreamerKernel` until completion or drop,
//! making cross-engine settlement and mid-flight kernel replacement impossible
//! at compile time. Dropping [`ForwardOneFuture`] (or the future returned by
//! [`ShmToClassicDriver::drain`]) unpolled, before handoff, or after handoff
//! cancels any in-flight [`SendFuture`] via [`SendFuture::cancel`], resamples
//! [`WallClock`] on ordinary non-panicking cancellation (skipping [`WallClock`]
//! after a poll-side panic or during an active caller unwind when
//! [`std::thread::panicking`] is `true`), settles [`Exposure::Uncertain`] via
//! [`ForwardReport::AckLost`] (zero retry) and [`Exposure::NotExposed`] via
//! [`RefusalCode::CANCELLED`], and releases the kernel ordinal once so zero
//! slots strand.
//!
//! # Unwind Custody
//!
//! Both the polled SHM [`RxLease`] and the admitted [`UStreamerKernel`] ordinal
//! remain continuously owned by private RAII unwind guards across every external
//! callback (`Rx`, `WallClock`, `AttributesCodec`, `UTransport`, `SendFuture`):
//! - Immediately after [`Rx::poll`] returns a lease, a private receive guard
//!   releases the lease on unwind before [`Rx::release`] and takes ownership of
//!   the token right before [`Rx::release`] so a panicking release is never
//!   called twice.
//! - Immediately after [`UStreamerKernel::ingest`] admits an ordinal, a private
//!   ordinal guard tracks custody across inspection, payload copy, release,
//!   codec verification, and future construction until the active frame is
//!   stored in persistent future state.
//! - Inside both [`ForwardOneFuture::poll`] and the persistent-state future
//!   returned by [`ShmToClassicDriver::drain`], any in-flight [`SendFuture`] is
//!   held in persistent future state and polled strictly **in place** without
//!   moving it onto `poll()`'s stack or awaiting a local child future. When a
//!   caller retains ownership of the future and catches only a borrowed
//!   `poll()`, a panic inside [`SendFuture::poll`] does not run
//!   [`SendFuture`]'s destructor during `poll()`'s unwind (unlike an external
//!   executor that independently destroys a task/future during unwind). Once
//!   [`SendFuture::poll`] returns a terminal `Poll::Ready` outcome, the driver
//!   settles the kernel ordinal before dropping the outer [`SendFuture`]
//!   wrapper outside unwind; any panic across an external call (`Rx`,
//!   `AttributesCodec`, `WallClock`, [`UTransport::send`],
//!   [`SendFuture::poll`], or retryable [`SendFuture`] teardown) latches
//!   terminal post-panic state so subsequent repolls return
//!   [`ShmToClassicFault::UnexpectedKernelState`] without touching the inner
//!   [`SendFuture`] or double-settling.
//! - Inside drop settlement for both [`ForwardOneFuture`] and
//!   [`ShmToClassicDriver::drain`], a private local unwind settlement guard is
//!   armed before [`SendFuture::cancel`] and cancellation [`WallClock`]
//!   sampling, settling conservatively (`Exposure::Uncertain` via
//!   [`ForwardReport::AckLost`] with zero retry; `Exposure::NotExposed` via
//!   [`RefusalCode::CANCELLED`]). Drop settlement skips [`WallClock`] both
//!   after a poll-side panic and during an active caller unwind
//!   ([`std::thread::panicking()`]), while still calling [`SendFuture::cancel`]
//!   once, preserving its returned [`Exposure`] witness on non-poll-panic
//!   drops, and restoring kernel slot capacity.

use crate::codec::{MetadataRejectReason, decode_exact_roundtrip, status_to_refusal};
use std::error::Error;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use up_core::frame::DrainMark;
use up_core::lease::{LeaseError, RxLease};
use up_core::{LoanAccessClass, RefusalCode, ReleaseOutcome, RouteHandle, Rx, UStatusCode};
use up_rust::platform::WallClock;
use up_rust::{
    AttributesCodec, CommitError, Exposure, SendFuture, UAttributes, UMessage, UTransport,
};
use up_streamer_core::{
    CarrierPlacement, ForwardError, ForwardReport, LoanAccess, MetadataEvidence, OpaqueCarrier,
    ProtectionClaim, QueueCapacity, ReleaseFailure, RouteAdmission, RouteError, SubmitFinish,
    SubmitStart, UStreamerKernel,
};

fn sample_wall(clock: Option<&dyn WallClock>) -> Option<u64> {
    clock.and_then(WallClock::now_ms)
}

fn validate_binding<
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
>(
    kernel: &UStreamerKernel<N, S, R, M, ENC>,
    binding: ShmToClassicBinding,
) -> Result<(), ShmToClassicFault> {
    let Some(route) = kernel.route(binding.route_id) else {
        return Err(ShmToClassicFault::Kernel(RouteError::UnknownRoute));
    };
    if binding.native_representation.is_some() || route.declared_native().is_some() {
        return Err(ShmToClassicFault::UnsupportedNativeBinding);
    }
    Ok(())
}

fn release_checked<
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
>(
    kernel: &mut UStreamerKernel<N, S, R, M, ENC>,
    route: u32,
    ordinal: u64,
) -> Result<(), ShmToClassicFault> {
    kernel
        .release(route, ordinal)
        .map_err(ShmToClassicFault::Kernel)
}

fn discard_and_release_checked<
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
>(
    kernel: &mut UStreamerKernel<N, S, R, M, ENC>,
    route: u32,
    ordinal: u64,
    cause: ForwardError,
) -> Result<(), ShmToClassicFault> {
    kernel
        .discard(route, ordinal, cause)
        .map_err(ShmToClassicFault::Kernel)?;
    release_checked(kernel, route, ordinal)
}

fn settle_uncertain_checked<
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
>(
    kernel: &mut UStreamerKernel<N, S, R, M, ENC>,
    route: u32,
    ordinal: u64,
    carrier: &OpaqueCarrier,
    wall: Option<u64>,
) -> Result<ForwardError, ShmToClassicFault> {
    match kernel.finish_submit(route, ordinal, carrier, ForwardReport::AckLost, wall) {
        Ok(SubmitFinish::Discarded { cause }) => {
            release_checked(kernel, route, ordinal)?;
            Ok(cause)
        }
        Ok(SubmitFinish::Retained) => {
            // Defense-in-depth: even if a route misconfigured `Unknown` as
            // retryable, uncertain exposure NEVER triggers a retry.
            let cause = ForwardError::Failed {
                status: RefusalCode::UNKNOWN,
            };
            discard_and_release_checked(kernel, route, ordinal, cause)?;
            Ok(cause)
        }
        Ok(SubmitFinish::Forwarded) => Err(ShmToClassicFault::UnexpectedKernelState),
        Err(err) => Err(ShmToClassicFault::Kernel(err)),
    }
}

fn settle_cancelled_pre_exposure<
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
>(
    kernel: &mut UStreamerKernel<N, S, R, M, ENC>,
    route: u32,
    ordinal: u64,
    carrier: &OpaqueCarrier,
    wall: Option<u64>,
) {
    let report = ForwardReport::Failure {
        status: RefusalCode::CANCELLED,
    };
    match kernel.finish_submit(route, ordinal, carrier, report, wall) {
        Ok(SubmitFinish::Discarded { .. }) => {
            let _ = kernel.release(route, ordinal);
        }
        Ok(SubmitFinish::Retained) => {
            // A dropped future cannot drive a retry: discard and release the
            // slot immediately so the route is never stranded.
            let _ = discard_and_release_checked(
                kernel,
                route,
                ordinal,
                ForwardError::Failed {
                    status: RefusalCode::CANCELLED,
                },
            );
        }
        Ok(SubmitFinish::Forwarded) | Err(_) => {}
    }
}

/// Static binding pairing one configured kernel route with its SHM ingress
/// [`RouteHandle`] and route-scoped metadata evidence for SHM-to-Classic
/// forwarding.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[must_use]
pub struct ShmToClassicBinding {
    /// Route identity configured in [`UStreamerKernel`].
    pub route_id: u32,
    /// Prepared receive route handle on the SHM ingress transport.
    pub ingress: RouteHandle,
    /// Checked metadata reuse or conversion evidence for this route.
    pub metadata: MetadataEvidence,
    /// Declared native representation identifier. Must be `None` on this
    /// detached byte-only Classic egress leg; any `Some(_)` value is refused
    /// with [`ShmToClassicFault::UnsupportedNativeBinding`] before consuming
    /// ingress.
    pub native_representation: Option<u64>,
    /// When `true`, refuse ingress frames that carry no raw encoded metadata
    /// bytes (`Rx::metadata_bytes` returns `Ok(None)`). Even when `false`, a
    /// [`ProtectionClaim::Claimed`] placement always requires raw metadata bytes.
    pub require_raw_metadata: bool,
}

/// Pre-send frame disposition preserved when [`Rx::release`] fails on the SHM
/// ingress lease.
///
/// Because the SHM ingress lease is always released before returning
/// [`ForwardOneFuture`] and before any Classic [`UTransport::send`] call, a
/// failing ingress release can never occur after Classic exposure.
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub enum ShmPreSendOutcome {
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
    /// Kernel deferred admission due to capacity or ordinal exhaustion; the
    /// dequeued SHM frame was lost at the driver boundary.
    DeferredLost {
        /// Kernel route identity.
        route: u32,
    },
    /// Metadata validation rejected the admitted frame before egress send and
    /// its kernel slot was released.
    MetadataRejected {
        /// Kernel route identity.
        route: u32,
        /// Released occurrence ordinal.
        ordinal: u64,
        /// Reason metadata verification failed.
        reason: MetadataRejectReason,
    },
    /// An admitted frame was discarded and released in the kernel without
    /// calling Classic [`UTransport::send`] because releasing its SHM ingress
    /// lease failed.
    DiscardedBeforeSend {
        /// Kernel route identity.
        route: u32,
        /// Released occurrence ordinal.
        ordinal: u64,
        /// Recorded kernel discard cause.
        cause: ForwardError,
    },
}

/// Observable outcome of forwarding at most one SHM frame to Classic
/// [`UTransport`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub enum ShmToClassicStep {
    /// No ready ingress frame was available below the drain mark.
    Empty,
    /// Frame was copied out of SHM, its ingress lease released before returning
    /// [`ForwardOneFuture`], metadata passed exact round-trip verification,
    /// Classic send succeeded, and the kernel settled forwarded.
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
        /// Release disposition reported by the SHM ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// Classic [`UTransport::send`] failed with [`Exposure::Uncertain`]. The
    /// driver never retried, settled fail-closed as [`ForwardReport::AckLost`]
    /// (`Unknown`), and released the kernel slot.
    UncertainSend {
        /// Kernel route identity.
        route: u32,
        /// Settled occurrence ordinal.
        ordinal: u64,
        /// Transmit attempts executed (`>= 1`).
        attempts: u32,
        /// Cause recorded in route loss counters.
        cause: ForwardError,
        /// Release disposition reported by the SHM ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// Raw or structured metadata failed codec verification (for example
    /// `encode(decode(bytes)) != bytes` due to unknown/unmapped fields) before
    /// Classic send; the kernel ordinal was discarded and released with zero
    /// Classic send attempts.
    MetadataRejected {
        /// Kernel route identity.
        route: u32,
        /// Released occurrence ordinal.
        ordinal: u64,
        /// Specific metadata verification failure.
        reason: MetadataRejectReason,
        /// Release disposition reported by the SHM ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// Ingress carrier construction refused the polled frame before kernel
    /// admission.
    RejectedAtIngress {
        /// Refusal cause from [`OpaqueCarrier::from_ingress`].
        cause: ForwardError,
        /// Release disposition reported by the SHM ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// Kernel refused the frame during admission; its kernel slot and SHM
    /// ingress lease were released.
    Refused {
        /// Kernel route identity.
        route: u32,
        /// Released occurrence ordinal.
        ordinal: u64,
        /// Selected refusal cause.
        cause: ForwardError,
        /// Release disposition reported by the SHM ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// No kernel route reserved the frame's source address.
    Unreserved {
        /// Release disposition reported by the SHM ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// Kernel deferred admission due to capacity or ordinal exhaustion; the
    /// dequeued SHM frame was lost at the driver boundary.
    DeferredLost {
        /// Kernel route identity.
        route: u32,
        /// Release disposition reported by the SHM ingress transport.
        ingress_release: ReleaseOutcome,
    },
    /// Admitted frame was discarded at submit start or after pre-exposure
    /// Classic send failures exhausted retries; its kernel slot was released.
    Discarded {
        /// Kernel route identity.
        route: u32,
        /// Released occurrence ordinal.
        ordinal: u64,
        /// Transmit attempts executed.
        attempts: u32,
        /// Selected refusal cause.
        cause: ForwardError,
        /// Release disposition reported by the SHM ingress transport.
        ingress_release: ReleaseOutcome,
    },
}

/// Transport, inspection, or kernel fault during SHM-to-Classic forwarding.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[must_use]
pub enum ShmToClassicFault {
    /// Polling the SHM ingress transport failed.
    IngressPoll(UStatusCode),
    /// Inspecting the SHM ingress lease failed before kernel admission.
    IngressInspect(UStatusCode),
    /// Inspecting raw metadata bytes failed after kernel admission; the
    /// admitted kernel ordinal was discarded and released.
    IngressInspectAfterAdmission {
        /// Kernel route identity.
        route: u32,
        /// Discarded occurrence ordinal.
        ordinal: u64,
        /// Failure status reported by the SHM ingress transport.
        status: UStatusCode,
    },
    /// Reading or copying payload bytes out of SHM failed after kernel
    /// admission; the admitted kernel ordinal was discarded and released.
    IngressRead {
        /// Kernel route identity.
        route: u32,
        /// Discarded occurrence ordinal.
        ordinal: u64,
        /// Failure status reported by the SHM ingress transport (or
        /// [`UStatusCode::DATA_LOSS`] on length/presence mismatch).
        status: UStatusCode,
    },
    /// Kernel route or ordinal transition returned a [`RouteError`].
    Kernel(RouteError),
    /// Binding or configured route declared a native loan representation on
    /// this detached byte-only Classic egress leg; refused before consuming
    /// ingress so the serialized encoding filter is never bypassed.
    UnsupportedNativeBinding,
    /// Kernel admitted or reported a route identity different from
    /// [`ShmToClassicBinding::route_id`].
    RouteMismatch {
        /// Route identity configured on the binding.
        expected: u32,
        /// Route identity reported by [`UStreamerKernel::ingest`].
        actual: u32,
    },
    /// Kernel returned an unreachable transition answer.
    UnexpectedKernelState,
}

impl fmt::Display for ShmToClassicFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IngressPoll(code) => write!(f, "SHM ingress poll failed: {code}"),
            Self::IngressInspect(code) => write!(f, "SHM ingress lease inspection failed: {code}"),
            Self::IngressInspectAfterAdmission {
                route,
                ordinal,
                status,
            } => write!(
                f,
                "SHM ingress metadata inspection failed after admission on route {route} ordinal {ordinal}: {status}"
            ),
            Self::IngressRead {
                route,
                ordinal,
                status,
            } => write!(
                f,
                "SHM ingress payload read failed on route {route} ordinal {ordinal}: {status}"
            ),
            Self::Kernel(err) => write!(f, "kernel state error: {err}"),
            Self::UnsupportedNativeBinding => f.write_str(
                "native loan binding or native route identity is unsupported on a detached Classic byte egress leg",
            ),
            Self::RouteMismatch { expected, actual } => write!(
                f,
                "kernel route mismatch: expected route {expected}, got route {actual}"
            ),
            Self::UnexpectedKernelState => {
                f.write_str("kernel returned an unreachable transition answer")
            }
        }
    }
}

impl Error for ShmToClassicFault {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Kernel(err) => Some(err),
            _ => None,
        }
    }
}

/// Error returned by [`ForwardOneFuture`] and [`ShmToClassicDriver::drain`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub enum ShmToClassicError {
    /// A step fault occurred while polling, inspecting, copying, or settling,
    /// and any polled SHM ingress lease was released cleanly.
    Step(ShmToClassicFault),
    /// Releasing the polled SHM ingress lease failed prior to Classic dispatch.
    IngressRelease {
        /// Pre-send outcome or fault preserved alongside the release failure.
        step: Result<ShmPreSendOutcome, ShmToClassicFault>,
        /// Failure reported by [`Rx::release`], including foreign-token status.
        release: ReleaseFailure,
    },
}

impl fmt::Display for ShmToClassicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Step(fault) => write!(f, "{fault}"),
            Self::IngressRelease { step, release } => match step {
                Ok(outcome) => write!(f, "{release} after pre-send outcome {outcome:?}"),
                Err(fault) => write!(f, "{release} after step fault: {fault}"),
            },
        }
    }
}

impl Error for ShmToClassicError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Step(fault) => Some(fault),
            Self::IngressRelease { release, .. } => Some(release),
        }
    }
}

/// Counts collected across one bounded [`ShmToClassicDriver::drain`] pass.
///
/// Always satisfies
/// `processed == forwarded + uncertain_sends + metadata_rejected + deferred_lost + not_forwarded`.
#[derive(Copy, Clone, Default, Debug, PartialEq, Eq, Hash)]
#[must_use]
pub struct ShmToClassicDrainSummary {
    /// Total settled frames processed (excluding empty poll and pre-admission faults).
    pub processed: usize,
    /// Frames forwarded cleanly onto Classic [`UTransport`].
    pub forwarded: usize,
    /// Frames terminated with [`Exposure::Uncertain`] (never retried).
    pub uncertain_sends: usize,
    /// Frames rejected at the metadata codec/round-trip boundary before send.
    pub metadata_rejected: usize,
    /// Frames lost because the kernel deferred admission after destructive poll.
    pub deferred_lost: usize,
    /// Frames rejected at ingress, refused, unreserved, discarded, or settled
    /// lost after post-admission ingress faults.
    pub not_forwarded: usize,
}

impl ShmToClassicDrainSummary {
    fn record_step(&mut self, step: &ShmToClassicStep) {
        match step {
            ShmToClassicStep::Empty => {}
            ShmToClassicStep::Forwarded { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.forwarded = self.forwarded.saturating_add(1);
            }
            ShmToClassicStep::UncertainSend { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.uncertain_sends = self.uncertain_sends.saturating_add(1);
            }
            ShmToClassicStep::MetadataRejected { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.metadata_rejected = self.metadata_rejected.saturating_add(1);
            }
            ShmToClassicStep::DeferredLost { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.deferred_lost = self.deferred_lost.saturating_add(1);
            }
            ShmToClassicStep::RejectedAtIngress { .. }
            | ShmToClassicStep::Refused { .. }
            | ShmToClassicStep::Unreserved { .. }
            | ShmToClassicStep::Discarded { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.not_forwarded = self.not_forwarded.saturating_add(1);
            }
        }
    }

    fn record_fault(&mut self, fault: ShmToClassicFault) {
        match fault {
            ShmToClassicFault::IngressInspectAfterAdmission { .. }
            | ShmToClassicFault::IngressRead { .. } => {
                self.processed = self.processed.saturating_add(1);
                self.not_forwarded = self.not_forwarded.saturating_add(1);
            }
            ShmToClassicFault::IngressPoll(_)
            | ShmToClassicFault::IngressInspect(_)
            | ShmToClassicFault::Kernel(_)
            | ShmToClassicFault::UnsupportedNativeBinding
            | ShmToClassicFault::RouteMismatch { .. }
            | ShmToClassicFault::UnexpectedKernelState => {}
        }
    }

    fn record_error(&mut self, error: &ShmToClassicError) {
        match error {
            ShmToClassicError::Step(fault) => self.record_fault(*fault),
            ShmToClassicError::IngressRelease { step, .. } => match step {
                Ok(ShmPreSendOutcome::MetadataRejected { .. }) => {
                    self.processed = self.processed.saturating_add(1);
                    self.metadata_rejected = self.metadata_rejected.saturating_add(1);
                }
                Ok(ShmPreSendOutcome::DeferredLost { .. }) => {
                    self.processed = self.processed.saturating_add(1);
                    self.deferred_lost = self.deferred_lost.saturating_add(1);
                }
                Ok(
                    ShmPreSendOutcome::RejectedAtIngress { .. }
                    | ShmPreSendOutcome::Refused { .. }
                    | ShmPreSendOutcome::Unreserved
                    | ShmPreSendOutcome::DiscardedBeforeSend { .. },
                ) => {
                    self.processed = self.processed.saturating_add(1);
                    self.not_forwarded = self.not_forwarded.saturating_add(1);
                }
                Err(fault) => self.record_fault(*fault),
            },
        }
    }
}

/// Partial drain counts preserved alongside the stopping [`ShmToClassicError`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub struct ShmToClassicDrainError {
    /// Counts for all frames settled before stopping.
    pub summary: ShmToClassicDrainSummary,
    /// Fault that stopped the drain.
    pub error: ShmToClassicError,
}

impl fmt::Display for ShmToClassicDrainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SHM-to-Classic drain stopped after {} processed ({} forwarded, {} uncertain, {} metadata-rejected, {} capacity-lost, {} not-forwarded): {}",
            self.summary.processed,
            self.summary.forwarded,
            self.summary.uncertain_sends,
            self.summary.metadata_rejected,
            self.summary.deferred_lost,
            self.summary.not_forwarded,
            self.error
        )
    }
}

impl Error for ShmToClassicDrainError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.error)
    }
}

fn release_failure_from_lease_error(err: LeaseError<RxLease>) -> ReleaseFailure {
    let exposure = err.exposure();
    let status = err.status();
    let returned_foreign_token = match err.into_token() {
        Some(token) => {
            let _ = (token.origin(), token.slot(), token.generation());
            true
        }
        None => false,
    };
    ReleaseFailure {
        status,
        exposure,
        returned_foreign_token,
    }
}

/// Map a Classic [`CommitError`] into a kernel [`ForwardReport`] and whether
/// exposure is uncertain.
///
/// Post-acceptance / uncertain errors (`Exposure::Uncertain`) ALWAYS map to
/// [`ForwardReport::AckLost`] (`RefusalCode::UNKNOWN`) and NEVER retry — even
/// when `raw_status_for_diagnostics()` carries a transient code such as
/// `UNAVAILABLE`.
fn classify_classic_commit_error(error: &CommitError) -> (ForwardReport, bool) {
    match error.exposure() {
        Exposure::Uncertain => (ForwardReport::AckLost, true),
        Exposure::NotExposed => (
            ForwardReport::Failure {
                status: status_to_refusal(error.status().code()),
            },
            false,
        ),
    }
}

struct CopiedIngress {
    route: u32,
    ordinal: u64,
    route_retries: u8,
    carrier: OpaqueCarrier,
    placement: CarrierPlacement,
    expected_attrs: UAttributes,
    raw_metadata: Option<Vec<u8>>,
    payload: Option<Vec<u8>>,
    forwarded_len: Option<u32>,
}

enum PreparedIngress {
    Admitted(Box<CopiedIngress>),
    Terminal(ShmPreSendOutcome),
}

struct RxLeaseGuard<'i, I: Rx> {
    ingress: &'i mut I,
    lease: Option<RxLease>,
}

impl<'i, I: Rx> RxLeaseGuard<'i, I> {
    fn new(ingress: &'i mut I, lease: RxLease) -> Self {
        Self {
            ingress,
            lease: Some(lease),
        }
    }

    fn borrow(&self) -> Option<(&I, &RxLease)> {
        self.lease.as_ref().map(|lease| (&*self.ingress, lease))
    }

    fn release_once(mut self) -> Option<Result<ReleaseOutcome, LeaseError<RxLease>>> {
        let lease = self.lease.take()?;
        Some(self.ingress.release(lease))
    }
}

impl<I: Rx> Drop for RxLeaseGuard<'_, I> {
    fn drop(&mut self) {
        if let Some(lease) = self.lease.take() {
            let _ = self.ingress.release(lease);
        }
    }
}

struct KernelOrdinalGuard<
    'k,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> {
    kernel: &'k mut UStreamerKernel<N, S, R, M, ENC>,
    armed: Option<(u32, u64)>,
}

impl<'k, const N: usize, const S: usize, const R: usize, const M: usize, const ENC: usize>
    KernelOrdinalGuard<'k, N, S, R, M, ENC>
{
    fn disarmed(kernel: &'k mut UStreamerKernel<N, S, R, M, ENC>) -> Self {
        Self {
            kernel,
            armed: None,
        }
    }

    fn kernel(&self) -> &UStreamerKernel<N, S, R, M, ENC> {
        self.kernel
    }

    fn kernel_mut(&mut self) -> &mut UStreamerKernel<N, S, R, M, ENC> {
        self.kernel
    }

    fn arm(&mut self, route: u32, ordinal: u64) {
        self.armed = Some((route, ordinal));
    }

    fn disarm(&mut self) {
        self.armed = None;
    }

    fn discard_and_release(&mut self, cause: ForwardError) -> Result<(), ShmToClassicFault> {
        let Some((route, ordinal)) = self.armed.take() else {
            return Err(ShmToClassicFault::UnexpectedKernelState);
        };
        discard_and_release_checked(self.kernel, route, ordinal, cause)
    }
}

impl<const N: usize, const S: usize, const R: usize, const M: usize, const ENC: usize> Drop
    for KernelOrdinalGuard<'_, N, S, R, M, ENC>
{
    fn drop(&mut self) {
        if let Some((route, ordinal)) = self.armed.take() {
            let _ = discard_and_release_checked(
                self.kernel,
                route,
                ordinal,
                ForwardError::Failed {
                    status: RefusalCode::CANCELLED,
                },
            );
        }
    }
}

struct DropSettleGuard<
    'k,
    'c,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> {
    kernel: &'k mut UStreamerKernel<N, S, R, M, ENC>,
    carrier: &'c OpaqueCarrier,
    armed: Option<(u32, u64, Exposure)>,
}

impl<'k, 'c, const N: usize, const S: usize, const R: usize, const M: usize, const ENC: usize>
    DropSettleGuard<'k, 'c, N, S, R, M, ENC>
{
    fn new(
        kernel: &'k mut UStreamerKernel<N, S, R, M, ENC>,
        route: u32,
        ordinal: u64,
        carrier: &'c OpaqueCarrier,
        exposure: Exposure,
    ) -> Self {
        Self {
            kernel,
            carrier,
            armed: Some((route, ordinal, exposure)),
        }
    }

    fn set_exposure(&mut self, new_exposure: Exposure) {
        if let Some((_, _, exposure)) = &mut self.armed {
            *exposure = new_exposure;
        }
    }

    fn disarm(&mut self) {
        self.armed = None;
    }
}

impl<const N: usize, const S: usize, const R: usize, const M: usize, const ENC: usize> Drop
    for DropSettleGuard<'_, '_, N, S, R, M, ENC>
{
    fn drop(&mut self) {
        let Some((route, ordinal, exposure)) = self.armed.take() else {
            return;
        };
        match exposure {
            Exposure::Uncertain => {
                let _ = settle_uncertain_checked(self.kernel, route, ordinal, self.carrier, None);
            }
            Exposure::NotExposed => {
                settle_cancelled_pre_exposure(self.kernel, route, ordinal, self.carrier, None);
            }
        }
    }
}

fn inspect_admit_and_copy<
    I: Rx,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
>(
    ordinal_guard: &mut KernelOrdinalGuard<'_, N, S, R, M, ENC>,
    lease_guard: &RxLeaseGuard<'_, I>,
    binding: ShmToClassicBinding,
    wall_clock: Option<&dyn WallClock>,
) -> Result<PreparedIngress, ShmToClassicFault> {
    let Some((ingress, lease)) = lease_guard.borrow() else {
        return Err(ShmToClassicFault::UnexpectedKernelState);
    };

    let (
        route_loan_access,
        route_retries,
        forwarded_len,
        lease_access,
        carrier_res,
        expected_attrs_res,
    ) = {
        let Some(route) = ordinal_guard.kernel().route(binding.route_id) else {
            return Err(ShmToClassicFault::Kernel(RouteError::UnknownRoute));
        };
        let meta = ingress
            .meta(lease)
            .map_err(ShmToClassicFault::IngressInspect)?;
        let lease_ev = ingress
            .lease_evidence(lease)
            .map_err(ShmToClassicFault::IngressInspect)?;
        let forwarded_len = meta.payload_len();
        // Classic egress is a detached byte-only leg: never construct a
        // `CarrierBody::Loaned` carrier so the serialized encoding filter
        // always governs payload admission.
        let carrier_res = OpaqueCarrier::from_ingress(
            meta.attributes(),
            route.source(),
            forwarded_len,
            None,
            lease_ev,
            binding.metadata,
        );
        let expected_attrs_res = UAttributes::try_from(meta.attributes());
        (
            route.loan_access(),
            route.retries(),
            forwarded_len,
            lease_ev.access_class,
            carrier_res,
            expected_attrs_res,
        )
    };

    let carrier = match carrier_res {
        Ok(carrier) => carrier,
        Err(cause) => {
            return Ok(PreparedIngress::Terminal(
                ShmPreSendOutcome::RejectedAtIngress { cause },
            ));
        }
    };

    let admit_wall = sample_wall(wall_clock);
    let (route, ordinal, placement) =
        match ordinal_guard
            .kernel_mut()
            .ingest(&carrier, QueueCapacity::Available, admit_wall)
        {
            RouteAdmission::Admitted {
                route,
                ordinal,
                placement,
            } => {
                // Arm kernel ordinal custody immediately upon admission so any
                // subsequent panic in metadata read, payload copy, release, or
                // codec verification settles and frees the kernel slot cleanly.
                ordinal_guard.arm(route, ordinal);
                if route != binding.route_id {
                    ordinal_guard.discard_and_release(ForwardError::RouteUnauthorized)?;
                    return Err(ShmToClassicFault::RouteMismatch {
                        expected: binding.route_id,
                        actual: route,
                    });
                }
                (route, ordinal, placement)
            }
            RouteAdmission::Unreserved => {
                return Ok(PreparedIngress::Terminal(ShmPreSendOutcome::Unreserved));
            }
            RouteAdmission::Deferred { route } => {
                if route != binding.route_id {
                    return Err(ShmToClassicFault::RouteMismatch {
                        expected: binding.route_id,
                        actual: route,
                    });
                }
                return Ok(PreparedIngress::Terminal(ShmPreSendOutcome::DeferredLost {
                    route,
                }));
            }
            RouteAdmission::Refused {
                route,
                ordinal,
                cause,
            } => {
                release_checked(ordinal_guard.kernel_mut(), route, ordinal)?;
                if route != binding.route_id {
                    return Err(ShmToClassicFault::RouteMismatch {
                        expected: binding.route_id,
                        actual: route,
                    });
                }
                return Ok(PreparedIngress::Terminal(ShmPreSendOutcome::Refused {
                    route,
                    ordinal,
                    cause,
                }));
            }
            RouteAdmission::Parked { route, ordinal, .. } => {
                discard_and_release_checked(
                    ordinal_guard.kernel_mut(),
                    route,
                    ordinal,
                    ForwardError::Full,
                )?;
                return Err(ShmToClassicFault::UnexpectedKernelState);
            }
            RouteAdmission::Evicted {
                route,
                ordinal,
                victim,
                ..
            } => {
                release_checked(ordinal_guard.kernel_mut(), route, victim)?;
                discard_and_release_checked(
                    ordinal_guard.kernel_mut(),
                    route,
                    ordinal,
                    ForwardError::Full,
                )?;
                return Err(ShmToClassicFault::UnexpectedKernelState);
            }
        };

    let expected_attrs = match expected_attrs_res {
        Ok(attrs) => attrs,
        Err(import_err) => {
            ordinal_guard.discard_and_release(ForwardError::EnvelopeUnrepresentable)?;
            return Ok(PreparedIngress::Terminal(
                ShmPreSendOutcome::MetadataRejected {
                    route,
                    ordinal,
                    reason: MetadataRejectReason::ImportFailed(import_err),
                },
            ));
        }
    };

    let raw_metadata = match ingress.metadata_bytes(lease) {
        Ok(Some(bytes)) => {
            if bytes.is_empty() {
                ordinal_guard.discard_and_release(ForwardError::MetadataUnsupported)?;
                return Ok(PreparedIngress::Terminal(
                    ShmPreSendOutcome::MetadataRejected {
                        route,
                        ordinal,
                        reason: MetadataRejectReason::EmptyRawBytes,
                    },
                ));
            }
            Some(bytes.to_vec())
        }
        Ok(None) => {
            if binding.require_raw_metadata || matches!(placement.claim, ProtectionClaim::Claimed) {
                ordinal_guard.discard_and_release(ForwardError::MetadataUnsupported)?;
                return Ok(PreparedIngress::Terminal(
                    ShmPreSendOutcome::MetadataRejected {
                        route,
                        ordinal,
                        reason: MetadataRejectReason::MissingRawBytes,
                    },
                ));
            }
            None
        }
        Err(status) => {
            let cause = ForwardError::Failed {
                status: status_to_refusal(status),
            };
            ordinal_guard.discard_and_release(cause)?;
            return Err(ShmToClassicFault::IngressInspectAfterAdmission {
                route,
                ordinal,
                status,
            });
        }
    };

    let use_source_access = matches!(lease_access, LoanAccessClass::SourceAccess)
        || matches!(route_loan_access, LoanAccess::SourceAccess);

    let payload = match forwarded_len {
        None => None,
        Some(expected_len) => {
            let expected_usize = up_core::platform::u32_to_usize(expected_len);
            if use_source_access {
                let mut buf = Vec::new();
                if buf.try_reserve_exact(expected_usize).is_err() {
                    let status = UStatusCode::RESOURCE_EXHAUSTED;
                    let cause = ForwardError::Failed {
                        status: status_to_refusal(status),
                    };
                    ordinal_guard.discard_and_release(cause)?;
                    return Err(ShmToClassicFault::IngressRead {
                        route,
                        ordinal,
                        status,
                    });
                }
                buf.resize(expected_usize, 0u8);
                match ingress.copy_payload_into(lease, &mut buf) {
                    Ok(Some(copied)) if copied == expected_usize => Some(buf),
                    Ok(Some(_) | None) => {
                        let status = UStatusCode::DATA_LOSS;
                        let cause = ForwardError::Failed {
                            status: status_to_refusal(status),
                        };
                        ordinal_guard.discard_and_release(cause)?;
                        return Err(ShmToClassicFault::IngressRead {
                            route,
                            ordinal,
                            status,
                        });
                    }
                    Err(status) => {
                        let cause = ForwardError::Failed {
                            status: status_to_refusal(status),
                        };
                        ordinal_guard.discard_and_release(cause)?;
                        return Err(ShmToClassicFault::IngressRead {
                            route,
                            ordinal,
                            status,
                        });
                    }
                }
            } else {
                match ingress.payload(lease) {
                    Ok(Some(src)) if src.len() == expected_usize => Some(src.to_vec()),
                    Ok(Some(_) | None) => {
                        let status = UStatusCode::DATA_LOSS;
                        let cause = ForwardError::Failed {
                            status: status_to_refusal(status),
                        };
                        ordinal_guard.discard_and_release(cause)?;
                        return Err(ShmToClassicFault::IngressRead {
                            route,
                            ordinal,
                            status,
                        });
                    }
                    Err(status) => {
                        let cause = ForwardError::Failed {
                            status: status_to_refusal(status),
                        };
                        ordinal_guard.discard_and_release(cause)?;
                        return Err(ShmToClassicFault::IngressRead {
                            route,
                            ordinal,
                            status,
                        });
                    }
                }
            }
        }
    };

    Ok(PreparedIngress::Admitted(Box::new(CopiedIngress {
        route,
        ordinal,
        route_retries,
        carrier,
        placement,
        expected_attrs,
        raw_metadata,
        payload,
        forwarded_len,
    })))
}

fn pre_send_to_step(
    outcome: ShmPreSendOutcome,
    ingress_release: ReleaseOutcome,
) -> ShmToClassicStep {
    match outcome {
        ShmPreSendOutcome::RejectedAtIngress { cause } => ShmToClassicStep::RejectedAtIngress {
            cause,
            ingress_release,
        },
        ShmPreSendOutcome::Refused {
            route,
            ordinal,
            cause,
        } => ShmToClassicStep::Refused {
            route,
            ordinal,
            cause,
            ingress_release,
        },
        ShmPreSendOutcome::Unreserved => ShmToClassicStep::Unreserved { ingress_release },
        ShmPreSendOutcome::DeferredLost { route } => ShmToClassicStep::DeferredLost {
            route,
            ingress_release,
        },
        ShmPreSendOutcome::MetadataRejected {
            route,
            ordinal,
            reason,
        } => ShmToClassicStep::MetadataRejected {
            route,
            ordinal,
            reason,
            ingress_release,
        },
        ShmPreSendOutcome::DiscardedBeforeSend {
            route,
            ordinal,
            cause,
        } => ShmToClassicStep::Discarded {
            route,
            ordinal,
            attempts: 0,
            cause,
            ingress_release,
        },
    }
}

fn prepare_forward_one<
    'a,
    I: Rx,
    C: AttributesCodec + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
>(
    kernel: &mut UStreamerKernel<N, S, R, M, ENC>,
    ingress: &mut I,
    binding: ShmToClassicBinding,
    mark: DrainMark,
    codec: &C,
    wall_clock: Option<&dyn WallClock>,
) -> ForwardBody<'a> {
    // 1. Validate route identity and native-leg constraints BEFORE destructive `Rx::poll`.
    if let Err(fault) = validate_binding(kernel, binding) {
        return ForwardBody::Immediate(Some(Err(ShmToClassicError::Step(fault))));
    }

    // 2. Poll SHM ingress synchronously.
    let lease = match ingress.poll(binding.ingress, mark) {
        Ok(Some(lease)) => lease,
        Ok(None) => return ForwardBody::Immediate(Some(Ok(ShmToClassicStep::Empty))),
        Err(status) => {
            return ForwardBody::Immediate(Some(Err(ShmToClassicError::Step(
                ShmToClassicFault::IngressPoll(status),
            ))));
        }
    };

    // 3. Arm outer kernel-ordinal custody and inner SHM receive-lease custody
    //    (LIFO drop releases `RxLease` first, then settles any admitted kernel
    //    ordinal). Inspect metadata, admit in kernel, copy raw metadata and
    //    payload bytes, then UNCONDITIONALLY release the SHM ingress lease
    //    BEFORE codec verification and BEFORE returning `ForwardOneFuture`.
    let mut ordinal_guard = KernelOrdinalGuard::disarmed(kernel);
    let lease_guard = RxLeaseGuard::new(ingress, lease);
    let stage_res = inspect_admit_and_copy(&mut ordinal_guard, &lease_guard, binding, wall_clock);
    let Some(release_res) = lease_guard.release_once() else {
        return ForwardBody::Immediate(Some(Err(ShmToClassicError::Step(
            ShmToClassicFault::UnexpectedKernelState,
        ))));
    };
    let (copied, ingress_release) = match release_res {
        Ok(ingress_release) => match stage_res {
            Ok(PreparedIngress::Admitted(copied)) => (copied, ingress_release),
            Ok(PreparedIngress::Terminal(outcome)) => {
                return ForwardBody::Immediate(Some(Ok(pre_send_to_step(
                    outcome,
                    ingress_release,
                ))));
            }
            Err(fault) => {
                return ForwardBody::Immediate(Some(Err(ShmToClassicError::Step(fault))));
            }
        },
        Err(lease_err) => {
            let release = release_failure_from_lease_error(lease_err);
            let preserved = match stage_res {
                Ok(PreparedIngress::Admitted(copied)) => {
                    // Classic send has not occurred yet; discard and release the
                    // admitted kernel ordinal so no kernel slot leaks.
                    let cause = ForwardError::Failed {
                        status: status_to_refusal(release.status),
                    };
                    match ordinal_guard.discard_and_release(cause) {
                        Ok(()) => Ok(ShmPreSendOutcome::DiscardedBeforeSend {
                            route: copied.route,
                            ordinal: copied.ordinal,
                            cause,
                        }),
                        Err(fault) => Err(fault),
                    }
                }
                Ok(PreparedIngress::Terminal(outcome)) => Ok(outcome),
                Err(fault) => Err(fault),
            };
            return ForwardBody::Immediate(Some(Err(ShmToClassicError::IngressRelease {
                step: preserved,
                release,
            })));
        }
    };

    // 4. SHM lease is now released while `ordinal_guard` remains armed. Verify
    //    exact metadata round-trip preservation (`encode(decode(bytes)) == bytes`)
    //    and header consistency synchronously so `ForwardOneFuture` borrows
    //    neither `ingress` nor `codec`.
    let CopiedIngress {
        route,
        ordinal,
        route_retries,
        carrier,
        placement,
        expected_attrs,
        raw_metadata,
        payload,
        forwarded_len,
    } = *copied;

    let attrs_res = match raw_metadata.as_deref() {
        Some(raw_bytes) => match decode_exact_roundtrip(codec, raw_bytes) {
            Ok(decoded) if decoded == expected_attrs => Ok(decoded),
            Ok(_) => Err(MetadataRejectReason::HeaderMismatch),
            Err(reason) => Err(reason),
        },
        None => Ok(expected_attrs),
    };

    let attributes = match attrs_res {
        Ok(attrs) => attrs,
        Err(reason) => {
            if let Err(fault) = ordinal_guard.discard_and_release(ForwardError::MetadataUnsupported)
            {
                return ForwardBody::Immediate(Some(Err(ShmToClassicError::Step(fault))));
            }
            return ForwardBody::Immediate(Some(Ok(ShmToClassicStep::MetadataRejected {
                route,
                ordinal,
                reason,
                ingress_release,
            })));
        }
    };

    let message = match UMessage::from_parts(attributes, payload) {
        Ok(message) => message,
        Err(_) => {
            if let Err(fault) = ordinal_guard.discard_and_release(ForwardError::Malformed) {
                return ForwardBody::Immediate(Some(Err(ShmToClassicError::Step(fault))));
            }
            return ForwardBody::Immediate(Some(Ok(ShmToClassicStep::Discarded {
                route,
                ordinal,
                attempts: 0,
                cause: ForwardError::Malformed,
                ingress_release,
            })));
        }
    };

    // Allocate the persistent future state BEFORE disarming `ordinal_guard`,
    // then transfer custody directly into `ForwardOneFuture`.
    let max_attempts = u32::from(route_retries).saturating_add(1);
    let active = Box::new(ActiveForward {
        route,
        ordinal,
        max_attempts,
        attempts_done: 0,
        carrier,
        placement,
        message,
        forwarded_len,
        ingress_release,
        kernel_stage: KernelStage::PreSubmit,
        settled: false,
        poll_panicked: false,
        exposure: Exposure::NotExposed,
        phase: ForwardPhase::ReadyToSubmit,
    });
    ordinal_guard.disarm();
    ForwardBody::Active(active)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum KernelStage {
    PreSubmit,
    Invoked,
}

enum ForwardPhase<'a> {
    ReadyToSubmit,
    InFlight {
        send_fut: SendFuture<'a>,
        submit_wall: Option<u64>,
    },
    Terminal,
}

struct ActiveForward<'a> {
    route: u32,
    ordinal: u64,
    max_attempts: u32,
    attempts_done: u32,
    carrier: OpaqueCarrier,
    placement: CarrierPlacement,
    message: UMessage,
    forwarded_len: Option<u32>,
    ingress_release: ReleaseOutcome,
    kernel_stage: KernelStage,
    settled: bool,
    poll_panicked: bool,
    exposure: Exposure,
    phase: ForwardPhase<'a>,
}

enum ForwardBody<'a> {
    Immediate(Option<Result<ShmToClassicStep, ShmToClassicError>>),
    Active(Box<ActiveForward<'a>>),
}

fn poll_active_forward<
    'a,
    E: UTransport + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
>(
    kernel: &mut UStreamerKernel<N, S, R, M, ENC>,
    egress: &'a E,
    wall_clock: Option<&'a dyn WallClock>,
    active: &mut ActiveForward<'a>,
    cx: &mut Context<'_>,
) -> Poll<Result<ShmToClassicStep, ShmToClassicError>> {
    loop {
        if active.settled || active.poll_panicked {
            return Poll::Ready(Err(ShmToClassicError::Step(
                ShmToClassicFault::UnexpectedKernelState,
            )));
        }

        match &active.phase {
            ForwardPhase::Terminal => {
                return Poll::Ready(Err(ShmToClassicError::Step(
                    ShmToClassicFault::UnexpectedKernelState,
                )));
            }
            ForwardPhase::ReadyToSubmit => {
                if active.attempts_done >= active.max_attempts {
                    let cause = ForwardError::Failed {
                        status: RefusalCode::INTERNAL,
                    };
                    let outcome = match discard_and_release_checked(
                        kernel,
                        active.route,
                        active.ordinal,
                        cause,
                    ) {
                        Ok(()) => Ok(ShmToClassicStep::Discarded {
                            route: active.route,
                            ordinal: active.ordinal,
                            attempts: active.attempts_done,
                            cause,
                            ingress_release: active.ingress_release,
                        }),
                        Err(fault) => Err(ShmToClassicError::Step(fault)),
                    };
                    active.settled = true;
                    active.phase = ForwardPhase::Terminal;
                    return Poll::Ready(outcome);
                }

                // Latch `poll_panicked` before any external callback
                // (`WallClock`, message clone, `UTransport::send`) so an
                // unwind leaves this frame terminal and settles once in
                // `drop_active_forward` without re-calling `WallClock`.
                active.poll_panicked = true;
                // Resample wall clock at every submit start (after decode and on every retry).
                let submit_wall = sample_wall(wall_clock);
                match kernel.start_submit(
                    active.route,
                    active.ordinal,
                    &active.carrier,
                    submit_wall,
                ) {
                    Err(err) => {
                        active.settled = true;
                        active.poll_panicked = false;
                        active.phase = ForwardPhase::Terminal;
                        return Poll::Ready(Err(ShmToClassicError::Step(
                            ShmToClassicFault::Kernel(err),
                        )));
                    }
                    Ok(SubmitStart::Discarded { cause }) => {
                        let outcome = match release_checked(kernel, active.route, active.ordinal) {
                            Ok(()) => Ok(ShmToClassicStep::Discarded {
                                route: active.route,
                                ordinal: active.ordinal,
                                attempts: active.attempts_done,
                                cause,
                                ingress_release: active.ingress_release,
                            }),
                            Err(fault) => Err(ShmToClassicError::Step(fault)),
                        };
                        active.settled = true;
                        active.poll_panicked = false;
                        active.phase = ForwardPhase::Terminal;
                        return Poll::Ready(outcome);
                    }
                    Ok(SubmitStart::Invoked { .. }) => {
                        active.attempts_done = active.attempts_done.saturating_add(1);
                        active.kernel_stage = KernelStage::Invoked;
                        active.exposure = Exposure::NotExposed;
                    }
                }

                let msg_to_send = active.message.clone();
                // Mark exposure uncertain right before calling external
                // `UTransport::send` so any unwind settles fail-closed via
                // `AckLost` with zero retry.
                active.exposure = Exposure::Uncertain;
                let send_fut = egress.send(msg_to_send);
                active.phase = ForwardPhase::InFlight {
                    send_fut,
                    submit_wall,
                };
                active.poll_panicked = false;
            }
            ForwardPhase::InFlight { .. } => {
                // Latch `poll_panicked` and conservative `Exposure::Uncertain`
                // before polling `send_fut` strictly IN PLACE via `&mut active.phase`.
                // Because `send_fut` is never moved onto `poll()`'s stack, a panic
                // inside `send_fut.poll(cx)` does not drop `send_fut` during `poll()`'s
                // unwind.
                active.poll_panicked = true;
                active.exposure = Exposure::Uncertain;

                let (send_res, submit_wall) = {
                    let ForwardPhase::InFlight {
                        send_fut,
                        submit_wall,
                    } = &mut active.phase
                    else {
                        active.poll_panicked = false;
                        return Poll::Ready(Err(ShmToClassicError::Step(
                            ShmToClassicFault::UnexpectedKernelState,
                        )));
                    };
                    let submit_wall = *submit_wall;
                    match Pin::new(send_fut).poll(cx) {
                        Poll::Pending => {
                            active.poll_panicked = false;
                            return Poll::Pending;
                        }
                        Poll::Ready(res) => (res, submit_wall),
                    }
                };

                match send_res {
                    Ok(()) => {
                        // A completed send is final under the submit-start
                        // eligibility decision. Settle the kernel ordinal
                        // FIRST (`active.settled = true`), then drop
                        // `send_fut` outside unwind.
                        let outcome = match kernel.finish_submit(
                            active.route,
                            active.ordinal,
                            &active.carrier,
                            ForwardReport::Success,
                            submit_wall,
                        ) {
                            Ok(SubmitFinish::Forwarded) => Ok(ShmToClassicStep::Forwarded {
                                route: active.route,
                                ordinal: active.ordinal,
                                attempts: active.attempts_done,
                                payload_bytes: active.forwarded_len,
                                placement: active.placement,
                                ingress_release: active.ingress_release,
                            }),
                            Ok(SubmitFinish::Discarded { cause }) => {
                                match release_checked(kernel, active.route, active.ordinal) {
                                    Ok(()) => Ok(ShmToClassicStep::Discarded {
                                        route: active.route,
                                        ordinal: active.ordinal,
                                        attempts: active.attempts_done,
                                        cause,
                                        ingress_release: active.ingress_release,
                                    }),
                                    Err(fault) => Err(ShmToClassicError::Step(fault)),
                                }
                            }
                            Ok(SubmitFinish::Retained) => {
                                let cause = ForwardError::Failed {
                                    status: RefusalCode::INTERNAL,
                                };
                                let _ = discard_and_release_checked(
                                    kernel,
                                    active.route,
                                    active.ordinal,
                                    cause,
                                );
                                Err(ShmToClassicError::Step(
                                    ShmToClassicFault::UnexpectedKernelState,
                                ))
                            }
                            Err(err) => {
                                Err(ShmToClassicError::Step(ShmToClassicFault::Kernel(err)))
                            }
                        };
                        active.settled = true;
                        let old_phase =
                            std::mem::replace(&mut active.phase, ForwardPhase::Terminal);
                        drop(old_phase);
                        active.poll_panicked = false;
                        return Poll::Ready(outcome);
                    }
                    Err(commit_err) => {
                        let (report, is_uncertain) = classify_classic_commit_error(&commit_err);
                        active.exposure = commit_err.exposure();
                        // Resample wall clock at every failed disposition
                        // while `active.poll_panicked` remains `true` and
                        // `send_fut` stays in place in `active.phase`.
                        let finish_wall = sample_wall(wall_clock);

                        if is_uncertain {
                            let outcome = match settle_uncertain_checked(
                                kernel,
                                active.route,
                                active.ordinal,
                                &active.carrier,
                                finish_wall,
                            ) {
                                Ok(cause) => Ok(ShmToClassicStep::UncertainSend {
                                    route: active.route,
                                    ordinal: active.ordinal,
                                    attempts: active.attempts_done,
                                    cause,
                                    ingress_release: active.ingress_release,
                                }),
                                Err(fault) => Err(ShmToClassicError::Step(fault)),
                            };
                            active.settled = true;
                            let old_phase =
                                std::mem::replace(&mut active.phase, ForwardPhase::Terminal);
                            drop(old_phase);
                            active.poll_panicked = false;
                            return Poll::Ready(outcome);
                        }

                        match kernel.finish_submit(
                            active.route,
                            active.ordinal,
                            &active.carrier,
                            report,
                            finish_wall,
                        ) {
                            Ok(SubmitFinish::Retained) => {
                                // Kernel returned the ordinal to parked
                                // pre-submit state; update custody fields
                                // before dropping the retryable `send_fut`
                                // outside unwind while `poll_panicked` stays
                                // armed.
                                active.kernel_stage = KernelStage::PreSubmit;
                                active.exposure = Exposure::NotExposed;
                                let old_phase = std::mem::replace(
                                    &mut active.phase,
                                    ForwardPhase::ReadyToSubmit,
                                );
                                drop(old_phase);
                                active.poll_panicked = false;
                            }
                            Ok(SubmitFinish::Discarded { cause }) => {
                                let outcome =
                                    match release_checked(kernel, active.route, active.ordinal) {
                                        Ok(()) => Ok(ShmToClassicStep::Discarded {
                                            route: active.route,
                                            ordinal: active.ordinal,
                                            attempts: active.attempts_done,
                                            cause,
                                            ingress_release: active.ingress_release,
                                        }),
                                        Err(fault) => Err(ShmToClassicError::Step(fault)),
                                    };
                                active.settled = true;
                                let old_phase =
                                    std::mem::replace(&mut active.phase, ForwardPhase::Terminal);
                                drop(old_phase);
                                active.poll_panicked = false;
                                return Poll::Ready(outcome);
                            }
                            Ok(SubmitFinish::Forwarded) => {
                                active.settled = true;
                                let old_phase =
                                    std::mem::replace(&mut active.phase, ForwardPhase::Terminal);
                                drop(old_phase);
                                active.poll_panicked = false;
                                return Poll::Ready(Err(ShmToClassicError::Step(
                                    ShmToClassicFault::UnexpectedKernelState,
                                )));
                            }
                            Err(err) => {
                                active.settled = true;
                                let old_phase =
                                    std::mem::replace(&mut active.phase, ForwardPhase::Terminal);
                                drop(old_phase);
                                active.poll_panicked = false;
                                return Poll::Ready(Err(ShmToClassicError::Step(
                                    ShmToClassicFault::Kernel(err),
                                )));
                            }
                        }
                    }
                }
            }
        }
    }
}

fn drop_active_forward<
    'a,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
>(
    kernel: &mut UStreamerKernel<N, S, R, M, ENC>,
    wall_clock: Option<&dyn WallClock>,
    active: &mut ActiveForward<'a>,
) -> Option<Exposure> {
    if active.settled {
        return None;
    }

    match active.kernel_stage {
        KernelStage::PreSubmit => {
            active.phase = ForwardPhase::Terminal;
            let _ = discard_and_release_checked(
                kernel,
                active.route,
                active.ordinal,
                ForwardError::Failed {
                    status: RefusalCode::CANCELLED,
                },
            );
            active.settled = true;
            None
        }
        KernelStage::Invoked => {
            // Arm local unwind settlement guard FIRST (outermost on stack)
            // with `active.exposure` (conservative `Exposure::Uncertain` if
            // `send` was invoked; `Exposure::NotExposed` if panic occurred
            // before `send` or after a `NotExposed` result) and `wall = None`
            // on unwind so `WallClock` is never re-invoked after a panic.
            let mut guard = DropSettleGuard::new(
                kernel,
                active.route,
                active.ordinal,
                &active.carrier,
                active.exposure,
            );
            let mut final_exposure = active.exposure;

            if let ForwardPhase::InFlight { send_fut, .. } =
                std::mem::replace(&mut active.phase, ForwardPhase::Terminal)
            {
                let observed = send_fut.cancel();
                if !active.poll_panicked {
                    final_exposure = observed;
                    guard.set_exposure(observed);
                }
            }

            // Skip external `WallClock` reads both after a poll-side panic and
            // when dropping during an active caller unwind (`panicking()`).
            let settle_wall = if active.poll_panicked || std::thread::panicking() {
                None
            } else {
                sample_wall(wall_clock)
            };

            guard.disarm();
            drop(guard);

            match final_exposure {
                Exposure::Uncertain => {
                    let _ = settle_uncertain_checked(
                        kernel,
                        active.route,
                        active.ordinal,
                        &active.carrier,
                        settle_wall,
                    );
                }
                Exposure::NotExposed => {
                    settle_cancelled_pre_exposure(
                        kernel,
                        active.route,
                        active.ordinal,
                        &active.carrier,
                        settle_wall,
                    );
                }
            }
            active.settled = true;
            Some(final_exposure)
        }
    }
}

/// Borrow-scoped, drop-guarded future returned by
/// [`ShmToClassicDriver::forward_one`] (`UNPROVED_IN_AENEAS`).
///
/// The SHM ingress [`RxLease`] has **already been released** and metadata exact
/// round-trip verification has already completed before this future is returned.
/// `ForwardOneFuture` holds no borrow of [`Rx`] or [`AttributesCodec`] (so it
/// is `Send + Unpin` even when `Rx` is `!Send + !Sync`) and exclusively borrows
/// the owning [`UStreamerKernel`] until completion or drop.
///
/// In-flight [`SendFuture`] values are polled strictly in place without moving
/// them onto `poll()`'s stack, so when a caller retains ownership of
/// `ForwardOneFuture` and catches only a borrowed `poll()`, a panic inside
/// [`SendFuture::poll`] defers inner teardown until `ForwardOneFuture` itself
/// is dropped outside unwind (unlike an external executor that independently
/// drops the future during unwind). Dropping `ForwardOneFuture` at any point
/// (unpolled, before Classic handoff, after Classic handoff, after a caught
/// poll panic, or during a caller unwind) cancels any in-flight [`SendFuture`]
/// via [`SendFuture::cancel`], resamples [`WallClock`] on ordinary
/// non-panicking cancellation (skipping [`WallClock`] both after a poll-side
/// panic and during an active caller unwind when [`std::thread::panicking`] is
/// `true`), settles [`Exposure::Uncertain`] via [`ForwardReport::AckLost`]
/// (never retrying) and [`Exposure::NotExposed`] via
/// [`RefusalCode::CANCELLED`], and releases the kernel ordinal once so zero
/// slots strand.
#[must_use = "futures do nothing unless polled or awaited"]
pub struct ForwardOneFuture<
    'a,
    E: UTransport + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> {
    kernel: &'a mut UStreamerKernel<N, S, R, M, ENC>,
    egress: &'a E,
    wall_clock: Option<&'a dyn WallClock>,
    body: ForwardBody<'a>,
}

impl<
    'a,
    E: UTransport + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> fmt::Debug for ForwardOneFuture<'a, E, N, S, R, M, ENC>
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state_label = match &self.body {
            ForwardBody::Immediate(Some(_)) => "Ready",
            ForwardBody::Immediate(None) => "Done",
            ForwardBody::Active(active) => {
                if active.settled || active.poll_panicked {
                    "Done"
                } else {
                    match &active.phase {
                        ForwardPhase::ReadyToSubmit => "ReadyToSubmit",
                        ForwardPhase::InFlight { .. } => "InFlight",
                        ForwardPhase::Terminal => "Done",
                    }
                }
            }
        };
        f.debug_struct("ForwardOneFuture")
            .field("state", &state_label)
            .finish_non_exhaustive()
    }
}

impl<
    'a,
    E: UTransport + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> Future for ForwardOneFuture<'a, E, N, S, R, M, ENC>
{
    type Output = Result<ShmToClassicStep, ShmToClassicError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        match &mut this.body {
            ForwardBody::Immediate(slot) => {
                let result = slot.take().unwrap_or(Err(ShmToClassicError::Step(
                    ShmToClassicFault::UnexpectedKernelState,
                )));
                Poll::Ready(result)
            }
            ForwardBody::Active(active) => {
                poll_active_forward(this.kernel, this.egress, this.wall_clock, active, cx)
            }
        }
    }
}

impl<
    'a,
    E: UTransport + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> Drop for ForwardOneFuture<'a, E, N, S, R, M, ENC>
{
    fn drop(&mut self) {
        if let ForwardBody::Active(active) = &mut self.body {
            let _ = drop_active_forward(self.kernel, self.wall_clock, active);
        }
    }
}

struct DrainFuture<
    'a,
    I: Rx,
    E: UTransport + ?Sized,
    C: AttributesCodec + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> {
    kernel: &'a mut UStreamerKernel<N, S, R, M, ENC>,
    egress: &'a E,
    codec: &'a C,
    ingress: &'a mut I,
    binding: ShmToClassicBinding,
    mark: DrainMark,
    max_frames: usize,
    wall_clock: Option<&'a dyn WallClock>,
    validated: bool,
    done: bool,
    summary: ShmToClassicDrainSummary,
    active: Option<Box<ActiveForward<'a>>>,
}

impl<
    'a,
    I: Rx,
    E: UTransport + ?Sized,
    C: AttributesCodec + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> Future for DrainFuture<'a, I, E, C, N, S, R, M, ENC>
{
    type Output = Result<ShmToClassicDrainSummary, ShmToClassicDrainError>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(Err(ShmToClassicDrainError {
                summary: this.summary,
                error: ShmToClassicError::Step(ShmToClassicFault::UnexpectedKernelState),
            }));
        }

        if !this.validated {
            if let Err(fault) = validate_binding(this.kernel, this.binding) {
                this.done = true;
                return Poll::Ready(Err(ShmToClassicDrainError {
                    summary: this.summary,
                    error: ShmToClassicError::Step(fault),
                }));
            }
            this.validated = true;
        }

        loop {
            if let Some(active) = this.active.as_deref_mut() {
                // Arm terminal latch across `poll_active_forward` while keeping
                // `active` persistently stored in `this.active` (polled strictly
                // in place, never moved onto `poll()`'s stack). Any panic leaves
                // `DrainFuture` terminal and defers `SendFuture` teardown until
                // `DrainFuture` itself is dropped.
                this.done = true;
                let step_res = match poll_active_forward(
                    this.kernel,
                    this.egress,
                    this.wall_clock,
                    active,
                    cx,
                ) {
                    Poll::Pending => {
                        this.done = false;
                        return Poll::Pending;
                    }
                    Poll::Ready(res) => res,
                };
                this.active = None;
                match step_res {
                    Ok(ShmToClassicStep::Empty) => {
                        return Poll::Ready(Ok(this.summary));
                    }
                    Ok(step) => {
                        this.summary.record_step(&step);
                        this.done = false;
                    }
                    Err(error) => {
                        this.summary.record_error(&error);
                        return Poll::Ready(Err(ShmToClassicDrainError {
                            summary: this.summary,
                            error,
                        }));
                    }
                }
            }

            if this.summary.processed >= this.max_frames {
                this.done = true;
                return Poll::Ready(Ok(this.summary));
            }

            // Arm terminal latch across synchronous SHM ingress, clock, and
            // codec preparation so any panic leaves `DrainFuture` terminal
            // without re-invoking ingress, clock, or codec on repoll.
            this.done = true;
            match prepare_forward_one(
                this.kernel,
                this.ingress,
                this.binding,
                this.mark,
                this.codec,
                this.wall_clock,
            ) {
                ForwardBody::Immediate(Some(Ok(ShmToClassicStep::Empty))) => {
                    return Poll::Ready(Ok(this.summary));
                }
                ForwardBody::Immediate(Some(Ok(step))) => {
                    this.summary.record_step(&step);
                    this.done = false;
                }
                ForwardBody::Immediate(Some(Err(error))) => {
                    this.summary.record_error(&error);
                    return Poll::Ready(Err(ShmToClassicDrainError {
                        summary: this.summary,
                        error,
                    }));
                }
                ForwardBody::Immediate(None) => {
                    return Poll::Ready(Err(ShmToClassicDrainError {
                        summary: this.summary,
                        error: ShmToClassicError::Step(ShmToClassicFault::UnexpectedKernelState),
                    }));
                }
                ForwardBody::Active(active) => {
                    this.active = Some(active);
                    this.done = false;
                }
            }
        }
    }
}

impl<
    'a,
    I: Rx,
    E: UTransport + ?Sized,
    C: AttributesCodec + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> Drop for DrainFuture<'a, I, E, C, N, S, R, M, ENC>
{
    fn drop(&mut self) {
        if let Some(active) = self.active.as_deref_mut() {
            let _ = drop_active_forward(self.kernel, self.wall_clock, active);
        }
    }
}

/// Generic QM SHM-to-Classic forwarding driver over any [`up_core::Rx`],
/// [`up_rust::UTransport`], and [`up_rust::AttributesCodec`] (`UNPROVED_IN_AENEAS`).
///
/// Binds no concrete transport, wire format, or async executor. The `!Send`
/// SHM ingress [`Rx`] is consumed synchronously inside
/// [`ShmToClassicDriver::forward_one`]'s preamble and is never stored in the
/// driver or borrowed by [`ForwardOneFuture`].
///
/// Borrow-scoped custody prevents overlapping operations on the same driver or
/// kernel while a [`ForwardOneFuture`] is alive:
///
/// ```compile_fail,E0499
/// use up_core::profiles::CompactBus;
/// use up_core::Rx;
/// use up_rust::{AttributesCodec, UTransport};
/// use up_streamer::{ShmToClassicBinding, StreamerEngine};
///
/// fn cannot_overlap_two_forwards<E: UTransport, C: AttributesCodec>(
///     engine: &mut StreamerEngine,
///     rx: &mut CompactBus<2, 64>,
///     binding: &ShmToClassicBinding,
///     egress: &E,
///     codec: &C,
/// ) {
///     let mark = rx.drain_mark();
///     let mut driver = engine.shm_to_classic(egress, codec);
///     let fut1 = driver.forward_one(rx, binding, mark, None);
///     let fut2 = driver.forward_one(rx, binding, mark, None);
///     let _ = (fut1, fut2);
/// }
/// ```
#[must_use]
pub struct ShmToClassicDriver<
    'k,
    E: UTransport + ?Sized,
    C: AttributesCodec + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> {
    kernel: &'k mut UStreamerKernel<N, S, R, M, ENC>,
    egress: &'k E,
    codec: &'k C,
}

impl<
    'k,
    E: UTransport + ?Sized,
    C: AttributesCodec + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> fmt::Debug for ShmToClassicDriver<'k, E, C, N, S, R, M, ENC>
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShmToClassicDriver")
            .field("kernel", &self.kernel)
            .finish_non_exhaustive()
    }
}

impl<
    'k,
    E: UTransport + ?Sized,
    C: AttributesCodec + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> ShmToClassicDriver<'k, E, C, N, S, R, M, ENC>
{
    /// Bind the driver to `kernel`, Classic `egress`, and header `codec`.
    pub fn new(
        kernel: &'k mut UStreamerKernel<N, S, R, M, ENC>,
        egress: &'k E,
        codec: &'k C,
    ) -> Self {
        Self {
            kernel,
            egress,
            codec,
        }
    }

    /// Synchronously poll at most one SHM frame on `binding`, copy its metadata
    /// and payload bytes, release the SHM [`RxLease`] before returning, verify
    /// metadata exact round-trip via the bound `codec`, admit in `kernel`, and
    /// return a drop-guarded [`ForwardOneFuture`] that drives asynchronous
    /// Classic [`UTransport::send`] and kernel settlement.
    ///
    /// Because [`ForwardOneFuture`] borrows neither `ingress` nor `codec`, a
    /// `!Send + !Sync` SHM [`Rx`] can be dropped or returned to its single
    /// worker before polling or awaiting the returned `Send` future.
    ///
    /// Resamples `wall_clock` at admission, at every submit start (after decode
    /// and on retries), and at every failed disposition (including ordinary
    /// non-panicking drop-time cancellation; skipped after a poll-side panic or
    /// during an active caller unwind when [`std::thread::panicking`] is
    /// `true`). Dropping the returned future unpolled, before handoff, or after
    /// handoff settles and releases the kernel slot cleanly.
    pub fn forward_one<'a, I: Rx>(
        &'a mut self,
        ingress: &mut I,
        binding: &ShmToClassicBinding,
        mark: DrainMark,
        wall_clock: Option<&'a dyn WallClock>,
    ) -> ForwardOneFuture<'a, E, N, S, R, M, ENC> {
        let body =
            prepare_forward_one(self.kernel, ingress, *binding, mark, self.codec, wall_clock);
        ForwardOneFuture {
            kernel: self.kernel,
            egress: self.egress,
            wall_clock,
            body,
        }
    }

    /// Forward up to `max_frames` ready SHM frames below `mark` onto the bound
    /// Classic [`UTransport`].
    ///
    /// Binding validation runs lazily on first poll (even when
    /// `max_frames == 0`). Each frame's SHM ingress lease is released
    /// synchronously before polling Classic delivery. Resamples `wall_clock`
    /// for every drained frame and every submit/failure event (including
    /// ordinary non-panicking drop-time cancellation; skipped after a poll-side
    /// panic or during an active caller unwind when [`std::thread::panicking`]
    /// is `true`). Stops early on empty ingress or on the first
    /// [`ShmToClassicError`].
    ///
    /// The returned persistent-state future keeps any active frame and its
    /// in-flight [`SendFuture`] in persistent future storage and polls it
    /// strictly **in place** without awaiting a local child future on `poll()`'s
    /// stack. When a caller retains ownership of the returned future and
    /// catches only a borrowed `poll()`, a panic inside [`SendFuture::poll`]
    /// defers inner teardown until the caller drops the future outside unwind
    /// (unlike an external executor that independently destroys a future during
    /// unwind). Any panic across ingress, codec, clock, send, poll, or
    /// retryable teardown latches the drain future terminal so subsequent
    /// repolls return [`ShmToClassicDrainError`] with
    /// [`ShmToClassicFault::UnexpectedKernelState`] preserving partial counts
    /// without re-invoking ingress/send/clock or double-settling.
    ///
    /// # Errors
    ///
    /// Returns [`ShmToClassicDrainError`] preserving partial settled counts
    /// alongside the stopping error.
    pub fn drain<'a, I: Rx>(
        &'a mut self,
        ingress: &'a mut I,
        binding: &ShmToClassicBinding,
        mark: DrainMark,
        max_frames: usize,
        wall_clock: Option<&'a dyn WallClock>,
    ) -> impl Future<Output = Result<ShmToClassicDrainSummary, ShmToClassicDrainError>>
    + use<'a, 'k, I, E, C, N, S, R, M, ENC> {
        DrainFuture {
            kernel: self.kernel,
            egress: self.egress,
            codec: self.codec,
            ingress,
            binding: *binding,
            mark,
            max_frames,
            wall_clock,
            validated: false,
            done: false,
            summary: ShmToClassicDrainSummary::default(),
            active: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use up_core::{EncodingId, LeaseEvidence, TopicAddress, UAttributesRef, UUID, UUri};
    use up_streamer_core::{
        CarrierLeg, CoverageChange, EncodingFilter, OverflowStrategy, PayloadPolicy, QueuePolicy,
        RetryCodes, RetryPolicy, RouteDescriptor, RouteLimits, RoutePath, ValidatedStreamerConfig,
    };

    struct CountingClock {
        reads: AtomicUsize,
    }

    impl WallClock for CountingClock {
        fn now_ms(&self) -> Option<u64> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Some(1_700_000_001_000)
        }
    }

    fn make_active_invoked(
        uncertain: bool,
        poll_panicked: bool,
    ) -> (UStreamerKernel<1, 1, 0, 0, 1>, ActiveForward<'static>) {
        let src = UUri::local(0x123, 1, 1, 0x8001).expect("topic");
        let mut cfg = ValidatedStreamerConfig::<1, 1, 0, 0, 1>::new();
        cfg.add_route(RouteDescriptor {
            id: 1,
            source: src.clone(),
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
                    filter: 1,
                    accepted: [Some(1)],
                }),
            },
            limits: RouteLimits {
                max_payload: 64,
                max_token: 0,
                envelope_fields: 12,
            },
            retry: RetryPolicy {
                retries: 0,
                transient: RetryCodes::new(),
                eligible: RetryCodes::new(),
            },
            queue: QueuePolicy {
                retention: 0,
                capacity: 1,
                overflow: OverflowStrategy::Newest,
            },
            monitors: [],
        })
        .expect("route");
        let mut kernel = UStreamerKernel::new(cfg);

        let id = UUID::from_words((1_700_000_000_000u64 << 16) | 0x7000, 1u64 << 63);
        let attrs_ref = UAttributesRef::publish(id, TopicAddress::new(&src).expect("topic"))
            .expect("valid id")
            .with_encoding(EncodingId(1));
        let carrier = OpaqueCarrier::from_ingress(
            &attrs_ref,
            &src,
            Some(2),
            None,
            LeaseEvidence {
                payload_base: 1,
                payload_align: 1,
                extent: 2,
                initialized_len: 2,
                generation: 1,
                access_class: LoanAccessClass::Held,
            },
            MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed),
        )
        .expect("carrier");

        let (route, ordinal, placement) =
            match kernel.ingest(&carrier, QueueCapacity::Available, None) {
                RouteAdmission::Admitted {
                    route,
                    ordinal,
                    placement,
                } => (route, ordinal, placement),
                other => panic!("unexpected admission: {other:?}"),
            };
        assert!(matches!(
            kernel.start_submit(route, ordinal, &carrier, None),
            Ok(SubmitStart::Invoked { .. })
        ));

        let attrs = UAttributes::try_from(&attrs_ref).expect("attrs");
        let message = UMessage::from_parts(attrs, Some(b"ok".to_vec())).expect("message");
        let exposed = Arc::new(AtomicBool::new(uncertain));
        let send_fut = SendFuture::new(Box::pin(std::future::pending()), exposed);

        let active = ActiveForward {
            route,
            ordinal,
            max_attempts: 1,
            attempts_done: 1,
            carrier,
            placement,
            message,
            forwarded_len: Some(2),
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
            kernel_stage: KernelStage::Invoked,
            settled: false,
            poll_panicked,
            exposure: Exposure::Uncertain,
            phase: ForwardPhase::InFlight {
                send_fut,
                submit_wall: None,
            },
        };
        (kernel, active)
    }

    #[test]
    fn drop_active_forward_preserves_exact_exposure_witness_and_skips_clock_on_unwind() {
        // 1. Caller unwind (`std::thread::panicking() == true`) with `!poll_panicked`:
        //    preserves `NotExposed` vs `Uncertain` witness and performs 0 clock reads.
        for (uncertain, expected) in [(false, Exposure::NotExposed), (true, Exposure::Uncertain)] {
            let (mut kernel, mut active) = make_active_invoked(uncertain, false);
            let clock = CountingClock {
                reads: AtomicUsize::new(0),
            };
            let mut observed: Option<Exposure> = None;

            struct RunOnUnwind<'a> {
                kernel: &'a mut UStreamerKernel<1, 1, 0, 0, 1>,
                clock: &'a CountingClock,
                active: &'a mut ActiveForward<'static>,
                observed: &'a mut Option<Exposure>,
            }
            impl Drop for RunOnUnwind<'_> {
                fn drop(&mut self) {
                    assert!(std::thread::panicking());
                    *self.observed =
                        drop_active_forward(self.kernel, Some(self.clock), self.active);
                }
            }

            let caught = catch_unwind(AssertUnwindSafe(|| {
                let _guard = RunOnUnwind {
                    kernel: &mut kernel,
                    clock: &clock,
                    active: &mut active,
                    observed: &mut observed,
                };
                panic!("caller unwind");
            }));
            assert!(caught.is_err());
            assert_eq!(observed, Some(expected));
            assert_eq!(clock.reads.load(Ordering::SeqCst), 0);
            assert_eq!(kernel.occupied(1), Ok(0));
            assert_eq!(kernel.awaiting_release(1), Ok(0));
        }

        // 2. Poll panic (`poll_panicked == true`) outside unwind:
        //    keeps conservative `Exposure::Uncertain` even when witness reports `NotExposed`,
        //    and performs 0 clock reads.
        {
            let (mut kernel, mut active) = make_active_invoked(false, true);
            let clock = CountingClock {
                reads: AtomicUsize::new(0),
            };
            let observed = drop_active_forward(&mut kernel, Some(&clock), &mut active);
            assert_eq!(observed, Some(Exposure::Uncertain));
            assert_eq!(clock.reads.load(Ordering::SeqCst), 0);
            assert_eq!(kernel.occupied(1), Ok(0));
            assert_eq!(kernel.awaiting_release(1), Ok(0));
        }

        // 3. Ordinary non-panicking cancellation (`!panicking && !poll_panicked`):
        //    preserves `NotExposed` vs `Uncertain` witness and DOES read `WallClock` (1 read).
        for (uncertain, expected) in [(false, Exposure::NotExposed), (true, Exposure::Uncertain)] {
            let (mut kernel, mut active) = make_active_invoked(uncertain, false);
            let clock = CountingClock {
                reads: AtomicUsize::new(0),
            };
            let observed = drop_active_forward(&mut kernel, Some(&clock), &mut active);
            assert_eq!(observed, Some(expected));
            assert_eq!(clock.reads.load(Ordering::SeqCst), 1);
            assert_eq!(kernel.occupied(1), Ok(0));
            assert_eq!(kernel.awaiting_release(1), Ok(0));
        }
    }
}
