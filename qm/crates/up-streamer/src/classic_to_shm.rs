// SPDX-License-Identifier: Apache-2.0

//! Generic Classic-to-SHM (`up_rust::UListener -> up_core::Tx`) reverse leg
//! (`UNPROVED_IN_AENEAS`).
//!
//! Provides two composable entry points sharing one kernel-settled forwarding
//! core ([`ClassicToShmDriver::forward_message`]):
//! - [`ClassicToShmListener`]: direct [`up_rust::UListener`] adapter over any
//!   `E: up_core::Tx + Send` that validates route and native-leg constraints
//!   upfront in [`ClassicToShmListener::new`], rejects unsupported reuse or
//!   protection claims without verifiable raw ingress bytes before encoding and
//!   reservation, encodes metadata via the injected [`up_rust::AttributesCodec`],
//!   reserves an egress slot on `Tx`, copies payload bytes, commits, and settles
//!   `NotExposed` / `Uncertain` exposure cleanly without leaking slots.
//! - [`ClassicInboxListener`] + [`ClassicToShmDriver::drain_inbox`]: bounded
//!   `UListener` mailbox (using [`up_rust::UListener::try_on_receive`] with
//!   zero `BoxFuture` allocation) for `!Send` single-worker SHM [`up_core::Tx`]
//!   transports.
//!
//! # Unwind Custody
//!
//! Both the admitted [`UStreamerKernel`] ordinal and any owned SHM
//! [`TxReservation`] remain continuously guarded by private RAII stack guards
//! across every external callback (`AttributesCodec`, `WallClock`, `Tx`):
//! - Immediately after [`UStreamerKernel::ingest`] admits an ordinal, a private
//!   ordinal guard owns kernel cleanup across codec encoding, clock reads,
//!   transmit attempts, and settlement, settling conservatively on unwind
//!   (`CommitExposure::Uncertain` via [`ForwardReport::AckLost`] with zero
//!   retry; `CommitExposure::NotExposed` via [`RefusalCode::CANCELLED`])
//!   without re-invoking a potentially panicking [`WallClock`].
//! - Immediately after [`Tx::reserve`] returns a reservation, a private inner
//!   reservation guard aborts the reservation on unwind before [`Tx::commit`]
//!   and releases token custody right before [`Tx::commit`] or [`Tx::abort`] so
//!   a consumed token is never aborted twice or retried after uncertain commit.

use crate::codec::{MetadataRejectReason, encode_verified_metadata, status_to_refusal};
use std::collections::VecDeque;
use std::error::Error;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use up_core::lease::TxReservation;
use up_core::{
    CommitExposure, FrameMetaRef, LeaseEvidence, LoanAccessClass, RefusalCode, RouteHandle, Tx,
    UStatusCode, UUri, WireFormatId,
};
use up_rust::platform::WallClock;
use up_rust::{AttributesCodec, BoxFuture, UListener, UMessage, UStatus};
use up_streamer_core::{
    CarrierPlacement, ForwardError, ForwardReport, LeaseOp, MetadataEvidence, MetadataSource,
    OpaqueCarrier, ProtectionClaim, QueueCapacity, RouteAdmission, RouteError, SubmitFinish,
    SubmitStart, UStreamerKernel,
};

fn sample_wall(clock: Option<&dyn WallClock>) -> Option<u64> {
    clock.and_then(WallClock::now_ms)
}

fn validate_classic_to_shm_binding<
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
>(
    kernel: &UStreamerKernel<N, S, R, M, ENC>,
    binding: ClassicToShmBinding,
) -> Result<(UUri, u8), ClassicToShmError> {
    let Some(route) = kernel.route(binding.route_id) else {
        return Err(ClassicToShmError::Kernel(RouteError::UnknownRoute));
    };
    if binding.native_representation.is_some() || route.declared_native().is_some() {
        return Err(ClassicToShmError::UnsupportedNativeBinding);
    }
    Ok((route.source().clone(), route.retries()))
}

/// Static binding pairing one configured kernel route with its SHM egress
/// [`RouteHandle`], wire format identifier, and route-scoped metadata evidence
/// for Classic-to-SHM forwarding.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[must_use]
pub struct ClassicToShmBinding {
    /// Route identity configured in [`UStreamerKernel`].
    pub route_id: u32,
    /// Prepared transmit route handle on the SHM egress transport.
    pub egress: RouteHandle,
    /// Wire format identifier bound to `egress`.
    pub wire_format: WireFormatId,
    /// Checked metadata evidence for this route. Because [`UMessage`] carries
    /// only structured attributes and this driver freshly encodes metadata via
    /// the injected [`AttributesCodec`], only converted unclaimed placements
    /// ([`MetadataSource::Converted`] + [`ProtectionClaim::Unclaimed`]) are
    /// accepted; [`MetadataSource::Reused`] or [`ProtectionClaim::Claimed`]
    /// placements are rejected before metadata encoding and egress reservation.
    pub metadata: MetadataEvidence,
    /// Declared native representation identifier. Must be `None` on this
    /// detached byte-only Classic ingress leg; any `Some(_)` value is refused
    /// with [`ClassicToShmError::UnsupportedNativeBinding`] before consuming
    /// ingress or registering a direct listener.
    pub native_representation: Option<u64>,
}

