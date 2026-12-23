// SPDX-License-Identifier: Apache-2.0

//! Opaque forwarding transitions: attempt plans, retry and failure
//! dispositions, eviction causes and saturating loss accounting.

use crate::carrier::{CarrierBody, CarrierLeg, OpaqueCarrier};
use crate::config::code_bit;
use crate::routing::{ForwardRoute, RouteGate};
use up_core::{RefusalCode, UCode};

/// Why a frame was refused or discarded: the one selected cause of its loss.
///
/// Errors about the deployment, a route identity or an ordinal have their own
/// types: [`RouteConfigError`](crate::RouteConfigError),
/// [`RouteError`](crate::RouteError) and [`QueueError`](crate::QueueError).
/// A status field is the next hop's canonical code and is never success.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum ForwardError {
    /// Unrecognizable ingress frame.
    Malformed,
    /// Strictly later than creation plus time to live.
    Expired,
    /// The wall clock could not be read for a frame with a time to live.
    ClockUnreadable,
    /// The route gate is closed.
    Gated,
    /// No route reserves the source address.
    Unreserved,
    /// Unsupported or insufficiently initialized loaned payload.
    LoanRejected,
    /// No sound metadata reuse or conversion.
    MetadataUnsupported,
    /// The named encoding filter denies the serialized representation.
    EncodingDenied {
        /// Filter identity.
        filter: u32,
    },
    /// Payload larger than the route limit.
    PayloadTooLarge,
    /// Token longer than the route limit.
    TokenTooLong,
    /// Header not representable in the egress envelope.
    EnvelopeUnrepresentable,
    /// The verified client may not send on this route.
    RouteUnauthorized,
    /// Capacity, retention or eviction.
    Full,
    /// Unparked next-hop failure with its status preserved.
    Failed {
        /// Next-hop status code.
        status: RefusalCode,
    },
    /// Retention alone prevented a retry.
    RetentionFull {
        /// Next-hop status code.
        status: RefusalCode,
    },
    /// Post-submit failure disposed while the route gate is closed.
    GatedFailed {
        /// Next-hop status code.
        status: RefusalCode,
    },
}

// The longest message uses a 36-byte prefix, ": " and a 19-byte status name
// (36 + 2 + 19 = 57 <= 64 bytes). A filter ID takes at most ten decimal digits.
// Assemble the value before applying the caller's width, alignment and precision.
#[cfg(not(charon))]
struct ErrorText {
    bytes: [u8; 64],
    used: usize,
}

#[cfg(not(charon))]
impl core::fmt::Write for ErrorText {
    #[inline]
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.used.checked_add(text.len()).ok_or(core::fmt::Error)?;
        self.bytes
            .get_mut(self.used..end)
            .ok_or(core::fmt::Error)?
            .copy_from_slice(text.as_bytes());
        self.used = end;
        Ok(())
    }
}

#[cfg(not(charon))]
#[inline]
fn pad_error(
    f: &mut core::fmt::Formatter<'_>,
    args: core::fmt::Arguments<'_>,
) -> core::fmt::Result {
    let mut text = ErrorText {
        bytes: [0; 64],
        used: 0,
    };
    core::fmt::write(&mut text, args)?;
    let bytes = text.bytes.get(..text.used).ok_or(core::fmt::Error)?;
    f.pad(core::str::from_utf8(bytes).map_err(|_| core::fmt::Error)?)
}

#[cfg(not(charon))]
impl core::hash::Hash for ForwardError {
    #[inline]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        state.write_u8(self.variant_code());
        state.write_u32(self.detail());
    }
}

