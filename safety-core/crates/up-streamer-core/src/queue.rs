// SPDX-License-Identifier: Apache-2.0

//! Bounded retention queue and the capacity sample taken before admission.
//!
//! The queue holds reservations in order. Each entry keeps the immutable
//! frame description, never its payload. Entries stay packed at the front,
//! so the oldest reservation is always first.

use crate::carrier::OpaqueCarrier;
use crate::config::RouteConfigError;
use crate::forwarding::SettlementState;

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

/// Why a queue transition was refused. The queue is unchanged in every case.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash))]
pub enum QueueError {
    /// Every retained reservation is taken by another occurrence.
    Full,
    /// The ordinal holds no reservation.
    NotRetained,
}

#[cfg(not(charon))]
impl core::fmt::Display for QueueError {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Full => "every reservation is taken",
            Self::NotRetained => "the ordinal holds no reservation",
        })
    }
}

#[cfg(not(charon))]
impl core::error::Error for QueueError {}

#[derive(Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
struct QueueEntry {
    ordinal: u64,
    stage: SettlementState,
    frame: OpaqueCarrier,
}

/// Take the entry at `index`, leaving `None` in its slot, or `None` past the end.
fn take_entry<const R: usize>(
    entries: &mut [Option<QueueEntry>; R],
    index: usize,
) -> Option<QueueEntry> {
    match entries.get_mut(index) {
        Some(slot) => slot.take(),
        None => None,
    }
}

fn put_entry<const R: usize>(
    entries: &mut [Option<QueueEntry>; R],
    index: usize,
    entry: Option<QueueEntry>,
) {
    if let Some(position) = entries.get_mut(index) {
        *position = entry;
    }
}

/// Ordered retention reservations for one route, with storage for `R`.
///
/// Move-only: a copy could settle the same reservation twice.
///
/// ```compile_fail,E0599
/// let queue = up_streamer_core::ForwardQueue::<4>::new(2);
/// let duplicate = queue.map(|queue| queue.clone());
/// ```
#[must_use]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct ForwardQueue<const R: usize> {
    // The first `held` entries are `Some`, the rest are `None`.
    entries: [Option<QueueEntry>; R],
    held: usize,
    bound: usize,
}

impl<const R: usize> ForwardQueue<R> {
    /// Empty queue retaining at most `retention` reservations.
    ///
    /// # Errors
    ///
    /// [`RouteConfigError::RetentionExceedsStorage`] when `retention` exceeds
    /// `R`.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_streamer_core::{ForwardQueue, RouteConfigError};
    ///
    /// let queue = ForwardQueue::<16>::new(10)?;
    /// assert!(queue.is_empty() && queue.has_room(7) && queue.retention() == 10);
    /// assert_eq!(
    ///     ForwardQueue::<16>::new(17).err(),
    ///     Some(RouteConfigError::RetentionExceedsStorage)
    /// );
    /// # Ok::<(), RouteConfigError>(())
    /// ```
    pub fn new(retention: usize) -> Result<ForwardQueue<R>, RouteConfigError> {
        if retention > R {
            Err(RouteConfigError::RetentionExceedsStorage)
        } else {
            Ok(ForwardQueue {
                // `from_fn`, not `[None; R]`: the repeat needs `Option: Clone`, which
                // the pinned Aeneas library does not model.
                entries: core::array::from_fn(|_| None),
                held: 0,
                bound: retention,
            })
        }
    }

    /// Configured retention bound.
    #[must_use]
    pub const fn retention(&self) -> usize {
        self.bound
    }

