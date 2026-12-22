// SPDX-License-Identifier: Apache-2.0

//! Opaque forwarding transitions: attempt plans, retry and failure
//! dispositions, eviction causes and saturating loss accounting.

use crate::carrier::{CarrierBody, CarrierLeg, OpaqueCarrier};
use crate::routing::{ForwardRoute, RouteGate};

/// Wire number of the `Unknown` status, used for the shared send-failure bucket.
const UNKNOWN_STATUS: u8 = 2;
/// Wire number of the `Unavailable` status, reported for a lost acknowledgment.
const UNAVAILABLE_STATUS: u8 = 14;

/// Why the kernel refused, discarded or could not accept something.
///
/// Status fields carry the wire number (`0..=16`) of the next-hop status code.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum StreamerError {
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
        /// Next-hop status wire number.
        status: u8,
    },
    /// Retention alone prevented a retry.
    RetentionFull {
        /// Next-hop status wire number.
        status: u8,
    },
    /// Post-submit failure disposed while the route gate is closed.
    GatedFailed {
        /// Next-hop status wire number.
        status: u8,
    },
    /// A route descriptor violates a deployment bound, a route is unknown,
    /// or a discard cause lies outside the route's loss domain.
    InvalidRoute,
    /// Two routes share an identity or a reserved source address.
    DuplicateRoute,
    /// Nothing awaits release on the route.
    NothingPending,
}

impl StreamerError {
    /// Counter bucket. Every send failure shares one bucket.
    pub fn bucket(self) -> StreamerError {
        match self {
            StreamerError::Failed { .. }
            | StreamerError::GatedFailed { .. }
            | StreamerError::RetentionFull { .. } => StreamerError::Failed {
                status: UNKNOWN_STATUS,
            },
            other => other,
        }
    }
}

impl StreamerError {
    /// Declaration position of the variant. Equal causes share it.
    fn variant_code(self) -> u8 {
        match self {
            StreamerError::Malformed => 0,
            StreamerError::Expired => 1,
            StreamerError::ClockUnreadable => 2,
            StreamerError::Gated => 3,
            StreamerError::Unreserved => 4,
            StreamerError::LoanRejected => 5,
            StreamerError::MetadataUnsupported => 6,
            StreamerError::EncodingDenied { .. } => 7,
            StreamerError::PayloadTooLarge => 8,
            StreamerError::TokenTooLong => 9,
            StreamerError::EnvelopeUnrepresentable => 10,
            StreamerError::RouteUnauthorized => 11,
            StreamerError::Full => 12,
            StreamerError::Failed { .. } => 13,
            StreamerError::RetentionFull { .. } => 14,
            StreamerError::GatedFailed { .. } => 15,
            StreamerError::InvalidRoute => 16,
            StreamerError::DuplicateRoute => 17,
            StreamerError::NothingPending => 18,
        }
    }

    /// Field carried by the variant: the filter identity, the status wire
    /// number, or zero for a variant without a field.
    #[inline(always)]
    fn detail(self) -> u32 {
        match self {
            StreamerError::EncodingDenied { filter } => filter,
            _ => self.status_detail(),
        }
    }

    /// Status wire number of a send failure, or zero. Kept out of line so the
    /// dispatch stays a few direct comparisons (no jump table).
    #[inline(never)]
    fn status_detail(self) -> u32 {
        match self {
            StreamerError::Failed { status }
            | StreamerError::RetentionFull { status }
            | StreamerError::GatedFailed { status } => status as u32,
            _ => 0,
        }
    }
}

/// Structural equality: the same variant carrying the same field.
impl PartialEq for StreamerError {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        self.variant_code() == other.variant_code() && self.detail() == other.detail()
    }
}

impl Eq for StreamerError {}

/// Transport report for one submit, separating failure from a lost acknowledgment.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum ForwardReport {
    /// Delivered. Success is always final.
    Success,
    /// Failed with no physical delivery.
    Failure {
        /// Next-hop status wire number.
        status: u8,
    },
    /// Delivery possible despite the failure.
    AckLost,
}

