// SPDX-License-Identifier: Apache-2.0

//! Bounded retention queue and the capacity sample taken before admission.
//!
//! The queue holds reservations in order. Each entry keeps the immutable
//! frame description, never its payload. Entries stay packed at the front,
//! so the oldest reservation is always first.

use crate::carrier::OpaqueCarrier;
use crate::forwarding::{SettlementState, StreamerError};

/// Most reservations one route may retain.
pub const RETENTION_LIMIT: u8 = 4;

/// Capacity observation sampled by ingress before it takes a frame.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum QueueCapacity {
    /// Leave the frame with ingress. Nothing is taken.
    Leave,
    /// Take the frame straight into retention, applying overflow if needed.
    Full,
    /// Take the frame for immediate preparation.
    Available,
}

impl PartialEq for QueueCapacity {
    fn eq(&self, other: &Self) -> bool {
        match self {
            QueueCapacity::Leave => matches!(other, QueueCapacity::Leave),
            QueueCapacity::Full => matches!(other, QueueCapacity::Full),
            QueueCapacity::Available => matches!(other, QueueCapacity::Available),
        }
    }
}

impl Eq for QueueCapacity {}

#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
struct QueueEntry {
    ordinal: u64,
    stage: SettlementState,
    frame: OpaqueCarrier,
}

type Entries = [Option<QueueEntry>; 4];

const EMPTY: Entries = [None, None, None, None];

/// Bounded, ordered retention reservations for one route.
///
/// Move-only: a live queue cannot be duplicated.
#[must_use]
#[cfg_attr(not(charon), derive(Debug))]
pub struct ForwardQueue {
    entries: Entries,
    bound: u8,
}

/// Place `entry` after every occupied position of a packed array.
fn push(entries: Entries, entry: Option<QueueEntry>) -> Entries {
    let [a, b, c, d] = entries;
    match a {
        None => [entry, None, None, None],
        Some(_) => match b {
            None => [a, entry, None, None],
            Some(_) => match c {
                None => [a, b, entry, None],
                Some(_) => match d {
                    None => [a, b, c, entry],
                    Some(_) => [a, b, c, d],
                },
            },
        },
    }
}

/// Pack four positions in order.
fn pack(
    a: Option<QueueEntry>,
    b: Option<QueueEntry>,
    c: Option<QueueEntry>,
    d: Option<QueueEntry>,
) -> Entries {
    push(push(push(push(EMPTY, a), b), c), d)
}

fn without(entry: Option<QueueEntry>, ordinal: u64) -> Option<QueueEntry> {
    match entry {
        Some(e) if e.ordinal != ordinal => Some(e),
        _ => None,
    }
}

fn holds(entry: Option<QueueEntry>, ordinal: u64) -> bool {
    matches!(entry, Some(e) if e.ordinal == ordinal)
}

fn occupied(entry: Option<QueueEntry>) -> u8 {
    match entry {
        Some(_) => 1,
        None => 0,
    }
}

fn first_parked(acc: Option<QueueEntry>, entry: Option<QueueEntry>) -> Option<QueueEntry> {
    match acc {
        Some(found) => Some(found),
        None => match entry {
            Some(e) if matches!(e.stage, SettlementState::Parked) => Some(e),
            _ => None,
        },
    }
}

fn first_held(
    acc: Option<QueueEntry>,
    entry: Option<QueueEntry>,
    ordinal: u64,
) -> Option<QueueEntry> {
    match acc {
        Some(found) => Some(found),
        None => match entry {
            Some(e) if e.ordinal == ordinal => Some(e),
            _ => None,
        },
    }
}

fn invoke(entry: Option<QueueEntry>, ordinal: u64) -> Option<QueueEntry> {
    match entry {
        Some(e) if e.ordinal == ordinal => Some(QueueEntry {
            ordinal: e.ordinal,
            stage: SettlementState::Invoked,
            frame: e.frame,
        }),
        other => other,
    }
}

impl ForwardQueue {
    /// Empty queue retaining at most `retention` reservations.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::InvalidRoute`] when `retention` exceeds
    /// [`RETENTION_LIMIT`].
    ///
    /// # Examples
    ///
    /// ```
    /// use up_streamer_core::{
    ///     CarrierBody, CarrierHeader, CarrierLeg, ConversionEvidence, CoverageChange, EgressDecoding,
    ///     EnvelopeCheck, ForwardRoute, LoanAccess, MetadataEvidence, MetadataReuse, OpaqueCarrier,
    ///     OverflowStrategy, ProtectionClaim, RetryCodes, RouteDescriptor, RouteGate, StreamerError,
    ///     ForwardQueue,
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
    /// # let _ = (ForwardRoute::new, RouteGate::Open, RetryCodes::new([0; 4]));
    /// # let _: Option<RouteDescriptor> = None;
    /// # let _ = (CarrierLeg::Slot, LoanAccess::Held, OverflowStrategy::Oldest);
    /// let frame = OpaqueCarrier::new(header, body, evidence).map_err(|_| "header")?;
    /// let mut queue = ForwardQueue::new(2).map_err(|_| "bound")?;
    /// assert!(queue.park(7, frame).is_ok() && queue.park(8, frame).is_ok());
    /// assert!(queue.park(9, frame) == Err(StreamerError::Full));
    /// assert!(queue.oldest_parked() == Some(7) && queue.len() == 2);
    /// assert!(ForwardQueue::new(5).err() == Some(StreamerError::InvalidRoute));
    /// # Ok::<(), &'static str>(())
    /// ```
    pub fn new(retention: u8) -> Result<ForwardQueue, StreamerError> {
        if retention > RETENTION_LIMIT {
            Err(StreamerError::InvalidRoute)
        } else {
            Ok(ForwardQueue {
                entries: EMPTY,
                bound: retention,
            })
        }
    }