#[cfg(not(charon))]
impl core::fmt::Display for ForwardError {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let (text, status) = match self {
            Self::EncodingDenied { filter } => {
                return pad_error(
                    f,
                    format_args!("encoding filter {filter} denies the representation"),
                );
            }
            Self::Failed { status } => ("next hop failed", status),
            Self::RetentionFull { status } => ("no retention left to retry a failure", status),
            Self::GatedFailed { status } => ("next hop failed on a closed route", status),
            Self::Malformed => return f.pad("frame is not recognizable"),
            Self::Expired => return f.pad("frame outlived its time to live"),
            Self::ClockUnreadable => {
                return f.pad("clock is unreadable for a frame that can expire")
            }
            Self::Gated => return f.pad("route gate is closed"),
            Self::Unreserved => return f.pad("no route reserves the source address"),
            Self::LoanRejected => {
                return f.pad("loaned payload is unsupported or not fully initialized");
            }
            Self::MetadataUnsupported => {
                return f.pad("metadata has no sound reuse or conversion");
            }
            Self::PayloadTooLarge => return f.pad("payload exceeds the route limit"),
            Self::TokenTooLong => return f.pad("token exceeds the route limit"),
            Self::EnvelopeUnrepresentable => {
                return f.pad("header does not fit the egress envelope");
            }
            Self::RouteUnauthorized => return f.pad("client may not send on this route"),
            Self::Full => return f.pad("route has no capacity or retention left"),
        };
        pad_error(f, format_args!("{text}: {}", status.code().as_str()))
    }
}

#[cfg(not(charon))]
impl core::error::Error for ForwardError {}

impl ForwardError {
    /// Counter bucket. Every send failure shares one, named by
    /// `Failed` with the status `Unknown`.
    pub const fn bucket(self) -> ForwardError {
        match self {
            ForwardError::Failed { .. }
            | ForwardError::GatedFailed { .. }
            | ForwardError::RetentionFull { .. } => match RefusalCode::from_code(UCode::Unknown) {
                Some(status) => ForwardError::Failed { status },
                None => self,
            },
            other => other,
        }
    }

    /// Declaration position of the variant. Equal causes share it.
    const fn variant_code(self) -> u8 {
        match self {
            ForwardError::Malformed => 0,
            ForwardError::Expired => 1,
            ForwardError::ClockUnreadable => 2,
            ForwardError::Gated => 3,
            ForwardError::Unreserved => 4,
            ForwardError::LoanRejected => 5,
            ForwardError::MetadataUnsupported => 6,
            ForwardError::EncodingDenied { .. } => 7,
            ForwardError::PayloadTooLarge => 8,
            ForwardError::TokenTooLong => 9,
            ForwardError::EnvelopeUnrepresentable => 10,
            ForwardError::RouteUnauthorized => 11,
            ForwardError::Full => 12,
            ForwardError::Failed { .. } => 13,
            ForwardError::RetentionFull { .. } => 14,
            ForwardError::GatedFailed { .. } => 15,
        }
    }

    /// Field carried by the variant: the filter identity, the bit of the
    /// status code, or zero for a variant without a field.
    #[inline(always)]
    fn detail(self) -> u32 {
        match self {
            ForwardError::EncodingDenied { filter } => filter,
            _ => self.status_detail(),
        }
    }

    /// Bit of the status code of a send failure, or zero. Kept out of line so
    /// the dispatch stays a few direct comparisons (no jump table).
    #[inline(never)]
    fn status_detail(self) -> u32 {
        match self {
            ForwardError::Failed { status }
            | ForwardError::RetentionFull { status }
            | ForwardError::GatedFailed { status } => code_bit(status.code()),
            _ => 0,
        }
    }
}

/// Structural equality: the same variant carrying the same field.
impl PartialEq for ForwardError {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        self.variant_code() == other.variant_code() && self.detail() == other.detail()
    }
}

impl Eq for ForwardError {}

/// Transport report for one submit, separating failure from a lost acknowledgment.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub enum ForwardReport {
    /// Delivered. Success is always final.
    Success,
    /// Failed with no physical delivery.
    Failure {
        /// Next-hop status code.
        status: RefusalCode,
    },
    /// Delivery possible despite the failure.
    AckLost,
}

