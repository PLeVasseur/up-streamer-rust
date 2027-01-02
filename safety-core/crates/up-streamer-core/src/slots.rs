// SPDX-License-Identifier: Apache-2.0

//! Per-ordinal lifecycle of the occurrences that hold a forward slot.
//!
//! One bounded table names every ordinal that holds a slot, live or discarded.
//! Live entries retain their current settlement stage, remaining retry fuel,
//! and executed attempt count so submit-start and submit-finish custody live
//! inside the kernel itself.

use crate::forwarding::SettlementState;

/// Lifecycle state of one live occurrence holding a forward slot.
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub(crate) struct LiveOccurrence {
    pub(crate) ordinal: u64,
    pub(crate) stage: SettlementState,
    pub(crate) fuel: u16,
    pub(crate) attempts: u32,
}

/// Lookup key matching one forward slot state and ordinal.
#[derive(Copy, Clone)]
pub(crate) enum SlotKey {
    /// Any vacant slot.
    Vacant,
    /// The live slot carrying `ordinal`.
    Live(u64),
    /// The discarded slot carrying `ordinal`.
    Discarded(u64),
}

/// One forward slot of a route.
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub(crate) enum ForwardSlot {
    /// Free.
    Vacant,
    /// Held by a taken occurrence that is neither settled nor discarded.
    Live(LiveOccurrence),
    /// Held by a discarded occurrence whose storage awaits release.
    Discarded(u64),
}

fn matches_slot(slot: ForwardSlot, sought: SlotKey) -> bool {
    match sought {
        SlotKey::Vacant => matches!(slot, ForwardSlot::Vacant),
        SlotKey::Live(ordinal) => {
            matches!(slot, ForwardSlot::Live(occ) if occ.ordinal == ordinal)
        }
        SlotKey::Discarded(ordinal) => {
            matches!(slot, ForwardSlot::Discarded(held) if held == ordinal)
        }
    }
}

/// Which slots [`SlotLedger::count`] counts.
#[derive(Copy, Clone)]
pub(crate) enum SlotTally {
    /// Live and discarded occurrences.
    Held,
    /// Discarded occurrences only.
    Discarded,
}

fn counts(slot: ForwardSlot, tally: SlotTally) -> bool {
    match slot {
        ForwardSlot::Vacant => false,
        ForwardSlot::Live(_) => matches!(tally, SlotTally::Held),
        ForwardSlot::Discarded(_) => true,
    }
}

/// The `S` forward slots of one route, in no particular order.
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub(crate) struct SlotLedger<const S: usize> {
    slots: [ForwardSlot; S],
}

impl<const S: usize> SlotLedger<S> {
    /// A ledger with every slot vacant.
    pub(crate) const fn new() -> SlotLedger<S> {
        SlotLedger {
            slots: [ForwardSlot::Vacant; S],
        }
    }

    /// Position of the first slot matching `sought`.
    fn find(&self, sought: SlotKey) -> Option<usize> {
        let mut index: usize = 0;
        while index < S {
            match self.slots.get(index) {
                Some(slot) if matches_slot(*slot, sought) => return Some(index),
                _ => {}
            }
            index = index.saturating_add(1);
        }
        None
    }

    /// Look up the live occurrence carrying `ordinal`, if any.
    pub(crate) fn live(&self, ordinal: u64) -> Option<LiveOccurrence> {
        match self.find(SlotKey::Live(ordinal)) {
            Some(index) => match self.slots.get(index) {
                Some(ForwardSlot::Live(occ)) => Some(*occ),
                _ => None,
            },
            None => None,
        }
    }

    /// Replace the first slot matching `from` and report whether there was one.
    /// Without one the ledger is unchanged.
    pub(crate) fn replace(&mut self, from: SlotKey, to: ForwardSlot) -> bool {
        match self.find(from) {
            Some(index) => match self.slots.get_mut(index) {
                Some(slot) => {
                    *slot = to;
                    true
                }
                None => false,
            },
            None => false,
        }
    }

    /// Number of slots `tally` counts, at most `S`.
    pub(crate) fn count(&self, tally: SlotTally) -> usize {
        let mut total: usize = 0;
        let mut index: usize = 0;
        while index < S {
            match self.slots.get(index) {
                Some(slot) if counts(*slot, tally) => total = total.saturating_add(1),
                _ => {}
            }
            index = index.saturating_add(1);
        }
        total
    }
}
