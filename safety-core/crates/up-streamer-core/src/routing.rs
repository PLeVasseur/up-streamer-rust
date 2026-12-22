// SPDX-License-Identifier: Apache-2.0

//! Static routes, per-route admission and the kernel that owns route state.

use crate::carrier::{CarrierBody, CarrierLeg, CarrierPlacement, LoanAccess, OpaqueCarrier};
use crate::config::{OverflowStrategy, RetryCodes, RouteDescriptor, ValidatedStreamerConfig};
use crate::forwarding::{victim_cause, LossCounters, StreamerError};
use crate::queue::{ForwardQueue, QueueCapacity, RETENTION_LIMIT};

/// Last occurrence ordinal, `u64::MAX`. Spelled as a literal because the
/// Aeneas `-impl-namespace` library has no model of the associated constant.
const ORDINAL_MAX: u64 = 18_446_744_073_709_551_615;

/// Most gate monitors one route declares.
pub const MONITOR_LIMIT: u8 = 2;

/// Most live occurrences one route tracks, and so its largest capacity.
pub const LIVE_LIMIT: u32 = 8;

/// Live occurrences of one route, in no particular order. A position is
/// vacant (`None`) or holds one ordinal that is taken and not yet settled.
type LiveSlots = [Option<u64>; 8];

const NO_LIVE: LiveSlots = [None, None, None, None, None, None, None, None];

/// Place `pending` in a vacant position. Returns the position and what is
/// still to be placed.
fn fill(slot: Option<u64>, pending: Option<u64>) -> (Option<u64>, Option<u64>) {
    match slot {
        None => (pending, None),
        Some(held) => (Some(held), pending),
    }
}

/// The position with `ordinal` vacated.
fn vacate(slot: Option<u64>, ordinal: u64) -> Option<u64> {
    match slot {
        Some(held) if held == ordinal => None,
        other => other,
    }
}

fn marks(slot: Option<u64>, ordinal: u64) -> bool {
    matches!(slot, Some(held) if held == ordinal)
}

fn vacant(slot: Option<u64>) -> bool {
    slot.is_none()
}

/// Whether a route currently forwards.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum RouteGate {
    /// The route forwards.
    Open,
    /// The route refuses new work and drains.
    Closed,
}

impl PartialEq for RouteGate {
    fn eq(&self, other: &Self) -> bool {
        match self {
            RouteGate::Open => matches!(other, RouteGate::Open),
            RouteGate::Closed => matches!(other, RouteGate::Closed),
        }
    }
}

impl Eq for RouteGate {}

/// Why a route gate closed. Operator action is distinct from each monitor.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum RouteClosure {
    /// Operator disable.
    Disabled,
    /// A declared monitor tripped for its setup condition.
    Tripped {
        /// Setup index of the monitor.
        monitor: u8,
        /// Trip condition reported by the monitor.
        condition: u32,
    },
}

impl PartialEq for RouteClosure {
    fn eq(&self, other: &Self) -> bool {
        match self {
            RouteClosure::Disabled => matches!(other, RouteClosure::Disabled),
            RouteClosure::Tripped { monitor, condition } => matches!(
                other,
                RouteClosure::Tripped { monitor: m, condition: c } if *m == *monitor && *c == *condition
            ),
        }
    }
}

impl Eq for RouteClosure {}

/// One validated static route.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub struct ForwardRoute {
    descriptor: RouteDescriptor,
}