impl ForwardReport {
    /// Status that decides a failed report, or `None` for a success. A lost
    /// acknowledgment reports `Unavailable`.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_core::{RefusalCode, UCode};
    /// use up_streamer_core::ForwardReport;
    ///
    /// assert_eq!(ForwardReport::Success.failure_status(), None);
    /// let lost = ForwardReport::AckLost.failure_status();
    /// assert_eq!(lost.map(RefusalCode::code), Some(UCode::Unavailable));
    /// ```
    #[must_use]
    pub const fn failure_status(&self) -> Option<RefusalCode> {
        match self {
            ForwardReport::Success => None,
            ForwardReport::Failure { status } => Some(*status),
            ForwardReport::AckLost => RefusalCode::from_code(UCode::Unavailable),
        }
    }
}

/// Isolated retry decision before any accounting effect.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum ForwardDisposition {
    /// Retain the frame for another attempt.
    Retain,
    /// Discard the frame with one named cause.
    Discard {
        /// The selected cause.
        cause: ForwardError,
    },
}

impl PartialEq for ForwardDisposition {
    fn eq(&self, other: &Self) -> bool {
        match self {
            ForwardDisposition::Retain => matches!(other, ForwardDisposition::Retain),
            ForwardDisposition::Discard { cause } => {
                matches!(other, ForwardDisposition::Discard { cause: c } if *c == *cause)
            }
        }
    }
}

impl Eq for ForwardDisposition {}

/// Stage of a live frame between admission and final settlement.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum SettlementState {
    /// Not yet submitted.
    Preparing,
    /// A submit is outstanding.
    Invoked,
    /// Retained and waiting for a worker retry.
    Parked,
}

impl PartialEq for SettlementState {
    fn eq(&self, other: &Self) -> bool {
        match self {
            SettlementState::Preparing => matches!(other, SettlementState::Preparing),
            SettlementState::Invoked => matches!(other, SettlementState::Invoked),
            SettlementState::Parked => matches!(other, SettlementState::Parked),
        }
    }
}

impl Eq for SettlementState {}

/// Fresh loan generation for one attempt on a slot leg.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash, PartialOrd, Ord))]
pub struct AttemptKey {
    /// Route identity.
    pub route: u32,
    /// Occurrence ordinal on the route.
    pub ordinal: u64,
    /// Zero-based attempt number of the occurrence.
    pub attempt: u32,
}

/// One executed transmit attempt.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct ForwardAttempt {
    /// Loan generation, absent on a byte leg.
    pub loan: Option<AttemptKey>,
    /// Direct payload copies into this loan.
    pub copies: u8,
}

impl ForwardAttempt {
    /// Plan the payload part of an attempt once at submit start, with no staging.
    pub const fn plan<const M: usize, const E: usize>(
        route: &ForwardRoute<M, E>,
        ordinal: u64,
        attempt: u32,
        body: &CarrierBody,
    ) -> ForwardAttempt {
        match route.egress() {
            CarrierLeg::Bytes => ForwardAttempt {
                loan: None,
                copies: 0,
            },
            CarrierLeg::Slot => ForwardAttempt {
                loan: Some(AttemptKey {
                    route: route.id(),
                    ordinal,
                    attempt,
                }),
                copies: if body.is_present() { 1 } else { 0 },
            },
        }
    }
}

/// What a failed submit leaves to the retry decision.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct FailedSubmit {
    /// Status that decided the failure, from [`ForwardReport::failure_status`].
    pub status: RefusalCode,
    /// Whether the occurrence has or can get a reservation, from
    /// [`ForwardQueue::has_room`](crate::ForwardQueue::has_room) on the worker's
    /// own queue. This is not a query of the kernel's private reservations.
    pub has_room: bool,
    /// Attempts left.
    pub fuel: u8,
}

