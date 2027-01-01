// SPDX-License-Identifier: Apache-2.0

//! Static routes, per-route admission and the kernel that owns route state.

use crate::carrier::{CarrierBody, CarrierLeg, CarrierPlacement, LoanAccess, OpaqueCarrier};
use crate::config::{OverflowStrategy, RetryCodes, RouteConfigError, RouteDescriptor};
use crate::forwarding::{victim_cause, ForwardError, LossCounters, LossTally, ZERO_TALLY};
use crate::queue::{ForwardQueue, QueueCapacity, QueueError};
use crate::slots::{ForwardSlot, SlotLedger, SlotTally};

/// Last occurrence ordinal, `u64::MAX`. Spelled as a literal because the
/// Aeneas `-impl-namespace` library has no model of the associated constant.
const ORDINAL_MAX: u64 = 18_446_744_073_709_551_615;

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
        monitor: usize,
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

/// Why the kernel refused an operation on a route or an ordinal.
/// The kernel is unchanged in every case.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash))]
pub enum RouteError {
    /// No route has this identity.
    UnknownRoute,
    /// The route declares no such monitor or trip condition.
    UndeclaredClosure,
    /// The ordinal is not live: it was never taken, or was refused, evicted,
    /// forwarded or discarded.
    NotLive,
    /// The ordinal holds no discarded storage: it was never discarded, or was
    /// already released.
    NotAwaitingRelease,
    /// The cause is a denial by an encoding filter the route does not declare.
    ForeignCause,
}

#[cfg(not(charon))]
impl core::fmt::Display for RouteError {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::UnknownRoute => "no route has this identity",
            Self::UndeclaredClosure => "the route declares no such monitor condition",
            Self::NotLive => "the ordinal is not a live occurrence of the route",
            Self::NotAwaitingRelease => "the ordinal holds no storage awaiting release",
            Self::ForeignCause => "the cause names an encoding filter of another route",
        })
    }
}

#[cfg(not(charon))]
impl core::error::Error for RouteError {}

/// One validated static route.
#[must_use]
#[cfg_attr(not(charon), derive(Clone, Debug, PartialEq, Eq))]
pub struct ForwardRoute<const M: usize, const E: usize> {
    descriptor: RouteDescriptor<M, E>,
}

impl<const M: usize, const E: usize> ForwardRoute<M, E> {
    fn monitor_set(monitors: &[Option<u32>; M], index: usize) -> bool {
        matches!(monitors.get(index), Some(Some(_)))
    }

    /// A gap exists exactly when a vacancy immediately precedes a declaration.
    /// The final lookahead is outside the array and cannot be a declaration.
    fn has_monitor_gap(monitors: &[Option<u32>; M]) -> bool {
        let mut index: usize = 0;
        while index < M {
            let next = index.saturating_add(1);
            if !Self::monitor_set(monitors, index) && Self::monitor_set(monitors, next) {
                return true;
            }
            index = next;
        }
        false
    }

    /// Validate one route descriptor on its own.
    /// [`ValidatedStreamerConfig::add_route`] also checks it against the
    /// deployment's storage and its other routes.
    ///
    /// # Errors
    ///
    /// [`RouteConfigError::RetentionExceedsCapacity`] when more reservations
    /// are retained than the route has forward slots, then
    /// [`RouteConfigError::SparseMonitors`] for a gap in the monitor list.
    pub fn new(descriptor: RouteDescriptor<M, E>) -> Result<ForwardRoute<M, E>, RouteConfigError> {
        if descriptor.queue.retention > descriptor.queue.capacity {
            Err(RouteConfigError::RetentionExceedsCapacity)
        } else if Self::has_monitor_gap(&descriptor.monitors) {
            Err(RouteConfigError::SparseMonitors)
        } else {
            Ok(ForwardRoute { descriptor })
        }
    }

    /// Route identity.
    #[must_use]
    pub const fn id(&self) -> u32 {
        self.descriptor.id
    }

    pub(crate) const fn egress(&self) -> CarrierLeg {
        self.descriptor.path.egress
    }

    pub(crate) const fn transient(&self) -> RetryCodes {
        self.descriptor.retry.transient
    }

    pub(crate) const fn eligible(&self) -> RetryCodes {
        self.descriptor.retry.eligible
    }

    /// Retries permitted after the first attempt.
    #[must_use]
    pub const fn retries(&self) -> u8 {
        self.descriptor.retry.retries
    }

    /// Whether this route reserves the frame's exact source address.
    #[must_use]
    pub const fn reserves(&self, frame: &OpaqueCarrier) -> bool {
        frame.source() == self.descriptor.source
    }