impl ForwardRoute {
    /// Validate one route descriptor.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::InvalidRoute`] when retention exceeds four,
    /// more than two monitors are declared, retention exceeds capacity, or
    /// capacity exceeds [`LIVE_LIMIT`].
    ///
    /// # Examples
    ///
    /// ```
    /// use up_streamer_core::{
    ///     CarrierBody, CarrierHeader, CarrierLeg, ConversionEvidence, CoverageChange, EgressDecoding,
    ///     EnvelopeCheck, ForwardRoute, LoanAccess, MetadataEvidence, MetadataReuse, OpaqueCarrier,
    ///     OverflowStrategy, ProtectionClaim, RetryCodes, RouteDescriptor, RouteGate, StreamerError,
    /// };
    /// let descriptor = RouteDescriptor {
    ///     id: 1,
    ///     source: 10,
    ///     ingress: CarrierLeg::Slot,
    ///     egress: CarrierLeg::Slot,
    ///     loan_access: LoanAccess::Held,
    ///     output_layout: 0,
    ///     representation: None,
    ///     encoding_filter: None,
    ///     max_payload: 64,
    ///     max_token: 8,
    ///     envelope_fields: 12,
    ///     retention: 2,
    ///     retries: 1,
    ///     transient: RetryCodes::new([14; 4]),
    ///     eligible: RetryCodes::new([14; 4]),
    ///     overflow: OverflowStrategy::Oldest,
    ///     capacity: 8,
    ///     monitors: [7, 0],
    ///     monitor_count: 1,
    /// };
    /// # let _ = (CarrierHeader::clone, MetadataEvidence::clone, CarrierBody::Absent, RouteGate::Open);
    /// # let _ = (OpaqueCarrier::new, EnvelopeCheck::Valid, MetadataReuse::Eligible, EgressDecoding::Exact);
    /// # let _ = (CoverageChange::Unchanged, ConversionEvidence::Absent, ProtectionClaim::Claimed);
    /// let route = ForwardRoute::new(descriptor);
    /// assert!(route.is_ok_and(|r| r.id() == 1 && r.retries() == 1));
    /// let mut too_many = descriptor;
    /// too_many.retention = 5;
    /// assert!(ForwardRoute::new(too_many).err() == Some(StreamerError::InvalidRoute));
    /// let mut too_wide = descriptor;
    /// too_wide.capacity = 9;
    /// assert!(ForwardRoute::new(too_wide).err() == Some(StreamerError::InvalidRoute));
    /// ```
    pub fn new(descriptor: RouteDescriptor) -> Result<ForwardRoute, StreamerError> {
        if descriptor.retention > RETENTION_LIMIT
            || descriptor.monitor_count > MONITOR_LIMIT
            || descriptor.retention as u32 > descriptor.capacity
            || descriptor.capacity > LIVE_LIMIT
        {
            Err(StreamerError::InvalidRoute)
        } else {
            Ok(ForwardRoute { descriptor })
        }
    }

    /// Route identity.
    #[must_use]
    pub fn id(&self) -> u32 {
        self.descriptor.id
    }

    pub(crate) fn egress(&self) -> CarrierLeg {
        self.descriptor.egress
    }

    pub(crate) fn transient(&self) -> RetryCodes {
        self.descriptor.transient
    }

    pub(crate) fn eligible(&self) -> RetryCodes {
        self.descriptor.eligible
    }

    /// Retries permitted after the first attempt.
    #[must_use]
    pub fn retries(&self) -> u8 {
        self.descriptor.retries
    }

    pub(crate) fn source_key(&self) -> u64 {
        self.descriptor.source
    }

    /// Whether this route reserves the frame's exact source address.
    #[must_use]
    pub fn reserves(&self, frame: &OpaqueCarrier) -> bool {
        frame.source() == self.descriptor.source
    }

    /// Payload check. Only serialized carriers meet the encoding filter.
    #[must_use]
    pub fn check_body(&self, body: &CarrierBody) -> Option<StreamerError> {
        match body {
            CarrierBody::Absent => None,
            CarrierBody::Loaned {
                representation,
                extent,
                initialized,
            } => {
                let declared =
                    matches!(self.descriptor.representation, Some(r) if r == *representation);
                if declared
                    && *initialized >= *extent
                    && matches!(self.descriptor.ingress, CarrierLeg::Slot)
                    && matches!(self.descriptor.egress, CarrierLeg::Slot)
                    && !matches!(self.descriptor.loan_access, LoanAccess::Invalid)
                {
                    None
                } else {
                    Some(StreamerError::LoanRejected)
                }
            }
            CarrierBody::Serialized { encoding, .. } => match self.descriptor.encoding_filter {
                None => None,
                Some(filter) => {
                    let [first, second] = filter.accepted;
                    if first == *encoding || second == *encoding {
                        None
                    } else {
                        Some(StreamerError::EncodingDenied {
                            filter: filter.filter,
                        })
                    }
                }
            },
        }
    }

    /// Static admission limits in fixed order: reservation, envelope,
    /// metadata, payload, payload size, token length.
    #[must_use]
    pub fn limits(&self, frame: &OpaqueCarrier) -> Option<StreamerError> {
        let reserved = self.reserves(frame);
        if reserved && frame.header_width() > self.descriptor.envelope_fields {
            return Some(StreamerError::EnvelopeUnrepresentable);
        }
        if !reserved {
            return Some(StreamerError::Unreserved);
        }
        if !frame.has_valid_envelope() || frame.fields() > self.descriptor.envelope_fields {
            return Some(StreamerError::EnvelopeUnrepresentable);
        }
        if !frame.metadata_supported() {
            return Some(StreamerError::MetadataUnsupported);
        }
        let body = frame.body();
        match self.check_body(&body) {
            Some(cause) => Some(cause),
            None => {
                if body.size() > self.descriptor.max_payload {
                    Some(StreamerError::PayloadTooLarge)
                } else if frame.token_length() > self.descriptor.max_token {
                    Some(StreamerError::TokenTooLong)
                } else {
                    None
                }
            }
        }
    }