/// Observable outcome of forwarding one Classic [`UMessage`] onto SHM [`Tx`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub enum ClassicToShmStep {
    /// Frame was validated, metadata encoded via the injected codec, egress
    /// slot reserved, payload copied, committed cleanly, and settled forwarded.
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
    /// SHM egress commit failed with [`CommitExposure::Uncertain`]. The driver
    /// never retried, settled fail-closed via [`ForwardReport::AckLost`]
    /// (`Unknown`), and released the kernel slot.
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
    /// Metadata validation or encoding through the injected codec failed before
    /// reserving an egress slot; the kernel ordinal was discarded and released.
    MetadataRejected {
        /// Kernel route identity.
        route: u32,
        /// Released occurrence ordinal.
        ordinal: u64,
        /// Specific codec validation/encoding refusal.
        reason: MetadataRejectReason,
    },
    /// Ingress carrier construction refused the Classic message before kernel
    /// admission.
    RejectedAtIngress {
        /// Refusal cause.
        cause: ForwardError,
    },
    /// Kernel refused the message during admission; its kernel slot was
    /// released.
    Refused {
        /// Kernel route identity.
        route: u32,
        /// Released occurrence ordinal.
        ordinal: u64,
        /// Selected refusal cause.
        cause: ForwardError,
    },
    /// No kernel route reserved the message's source address.
    Unreserved,
    /// Kernel deferred admission due to capacity or ordinal exhaustion.
    DeferredLost {
        /// Kernel route identity.
        route: u32,
    },
    /// Admitted frame was discarded at submit start or after pre-exposure SHM
    /// egress failures exhausted retries; its kernel slot was released.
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

/// Fault returned by [`ClassicToShmDriver::forward_message`] and
/// [`ClassicToShmListener::new`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub enum ClassicToShmError {
    /// Reading payload bytes from [`UMessage::try_payload`] failed.
    PayloadRead(Box<UStatus>),
    /// A kernel route or ordinal transition returned a [`RouteError`].
    Kernel(RouteError),
    /// Binding or configured route declared a native loan representation on
    /// this detached byte-only Classic ingress leg; refused before consuming
    /// ingress so the serialized encoding filter is never bypassed.
    UnsupportedNativeBinding,
    /// Kernel admitted or reported a route identity different from
    /// [`ClassicToShmBinding::route_id`].
    RouteMismatch {
        /// Route identity configured on the binding.
        expected: u32,
        /// Route identity reported by [`UStreamerKernel::ingest`].
        actual: u32,
    },
    /// Kernel returned an unreachable transition answer.
    UnexpectedKernelState,
    /// SHM egress [`Tx::abort`] failed after a pre-commit slot/copy error.
    EgressAbort {
        /// Kernel route identity.
        route: u32,
        /// Settled occurrence ordinal.
        ordinal: u64,
        /// Transmit attempts started before the abort failed (`>= 1`).
        attempts: u32,
        /// Actionable status code from [`up_core::LeaseError::status`].
        status: UStatusCode,
        /// Exposure reported by [`up_core::LeaseError::exposure`].
        exposure: CommitExposure,
    },
    /// SHM egress returned an intact foreign token for a reservation issued by
    /// the same transport instance (internal custody fault).
    ForeignToken {
        /// Egress operation that returned the foreign token.
        op: LeaseOp,
        /// Actionable status code from [`up_core::LeaseError::status`].
        status: UStatusCode,
        /// Exposure reported by [`up_core::LeaseError::exposure`].
        exposure: CommitExposure,
    },
}

impl fmt::Display for ClassicToShmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PayloadRead(status) => write!(f, "classic payload read failed: {status}"),
            Self::Kernel(err) => write!(f, "kernel state error: {err}"),
            Self::UnsupportedNativeBinding => f.write_str(
                "native loan binding or native route identity is unsupported on a detached Classic byte ingress leg",
            ),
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
                "SHM egress abort failed on route {route} ordinal {ordinal} after {attempts} attempt(s): {status} ({exposure})"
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

impl Error for ClassicToShmError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::PayloadRead(status) => Some(status.as_ref()),
            Self::Kernel(err) => Some(err),
            _ => None,
        }
    }
}

/// Counts accumulated across Classic-to-SHM forwarding calls.
#[derive(Copy, Clone, Default, Debug, PartialEq, Eq, Hash)]
#[must_use]
pub struct ClassicToShmSummary {
    /// Total settled messages processed.
    pub processed: usize,
    /// Messages committed cleanly onto SHM [`Tx`].
    pub forwarded: usize,
    /// Messages terminated with [`CommitExposure::Uncertain`] (never retried).
    pub uncertain_commits: usize,
    /// Messages rejected at codec validation/encoding before egress reserve.
    pub metadata_rejected: usize,
    /// Messages lost because the kernel deferred admission.
    pub deferred_lost: usize,
    /// Messages rejected at ingress, refused, unreserved, or discarded.
    pub not_forwarded: usize,
    /// Messages that terminated with a [`ClassicToShmError`] fault.
    pub faults: usize,
}

impl ClassicToShmSummary {
    fn record_step(&mut self, step: &ClassicToShmStep) {
        self.processed = self.processed.saturating_add(1);
        match step {
            ClassicToShmStep::Forwarded { .. } => {
                self.forwarded = self.forwarded.saturating_add(1);
            }
            ClassicToShmStep::UncertainCommit { .. } => {
                self.uncertain_commits = self.uncertain_commits.saturating_add(1);
            }
            ClassicToShmStep::MetadataRejected { .. } => {
                self.metadata_rejected = self.metadata_rejected.saturating_add(1);
            }
            ClassicToShmStep::DeferredLost { .. } => {
                self.deferred_lost = self.deferred_lost.saturating_add(1);
            }
            ClassicToShmStep::RejectedAtIngress { .. }
            | ClassicToShmStep::Refused { .. }
            | ClassicToShmStep::Unreserved
            | ClassicToShmStep::Discarded { .. } => {
                self.not_forwarded = self.not_forwarded.saturating_add(1);
            }
        }
    }