impl ForwardReport {
    /// Status that decides a failed report. A lost acknowledgment reports `Unavailable`.
    #[must_use]
    pub fn failure_status(&self) -> Option<u8> {
        match self {
            ForwardReport::Success => None,
            ForwardReport::Failure { status } => Some(*status),
            ForwardReport::AckLost => Some(UNAVAILABLE_STATUS),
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
        cause: StreamerError,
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
#[cfg_attr(not(charon), derive(Debug))]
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
#[cfg_attr(not(charon), derive(Debug))]
pub struct ForwardAttempt {
    /// Loan generation, absent on a byte leg.
    pub loan: Option<AttemptKey>,
    /// Direct payload copies into this loan.
    pub copies: u8,
}

impl ForwardAttempt {
    /// Plan the payload part of an attempt once at submit start, with no staging.
    pub fn plan(
        route: &ForwardRoute,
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

/// Retry decision after a failed submit. Retention exhaustion is decisive
/// only when the status is transient, eligible and fuel remains.
pub fn retry_disposition(
    route: &ForwardRoute,
    status: u8,
    room: bool,
    fuel: u8,
) -> ForwardDisposition {
    if route.transient().contains(status) && route.eligible().contains(status) && fuel > 0 {
        if room {
            ForwardDisposition::Retain
        } else {
            ForwardDisposition::Discard {
                cause: StreamerError::RetentionFull { status },
            }
        }
    } else {
        ForwardDisposition::Discard {
            cause: StreamerError::Failed { status },
        }
    }
}

/// Single post-failure decision for failures and lost acknowledgments:
/// expiry, then an unreadable clock, then a closed gate, then retry eligibility.
pub fn failure_disposition(
    route: &ForwardRoute,
    frame: &OpaqueCarrier,
    gate: RouteGate,
    wall: Option<u64>,
    status: u8,
    room: bool,
    fuel: u8,
) -> ForwardDisposition {
    match frame.expiry(wall) {
        Some(cause) => ForwardDisposition::Discard { cause },
        None => match gate {
            RouteGate::Closed => ForwardDisposition::Discard {
                cause: StreamerError::GatedFailed { status },
            },
            RouteGate::Open => retry_disposition(route, status, room, fuel),
        },
    }
}

/// Cause recorded for an evicted frame under full precedence: expiry,
/// then an unreadable clock, then a closed gate, otherwise eviction.
pub fn victim_cause(victim: &OpaqueCarrier, gate: RouteGate, wall: Option<u64>) -> StreamerError {
    match victim.expiry(wall) {
        Some(cause) => cause,
        None => match gate {
            RouteGate::Closed => StreamerError::Gated,
            RouteGate::Open => StreamerError::Full,
        },
    }
}

/// Largest tally, `u32::MAX`. Spelled as a literal because the Aeneas
/// `-impl-namespace` library has no model of the associated constant.
const TALLY_MAX: u32 = 4_294_967_295;

/// Saturating 32-bit tally. The increment reaching `u32::MAX` is exact and
/// the next one only latches overflow.
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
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
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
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
    pub fn new(filter: Option<u32>) -> LossCounters {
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
    fn binds(&self, filter: u32) -> bool {
        matches!(self.filter, Some(bound) if bound == filter)
    }

    /// Count one loss in the bucket of `cause` and report whether it was
    /// counted. Configuration errors and a denial by another encoding filter
    /// are outside the domain and count nothing.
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
    /// use up_streamer_core::{LossCounters, StreamerError};
    ///
    /// let mut losses = LossCounters::new(Some(6));
    /// assert!(losses.record(StreamerError::Failed { status: 14 }));
    /// assert!(losses.record(StreamerError::GatedFailed { status: 2 }));
    /// assert!(!losses.record(StreamerError::InvalidRoute));
    /// assert!(losses.record(StreamerError::EncodingDenied { filter: 6 }));
    /// assert!(!losses.record(StreamerError::EncodingDenied { filter: 7 }));
    /// assert!(losses.count(StreamerError::RetentionFull { status: 0 }) == 2);
    /// assert!(losses.count(StreamerError::InvalidRoute) == 0);
    /// assert!(losses.count(StreamerError::EncodingDenied { filter: 6 }) == 1);
    /// assert!(losses.count(StreamerError::EncodingDenied { filter: 7 }) == 0);
    /// assert!(!losses.has_overflowed(StreamerError::Failed { status: 14 }));
    /// ```
    pub fn record(&mut self, cause: StreamerError) -> bool {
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
    fn record_ingress(&mut self, cause: StreamerError) -> bool {
        match cause {
            StreamerError::Malformed => self.malformed = self.malformed.bumped(),
            StreamerError::Expired => self.expired = self.expired.bumped(),
            StreamerError::ClockUnreadable => self.clock = self.clock.bumped(),
            _ => return false,
        }
        true
    }

    #[inline(never)]
    fn record_admission(&mut self, cause: StreamerError) -> bool {
        match cause {
            StreamerError::Gated => self.gated = self.gated.bumped(),
            StreamerError::Unreserved => self.unreserved = self.unreserved.bumped(),
            StreamerError::LoanRejected => self.loan = self.loan.bumped(),
            _ => return false,
        }
        true
    }

    #[inline(never)]
    fn record_content(&mut self, cause: StreamerError) -> bool {
        match cause {
            StreamerError::MetadataUnsupported => self.metadata = self.metadata.bumped(),
            StreamerError::EncodingDenied { filter } => {
                if !self.binds(filter) {
                    return false;
                }
                self.encoding = self.encoding.bumped();
            }
            StreamerError::PayloadTooLarge => self.payload = self.payload.bumped(),
            _ => return false,
        }
        true
    }

    #[inline(never)]
    fn record_envelope(&mut self, cause: StreamerError) -> bool {
        match cause {
            StreamerError::TokenTooLong => self.token = self.token.bumped(),
            StreamerError::EnvelopeUnrepresentable => self.envelope = self.envelope.bumped(),
            StreamerError::RouteUnauthorized => self.unauthorized = self.unauthorized.bumped(),
            _ => return false,
        }
        true
    }

    /// Last step of [`LossCounters::record`], inlined into it.
    #[inline(always)]
    fn record_send(&mut self, cause: StreamerError) -> bool {
        match cause {
            StreamerError::Full => self.full = self.full.bumped(),
            StreamerError::Failed { .. }
            | StreamerError::RetentionFull { .. }
            | StreamerError::GatedFailed { .. } => self.failed = self.failed.bumped(),
            _ => return false,
        }
        true
    }

    /// Tally of the bucket of `cause`, dispatched like [`LossCounters::record`].
    /// Inlined into its callers so that none of them ends in a tail call.
    #[inline(always)]
    fn tally(&self, cause: StreamerError) -> LossTally {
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
    fn tally_ingress(&self, cause: StreamerError) -> Option<LossTally> {
        match cause {
            StreamerError::Malformed => Some(self.malformed),
            StreamerError::Expired => Some(self.expired),
            StreamerError::ClockUnreadable => Some(self.clock),
            _ => None,
        }
    }

    #[inline(never)]
    fn tally_admission(&self, cause: StreamerError) -> Option<LossTally> {
        match cause {
            StreamerError::Gated => Some(self.gated),
            StreamerError::Unreserved => Some(self.unreserved),
            StreamerError::LoanRejected => Some(self.loan),
            _ => None,
        }
    }

    #[inline(never)]
    fn tally_content(&self, cause: StreamerError) -> Option<LossTally> {
        match cause {
            StreamerError::MetadataUnsupported => Some(self.metadata),
            StreamerError::EncodingDenied { filter } => Some(if self.binds(filter) {
                self.encoding
            } else {
                ZERO_TALLY
            }),
            StreamerError::PayloadTooLarge => Some(self.payload),
            _ => None,
        }
    }

    #[inline(never)]
    fn tally_envelope(&self, cause: StreamerError) -> Option<LossTally> {
        match cause {
            StreamerError::TokenTooLong => Some(self.token),
            StreamerError::EnvelopeUnrepresentable => Some(self.envelope),
            StreamerError::RouteUnauthorized => Some(self.unauthorized),
            _ => None,
        }
    }

    /// Last step of [`LossCounters::tally`], inlined into it. Configuration
    /// errors have no bucket and read as zero.
    #[inline(always)]
    fn tally_send(&self, cause: StreamerError) -> LossTally {
        match cause {
            StreamerError::Full => self.full,
            StreamerError::Failed { .. }
            | StreamerError::RetentionFull { .. }
            | StreamerError::GatedFailed { .. } => self.failed,
            _ => ZERO_TALLY,
        }
    }

    /// Saturated count in the bucket of `cause`.
    #[must_use]
    pub fn count(&self, cause: StreamerError) -> u32 {
        self.tally(cause).total
    }

    /// Whether the bucket of `cause` has overflowed, making its count a lower bound.
    #[must_use]
    pub fn has_overflowed(&self, cause: StreamerError) -> bool {
        self.tally(cause).saturated
    }
}

impl Default for LossCounters {
    fn default() -> LossCounters {
        LossCounters::new(None)
    }
}