    /// Route-scoped refusal precedence: expiry, unreadable clock, closed gate,
    /// then the static limits.
    #[must_use]
    pub fn refusal(
        &self,
        frame: &OpaqueCarrier,
        gate: RouteGate,
        wall: Option<u64>,
    ) -> Option<StreamerError> {
        match frame.expiry(wall) {
            Some(cause) => Some(cause),
            None => match gate {
                RouteGate::Closed => Some(StreamerError::Gated),
                RouteGate::Open => self.limits(frame),
            },
        }
    }

    /// Check a frame and plan its egress placement.
    ///
    /// # Errors
    ///
    /// Returns the first refusal cause from [`ForwardRoute::refusal`].
    ///
    /// # Examples
    ///
    /// ```
    /// use up_streamer_core::{
    ///     CarrierBody, CarrierHeader, CarrierLeg, ConversionEvidence, CoverageChange, EgressDecoding,
    ///     EnvelopeCheck, ForwardRoute, LoanAccess, MetadataEvidence, MetadataReuse, OpaqueCarrier,
    ///     OverflowStrategy, ProtectionClaim, RetryCodes, RouteDescriptor, RouteGate, StreamerError,
    /// };
    /// let descriptor = RouteDescriptor {
    ///     id: 1,
    ///     source: 10,
    ///     ingress: CarrierLeg::Slot,
    ///     egress: CarrierLeg::Slot,
    ///     loan_access: LoanAccess::Held,
    ///     output_layout: 0,
    ///     representation: None,
    ///     encoding_filter: None,
    ///     max_payload: 64,
    ///     max_token: 8,
    ///     envelope_fields: 12,
    ///     retention: 2,
    ///     retries: 1,
    ///     transient: RetryCodes::new([14; 4]),
    ///     eligible: RetryCodes::new([14; 4]),
    ///     overflow: OverflowStrategy::Oldest,
    ///     capacity: 8,
    ///     monitors: [7, 0],
    ///     monitor_count: 1,
    /// };
    /// let header = CarrierHeader {
    ///     source: 10,
    ///     id_high: 1000 << 16,
    ///     ttl_ms: 50,
    ///     envelope: EnvelopeCheck::Valid,
    ///     fields: 6,
    ///     token_length: 0,
    /// };
    /// let evidence = MetadataEvidence {
    ///     reuse: MetadataReuse::Eligible,
    ///     raw_decoding: EgressDecoding::Exact,
    ///     raw_coverage: CoverageChange::Unchanged,
    ///     conversion: ConversionEvidence::Absent,
    ///     declared_change: CoverageChange::Unchanged,
    ///     claim: ProtectionClaim::Unclaimed,
    ///     layout: 0,
    /// };
    /// let body = CarrierBody::Serialized { encoding: 1, length: 3 };
    /// let route = ForwardRoute::new(descriptor).map_err(|_| "route")?;
    /// let frame = OpaqueCarrier::new(header, body, evidence).map_err(|_| "header")?;
    /// let placement = route.admit(&frame, RouteGate::Open, Some(1000)).map_err(|_| "refused")?;
    /// assert!(placement.destination == CarrierLeg::Slot && placement.copies == 1);
    /// let gated = route.admit(&frame, RouteGate::Closed, Some(1000));
    /// assert!(gated.err() == Some(StreamerError::Gated));
    /// # Ok::<(), &'static str>(())
    /// ```
    pub fn admit(
        &self,
        frame: &OpaqueCarrier,
        gate: RouteGate,
        wall: Option<u64>,
    ) -> Result<CarrierPlacement, StreamerError> {
        match self.refusal(frame, gate, wall) {
            Some(cause) => Err(cause),
            None => Ok(frame.placement(
                self.descriptor.egress,
                self.descriptor.loan_access,
                self.descriptor.output_layout,
            )),
        }
    }

    /// Whether a closure is declared: the operator always is, a monitor only
    /// for its setup condition.
    #[must_use]
    pub fn declares(&self, closure: RouteClosure) -> bool {
        match closure {
            RouteClosure::Disabled => true,
            RouteClosure::Tripped { monitor, condition } => {
                let [first, second] = self.descriptor.monitors;
                monitor < self.descriptor.monitor_count
                    && ((monitor == 0 && first == condition)
                        || (monitor == 1 && second == condition))
            }
        }
    }
}

