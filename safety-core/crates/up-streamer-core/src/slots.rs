// SPDX-License-Identifier: Apache-2.0

//! Per-ordinal lifecycle of the occurrences that hold a forward slot.
//!
//! One bounded table names every ordinal that holds a slot, live or discarded.
//! Settling, discarding and releasing each name an ordinal and move exactly
//! that one, so a wrong, stale or repeated ordinal never frees another slot.

/// One forward slot of a route.
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub(crate) enum ForwardSlot {
    /// Free.
    Vacant,
    /// Held by a taken occurrence that is neither settled nor discarded.
    Live(u64),
    /// Held by a discarded occurrence whose storage awaits release.
    Discarded(u64),
}

fn same(slot: ForwardSlot, sought: ForwardSlot) -> bool {
    match sought {
        ForwardSlot::Vacant => matches!(slot, ForwardSlot::Vacant),
        ForwardSlot::Live(ordinal) => {
            matches!(slot, ForwardSlot::Live(held) if held == ordinal)
        }
        ForwardSlot::Discarded(ordinal) => {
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

    /// Position of the first slot equal to `sought`.
    fn find(&self, sought: ForwardSlot) -> Option<usize> {
        let mut index: usize = 0;
        while index < S {
            match self.slots.get(index) {
                Some(slot) if same(*slot, sought) => return Some(index),
                _ => {}
            }
            index = index.saturating_add(1);
        }
        None
    }

    /// Replace the first slot equal to `from` and report whether there was one.
    /// Without one the ledger is unchanged.
    pub(crate) fn replace(&mut self, from: ForwardSlot, to: ForwardSlot) -> bool {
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