    fn record_error(&mut self, error: &ClassicToShmError) {
        self.faults = self.faults.saturating_add(1);
        match error {
            ClassicToShmError::EgressAbort {
                exposure: CommitExposure::Uncertain,
                ..
            }
            | ClassicToShmError::ForeignToken {
                exposure: CommitExposure::Uncertain,
                ..
            } => {
                self.processed = self.processed.saturating_add(1);
                self.uncertain_commits = self.uncertain_commits.saturating_add(1);
            }
            ClassicToShmError::EgressAbort {
                exposure: CommitExposure::NotExposed,
                ..
            }
            | ClassicToShmError::ForeignToken {
                exposure: CommitExposure::NotExposed,
                ..
            } => {
                self.processed = self.processed.saturating_add(1);
                self.not_forwarded = self.not_forwarded.saturating_add(1);
            }
            ClassicToShmError::PayloadRead(_)
            | ClassicToShmError::Kernel(_)
            | ClassicToShmError::UnsupportedNativeBinding
            | ClassicToShmError::RouteMismatch { .. }
            | ClassicToShmError::UnexpectedKernelState => {}
        }
    }
}

/// Partial drain summary preserved alongside a stopping [`ClassicToShmError`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub struct ClassicToShmDrainError {
    /// Counts accumulated before stopping.
    pub summary: ClassicToShmSummary,
    /// Fault that stopped the drain.
    pub error: ClassicToShmError,
}

impl fmt::Display for ClassicToShmDrainError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Classic-to-SHM drain stopped after {} processed ({} forwarded, {} uncertain, {} metadata-rejected, {} capacity-lost, {} not-forwarded, {} faults): {}",
            self.summary.processed,
            self.summary.forwarded,
            self.summary.uncertain_commits,
            self.summary.metadata_rejected,
            self.summary.deferred_lost,
            self.summary.not_forwarded,
            self.summary.faults,
            self.error
        )
    }
}

impl Error for ClassicToShmDrainError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.error)
    }
}

/// Serialized byte-slice length witness for [`OpaqueCarrier::from_ingress`]
/// when forwarding detached Classic [`UMessage`] bytes with
/// `native_representation = None` (never used for loaned native payloads).
const fn classic_lease_evidence(payload_len: Option<u32>) -> LeaseEvidence {
    match payload_len {
        None => LeaseEvidence {
            payload_base: 0,
            payload_align: 1,
            extent: 0,
            initialized_len: 0,
            generation: 0,
            access_class: LoanAccessClass::Held,
        },
        Some(len) => LeaseEvidence {
            payload_base: 1,
            payload_align: 1,
            extent: len,
            initialized_len: len,
            generation: 1,
            access_class: LoanAccessClass::Held,
        },
    }
}

enum EgressTxError {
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
) -> Result<(), ClassicToShmError> {
    kernel
        .release(route, ordinal)
        .map_err(ClassicToShmError::Kernel)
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
) -> Result<(), ClassicToShmError> {
    kernel
        .discard(route, ordinal, cause)
        .map_err(ClassicToShmError::Kernel)?;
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
) -> Result<ForwardError, ClassicToShmError> {
    match kernel.finish_submit(route, ordinal, carrier, ForwardReport::AckLost, wall) {
        Ok(SubmitFinish::Discarded { cause }) => {
            release_checked(kernel, route, ordinal)?;
            Ok(cause)
        }
        Ok(SubmitFinish::Retained) => {
            let cause = ForwardError::Failed {
                status: RefusalCode::UNKNOWN,
            };
            discard_and_release_checked(kernel, route, ordinal, cause)?;
            Ok(cause)
        }
        Ok(SubmitFinish::Forwarded) => Err(ClassicToShmError::UnexpectedKernelState),
        Err(err) => Err(ClassicToShmError::Kernel(err)),
    }
}

fn settle_terminal_failure_checked<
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
    status: UStatusCode,
    wall: Option<u64>,
) -> Result<(), ClassicToShmError> {
    let refusal = status_to_refusal(status);
    let report = ForwardReport::Failure { status: refusal };
    match kernel.finish_submit(route, ordinal, carrier, report, wall) {
        Ok(SubmitFinish::Discarded { .. }) => release_checked(kernel, route, ordinal),
        Ok(SubmitFinish::Retained) => {
            let cause = ForwardError::Failed { status: refusal };
            discard_and_release_checked(kernel, route, ordinal, cause)
        }
        Ok(SubmitFinish::Forwarded) => Err(ClassicToShmError::UnexpectedKernelState),
        Err(err) => Err(ClassicToShmError::Kernel(err)),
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

enum ClassicUnwindStage {
    PreSubmit,
    Invoked { exposure: CommitExposure },
}

struct ClassicOrdinalGuard<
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
    armed: Option<(u32, u64, ClassicUnwindStage)>,
}

impl<'k, 'c, const N: usize, const S: usize, const R: usize, const M: usize, const ENC: usize>
    ClassicOrdinalGuard<'k, 'c, N, S, R, M, ENC>
{
    fn new(
        kernel: &'k mut UStreamerKernel<N, S, R, M, ENC>,
        route: u32,
        ordinal: u64,
        carrier: &'c OpaqueCarrier,
    ) -> Self {
        Self {
            kernel,
            carrier,
            armed: Some((route, ordinal, ClassicUnwindStage::PreSubmit)),
        }
    }

    fn set_pre_submit(&mut self) {
        if let Some((_, _, stage)) = &mut self.armed {
            *stage = ClassicUnwindStage::PreSubmit;
        }
    }

    fn set_invoked(&mut self, exposure: CommitExposure) {
        if let Some((_, _, stage)) = &mut self.armed {
            *stage = ClassicUnwindStage::Invoked { exposure };
        }
    }

    fn set_exposure(&mut self, new_exposure: CommitExposure) {
        if let Some((_, _, ClassicUnwindStage::Invoked { exposure })) = &mut self.armed {
            *exposure = new_exposure;
        }
    }

    fn disarm(&mut self) {
        self.armed = None;
    }
}

impl<const N: usize, const S: usize, const R: usize, const M: usize, const ENC: usize> Drop
    for ClassicOrdinalGuard<'_, '_, N, S, R, M, ENC>
{
    fn drop(&mut self) {
        let Some((route, ordinal, stage)) = self.armed.take() else {
            return;
        };
        match stage {
            ClassicUnwindStage::PreSubmit => {
                let _ = discard_and_release_checked(
                    self.kernel,
                    route,
                    ordinal,
                    ForwardError::Failed {
                        status: RefusalCode::CANCELLED,
                    },
                );
            }
            ClassicUnwindStage::Invoked { exposure } => match exposure {
                CommitExposure::Uncertain => {
                    let _ =
                        settle_uncertain_checked(self.kernel, route, ordinal, self.carrier, None);
                }
                CommitExposure::NotExposed => {
                    settle_cancelled_pre_exposure(self.kernel, route, ordinal, self.carrier, None);
                }
            },
        }
    }
}

struct TxReservationGuard<'e, E: Tx> {
    egress: &'e mut E,
    reservation: Option<TxReservation>,
}