/// The single reverse slot reserved for one outstanding error response.
///
/// Move-only: a reservation cannot be duplicated.
#[must_use]
#[cfg_attr(not(charon), derive(Debug))]
pub struct ReverseReservation {
    holder: Option<u64>,
}

impl ReverseReservation {
    /// A free reservation.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_streamer_core::{ReverseReservation, StreamerError};
    ///
    /// let mut reverse = ReverseReservation::vacant();
    /// assert!(reverse.claim(3).is_ok() && reverse.owner() == Some(3));
    /// assert!(reverse.claim(4) == Err(StreamerError::Full));
    /// assert!(reverse.release(3).is_ok() && reverse.owner().is_none());
    /// ```
    pub fn vacant() -> ReverseReservation {
        ReverseReservation { holder: None }
    }

    /// Occurrence currently holding the reservation.
    #[must_use]
    pub fn owner(&self) -> Option<u64> {
        self.holder
    }

    /// Take the reservation for `ordinal`.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::Full`] when another occurrence holds it.
    pub fn claim(&mut self, ordinal: u64) -> Result<(), StreamerError> {
        match self.holder {
            Some(_) => Err(StreamerError::Full),
            None => {
                self.holder = Some(ordinal);
                Ok(())
            }
        }
    }

    /// Return the reservation when its owner's response completes.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::NothingPending`] when `ordinal` does not hold it.
    pub fn release(&mut self, ordinal: u64) -> Result<(), StreamerError> {
        match self.holder {
            Some(held) if held == ordinal => {
                self.holder = None;
                Ok(())
            }
            _ => Err(StreamerError::NothingPending),
        }
    }
}

/// Result of one kernel ingest.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum RouteAdmission {
    /// No route reserves the source. Counted once Streamer-wide.
    Unreserved,
    /// The reserving route had no capacity. Nothing was taken.
    Deferred {
        /// Route identity.
        route: u32,
    },
    /// Taken and refused. Its storage awaits release.
    Refused {
        /// Route identity.
        route: u32,
        /// Occurrence ordinal.
        ordinal: u64,
        /// The selected cause.
        cause: StreamerError,
    },
    /// Taken for immediate preparation.
    Admitted {
        /// Route identity.
        route: u32,
        /// Occurrence ordinal.
        ordinal: u64,
        /// Checked egress placement.
        placement: CarrierPlacement,
    },
    /// Taken into retention.
    Parked {
        /// Route identity.
        route: u32,
        /// Occurrence ordinal.
        ordinal: u64,
        /// Checked egress placement.
        placement: CarrierPlacement,
    },
    /// Taken into retention after evicting the oldest runnable reservation.
    Evicted {
        /// Route identity.
        route: u32,
        /// Occurrence ordinal.
        ordinal: u64,
        /// Checked egress placement.
        placement: CarrierPlacement,
        /// Evicted occurrence, whose storage awaits release.
        victim: u64,
        /// Cause recorded for the evicted occurrence.
        victim_cause: StreamerError,
    },
}

impl PartialEq for RouteAdmission {
    fn eq(&self, other: &Self) -> bool {
        match self {
            RouteAdmission::Unreserved => matches!(other, RouteAdmission::Unreserved),
            RouteAdmission::Deferred { route } => {
                matches!(other, RouteAdmission::Deferred { route: r } if *r == *route)
            }
            _ => match self.eq_taken(other) {
                Some(equal) => equal,
                None => self.eq_retained(other),
            },
        }
    }
}

impl RouteAdmission {
    /// Equality of `Refused` and `Admitted`, or `None` for another variant.
    /// Each step compares at most two variants and its result is inspected,
    /// so the compiled code has no jump table and no tail call.
    #[inline(never)]
    fn eq_taken(&self, other: &Self) -> Option<bool> {
        match self {
            RouteAdmission::Refused {
                route,
                ordinal,
                cause,
            } => Some(matches!(
                other,
                RouteAdmission::Refused { route: r, ordinal: o, cause: c }
                    if *r == *route && *o == *ordinal && *c == *cause
            )),
            RouteAdmission::Admitted {
                route,
                ordinal,
                placement,
            } => Some(matches!(
                other,
                RouteAdmission::Admitted { route: r, ordinal: o, placement: p }
                    if *r == *route && *o == *ordinal && *p == *placement
            )),
            _ => None,
        }
    }