    /// Empty queue for an already validated bound, clamped to [`RETENTION_LIMIT`].
    pub(crate) fn with_bound(retention: u8) -> ForwardQueue {
        ForwardQueue {
            entries: EMPTY,
            bound: if retention > RETENTION_LIMIT {
                RETENTION_LIMIT
            } else {
                retention
            },
        }
    }

    /// Configured retention bound.
    #[must_use]
    pub fn retention(&self) -> u8 {
        self.bound
    }

    /// Number of reservations held.
    #[must_use]
    pub fn len(&self) -> u8 {
        let [a, b, c, d] = self.entries;
        occupied(a)
            .saturating_add(occupied(b))
            .saturating_add(occupied(c))
            .saturating_add(occupied(d))
    }

    /// Whether no reservation is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether `ordinal` holds a reservation.
    #[must_use]
    pub fn contains(&self, ordinal: u64) -> bool {
        let [a, b, c, d] = self.entries;
        holds(a, ordinal) || holds(b, ordinal) || holds(c, ordinal) || holds(d, ordinal)
    }

    /// An existing owner needs no further space; a new owner needs a free reservation.
    #[must_use]
    pub fn has_room(&self, ordinal: u64) -> bool {
        self.contains(ordinal) || self.len() < self.bound
    }

    /// Stage of the reservation held by `ordinal`.
    #[must_use]
    pub fn stage(&self, ordinal: u64) -> Option<SettlementState> {
        let [a, b, c, d] = self.entries;
        let found = first_held(
            first_held(
                first_held(first_held(None, a, ordinal), b, ordinal),
                c,
                ordinal,
            ),
            d,
            ordinal,
        );
        match found {
            Some(e) => Some(e.stage),
            None => None,
        }
    }

    /// Carrier description retained by `ordinal`.
    #[must_use]
    pub fn carrier(&self, ordinal: u64) -> Option<OpaqueCarrier> {
        let [a, b, c, d] = self.entries;
        let found = first_held(
            first_held(
                first_held(first_held(None, a, ordinal), b, ordinal),
                c,
                ordinal,
            ),
            d,
            ordinal,
        );
        match found {
            Some(e) => Some(e.frame),
            None => None,
        }
    }

    /// Oldest runnable reservation. An invoked owner is never an eviction victim.
    #[must_use]
    pub fn oldest_parked(&self) -> Option<u64> {
        let [a, b, c, d] = self.entries;
        match first_parked(first_parked(first_parked(first_parked(None, a), b), c), d) {
            Some(e) => Some(e.ordinal),
            None => None,
        }
    }

    /// Park `ordinal` at the runnable tail without duplicating its reservation.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::Full`] when `ordinal` holds no reservation and
    /// every reservation is taken. The queue is unchanged.
    pub fn park(&mut self, ordinal: u64, frame: OpaqueCarrier) -> Result<(), StreamerError> {
        if self.has_room(ordinal) {
            let [a, b, c, d] = self.entries;
            let kept = pack(
                without(a, ordinal),
                without(b, ordinal),
                without(c, ordinal),
                without(d, ordinal),
            );
            let entry = QueueEntry {
                ordinal,
                stage: SettlementState::Parked,
                frame,
            };
            self.entries = push(kept, Some(entry));
            Ok(())
        } else {
            Err(StreamerError::Full)
        }
    }

    /// Mark the reservation of `ordinal` as invoked, keeping its position.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::NothingPending`] when `ordinal` holds no reservation.
    pub fn mark_invoked(&mut self, ordinal: u64) -> Result<(), StreamerError> {
        if self.contains(ordinal) {
            let [a, b, c, d] = self.entries;
            self.entries = [
                invoke(a, ordinal),
                invoke(b, ordinal),
                invoke(c, ordinal),
                invoke(d, ordinal),
            ];
            Ok(())
        } else {
            Err(StreamerError::NothingPending)
        }
    }

    /// Release the reservation of `ordinal`, keeping the order of the rest.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::NothingPending`] when `ordinal` holds no reservation.
    pub fn remove(&mut self, ordinal: u64) -> Result<(), StreamerError> {
        if self.contains(ordinal) {
            let [a, b, c, d] = self.entries;
            self.entries = pack(
                without(a, ordinal),
                without(b, ordinal),
                without(c, ordinal),
                without(d, ordinal),
            );
            Ok(())
        } else {
            Err(StreamerError::NothingPending)
        }
    }
}