impl<'e, E: Tx> TxReservationGuard<'e, E> {
    fn new(egress: &'e mut E, reservation: TxReservation) -> Self {
        Self {
            egress,
            reservation: Some(reservation),
        }
    }

    fn slot_mut(&mut self) -> Result<&mut [u8], UStatusCode> {
        let Some(tx) = self.reservation.as_ref() else {
            return Err(UStatusCode::INTERNAL);
        };
        self.egress.slot_mut(tx)
    }

    fn abort_once(mut self, fallback: EgressTxError) -> EgressTxError {
        let Some(tx) = self.reservation.take() else {
            return fallback;
        };
        match self.egress.abort(tx) {
            Ok(()) => fallback,
            Err(lease_err) => {
                let exposure = lease_err.exposure();
                let status = lease_err.status();
                if let Some(token) = lease_err.into_token() {
                    let _ = (token.origin(), token.slot(), token.generation());
                    return EgressTxError::ForeignToken {
                        op: LeaseOp::EgressAbort,
                        status,
                        exposure,
                    };
                }
                EgressTxError::AbortFailed { status, exposure }
            }
        }
    }

    fn commit_once(mut self, written: Option<u32>) -> Result<(), EgressTxError> {
        let Some(tx) = self.reservation.take() else {
            return Err(EgressTxError::NotExposed(UStatusCode::INTERNAL));
        };
        match self.egress.commit(tx, written) {
            Ok(()) => Ok(()),
            Err(lease_err) => {
                let exposure = lease_err.exposure();
                let status = lease_err.status();
                if let Some(token) = lease_err.into_token() {
                    let _ = (token.origin(), token.slot(), token.generation());
                    return Err(EgressTxError::ForeignToken {
                        op: LeaseOp::EgressCommit,
                        status,
                        exposure,
                    });
                }
                match exposure {
                    CommitExposure::Uncertain => Err(EgressTxError::Uncertain),
                    CommitExposure::NotExposed => Err(EgressTxError::NotExposed(status)),
                }
            }
        }
    }
}

impl<E: Tx> Drop for TxReservationGuard<'_, E> {
    fn drop(&mut self) {
        if let Some(tx) = self.reservation.take() {
            let _ = self.egress.abort(tx);
        }
    }
}

fn attempt_tx_send<
    E: Tx,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
>(
    egress: &mut E,
    ordinal_guard: &mut ClassicOrdinalGuard<'_, '_, N, S, R, M, ENC>,
    binding: ClassicToShmBinding,
    frame_meta: &FrameMetaRef<'_>,
    encoded_meta: &[u8],
    payload: Option<&[u8]>,
) -> Result<(), EgressTxError> {
    let tx = match egress.reserve(binding.egress, frame_meta, Some(encoded_meta)) {
        Ok(tx) => tx,
        Err(status) => return Err(EgressTxError::NotExposed(status)),
    };
    let mut tx_guard = TxReservationGuard::new(egress, tx);

    let written = match payload {
        None => None,
        Some(bytes) => {
            let Some(written_u32) = up_core::platform::usize_to_u32(bytes.len()) else {
                return Err(
                    tx_guard.abort_once(EgressTxError::NotExposed(UStatusCode::OUT_OF_RANGE))
                );
            };
            let dst = match tx_guard.slot_mut() {
                Ok(slot) => slot,
                Err(status) => {
                    return Err(tx_guard.abort_once(EgressTxError::NotExposed(status)));
                }
            };
            let Some(target) = dst.get_mut(..bytes.len()) else {
                return Err(
                    tx_guard.abort_once(EgressTxError::NotExposed(UStatusCode::RESOURCE_EXHAUSTED))
                );
            };
            target.copy_from_slice(bytes);
            Some(written_u32)
        }
    };

    // Mark the outer ordinal guard uncertain right before `Tx::commit`, while
    // `commit_once` consumes the reservation out of `tx_guard` before invoking
    // `Tx::commit` so an unwinding commit is never aborted or retried.
    ordinal_guard.set_exposure(CommitExposure::Uncertain);
    tx_guard.commit_once(written)
}