/// Retry decision after a failed submit. Retention exhaustion is decisive
/// only when the status is transient, eligible and fuel remains.
pub const fn retry_disposition<const M: usize, const E: usize>(
    route: &ForwardRoute<M, E>,
    submit: FailedSubmit,
) -> ForwardDisposition {
    let status = submit.status;
    if route.transient().contains(status.code())
        && route.eligible().contains(status.code())
        && submit.fuel > 0
    {
        if submit.has_room {
            ForwardDisposition::Retain
        } else {
            ForwardDisposition::Discard {
                cause: ForwardError::RetentionFull { status },
            }
        }
    } else {
        ForwardDisposition::Discard {
            cause: ForwardError::Failed { status },
        }
    }
}

/// Single post-failure decision for failures and lost acknowledgments:
/// expiry, then an unreadable clock, then a closed gate, then retry eligibility.
pub const fn failure_disposition<const M: usize, const E: usize>(
    route: &ForwardRoute<M, E>,
    frame: &OpaqueCarrier,
    gate: RouteGate,
    wall: Option<u64>,
    submit: FailedSubmit,
) -> ForwardDisposition {
    match frame.check_expiry(wall) {
        Err(cause) => ForwardDisposition::Discard { cause },
        Ok(()) => match gate {
            RouteGate::Closed => ForwardDisposition::Discard {
                cause: ForwardError::GatedFailed {
                    status: submit.status,
                },
            },
            RouteGate::Open => retry_disposition(route, submit),
        },
    }
}

/// Cause recorded for an evicted frame under full precedence: expiry,
/// then an unreadable clock, then a closed gate, otherwise eviction.
pub const fn victim_cause(
    victim: &OpaqueCarrier,
    gate: RouteGate,
    wall: Option<u64>,
) -> ForwardError {
    match victim.check_expiry(wall) {
        Err(cause) => cause,
        Ok(()) => match gate {
            RouteGate::Closed => ForwardError::Gated,
            RouteGate::Open => ForwardError::Full,
        },
    }
}

/// Largest tally, `u32::MAX`. Spelled as a literal because the Aeneas
/// `-impl-namespace` library has no model of the associated constant.
const TALLY_MAX: u32 = 4_294_967_295;

/// Saturating 32-bit tally. The increment reaching `u32::MAX` is exact and
/// the next one only latches overflow.
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
struct LossTally {
    total: u32,
    saturated: bool,
}

const ZERO_TALLY: LossTally = LossTally {
    total: 0,
    saturated: false,
};

impl LossTally {
    fn bumped(self) -> LossTally {
        if self.total == TALLY_MAX {
            LossTally {
                total: self.total,
                saturated: true,
            }
        } else {
            LossTally {
                total: self.total.saturating_add(1),
                saturated: self.saturated,
            }
        }
    }
}

/// Per-route loss counters, one per refusal bucket.
///
/// The encoding-denial cell belongs to the one filter identity the counters
/// are bound to, the route's own filter. A denial naming another filter is
/// outside their domain: it is not counted and reads as zero.
///
/// Move-only: a copy could count one loss and lose another.
///
/// ```compile_fail,E0599
/// let losses = up_streamer_core::LossCounters::new(None);
/// let duplicate = losses.clone();
/// ```
#[must_use]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct LossCounters {
    malformed: LossTally,
    expired: LossTally,
    clock: LossTally,
    gated: LossTally,
    unreserved: LossTally,
    loan: LossTally,
    metadata: LossTally,
    encoding: LossTally,
    payload: LossTally,
    token: LossTally,
    envelope: LossTally,
    unauthorized: LossTally,
    full: LossTally,
    failed: LossTally,
    filter: Option<u32>,
}