    /// Number of reservations held.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.held
    }

    /// Whether no reservation is held.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.held == 0
    }

    /// Position of the reservation held by `ordinal`.
    fn position(&self, ordinal: u64) -> Option<usize> {
        let mut index: usize = 0;
        while index < R {
            match self.entries.get(index) {
                Some(Some(entry)) if entry.ordinal == ordinal => return Some(index),
                _ => {}
            }
            index = index.saturating_add(1);
        }
        None
    }

    /// Whether `ordinal` holds a reservation.
    #[must_use]
    pub fn contains(&self, ordinal: u64) -> bool {
        self.position(ordinal).is_some()
    }

    /// An existing owner needs no further space; a new owner needs a free reservation.
    #[must_use]
    pub fn has_room(&self, ordinal: u64) -> bool {
        self.contains(ordinal) || self.held < self.bound
    }

    fn entry(&self, ordinal: u64) -> Option<&QueueEntry> {
        match self.position(ordinal) {
            Some(index) => match self.entries.get(index) {
                Some(Some(entry)) => Some(entry),
                _ => None,
            },
            None => None,
        }
    }

    /// Stage of the reservation held by `ordinal`.
    #[must_use]
    pub fn stage(&self, ordinal: u64) -> Option<SettlementState> {
        match self.entry(ordinal) {
            Some(entry) => Some(entry.stage),
            None => None,
        }
    }

    /// Carrier description retained by `ordinal`.
    #[must_use]
    pub fn carrier(&self, ordinal: u64) -> Option<&OpaqueCarrier> {
        match self.entry(ordinal) {
            Some(entry) => Some(&entry.frame),
            None => None,
        }
    }

    /// Oldest runnable reservation. An invoked owner is never an eviction victim.
    #[must_use]
    pub fn oldest_parked(&self) -> Option<u64> {
        let mut index: usize = 0;
        while index < R {
            match self.entries.get(index) {
                Some(Some(entry)) if matches!(entry.stage, SettlementState::Parked) => {
                    return Some(entry.ordinal);
                }
                _ => {}
            }
            index = index.saturating_add(1);
        }
        None
    }

    /// Drop the entry at `gap` and move every later entry one position forward.
    fn close_gap(&mut self, gap: usize) {
        let mut index = gap;
        while index < R {
            let next = index.saturating_add(1);
            let moved = take_entry(&mut self.entries, next);
            put_entry(&mut self.entries, index, moved);
            index = next;
        }
        self.held = self.held.saturating_sub(1);
    }

    /// Park `ordinal` at the runnable tail without duplicating its reservation.
    ///
    /// A new reservation stores a clone of `frame`. A retry moves the existing
    /// reservation to the tail, even at capacity. It ignores `frame` and keeps
    /// the original description and deadline until [`remove`](Self::remove).
    ///
    /// # Errors
    ///
    /// [`QueueError::Full`] when `ordinal` holds no reservation and every
    /// reservation is taken.
    pub fn park(&mut self, ordinal: u64, frame: &OpaqueCarrier) -> Result<(), QueueError> {
        match self.position(ordinal) {
            Some(index) => self.repark(index),
            None if self.held >= self.bound => Err(QueueError::Full),
            None => self.append_parked_owned(ordinal, frame.clone()),
        }
    }

    /// Requeue a held reservation using only its stored identity and frame.
    fn repark(&mut self, index: usize) -> Result<(), QueueError> {
        match take_entry(&mut self.entries, index) {
            Some(entry) => {
                self.close_gap(index);
                self.append_parked_owned(entry.ordinal, entry.frame)
            }
            None => Err(QueueError::NotRetained),
        }
    }

    fn append_parked_owned(
        &mut self,
        ordinal: u64,
        frame: OpaqueCarrier,
    ) -> Result<(), QueueError> {
        match self.entries.get_mut(self.held) {
            Some(entry) => {
                *entry = Some(QueueEntry {
                    ordinal,
                    stage: SettlementState::Parked,
                    frame,
                });
                self.held = self.held.saturating_add(1);
                Ok(())
            }
            None => Err(QueueError::Full),
        }
    }

    /// Mark the reservation of `ordinal` as invoked, keeping its position.
    ///
    /// # Errors
    ///
    /// [`QueueError::NotRetained`] when `ordinal` holds no reservation.
    pub fn mark_invoked(&mut self, ordinal: u64) -> Result<(), QueueError> {
        match self.position(ordinal) {
            Some(index) => match self.entries.get_mut(index) {
                Some(Some(entry)) => {
                    entry.stage = SettlementState::Invoked;
                    Ok(())
                }
                _ => Err(QueueError::NotRetained),
            },
            None => Err(QueueError::NotRetained),
        }
    }

    /// Release the reservation of `ordinal`, keeping the order of the rest.
    ///
    /// # Errors
    ///
    /// [`QueueError::NotRetained`] when `ordinal` holds no reservation.
    pub fn remove(&mut self, ordinal: u64) -> Result<(), QueueError> {
        match self.position(ordinal) {
            Some(index) => {
                self.close_gap(index);
                Ok(())
            }
            None => Err(QueueError::NotRetained),
        }
    }
}