    /// Payload check matching route-scoped native identity and encoding rules.
    ///
    /// Only serialized carriers meet the encoding filter. A loaned payload
    /// requires a declared [`NativeIdentity`](crate::NativeIdentity), equal
    /// positively aligned ingress and egress leg identities matching the loan's
    /// `representation`, a fully initialized forwarded extent
    /// (`initialized >= extent`), slot legs on both sides, and valid loan
    /// access.
    ///
    /// # Errors
    ///
    /// [`ForwardError::LoanRejected`] for a loan the route cannot forward and
    /// [`ForwardError::EncodingDenied`] for an encoding outside the filter.
    pub fn check_body(&self, body: &CarrierBody) -> Result<(), ForwardError> {
        match body {
            CarrierBody::Absent => Ok(()),
            CarrierBody::Loaned {
                representation,
                extent,
                initialized,
            } => {
                let path = self.descriptor.path;
                let identity_ok = match self.descriptor.payload.declared_native {
                    Some(declared) => match path.ingress_native {
                        Some(ingress_id) => match path.egress_native {
                            Some(egress_id) => {
                                declared.name == *representation
                                    && ingress_id.name == *representation
                                    && ingress_id == egress_id
                                    && declared == ingress_id
                                    && ingress_id.alignment > 0
                            }
                            None => false,
                        },
                        None => false,
                    },
                    None => false,
                };
                if identity_ok
                    && *initialized >= *extent
                    && matches!(path.ingress, CarrierLeg::Slot)
                    && matches!(path.egress, CarrierLeg::Slot)
                    && !matches!(path.loan_access, LoanAccess::Invalid)
                {
                    Ok(())
                } else {
                    Err(ForwardError::LoanRejected)
                }
            }
            CarrierBody::Serialized { encoding, .. } => {
                match &self.descriptor.payload.encoding_filter {
                    None => Ok(()),
                    Some(filter) => {
                        if filter.accepts(*encoding) {
                            Ok(())
                        } else {
                            Err(ForwardError::EncodingDenied {
                                filter: filter.filter,
                            })
                        }
                    }
                }
            }
        }
    }

    /// Static admission limits in fixed order: reservation, envelope,
    /// metadata, payload, payload size, token length.
    ///
    /// # Errors
    ///
    /// The first limit the frame breaks.
    pub fn check_limits(&self, frame: &OpaqueCarrier) -> Result<(), ForwardError> {
        let limits = self.descriptor.limits;
        let reserved = self.reserves(frame);
        if reserved && frame.header_width() > limits.envelope_fields {
            return Err(ForwardError::EnvelopeUnrepresentable);
        }
        if !reserved {
            return Err(ForwardError::Unreserved);
        }
        if !frame.has_valid_envelope() || frame.fields() > limits.envelope_fields {
            return Err(ForwardError::EnvelopeUnrepresentable);
        }
        if !frame.metadata_supported() {
            return Err(ForwardError::MetadataUnsupported);
        }
        let body = frame.body();
        match self.check_body(&body) {
            Err(cause) => Err(cause),
            Ok(()) => {
                if body.size() > limits.max_payload {
                    Err(ForwardError::PayloadTooLarge)
                } else if frame.token_length() > limits.max_token {
                    Err(ForwardError::TokenTooLong)
                } else {
                    Ok(())
                }
            }
        }
    }

    /// Whole admission check in route-scoped precedence: expiry, unreadable
    /// clock, closed gate, then the static limits.
    ///
    /// # Errors
    ///
    /// The first cause that refuses the frame.
    pub fn check_frame(
        &self,
        frame: &OpaqueCarrier,
        gate: RouteGate,
        wall: Option<u64>,
    ) -> Result<(), ForwardError> {
        match frame.check_expiry(wall) {
            Err(cause) => Err(cause),
            Ok(()) => match gate {
                RouteGate::Closed => Err(ForwardError::Gated),
                RouteGate::Open => self.check_limits(frame),
            },
        }
    }

    /// Check a frame and plan its egress placement.
    ///
    /// # Errors
    ///
    /// The cause [`ForwardRoute::check_frame`] reports.
    pub fn admit(
        &self,
        frame: &OpaqueCarrier,
        gate: RouteGate,
        wall: Option<u64>,
    ) -> Result<CarrierPlacement, ForwardError> {
        match self.check_frame(frame, gate, wall) {
            Err(cause) => Err(cause),
            Ok(()) => {
                let path = self.descriptor.path;
                Ok(frame.placement(path.egress, path.loan_access, path.output_layout))
            }
        }
    }

    /// Whether a closure is declared: the operator always is, a monitor only
    /// for its setup condition.
    #[must_use]
    pub fn declares(&self, closure: RouteClosure) -> bool {
        match closure {
            RouteClosure::Disabled => true,
            RouteClosure::Tripped { monitor, condition } => {
                matches!(self.descriptor.monitors.get(monitor), Some(Some(c)) if *c == condition)
            }
        }
    }
}