    /// Equality of `Parked` and `Evicted`; last step, inlined into `eq`.
    #[inline(always)]
    fn eq_retained(&self, other: &Self) -> bool {
        match self {
            RouteAdmission::Parked {
                route,
                ordinal,
                placement,
            } => matches!(
                other,
                RouteAdmission::Parked { route: r, ordinal: o, placement: p }
                    if *r == *route && *o == *ordinal && *p == *placement
            ),
            RouteAdmission::Evicted {
                route,
                ordinal,
                placement,
                victim,
                victim_cause,
            } => matches!(
                other,
                RouteAdmission::Evicted { route: r, ordinal: o, placement: p, victim: v, victim_cause: c }
                    if *r == *route && *o == *ordinal && *p == *placement && *v == *victim && *c == *victim_cause
            ),
            _ => false,
        }
    }
}

impl Eq for RouteAdmission {}

/// Mutable state of one route.
///
/// `occupied` counts the live occurrences plus the discarded ones whose
/// storage awaits release (`debt`). A live occurrence is taken and neither
/// settled nor discarded; only a live occurrence can be settled.
#[cfg_attr(not(charon), derive(Debug))]
struct RouteLane {
    route: ForwardRoute,
    reservations: ForwardQueue,
    closure: Option<RouteClosure>,
    losses: LossCounters,
    next: u64,
    occupied: u32,
    debt: u32,
    live: LiveSlots,
}

impl RouteLane {
    fn new(route: ForwardRoute) -> RouteLane {
        RouteLane {
            route,
            reservations: ForwardQueue::with_bound(route.descriptor.retention),
            closure: None,
            losses: LossCounters::new(match route.descriptor.encoding_filter {
                Some(filter) => Some(filter.filter),
                None => None,
            }),
            next: 0,
            occupied: 0,
            debt: 0,
            live: NO_LIVE,
        }
    }

    /// Whether `ordinal` is a live occurrence of this route.
    fn is_live(&self, ordinal: u64) -> bool {
        let [a, b, c, d, e, f, g, h] = self.live;
        marks(a, ordinal)
            || marks(b, ordinal)
            || marks(c, ordinal)
            || marks(d, ordinal)
            || marks(e, ordinal)
            || marks(f, ordinal)
            || marks(g, ordinal)
            || marks(h, ordinal)
    }

    /// Whether another occurrence can go live.
    fn has_vacancy(&self) -> bool {
        let [a, b, c, d, e, f, g, h] = self.live;
        vacant(a)
            || vacant(b)
            || vacant(c)
            || vacant(d)
            || vacant(e)
            || vacant(f)
            || vacant(g)
            || vacant(h)
    }

    /// Record `ordinal` as live in the first vacant position.
    fn go_live(&mut self, ordinal: u64) {
        let [a, b, c, d, e, f, g, h] = self.live;
        let (a, rest) = fill(a, Some(ordinal));
        let (b, rest) = fill(b, rest);
        let (c, rest) = fill(c, rest);
        let (d, rest) = fill(d, rest);
        let (e, rest) = fill(e, rest);
        let (f, rest) = fill(f, rest);
        let (g, rest) = fill(g, rest);
        let (h, _) = fill(h, rest);
        self.live = [a, b, c, d, e, f, g, h];
    }

    /// `ordinal` is no longer live.
    fn retire(&mut self, ordinal: u64) {
        let [a, b, c, d, e, f, g, h] = self.live;
        self.live = [
            vacate(a, ordinal),
            vacate(b, ordinal),
            vacate(c, ordinal),
            vacate(d, ordinal),
            vacate(e, ordinal),
            vacate(f, ordinal),
            vacate(g, ordinal),
            vacate(h, ordinal),
        ];
    }

    fn gate(&self) -> RouteGate {
        match self.closure {
            Some(_) => RouteGate::Closed,
            None => RouteGate::Open,
        }
    }

    /// Account a loss whose storage now awaits release.
    fn discard(&mut self, cause: StreamerError) {
        self.losses.record(cause);
        self.debt = self.debt.saturating_add(1);
    }

    /// Refuse the incoming frame for lack of retention.
    fn refuse_full(&mut self, ordinal: u64) -> RouteAdmission {
        self.discard(StreamerError::Full);
        RouteAdmission::Refused {
            route: self.route.id(),
            ordinal,
            cause: StreamerError::Full,
        }
    }