impl LossCounters {
    /// All counters at zero, with the encoding-denial cell bound to `filter`.
    pub const fn new(filter: Option<u32>) -> LossCounters {
        LossCounters {
            malformed: ZERO_TALLY,
            expired: ZERO_TALLY,
            clock: ZERO_TALLY,
            gated: ZERO_TALLY,
            unreserved: ZERO_TALLY,
            loan: ZERO_TALLY,
            metadata: ZERO_TALLY,
            encoding: ZERO_TALLY,
            payload: ZERO_TALLY,
            token: ZERO_TALLY,
            envelope: ZERO_TALLY,
            unauthorized: ZERO_TALLY,
            full: ZERO_TALLY,
            failed: ZERO_TALLY,
            filter,
        }
    }

    /// Whether the encoding-denial cell belongs to `filter`.
    const fn binds(&self, filter: u32) -> bool {
        matches!(self.filter, Some(bound) if bound == filter)
    }

    /// Whether `cause` lies in the counters' domain: any cause but a denial by
    /// another encoding filter.
    #[must_use]
    pub const fn covers(&self, cause: ForwardError) -> bool {
        match cause {
            ForwardError::EncodingDenied { filter } => self.binds(filter),
            _ => true,
        }
    }

    /// Count one loss in the bucket of `cause` and report whether it was
    /// counted. A denial by another encoding filter counts nothing.
    ///
    /// The fourteen buckets are dispatched by a cascade of four out-of-line
    /// steps, each comparing `cause` against at most three variants and
    /// reporting whether it counted the loss. The last step is inlined and
    /// covers `Full` and the three send failures. The recorded toolchain emits
    /// no jump table and no tail call for this shape.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_core::{RefusalCode, UCode};
    /// use up_streamer_core::{ForwardError, LossCounters};
    ///
    /// let mut losses = LossCounters::new(Some(6));
    /// for code in [UCode::Unavailable, UCode::Internal] {
    ///     if let Some(status) = RefusalCode::from_code(code) {
    ///         assert!(losses.record(ForwardError::Failed { status }));
    ///         assert!(losses.record(ForwardError::GatedFailed { status }));
    ///         assert!(losses.count(ForwardError::RetentionFull { status }) > 0);
    ///     }
    /// }
    /// assert!(losses.record(ForwardError::EncodingDenied { filter: 6 }));
    /// assert!(!losses.record(ForwardError::EncodingDenied { filter: 7 }));
    /// assert_eq!(losses.count(ForwardError::EncodingDenied { filter: 6 }), 1);
    /// assert_eq!(losses.count(ForwardError::EncodingDenied { filter: 7 }), 0);
    /// assert!(!losses.has_overflowed(ForwardError::Full));
    /// ```
    #[must_use = "a cause outside the domain is not counted"]
    pub fn record(&mut self, cause: ForwardError) -> bool {
        if self.record_ingress(cause) {
            return true;
        }
        if self.record_admission(cause) {
            return true;
        }
        if self.record_content(cause) {
            return true;
        }
        if self.record_envelope(cause) {
            return true;
        }
        self.record_send(cause)
    }

    #[inline(never)]
    fn record_ingress(&mut self, cause: ForwardError) -> bool {
        match cause {
            ForwardError::Malformed => self.malformed = self.malformed.bumped(),
            ForwardError::Expired => self.expired = self.expired.bumped(),
            ForwardError::ClockUnreadable => self.clock = self.clock.bumped(),
            _ => return false,
        }
        true
    }

    #[inline(never)]
    fn record_admission(&mut self, cause: ForwardError) -> bool {
        match cause {
            ForwardError::Gated => self.gated = self.gated.bumped(),
            ForwardError::Unreserved => self.unreserved = self.unreserved.bumped(),
            ForwardError::LoanRejected => self.loan = self.loan.bumped(),
            _ => return false,
        }
        true
    }

    #[inline(never)]
    fn record_content(&mut self, cause: ForwardError) -> bool {
        match cause {
            ForwardError::MetadataUnsupported => self.metadata = self.metadata.bumped(),
            ForwardError::EncodingDenied { filter } => {
                if !self.binds(filter) {
                    return false;
                }
                self.encoding = self.encoding.bumped();
            }
            ForwardError::PayloadTooLarge => self.payload = self.payload.bumped(),
            _ => return false,
        }
        true
    }