/// Why the reverse reservation refused a transition. It is unchanged.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash))]
pub enum ReservationError {
    /// Another occurrence holds the reservation.
    Occupied,
    /// The ordinal does not hold the reservation.
    NotOwner,
}

#[cfg(not(charon))]
impl core::fmt::Display for ReservationError {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Occupied => "another occurrence holds the reverse reservation",
            Self::NotOwner => "the ordinal does not hold the reverse reservation",
        })
    }
}

#[cfg(not(charon))]
impl core::error::Error for ReservationError {}

/// The single reverse slot reserved for one outstanding error response.
///
/// Move-only: a reservation cannot be duplicated.
///
/// ```compile_fail,E0599
/// let reverse = up_streamer_core::ReverseReservation::vacant();
/// let duplicate = reverse.clone();
/// ```
#[must_use]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct ReverseReservation {
    holder: Option<u64>,
}

impl ReverseReservation {
    /// A free reservation.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_streamer_core::{ReservationError, ReverseReservation};
    ///
    /// let mut reverse = ReverseReservation::vacant();
    /// reverse.claim(3)?;
    /// assert_eq!(reverse.claim(4), Err(ReservationError::Occupied));
    /// assert_eq!(reverse.release(4), Err(ReservationError::NotOwner));
    /// reverse.release(3)?;
    /// assert_eq!(reverse.owner(), None);
    /// # Ok::<(), ReservationError>(())
    /// ```
    pub const fn vacant() -> ReverseReservation {
        ReverseReservation { holder: None }
    }

    /// Occurrence currently holding the reservation.
    #[must_use]
    pub const fn owner(&self) -> Option<u64> {
        self.holder
    }