/// Synchronous Classic-to-SHM forwarding driver over any [`up_core::Tx`]
/// (including `!Send` single-worker SHM transports) (`UNPROVED_IN_AENEAS`).
#[derive(Debug)]
#[must_use]
pub struct ClassicToShmDriver<
    'a,
    E: Tx,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> {
    kernel: &'a mut UStreamerKernel<N, S, R, M, ENC>,
    egress: &'a mut E,
}

impl<'a, E: Tx, const N: usize, const S: usize, const R: usize, const M: usize, const ENC: usize>
    ClassicToShmDriver<'a, E, N, S, R, M, ENC>
{
    /// Bind `kernel` to an SHM egress [`Tx`] transport.
    pub fn new(kernel: &'a mut UStreamerKernel<N, S, R, M, ENC>, egress: &'a mut E) -> Self {
        Self { kernel, egress }
    }

    /// Validate, encode metadata via `codec`, admit in `kernel`, reserve on
    /// `egress`, copy payload bytes, commit, and settle `NotExposed` /
    /// `Uncertain` exposure cleanly without leaking SHM or kernel slots.
    ///
    /// - Refuses native-loan bindings/routes before admission.
    /// - Refuses [`MetadataSource::Reused`] and [`ProtectionClaim::Claimed`]
    ///   placements before metadata encoding and before [`Tx::reserve`] because
    ///   [`UMessage`] carries no original raw ingress wire bytes.
    /// - Resamples `wall_clock` at admission, at every submit start (including
    ///   after metadata encoding and on retries), and at every failed
    ///   disposition.
    /// - Guards both the admitted kernel ordinal and any owned SHM
    ///   [`TxReservation`] continuously across unwinds.
    ///
    /// # Errors
    ///
    /// Returns [`ClassicToShmError`] on binding validation, payload read,
    /// kernel state, egress abort, or foreign-token faults.
    pub fn forward_message<C: AttributesCodec + ?Sized>(
        &mut self,
        binding: ClassicToShmBinding,
        codec: &C,
        message: &UMessage,
        wall_clock: Option<&dyn WallClock>,
    ) -> Result<ClassicToShmStep, ClassicToShmError> {
        let (route_source, route_retries) = validate_classic_to_shm_binding(self.kernel, binding)?;

        let payload = message
            .try_payload()
            .map_err(|status| ClassicToShmError::PayloadRead(Box::new(status)))?;
        let payload_len_u32 = match payload {
            None => None,
            Some(bytes) => match up_core::platform::usize_to_u32(bytes.len()) {
                Some(len) => Some(len),
                None => {
                    return Ok(ClassicToShmStep::RejectedAtIngress {
                        cause: ForwardError::PayloadTooLarge,
                    });
                }
            },
        };

        let attrs_ref = message.attributes().as_attributes_ref();
        let Ok(frame_meta) =
            FrameMetaRef::for_len(&attrs_ref, payload.map(<[u8]>::len), binding.wire_format)
        else {
            return Ok(ClassicToShmStep::RejectedAtIngress {
                cause: ForwardError::Malformed,
            });
        };

        let lease_ev = classic_lease_evidence(payload_len_u32);
        // Classic ingress is a detached byte-only leg: never construct a
        // `CarrierBody::Loaned` carrier so the serialized encoding filter
        // always governs payload admission.
        let carrier = match OpaqueCarrier::from_ingress(
            &attrs_ref,
            &route_source,
            payload_len_u32,
            None,
            lease_ev,
            binding.metadata,
        ) {
            Ok(carrier) => carrier,
            Err(cause) => return Ok(ClassicToShmStep::RejectedAtIngress { cause }),
        };

        let admit_wall = sample_wall(wall_clock);
        let (route, ordinal, placement) =
            match self
                .kernel
                .ingest(&carrier, QueueCapacity::Available, admit_wall)
            {
                RouteAdmission::Admitted {
                    route,
                    ordinal,
                    placement,
                } => {
                    if route != binding.route_id {
                        discard_and_release_checked(
                            self.kernel,
                            route,
                            ordinal,
                            ForwardError::RouteUnauthorized,
                        )?;
                        return Err(ClassicToShmError::RouteMismatch {
                            expected: binding.route_id,
                            actual: route,
                        });
                    }
                    (route, ordinal, placement)
                }
                RouteAdmission::Unreserved => return Ok(ClassicToShmStep::Unreserved),
                RouteAdmission::Deferred { route } => {
                    if route != binding.route_id {
                        return Err(ClassicToShmError::RouteMismatch {
                            expected: binding.route_id,
                            actual: route,
                        });
                    }
                    return Ok(ClassicToShmStep::DeferredLost { route });
                }
                RouteAdmission::Refused {
                    route,
                    ordinal,
                    cause,
                } => {
                    release_checked(self.kernel, route, ordinal)?;
                    if route != binding.route_id {
                        return Err(ClassicToShmError::RouteMismatch {
                            expected: binding.route_id,
                            actual: route,
                        });
                    }
                    return Ok(ClassicToShmStep::Refused {
                        route,
                        ordinal,
                        cause,
                    });
                }
                RouteAdmission::Parked { route, ordinal, .. } => {
                    discard_and_release_checked(self.kernel, route, ordinal, ForwardError::Full)?;
                    return Err(ClassicToShmError::UnexpectedKernelState);
                }
                RouteAdmission::Evicted {
                    route,
                    ordinal,
                    victim,
                    ..
                } => {
                    release_checked(self.kernel, route, victim)?;
                    discard_and_release_checked(self.kernel, route, ordinal, ForwardError::Full)?;
                    return Err(ClassicToShmError::UnexpectedKernelState);
                }
            };

        // Arm continuous kernel-ordinal unwind custody immediately upon
        // admission across metadata encoding, clock reads, transmit attempts,
        // and final settlement.
        let mut ordinal_guard = ClassicOrdinalGuard::new(self.kernel, route, ordinal, &carrier);

        // `UMessage` supplies only structured attributes with no original raw
        // ingress metadata bytes. Freshly encoded bytes cannot satisfy raw
        // byte-reuse equality or an unverified covered-input protection claim.
        if matches!(placement.metadata, MetadataSource::Reused)
            || matches!(placement.claim, ProtectionClaim::Claimed)
        {
            ordinal_guard.disarm();
            discard_and_release_checked(
                ordinal_guard.kernel,
                route,
                ordinal,
                ForwardError::MetadataUnsupported,
            )?;
            return Ok(ClassicToShmStep::MetadataRejected {
                route,
                ordinal,
                reason: MetadataRejectReason::MissingRawBytes,
            });
        }

        let encoded_meta = match encode_verified_metadata(codec, message.attributes()) {
            Ok(bytes) => bytes,
            Err(reason) => {
                ordinal_guard.disarm();
                discard_and_release_checked(
                    ordinal_guard.kernel,
                    route,
                    ordinal,
                    ForwardError::MetadataUnsupported,
                )?;
                return Ok(ClassicToShmStep::MetadataRejected {
                    route,
                    ordinal,
                    reason,
                });
            }
        };

        let max_attempts = u32::from(route_retries).saturating_add(1);
        let mut attempts_done: u32 = 0;

        while attempts_done < max_attempts {
            // Resample wall clock at every submit start (after encoding and on retries).
            let submit_wall = sample_wall(wall_clock);
            match ordinal_guard
                .kernel
                .start_submit(route, ordinal, &carrier, submit_wall)
            {
                Err(err) => {
                    ordinal_guard.disarm();
                    return Err(ClassicToShmError::Kernel(err));
                }
                Ok(SubmitStart::Discarded { cause }) => {
                    ordinal_guard.disarm();
                    release_checked(ordinal_guard.kernel, route, ordinal)?;
                    return Ok(ClassicToShmStep::Discarded {
                        route,
                        ordinal,
                        attempts: attempts_done,
                        cause,
                    });
                }
                Ok(SubmitStart::Invoked { .. }) => {
                    attempts_done = attempts_done.saturating_add(1);
                    ordinal_guard.set_invoked(CommitExposure::NotExposed);
                }
            }

            match attempt_tx_send(
                self.egress,
                &mut ordinal_guard,
                binding,
                &frame_meta,
                &encoded_meta,
                payload,
            ) {
                Ok(()) => {
                    ordinal_guard.disarm();
                    // A completed commit is final under the submit-start
                    // eligibility decision.
                    match ordinal_guard.kernel.finish_submit(
                        route,
                        ordinal,
                        &carrier,
                        ForwardReport::Success,
                        submit_wall,
                    ) {
                        Ok(SubmitFinish::Forwarded) => {
                            return Ok(ClassicToShmStep::Forwarded {
                                route,
                                ordinal,
                                attempts: attempts_done,
                                payload_bytes: payload_len_u32,
                                placement,
                            });
                        }
                        Ok(SubmitFinish::Discarded { cause }) => {
                            release_checked(ordinal_guard.kernel, route, ordinal)?;
                            return Ok(ClassicToShmStep::Discarded {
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
                            discard_and_release_checked(
                                ordinal_guard.kernel,
                                route,
                                ordinal,
                                cause,
                            )?;
                            return Err(ClassicToShmError::UnexpectedKernelState);
                        }
                        Err(err) => return Err(ClassicToShmError::Kernel(err)),
                    }
                }
                Err(EgressTxError::Uncertain) => {
                    ordinal_guard.set_exposure(CommitExposure::Uncertain);
                    let finish_wall = sample_wall(wall_clock);
                    ordinal_guard.disarm();
                    let cause = settle_uncertain_checked(
                        ordinal_guard.kernel,
                        route,
                        ordinal,
                        &carrier,
                        finish_wall,
                    )?;
                    return Ok(ClassicToShmStep::UncertainCommit {
                        route,
                        ordinal,
                        attempts: attempts_done,
                        cause,
                    });
                }
                Err(EgressTxError::AbortFailed { status, exposure }) => {
                    ordinal_guard.set_exposure(exposure);
                    let finish_wall = sample_wall(wall_clock);
                    ordinal_guard.disarm();
                    match exposure {
                        CommitExposure::Uncertain => {
                            let _ = settle_uncertain_checked(
                                ordinal_guard.kernel,
                                route,
                                ordinal,
                                &carrier,
                                finish_wall,
                            )?;
                        }
                        CommitExposure::NotExposed => {
                            settle_terminal_failure_checked(
                                ordinal_guard.kernel,
                                route,
                                ordinal,
                                &carrier,
                                status,
                                finish_wall,
                            )?;
                        }
                    }
                    return Err(ClassicToShmError::EgressAbort {
                        route,
                        ordinal,
                        attempts: attempts_done,
                        status,
                        exposure,
                    });
                }
                Err(EgressTxError::ForeignToken {
                    op,
                    status,
                    exposure,
                }) => {
                    ordinal_guard.set_exposure(exposure);
                    let finish_wall = sample_wall(wall_clock);
                    ordinal_guard.disarm();
                    match exposure {
                        CommitExposure::Uncertain => {
                            let _ = settle_uncertain_checked(
                                ordinal_guard.kernel,
                                route,
                                ordinal,
                                &carrier,
                                finish_wall,
                            )?;
                        }
                        CommitExposure::NotExposed => {
                            settle_terminal_failure_checked(
                                ordinal_guard.kernel,
                                route,
                                ordinal,
                                &carrier,
                                status,
                                finish_wall,
                            )?;
                        }
                    }
                    return Err(ClassicToShmError::ForeignToken {
                        op,
                        status,
                        exposure,
                    });
                }
                Err(EgressTxError::NotExposed(status)) => {
                    ordinal_guard.set_exposure(CommitExposure::NotExposed);
                    let finish_wall = sample_wall(wall_clock);
                    let report = ForwardReport::Failure {
                        status: status_to_refusal(status),
                    };
                    match ordinal_guard.kernel.finish_submit(
                        route,
                        ordinal,
                        &carrier,
                        report,
                        finish_wall,
                    ) {
                        Ok(SubmitFinish::Retained) => {
                            // Kernel moved ordinal back to parked state; switch
                            // unwind guard to pre-submit before the retry loop.
                            ordinal_guard.set_pre_submit();
                        }
                        Ok(SubmitFinish::Discarded { cause }) => {
                            ordinal_guard.disarm();
                            release_checked(ordinal_guard.kernel, route, ordinal)?;
                            return Ok(ClassicToShmStep::Discarded {
                                route,
                                ordinal,
                                attempts: attempts_done,
                                cause,
                            });
                        }
                        Ok(SubmitFinish::Forwarded) => {
                            ordinal_guard.disarm();
                            return Err(ClassicToShmError::UnexpectedKernelState);
                        }
                        Err(err) => {
                            ordinal_guard.disarm();
                            return Err(ClassicToShmError::Kernel(err));
                        }
                    }
                }
            }
        }

        ordinal_guard.disarm();
        let cause = ForwardError::Failed {
            status: RefusalCode::INTERNAL,
        };
        discard_and_release_checked(ordinal_guard.kernel, route, ordinal, cause)?;
        Ok(ClassicToShmStep::Discarded {
            route,
            ordinal,
            attempts: attempts_done,
            cause,
        })
    }

    /// Drain up to `max_frames` queued messages from a [`ClassicInboxListener`]
    /// onto SHM `egress` on the SHM worker thread.
    ///
    /// Refuses unknown routes and native-loan bindings/routes before popping
    /// any message from `inbox`, and resamples `wall_clock` for every drained
    /// message and every submit/failure event.
    ///
    /// # Errors
    ///
    /// Returns [`ClassicToShmDrainError`] preserving partial counts on the
    /// first [`ClassicToShmError`].
    pub fn drain_inbox<C: AttributesCodec + ?Sized>(
        &mut self,
        binding: ClassicToShmBinding,
        codec: &C,
        inbox: &ClassicInboxListener,
        max_frames: usize,
        wall_clock: Option<&dyn WallClock>,
    ) -> Result<ClassicToShmSummary, ClassicToShmDrainError> {
        let mut summary = ClassicToShmSummary::default();
        if let Err(error) = validate_classic_to_shm_binding(self.kernel, binding) {
            return Err(ClassicToShmDrainError { summary, error });
        }
        while summary.processed < max_frames {
            let Some(message) = inbox.try_pop() else {
                break;
            };
            match self.forward_message(binding, codec, &message, wall_clock) {
                Ok(step) => summary.record_step(&step),
                Err(error) => {
                    summary.record_error(&error);
                    return Err(ClassicToShmDrainError { summary, error });
                }
            }
        }
        Ok(summary)
    }
}

struct ListenerState<
    E: Tx,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> {
    kernel: UStreamerKernel<N, S, R, M, ENC>,
    egress: E,
    binding: ClassicToShmBinding,
    summary: ClassicToShmSummary,
    last_result: Option<Result<ClassicToShmStep, ClassicToShmError>>,
}

/// Direct [`up_rust::UListener`] adapter forwarding pushed Classic messages
/// onto an owned `E: up_core::Tx + Send` SHM egress transport
/// (`UNPROVED_IN_AENEAS`).
///
/// Validates route existence and native-leg constraints upfront in
/// [`ClassicToShmListener::new`] before listener registration. Uses
/// [`UListener::try_on_receive`] so Classic transports such as
/// `InMemoryTransport` deliver synchronously with zero `BoxFuture` allocation,
/// and never holds its internal lock across any `.await` point.
#[must_use]
pub struct ClassicToShmListener<
    E: Tx + Send,
    C: AttributesCodec + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> {
    state: Mutex<ListenerState<E, N, S, R, M, ENC>>,
    codec: Arc<C>,
    wall_clock: Option<Arc<dyn WallClock>>,
    lock_faults: AtomicU64,
}

impl<
    E: Tx + Send,
    C: AttributesCodec + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> fmt::Debug for ClassicToShmListener<E, C, N, S, R, M, ENC>
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClassicToShmListener")
            .field("summary", &self.summary())
            .field("lock_faults", &self.lock_faults())
            .finish_non_exhaustive()
    }
}