    /// Evict the oldest runnable reservation and park the incoming frame,
    /// or refuse it when no reservation is runnable.
    fn evict(
        &mut self,
        frame: &OpaqueCarrier,
        ordinal: u64,
        placement: CarrierPlacement,
        wall: Option<u64>,
    ) -> RouteAdmission {
        let victim = match self.reservations.oldest_parked() {
            Some(victim) => victim,
            None => return self.refuse_full(ordinal),
        };
        let held = match self.reservations.carrier(victim) {
            Some(held) => held,
            None => return self.refuse_full(ordinal),
        };
        let cause = victim_cause(&held, self.gate(), wall);
        match self.reservations.remove(victim) {
            Ok(()) => {}
            Err(_) => return self.refuse_full(ordinal),
        }
        self.retire(victim);
        self.discard(cause);
        match self.reservations.park(ordinal, *frame) {
            Ok(()) => {
                self.go_live(ordinal);
                RouteAdmission::Evicted {
                    route: self.route.id(),
                    ordinal,
                    placement,
                    victim,
                    victim_cause: cause,
                }
            }
            Err(_) => self.refuse_full(ordinal),
        }
    }

    fn ingest(
        &mut self,
        frame: &OpaqueCarrier,
        capacity: QueueCapacity,
        wall: Option<u64>,
    ) -> RouteAdmission {
        let route = self.route.id();
        if matches!(capacity, QueueCapacity::Leave)
            || self.occupied >= self.route.descriptor.capacity
            || self.next == ORDINAL_MAX
            || !self.has_vacancy()
        {
            return RouteAdmission::Deferred { route };
        }
        let ordinal = self.next;
        self.next = ordinal.saturating_add(1);
        self.occupied = self.occupied.saturating_add(1);
        let placement = match self.route.admit(frame, self.gate(), wall) {
            Ok(placement) => placement,
            Err(cause) => {
                self.discard(cause);
                return RouteAdmission::Refused {
                    route,
                    ordinal,
                    cause,
                };
            }
        };
        if !matches!(capacity, QueueCapacity::Full) {
            self.go_live(ordinal);
            return RouteAdmission::Admitted {
                route,
                ordinal,
                placement,
            };
        }
        match self.reservations.park(ordinal, *frame) {
            Ok(()) => {
                self.go_live(ordinal);
                RouteAdmission::Parked {
                    route,
                    ordinal,
                    placement,
                }
            }
            Err(_) => match self.route.descriptor.overflow {
                OverflowStrategy::Oldest => self.evict(frame, ordinal, placement, wall),
                OverflowStrategy::Newest | OverflowStrategy::Atomic => self.refuse_full(ordinal),
            },
        }
    }

    /// Retire a live occurrence and free its reservation, if it holds one.
    /// Anything else (never taken, refused, evicted or already settled) is
    /// refused and changes nothing.
    fn unreserve(&mut self, ordinal: u64) -> Result<(), StreamerError> {
        if !self.is_live(ordinal) {
            return Err(StreamerError::NothingPending);
        }
        self.retire(ordinal);
        let _held = self.reservations.remove(ordinal);
        Ok(())
    }

    fn forwarded(&mut self, ordinal: u64) -> Result<(), StreamerError> {
        match self.unreserve(ordinal) {
            Ok(()) => {
                self.occupied = self.occupied.saturating_sub(1);
                Ok(())
            }
            Err(cause) => Err(cause),
        }
    }