    #[inline(never)]
    fn record_envelope(&mut self, cause: ForwardError) -> bool {
        match cause {
            ForwardError::TokenTooLong => self.token = self.token.bumped(),
            ForwardError::EnvelopeUnrepresentable => self.envelope = self.envelope.bumped(),
            ForwardError::RouteUnauthorized => self.unauthorized = self.unauthorized.bumped(),
            _ => return false,
        }
        true
    }

    /// Last step of [`LossCounters::record`], inlined into it.
    #[inline(always)]
    fn record_send(&mut self, cause: ForwardError) -> bool {
        match cause {
            ForwardError::Full => self.full = self.full.bumped(),
            ForwardError::Failed { .. }
            | ForwardError::RetentionFull { .. }
            | ForwardError::GatedFailed { .. } => self.failed = self.failed.bumped(),
            _ => return false,
        }
        true
    }

    /// Tally of the bucket of `cause`, dispatched like [`LossCounters::record`].
    /// Inlined into its callers so that none of them ends in a tail call.
    #[inline(always)]
    fn tally(&self, cause: ForwardError) -> LossTally {
        if let Some(found) = self.tally_ingress(cause) {
            return found;
        }
        if let Some(found) = self.tally_admission(cause) {
            return found;
        }
        if let Some(found) = self.tally_content(cause) {
            return found;
        }
        if let Some(found) = self.tally_envelope(cause) {
            return found;
        }
        self.tally_send(cause)
    }

    #[inline(never)]
    fn tally_ingress(&self, cause: ForwardError) -> Option<LossTally> {
        match cause {
            ForwardError::Malformed => Some(self.malformed),
            ForwardError::Expired => Some(self.expired),
            ForwardError::ClockUnreadable => Some(self.clock),
            _ => None,
        }
    }

    #[inline(never)]
    fn tally_admission(&self, cause: ForwardError) -> Option<LossTally> {
        match cause {
            ForwardError::Gated => Some(self.gated),
            ForwardError::Unreserved => Some(self.unreserved),
            ForwardError::LoanRejected => Some(self.loan),
            _ => None,
        }
    }

    #[inline(never)]
    fn tally_content(&self, cause: ForwardError) -> Option<LossTally> {
        match cause {
            ForwardError::MetadataUnsupported => Some(self.metadata),
            ForwardError::EncodingDenied { filter } => Some(if self.binds(filter) {
                self.encoding
            } else {
                ZERO_TALLY
            }),
            ForwardError::PayloadTooLarge => Some(self.payload),
            _ => None,
        }
    }

    #[inline(never)]
    fn tally_envelope(&self, cause: ForwardError) -> Option<LossTally> {
        match cause {
            ForwardError::TokenTooLong => Some(self.token),
            ForwardError::EnvelopeUnrepresentable => Some(self.envelope),
            ForwardError::RouteUnauthorized => Some(self.unauthorized),
            _ => None,
        }
    }

    /// Last step of [`LossCounters::tally`], inlined into it. Any
    /// other cause was dispatched before.
    #[inline(always)]
    fn tally_send(&self, cause: ForwardError) -> LossTally {
        match cause {
            ForwardError::Full => self.full,
            ForwardError::Failed { .. }
            | ForwardError::RetentionFull { .. }
            | ForwardError::GatedFailed { .. } => self.failed,
            _ => ZERO_TALLY,
        }
    }

    /// Saturated count in the bucket of `cause`.
    #[must_use]
    pub fn count(&self, cause: ForwardError) -> u32 {
        self.tally(cause).total
    }

    /// Whether the bucket of `cause` has overflowed, making its count a lower bound.
    #[must_use]
    pub fn has_overflowed(&self, cause: ForwardError) -> bool {
        self.tally(cause).saturated
    }
}

impl Default for LossCounters {
    fn default() -> LossCounters {
        LossCounters::new(None)
    }
}