impl<
    E: Tx + Send,
    C: AttributesCodec + ?Sized,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> ClassicToShmListener<E, C, N, S, R, M, ENC>
{
    /// Validate `binding` against `kernel` and construct a [`UListener`]
    /// adapter owning `kernel` and SHM `egress`.
    ///
    /// Rejects unknown routes and native-loan bindings/routes upfront before
    /// the listener can be registered with a Classic transport.
    ///
    /// # Errors
    ///
    /// Returns [`ClassicToShmError::Kernel`] (`RouteError::UnknownRoute`) if
    /// `binding.route_id` is not configured in `kernel`, or
    /// [`ClassicToShmError::UnsupportedNativeBinding`] if `binding` or the
    /// configured route declares a native representation.
    pub fn new(
        kernel: UStreamerKernel<N, S, R, M, ENC>,
        egress: E,
        binding: ClassicToShmBinding,
        codec: Arc<C>,
        wall_clock: Option<Arc<dyn WallClock>>,
    ) -> Result<Self, ClassicToShmError> {
        let _ = validate_classic_to_shm_binding(&kernel, binding)?;
        Ok(Self {
            state: Mutex::new(ListenerState {
                kernel,
                egress,
                binding,
                summary: ClassicToShmSummary::default(),
                last_result: None,
            }),
            codec,
            wall_clock,
            lock_faults: AtomicU64::new(0),
        })
    }

    fn handle_sync(&self, message: &UMessage) {
        let Ok(mut guard) = self.state.lock() else {
            self.lock_faults.fetch_add(1, Ordering::AcqRel);
            return;
        };
        let state = &mut *guard;
        let result = ClassicToShmDriver::new(&mut state.kernel, &mut state.egress).forward_message(
            state.binding,
            self.codec.as_ref(),
            message,
            self.wall_clock.as_deref(),
        );
        match &result {
            Ok(step) => state.summary.record_step(step),
            Err(error) => state.summary.record_error(error),
        }
        state.last_result = Some(result);
    }

    /// Snapshot of counts recorded by this listener.
    pub fn summary(&self) -> ClassicToShmSummary {
        match self.state.lock() {
            Ok(guard) => guard.summary,
            Err(_) => ClassicToShmSummary::default(),
        }
    }

    /// Most recent forwarding step or fault recorded by this listener.
    #[must_use]
    pub fn last_result(&self) -> Option<Result<ClassicToShmStep, ClassicToShmError>> {
        match self.state.lock() {
            Ok(guard) => guard.last_result.clone(),
            Err(_) => None,
        }
    }

    /// Number of callbacks dropped due to a poisoned internal mutex.
    #[must_use]
    pub fn lock_faults(&self) -> u64 {
        self.lock_faults.load(Ordering::Acquire)
    }

    /// Inspect the owned [`UStreamerKernel`] read-only for telemetry without
    /// unregistering the listener, or return `None` if the internal mutex is
    /// poisoned.
    #[must_use]
    pub fn with_kernel<F, Out>(&self, f: F) -> Option<Out>
    where
        F: FnOnce(&UStreamerKernel<N, S, R, M, ENC>) -> Out,
    {
        let guard = self.state.lock().ok()?;
        Some(f(&guard.kernel))
    }

    /// Consume the listener after unregistering its subscription and recover
    /// the owned kernel and SHM egress transport.
    #[must_use]
    pub fn try_into_parts(self) -> Option<(UStreamerKernel<N, S, R, M, ENC>, E)> {
        let state = self.state.into_inner().ok()?;
        Some((state.kernel, state.egress))
    }
}