    /// Take the reservation for `ordinal`.
    ///
    /// # Errors
    ///
    /// [`ReservationError::Occupied`] when an occurrence already holds it.
    pub fn claim(&mut self, ordinal: u64) -> Result<(), ReservationError> {
        match self.holder {
            Some(_) => Err(ReservationError::Occupied),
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
    /// [`ReservationError::NotOwner`] when `ordinal` does not hold it.
    pub fn release(&mut self, ordinal: u64) -> Result<(), ReservationError> {
        match self.holder {
            Some(held) if held == ordinal => {
                self.holder = None;
                Ok(())
            }
            _ => Err(ReservationError::NotOwner),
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
        cause: ForwardError,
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
        victim_cause: ForwardError,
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

/// Mutable state of one route: its slot ledger names every ordinal that holds a
/// forward slot, live or discarded, so occupancy and release debt are derived
/// from ordinals and are never counted anonymously.
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
struct RouteLane<const S: usize, const R: usize, const M: usize, const E: usize> {
    route: ForwardRoute<M, E>,
    reservations: ForwardQueue<R>,
    slots: SlotLedger<S>,
    closure: Option<RouteClosure>,
    losses: LossCounters,
    next: u64,
    internal_fault: bool,
}

impl<const S: usize, const R: usize, const M: usize, const E: usize> RouteLane<S, R, M, E> {
    /// The empty lane of a route whose bounds fit the lane's storage.
    fn new(route: ForwardRoute<M, E>) -> Result<Self, RouteConfigError> {
        if route.descriptor.queue.capacity > S {
            return Err(RouteConfigError::CapacityExceedsStorage);
        }
        let reservations = match ForwardQueue::new(route.descriptor.queue.retention) {
            Ok(queue) => queue,
            Err(error) => return Err(error),
        };
        let filter = match &route.descriptor.payload.encoding_filter {
            Some(filter) => Some(filter.filter),
            None => None,
        };
        Ok(RouteLane {
            route,
            reservations,
            slots: SlotLedger::new(),
            closure: None,
            losses: LossCounters::new(filter),
            next: 0,
            internal_fault: false,
        })
    }

    fn gate(&self) -> RouteGate {
        match self.closure {
            Some(_) => RouteGate::Closed,
            None => RouteGate::Open,
        }
    }

    /// Refuse the incoming frame `ordinal`: keep its slot until its storage is
    /// released and count its cause. If no vacant slot exists, latch an
    /// internal fault and defer instead of returning an unbacked refusal.
    fn refuse(&mut self, ordinal: u64, cause: ForwardError) -> RouteAdmission {
        if !self
            .slots
            .replace(ForwardSlot::Vacant, ForwardSlot::Discarded(ordinal))
        {
            self.internal_fault = true;
            return RouteAdmission::Deferred {
                route: self.route.id(),
            };
        }
        if !self.losses.record(cause) {
            self.internal_fault = true;
        }
        RouteAdmission::Refused {
            route: self.route.id(),
            ordinal,
            cause,
        }
    }

    /// Record the taken occurrence `ordinal` as live, latching an internal
    /// fault if no vacant slot is available.
    fn go_live(&mut self, ordinal: u64) -> bool {
        let taken = self
            .slots
            .replace(ForwardSlot::Vacant, ForwardSlot::Live(ordinal));
        if !taken {
            self.internal_fault = true;
        }
        taken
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
        let gate = self.gate();
        let victim = match self.reservations.oldest_parked() {
            Some(victim) => victim,
            None => return self.refuse(ordinal, ForwardError::Full),
        };
        let cause = match self.reservations.carrier(victim) {
            Some(held) => victim_cause(held, gate, wall),
            None => {
                self.internal_fault = true;
                return self.refuse(ordinal, ForwardError::Full);
            }
        };
        if !self
            .slots
            .replace(ForwardSlot::Live(victim), ForwardSlot::Discarded(victim))
        {
            self.internal_fault = true;
            return self.refuse(ordinal, ForwardError::Full);
        }
        match self.reservations.remove(victim) {
            Ok(()) => {}
            Err(_) => {
                self.internal_fault = true;
                return self.refuse(ordinal, ForwardError::Full);
            }
        }
        if !self.losses.record(cause) {
            self.internal_fault = true;
        }
        match self.reservations.park(ordinal, frame) {
            Ok(()) => {
                if self.go_live(ordinal) {
                    RouteAdmission::Evicted {
                        route: self.route.id(),
                        ordinal,
                        placement,
                        victim,
                        victim_cause: cause,
                    }
                } else {
                    match self.reservations.remove(ordinal) {
                        Ok(()) => {}
                        Err(_) => self.internal_fault = true,
                    }
                    RouteAdmission::Deferred {
                        route: self.route.id(),
                    }
                }
            }
            Err(_) => {
                self.internal_fault = true;
                self.refuse(ordinal, ForwardError::Full)
            }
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
            || self.next == ORDINAL_MAX
            || self.slots.count(SlotTally::Held) >= self.route.descriptor.queue.capacity
        {
            return RouteAdmission::Deferred { route };
        }
        let ordinal = self.next;
        self.next = ordinal.saturating_add(1);
        let placement = match self.route.admit(frame, self.gate(), wall) {
            Ok(placement) => placement,
            Err(cause) => return self.refuse(ordinal, cause),
        };
        if !matches!(capacity, QueueCapacity::Full) {
            if self.go_live(ordinal) {
                return RouteAdmission::Admitted {
                    route,
                    ordinal,
                    placement,
                };
            }
            return RouteAdmission::Deferred { route };
        }
        match self.reservations.park(ordinal, frame) {
            Ok(()) => {
                if self.go_live(ordinal) {
                    RouteAdmission::Parked {
                        route,
                        ordinal,
                        placement,
                    }
                } else {
                    match self.reservations.remove(ordinal) {
                        Ok(()) => {}
                        Err(_) => self.internal_fault = true,
                    }
                    RouteAdmission::Deferred { route }
                }
            }
            Err(_) => match self.route.descriptor.queue.overflow {
                OverflowStrategy::Oldest => self.evict(frame, ordinal, placement, wall),
                OverflowStrategy::Newest | OverflowStrategy::Atomic => {
                    self.refuse(ordinal, ForwardError::Full)
                }
            },
        }
    }

    fn forwarded(&mut self, ordinal: u64) -> Result<(), RouteError> {
        if self
            .slots
            .replace(ForwardSlot::Live(ordinal), ForwardSlot::Vacant)
        {
            match self.reservations.remove(ordinal) {
                Ok(()) | Err(QueueError::NotRetained) => {}
                Err(QueueError::Full) => self.internal_fault = true,
            }
            Ok(())
        } else {
            Err(RouteError::NotLive)
        }
    }

    fn discard(&mut self, ordinal: u64, cause: ForwardError) -> Result<(), RouteError> {
        if !self.losses.covers(cause) {
            return Err(RouteError::ForeignCause);
        }
        if self
            .slots
            .replace(ForwardSlot::Live(ordinal), ForwardSlot::Discarded(ordinal))
        {
            match self.reservations.remove(ordinal) {
                Ok(()) | Err(QueueError::NotRetained) => {}
                Err(QueueError::Full) => self.internal_fault = true,
            }
            if !self.losses.record(cause) {
                self.internal_fault = true;
            }
            Ok(())
        } else {
            Err(RouteError::NotLive)
        }
    }

    fn release(&mut self, ordinal: u64) -> Result<(), RouteError> {
        if self
            .slots
            .replace(ForwardSlot::Discarded(ordinal), ForwardSlot::Vacant)
        {
            Ok(())
        } else {
            Err(RouteError::NotAwaitingRelease)
        }
    }

    fn close(&mut self, closure: RouteClosure) -> Result<RouteClosure, RouteError> {
        if !self.route.declares(closure) {
            return Err(RouteError::UndeclaredClosure);
        }
        match self.closure {
            Some(first) => Ok(first),
            None => {
                self.closure = Some(closure);
                Ok(closure)
            }
        }
    }
}

/// What a lane search looks for.
#[derive(Copy, Clone)]
enum LaneKey {
    /// The route with this identity.
    Id(u32),
    /// The route reserving this source address.
    Source(u64),
    /// A free position.
    Free,
}

/// The lanes of up to `N` routes.
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
struct LaneTable<const N: usize, const S: usize, const R: usize, const M: usize, const E: usize> {
    lanes: [Option<RouteLane<S, R, M, E>>; N],
}

fn lane_matches<const S: usize, const R: usize, const M: usize, const E: usize>(
    lane: &Option<RouteLane<S, R, M, E>>,
    key: LaneKey,
) -> bool {
    match lane {
        Some(lane) => match key {
            LaneKey::Id(id) => lane.route.descriptor.id == id,
            LaneKey::Source(source) => lane.route.descriptor.source == source,
            LaneKey::Free => false,
        },
        None => matches!(key, LaneKey::Free),
    }
}

impl<const N: usize, const S: usize, const R: usize, const M: usize, const E: usize>
    LaneTable<N, S, R, M, E>
{
    // `from_fn`, not `[const { None }; N]`: the pinned Aeneas has no translation
    // of a repeated generic constant, and a lane is not `Copy`.
    fn new() -> Self {
        LaneTable {
            lanes: core::array::from_fn(|_| None),
        }
    }

    /// Position of the first lane that matches `key`.
    fn find(&self, key: LaneKey) -> Option<usize> {
        let mut index: usize = 0;
        while index < N {
            match self.lanes.get(index) {
                Some(lane) if lane_matches(lane, key) => return Some(index),
                _ => {}
            }
            index = index.saturating_add(1);
        }
        None
    }

    fn lane(&self, key: LaneKey) -> Option<&RouteLane<S, R, M, E>> {
        match self.find(key) {
            Some(index) => match self.lanes.get(index) {
                Some(Some(lane)) => Some(lane),
                _ => None,
            },
            None => None,
        }
    }

    fn lane_mut(&mut self, key: LaneKey) -> Option<&mut RouteLane<S, R, M, E>> {
        match self.find(key) {
            Some(index) => match self.lanes.get_mut(index) {
                Some(Some(lane)) => Some(lane),
                _ => None,
            },
            None => None,
        }
    }
}

/// A checked deployment of up to `N` routes with unique identities and
/// distinct reserved source addresses.
///
/// Each route has storage for `S` forward slots and `R` retained reservations,
/// and declares up to `M` monitors and `E` filtered encodings.
/// [`UStreamerKernel::new`] consumes it. The setup table is move-only.
///
/// ```compile_fail,E0599
/// let config = up_streamer_core::ValidatedStreamerConfig::<1, 3, 1, 2, 0>::new();
/// let duplicate = config.clone();
/// ```
#[must_use]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct ValidatedStreamerConfig<
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const E: usize,
> {
    table: LaneTable<N, S, R, M, E>,
}

#[cfg(not(charon))]
impl<const N: usize, const S: usize, const R: usize, const M: usize, const E: usize> Default
    for ValidatedStreamerConfig<N, S, R, M, E>
{
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize, const S: usize, const R: usize, const M: usize, const E: usize>
    ValidatedStreamerConfig<N, S, R, M, E>
{
    /// A deployment without routes.
    pub fn new() -> Self {
        ValidatedStreamerConfig {
            table: LaneTable::new(),
        }
    }

    /// Check a route and add it to the deployment.
    ///
    /// # Errors
    ///
    /// A [`RouteConfigError`] naming the first bound or uniqueness rule the
    /// route breaks. The deployment is then unchanged.
    pub fn add_route(&mut self, descriptor: RouteDescriptor<M, E>) -> Result<(), RouteConfigError> {
        let route = match ForwardRoute::new(descriptor) {
            Ok(route) => route,
            Err(error) => return Err(error),
        };
        if self.table.find(LaneKey::Id(route.descriptor.id)).is_some() {
            return Err(RouteConfigError::DuplicateId);
        }
        if self
            .table
            .find(LaneKey::Source(route.descriptor.source))
            .is_some()
        {
            return Err(RouteConfigError::DuplicateSource);
        }
        let lane = match RouteLane::new(route) {
            Ok(lane) => lane,
            Err(error) => return Err(error),
        };
        match self.table.find(LaneKey::Free) {
            Some(index) => match self.table.lanes.get_mut(index) {
                Some(position) => {
                    *position = Some(lane);
                    Ok(())
                }
                None => Err(RouteConfigError::DeploymentFull),
            },
            None => Err(RouteConfigError::DeploymentFull),
        }
    }

    /// The deployed route with this identity, if any.
    #[must_use]
    pub fn route(&self, id: u32) -> Option<&ForwardRoute<M, E>> {
        match self.table.lane(LaneKey::Id(id)) {
            Some(lane) => Some(&lane.route),
            None => None,
        }
    }
}

/// The Streamer kernel: up to `N` static routes and their state.
///
/// # Worker coordination
///
/// This kernel has no submit-start or submit-finish transition. A parked
/// ordinal stays eligible for eviction even while an external worker sends
/// it. Serialize submission and settlement with ingress on that route.
/// Otherwise an [`OverflowStrategy::Oldest`] eviction can count the victim
/// as lost and a subsequent `forwarded` call will return [`RouteError::NotLive`].
/// Invoking a separate [`ForwardQueue`] does not protect this private queue.
///
/// The parameters are those of [`ValidatedStreamerConfig`]; name them once in a
/// type alias. Move-only: live route state cannot be duplicated.
///
/// ```compile_fail,E0599
/// use up_streamer_core::{UStreamerKernel, ValidatedStreamerConfig};
///
/// let kernel = UStreamerKernel::new(ValidatedStreamerConfig::<2, 8, 4, 1, 1>::new());
/// let duplicate = kernel.clone();
/// ```
///
/// Storage is released by ordinal, so an anonymous release does not compile:
///
/// ```compile_fail,E0061
/// use up_streamer_core::{UStreamerKernel, ValidatedStreamerConfig};
///
/// let mut kernel = UStreamerKernel::new(ValidatedStreamerConfig::<2, 8, 4, 1, 1>::new());
/// let released = kernel.release(1);
/// ```
#[must_use]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct UStreamerKernel<
    const N: usize,
    const S: usize,
    const R: usize,
    const M: usize,
    const E: usize,
> {
    table: LaneTable<N, S, R, M, E>,
    unreserved: LossTally,
}

impl<const N: usize, const S: usize, const R: usize, const M: usize, const E: usize>
    UStreamerKernel<N, S, R, M, E>
{
    /// Activate every route of a checked deployment with empty state.
    pub fn new(deployment: ValidatedStreamerConfig<N, S, R, M, E>) -> Self {
        UStreamerKernel {
            table: deployment.table,
            unreserved: ZERO_TALLY,
        }
    }

    /// Identity of the route reserving the frame's source, if any.
    #[must_use]
    pub fn route_for(&self, frame: &OpaqueCarrier) -> Option<u32> {
        match self.table.lane(LaneKey::Source(frame.source())) {
            Some(lane) => Some(lane.route.id()),
            None => None,
        }
    }

    /// Take one ingress frame after its capacity sample.
    ///
    /// The reserving route is found before any capacity is taken or any gate
    /// is read. An unreserved frame changes no route. An admitted or retained
    /// frame is live until it is forwarded or discarded. A full route under
    /// `Oldest` overflow evicts its oldest runnable reservation, whose storage
    /// then awaits release. The route defers once its occupancy reaches its
    /// capacity or its ordinals are exhausted.
    pub fn ingest(
        &mut self,
        frame: &OpaqueCarrier,
        capacity: QueueCapacity,
        wall: Option<u64>,
    ) -> RouteAdmission {
        match self.table.lane_mut(LaneKey::Source(frame.source())) {
            Some(lane) => lane.ingest(frame, capacity, wall),
            None => {
                self.unreserved = self.unreserved.bumped();
                RouteAdmission::Unreserved
            }
        }
    }

    /// Close a route's gate and return the closure now latched, which is the
    /// first one declared to the route.
    ///
    /// # Errors
    ///
    /// [`RouteError::UnknownRoute`] and [`RouteError::UndeclaredClosure`].
    pub fn close(&mut self, route: u32, closure: RouteClosure) -> Result<RouteClosure, RouteError> {
        match self.table.lane_mut(LaneKey::Id(route)) {
            Some(lane) => lane.close(closure),
            None => Err(RouteError::UnknownRoute),
        }
    }

    /// Settle a successful transfer of a live occurrence: its reservation and
    /// forward slot are freed and it is no longer live.
    ///
    /// # Errors
    ///
    /// [`RouteError::UnknownRoute`] and [`RouteError::NotLive`].
    pub fn forwarded(&mut self, route: u32, ordinal: u64) -> Result<(), RouteError> {
        match self.table.lane_mut(LaneKey::Id(route)) {
            Some(lane) => lane.forwarded(ordinal),
            None => Err(RouteError::UnknownRoute),
        }
    }

    /// Discard a live occurrence with one named cause. It is no longer live
    /// and its storage awaits [`release`](Self::release).
    ///
    /// # Errors
    ///
    /// [`RouteError::UnknownRoute`], [`RouteError::ForeignCause`] and
    /// [`RouteError::NotLive`], checked in that order.
    pub fn discard(
        &mut self,
        route: u32,
        ordinal: u64,
        cause: ForwardError,
    ) -> Result<(), RouteError> {
        match self.table.lane_mut(LaneKey::Id(route)) {
            Some(lane) => lane.discard(ordinal, cause),
            None => Err(RouteError::UnknownRoute),
        }
    }

    /// Release the storage of the refused, evicted or discarded occurrence
    /// `ordinal` and free its forward slot. Each such ordinal is released
    /// exactly once.
    ///
    /// # Errors
    ///
    /// [`RouteError::UnknownRoute`] and [`RouteError::NotAwaitingRelease`].
    pub fn release(&mut self, route: u32, ordinal: u64) -> Result<(), RouteError> {
        match self.table.lane_mut(LaneKey::Id(route)) {
            Some(lane) => lane.release(ordinal),
            None => Err(RouteError::UnknownRoute),
        }
    }

    /// Saturating Streamer-wide count of unreserved carriers.
    #[must_use]
    pub const fn unreserved(&self) -> u32 {
        self.unreserved.total
    }

    /// Whether the Streamer-wide unreserved counter has overflowed, making
    /// [`unreserved`](Self::unreserved) a lower bound.
    #[must_use]
    pub const fn unreserved_has_overflowed(&self) -> bool {
        self.unreserved.saturated
    }

    /// Whether any internal slot, reservation, or loss-accounting invariant
    /// fault has latched on `route`. Always `false` on any valid history.
    ///
    /// # Errors
    ///
    /// [`RouteError::UnknownRoute`].
    pub fn has_internal_fault(&self, route: u32) -> Result<bool, RouteError> {
        match self.table.lane(LaneKey::Id(route)) {
            Some(lane) => Ok(lane.internal_fault),
            None => Err(RouteError::UnknownRoute),
        }
    }

    /// Forward slots a route holds: live carriers plus storage awaiting release.
    ///
    /// # Errors
    ///
    /// [`RouteError::UnknownRoute`].
    pub fn occupied(&self, route: u32) -> Result<usize, RouteError> {
        match self.table.lane(LaneKey::Id(route)) {
            Some(lane) => Ok(lane.slots.count(SlotTally::Held)),
            None => Err(RouteError::UnknownRoute),
        }
    }

    /// Refused, evicted and discarded carriers whose storage awaits release.
    ///
    /// # Errors
    ///
    /// [`RouteError::UnknownRoute`].
    pub fn awaiting_release(&self, route: u32) -> Result<usize, RouteError> {
        match self.table.lane(LaneKey::Id(route)) {
            Some(lane) => Ok(lane.slots.count(SlotTally::Discarded)),
            None => Err(RouteError::UnknownRoute),
        }
    }

    /// Current gate of a route.
    ///
    /// # Errors
    ///
    /// [`RouteError::UnknownRoute`].
    pub fn gate(&self, route: u32) -> Result<RouteGate, RouteError> {
        match self.table.lane(LaneKey::Id(route)) {
            Some(lane) => Ok(lane.gate()),
            None => Err(RouteError::UnknownRoute),
        }
    }

    /// First closure latched on a route, or `None` while its gate is open.
    ///
    /// # Errors
    ///
    /// [`RouteError::UnknownRoute`].
    pub fn closure(&self, route: u32) -> Result<Option<RouteClosure>, RouteError> {
        match self.table.lane(LaneKey::Id(route)) {
            Some(lane) => Ok(lane.closure),
            None => Err(RouteError::UnknownRoute),
        }
    }

    /// Loss counters of a route.
    ///
    /// # Errors
    ///
    /// [`RouteError::UnknownRoute`].
    pub fn losses(&self, route: u32) -> Result<&LossCounters, RouteError> {
        match self.table.lane(LaneKey::Id(route)) {
            Some(lane) => Ok(&lane.losses),
            None => Err(RouteError::UnknownRoute),
        }
    }

    /// Retained reservations of a route.
    ///
    /// # Errors
    ///
    /// [`RouteError::UnknownRoute`].
    pub fn retained(&self, route: u32) -> Result<usize, RouteError> {
        match self.table.lane(LaneKey::Id(route)) {
            Some(lane) => Ok(lane.reservations.len()),
            None => Err(RouteError::UnknownRoute),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::carrier::{
        CarrierHeader, ConversionEvidence, CoverageChange, EgressDecoding, EnvelopeCheck,
        MetadataEvidence, MetadataReuse, MetadataSource, ProtectionClaim,
    };
    use crate::config::{PayloadPolicy, QueuePolicy, RetryPolicy, RouteLimits, RoutePath};
    use crate::forwarding::TALLY_MAX;
    use up_core::UUID;

    fn test_frame(source: u64) -> OpaqueCarrier {
        let header = CarrierHeader {
            source,
            id: UUID::from_words((1000 << 16) | 0x7000, 1 << 63),
            ttl_ms: 0,
            envelope: EnvelopeCheck::Valid,
            fields: 6,
            token_length: 0,
        };
        let evidence = MetadataEvidence {
            reuse: MetadataReuse::Eligible,
            raw_decoding: EgressDecoding::Exact,
            raw_coverage: CoverageChange::Unchanged,
            conversion: ConversionEvidence::Absent,
            declared_change: CoverageChange::Unchanged,
            claim: ProtectionClaim::Unclaimed,
            layout: 0,
        };
        OpaqueCarrier::new(header, CarrierBody::Absent, evidence).expect("valid test carrier")
    }

    fn test_route(id: u32, source: u64) -> ForwardRoute<0, 0> {
        ForwardRoute::new(RouteDescriptor {
            id,
            source,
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
                encoding_filter: None,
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
                retention: 1,
                capacity: 2,
                overflow: OverflowStrategy::Oldest,
            },
            monitors: [],
        })
        .expect("valid test route")
    }

    #[test]
    fn unreserved_counter_latches_overflow_at_u32_max() {
        let mut kernel = UStreamerKernel::<1, 2, 1, 0, 0>::new(ValidatedStreamerConfig::new());
        let frame = test_frame(99);
        assert_eq!(kernel.unreserved(), 0);
        assert!(!kernel.unreserved_has_overflowed());

        kernel.unreserved = LossTally {
            total: TALLY_MAX - 1,
            saturated: false,
        };
        // Increment reaching u32::MAX is exact and does not latch overflow.
        assert_eq!(
            kernel.ingest(&frame, QueueCapacity::Available, None),
            RouteAdmission::Unreserved
        );
        assert_eq!(kernel.unreserved(), TALLY_MAX);
        assert!(!kernel.unreserved_has_overflowed());

        // The next unreserved frame saturates at u32::MAX and latches overflow.
        assert_eq!(
            kernel.ingest(&frame, QueueCapacity::Available, None),
            RouteAdmission::Unreserved
        );
        assert_eq!(kernel.unreserved(), TALLY_MAX);
        assert!(kernel.unreserved_has_overflowed());
    }

    #[test]
    fn route_lane_latches_internal_fault_instead_of_swallowing_failures() {
        let frame = test_frame(10);
        let mut lane = RouteLane::<2, 1, 0, 0>::new(test_route(1, 10)).expect("valid lane");
        assert!(!lane.internal_fault);

        // Foreign filter cause in refuse latches internal_fault instead of silent ignore.
        let refused = lane.refuse(0, ForwardError::EncodingDenied { filter: 42 });
        assert_eq!(
            refused,
            RouteAdmission::Refused {
                route: 1,
                ordinal: 0,
                cause: ForwardError::EncodingDenied { filter: 42 },
            }
        );
        assert!(lane.internal_fault);

        // Fill all remaining slots so refuse and go_live see no vacant slot.
        let mut full_lane = RouteLane::<1, 1, 0, 0>::new(
            ForwardRoute::new(RouteDescriptor {
                id: 2,
                source: 20,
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
                    encoding_filter: None,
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
                    retention: 1,
                    capacity: 1,
                    overflow: OverflowStrategy::Oldest,
                },
                monitors: [],
            })
            .expect("valid single-slot route"),
        )
        .expect("valid single-slot lane");
        assert!(full_lane.go_live(0));
        assert!(!full_lane.internal_fault);
        // No vacant slot: go_live returns false and latches fault.
        assert!(!full_lane.go_live(1));
        assert!(full_lane.internal_fault);

        // No vacant slot: refuse defers instead of returning an unbacked Refused.
        full_lane.internal_fault = false;
        assert_eq!(
            full_lane.refuse(1, ForwardError::Full),
            RouteAdmission::Deferred { route: 2 }
        );
        assert!(full_lane.internal_fault);

        // Eviction with a parked reservation whose slot is missing latches fault
        // and keeps the reservation intact instead of silently dropping it.
        let mut desynced = RouteLane::<2, 1, 0, 0>::new(test_route(1, 10)).expect("valid lane");
        desynced.reservations.park(0, &frame).expect("parks");
        let placement = CarrierPlacement {
            layout: 0,
            metadata: MetadataSource::Reused,
            rebuilt: false,
            claim: ProtectionClaim::Unclaimed,
            read_access: None,
            destination: CarrierLeg::Slot,
            copies: 0,
        };
        let outcome = desynced.evict(&frame, 1, placement, None);
        assert_eq!(
            outcome,
            RouteAdmission::Refused {
                route: 1,
                ordinal: 1,
                cause: ForwardError::Full,
            }
        );
        assert!(desynced.internal_fault);
        assert!(desynced.reservations.contains(0));
    }
}