    /// Discard a live occurrence with a cause from this route's loss domain.
    fn discard_live(&mut self, ordinal: u64, cause: StreamerError) -> Result<(), StreamerError> {
        let mut losses = self.losses;
        if !losses.record(cause) {
            return Err(StreamerError::InvalidRoute);
        }
        match self.unreserve(ordinal) {
            Ok(()) => {
                self.losses = losses;
                self.debt = self.debt.saturating_add(1);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    fn release(&mut self) -> Result<(), StreamerError> {
        if self.debt == 0 || self.occupied == 0 {
            return Err(StreamerError::NothingPending);
        }
        self.debt = self.debt.saturating_sub(1);
        self.occupied = self.occupied.saturating_sub(1);
        Ok(())
    }

    fn close(&mut self, closure: RouteClosure) -> Result<RouteGate, StreamerError> {
        if !self.route.declares(closure) {
            return Err(StreamerError::InvalidRoute);
        }
        if self.closure.is_none() {
            self.closure = Some(closure);
        }
        Ok(RouteGate::Closed)
    }
}

/// The Streamer kernel: up to two static routes and their state.
///
/// Move-only: live route state cannot be duplicated.
#[must_use]
#[cfg_attr(not(charon), derive(Debug))]
pub struct UStreamerKernel {
    primary: RouteLane,
    secondary: Option<RouteLane>,
    unreserved_total: u32,
}

impl UStreamerKernel {
    /// Activate every route of a validated deployment with empty state.
    pub fn new(deployment: ValidatedStreamerConfig) -> UStreamerKernel {
        UStreamerKernel {
            primary: RouteLane::new(deployment.primary()),
            secondary: match deployment.secondary() {
                Some(route) => Some(RouteLane::new(route)),
                None => None,
            },
            unreserved_total: 0,
        }
    }

    /// Identity of the route reserving the frame's source, if any.
    #[must_use]
    pub fn route_for(&self, frame: &OpaqueCarrier) -> Option<u32> {
        if self.primary.route.reserves(frame) {
            return Some(self.primary.route.id());
        }
        if let Some(lane) = &self.secondary {
            if lane.route.reserves(frame) {
                return Some(lane.route.id());
            }
        }
        None
    }

    /// Take one ingress frame after its capacity sample.
    ///
    /// The reserving route is found before any capacity is taken or any gate
    /// is read. An unreserved frame changes no route. An admitted or retained
    /// frame is live until it is forwarded or discarded; a full route under
    /// `Oldest` overflow evicts its oldest runnable reservation, which is no
    /// longer live. The route defers once its occupancy reaches capacity, its
    /// ordinals are exhausted, or (never, for a validated route) it already
    /// tracks [`LIVE_LIMIT`] live occurrences.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_streamer_core::{
    ///     CarrierBody, CarrierHeader, CarrierLeg, ConversionEvidence, CoverageChange, EgressDecoding,
    ///     EnvelopeCheck, ForwardRoute, LoanAccess, MetadataEvidence, MetadataReuse, OpaqueCarrier,
    ///     OverflowStrategy, ProtectionClaim, RetryCodes, RouteDescriptor, RouteGate, StreamerError,
    ///     QueueCapacity, RouteAdmission, UStreamerKernel, ValidatedStreamerConfig,
    /// };
    /// let descriptor = RouteDescriptor {
    ///     id: 1,
    ///     source: 10,
    ///     ingress: CarrierLeg::Slot,
    ///     egress: CarrierLeg::Slot,
    ///     loan_access: LoanAccess::Held,
    ///     output_layout: 0,
    ///     representation: None,
    ///     encoding_filter: None,
    ///     max_payload: 64,
    ///     max_token: 8,
    ///     envelope_fields: 12,
    ///     retention: 2,
    ///     retries: 1,
    ///     transient: RetryCodes::new([14; 4]),
    ///     eligible: RetryCodes::new([14; 4]),
    ///     overflow: OverflowStrategy::Oldest,
    ///     capacity: 8,
    ///     monitors: [7, 0],
    ///     monitor_count: 1,
    /// };
    /// let header = CarrierHeader {
    ///     source: 10,
    ///     id_high: 1000 << 16,
    ///     ttl_ms: 50,
    ///     envelope: EnvelopeCheck::Valid,
    ///     fields: 6,
    ///     token_length: 0,
    /// };
    /// let evidence = MetadataEvidence {
    ///     reuse: MetadataReuse::Eligible,
    ///     raw_decoding: EgressDecoding::Exact,
    ///     raw_coverage: CoverageChange::Unchanged,
    ///     conversion: ConversionEvidence::Absent,
    ///     declared_change: CoverageChange::Unchanged,
    ///     claim: ProtectionClaim::Unclaimed,
    ///     layout: 0,
    /// };
    /// let body = CarrierBody::Serialized { encoding: 1, length: 3 };
    /// # let _ = (ForwardRoute::new, RouteGate::Open, StreamerError::Full);
    /// let deployment = ValidatedStreamerConfig::new(descriptor, None).map_err(|_| "deployment")?;
    /// let mut kernel = UStreamerKernel::new(deployment);
    /// let frame = OpaqueCarrier::new(header, body, evidence).map_err(|_| "header")?;
    /// let first = kernel.ingest(&frame, QueueCapacity::Full, Some(1000));
    /// assert!(matches!(first, RouteAdmission::Parked { route: 1, ordinal: 0, .. }));
    /// assert!(kernel.retained(1) == Some(1) && kernel.occupied(1) == Some(1));
    /// # Ok::<(), &'static str>(())
    /// ```
    pub fn ingest(
        &mut self,
        frame: &OpaqueCarrier,
        capacity: QueueCapacity,
        wall: Option<u64>,
    ) -> RouteAdmission {
        if self.primary.route.reserves(frame) {
            return self.primary.ingest(frame, capacity, wall);
        }
        if let Some(lane) = &mut self.secondary {
            if lane.route.reserves(frame) {
                return lane.ingest(frame, capacity, wall);
            }
        }
        self.unreserved_total = self.unreserved_total.saturating_add(1);
        RouteAdmission::Unreserved
    }

    /// Latch the first declared closure of a route. Later closures keep the first.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::InvalidRoute`] for an unknown route or an
    /// undeclared closure, leaving the gate unchanged.
    pub fn close(&mut self, route: u32, closure: RouteClosure) -> Result<RouteGate, StreamerError> {
        if self.primary.route.id() == route {
            return self.primary.close(closure);
        }
        if let Some(lane) = &mut self.secondary {
            if lane.route.id() == route {
                return lane.close(closure);
            }
        }
        Err(StreamerError::InvalidRoute)
    }

    /// Settle a successful transfer of a live occurrence: its reservation and
    /// forward slot are freed and it is no longer live.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::InvalidRoute`] for an unknown route and
    /// [`StreamerError::NothingPending`] when `ordinal` is not live on the
    /// route (never taken, refused, evicted, forwarded or discarded). Either
    /// error leaves the kernel unchanged.
    pub fn forwarded(&mut self, route: u32, ordinal: u64) -> Result<(), StreamerError> {
        if self.primary.route.id() == route {
            return self.primary.forwarded(ordinal);
        }
        if let Some(lane) = &mut self.secondary {
            if lane.route.id() == route {
                return lane.forwarded(ordinal);
            }
        }
        Err(StreamerError::InvalidRoute)
    }

    /// Discard a live occurrence with one named cause. It is no longer live
    /// and its storage awaits release.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::InvalidRoute`] for an unknown route or a
    /// cause outside the route's loss domain (a configuration error, or a
    /// denial by a filter the route does not declare), and
    /// [`StreamerError::NothingPending`] when `ordinal` is not live on the
    /// route. Either error leaves the kernel unchanged.
    pub fn discard(
        &mut self,
        route: u32,
        ordinal: u64,
        cause: StreamerError,
    ) -> Result<(), StreamerError> {
        if self.primary.route.id() == route {
            return self.primary.discard_live(ordinal, cause);
        }
        if let Some(lane) = &mut self.secondary {
            if lane.route.id() == route {
                return lane.discard_live(ordinal, cause);
            }
        }
        Err(StreamerError::InvalidRoute)
    }

    /// Worker release of one discarded frame's storage.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::InvalidRoute`] for an unknown route and
    /// [`StreamerError::NothingPending`] when no discarded storage awaits release.
    pub fn release(&mut self, route: u32) -> Result<(), StreamerError> {
        if self.primary.route.id() == route {
            return self.primary.release();
        }
        if let Some(lane) = &mut self.secondary {
            if lane.route.id() == route {
                return lane.release();
            }
        }
        Err(StreamerError::InvalidRoute)
    }

    /// Saturating Streamer-wide count of unreserved carriers.
    #[must_use]
    pub fn unreserved(&self) -> u32 {
        self.unreserved_total
    }

    fn lane(&self, route: u32) -> Option<&RouteLane> {
        if self.primary.route.id() == route {
            return Some(&self.primary);
        }
        if let Some(lane) = &self.secondary {
            if lane.route.id() == route {
                return Some(lane);
            }
        }
        None
    }

    /// Forward slots a route holds: live carriers plus storage awaiting release.
    #[must_use]
    pub fn occupied(&self, route: u32) -> Option<u32> {
        match self.lane(route) {
            Some(lane) => Some(lane.occupied),
            None => None,
        }
    }

    /// Discarded carriers whose storage still awaits release.
    #[must_use]
    pub fn awaiting_release(&self, route: u32) -> Option<u32> {
        match self.lane(route) {
            Some(lane) => Some(lane.debt),
            None => None,
        }
    }

    /// Current gate of a route.
    #[must_use]
    pub fn gate(&self, route: u32) -> Option<RouteGate> {
        match self.lane(route) {
            Some(lane) => Some(lane.gate()),
            None => None,
        }
    }

    /// First closure latched on a route.
    #[must_use]
    pub fn closure(&self, route: u32) -> Option<RouteClosure> {
        match self.lane(route) {
            Some(lane) => lane.closure,
            None => None,
        }
    }

    /// Loss counters of a route.
    pub fn losses(&self, route: u32) -> Option<LossCounters> {
        match self.lane(route) {
            Some(lane) => Some(lane.losses),
            None => None,
        }
    }

    /// Retained reservations of a route.
    #[must_use]
    pub fn retained(&self, route: u32) -> Option<u8> {
        match self.lane(route) {
            Some(lane) => Some(lane.reservations.len()),
            None => None,
        }
    }
}