impl<
    E: Tx + Send + 'static,
    C: AttributesCodec + ?Sized + 'static,
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const ENC: usize,
> UListener for ClassicToShmListener<E, C, N, S, R, M, ENC>
{
    fn on_receive(&self, message: UMessage) -> BoxFuture<'_, ()> {
        self.handle_sync(&message);
        Box::pin(async {})
    }

    fn try_on_receive(&self, message: UMessage) -> Result<(), UMessage> {
        self.handle_sync(&message);
        Ok(())
    }
}

/// Bounded [`up_rust::UListener`] inbox decoupling Classic push callbacks from
/// a `!Send` single-worker SHM [`up_core::Tx`] thread (`UNPROVED_IN_AENEAS`).
///
/// Overrides [`UListener::try_on_receive`] so Classic transports push directly
/// into the bounded queue with zero `BoxFuture` allocations. Drain on the SHM
/// worker via [`ClassicToShmDriver::drain_inbox`].
#[derive(Debug)]
#[must_use]
pub struct ClassicInboxListener {
    capacity: usize,
    queue: Mutex<VecDeque<UMessage>>,
    dropped_full: AtomicU64,
}

impl ClassicInboxListener {
    /// Create a bounded inbox holding at most `capacity` queued Classic
    /// messages.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            queue: Mutex::new(VecDeque::with_capacity(capacity)),
            dropped_full: AtomicU64::new(0),
        }
    }

    /// Configured queue capacity.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Pop the oldest queued [`UMessage`], if any.
    #[must_use]
    pub fn try_pop(&self) -> Option<UMessage> {
        let mut guard = self.queue.lock().ok()?;
        guard.pop_front()
    }

    /// Current number of queued messages awaiting SHM worker drain.
    #[must_use]
    pub fn queued_len(&self) -> usize {
        match self.queue.lock() {
            Ok(guard) => guard.len(),
            Err(_) => 0,
        }
    }

    /// Number of incoming messages dropped because the bounded inbox was full.
    #[must_use]
    pub fn dropped_full(&self) -> u64 {
        self.dropped_full.load(Ordering::Acquire)
    }

    fn enqueue(&self, message: UMessage) {
        let Ok(mut guard) = self.queue.lock() else {
            self.dropped_full.fetch_add(1, Ordering::AcqRel);
            return;
        };
        if guard.len() >= self.capacity {
            self.dropped_full.fetch_add(1, Ordering::AcqRel);
            return;
        }
        guard.push_back(message);
    }
}

impl UListener for ClassicInboxListener {
    fn on_receive(&self, message: UMessage) -> BoxFuture<'_, ()> {
        self.enqueue(message);
        Box::pin(async {})
    }

    fn try_on_receive(&self, message: UMessage) -> Result<(), UMessage> {
        self.enqueue(message);
        Ok(())
    }
}
