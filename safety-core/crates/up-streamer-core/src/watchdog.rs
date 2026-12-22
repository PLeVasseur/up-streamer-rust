// SPDX-License-Identifier: Apache-2.0

//! Worker liveness: one shared pass budget with a reserved share per route,
//! so neither route can spend the other's work.

/// Route served by one unit of worker effort.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum WorkerLane {
    /// The first route.
    Primary,
    /// The second route.
    Secondary,
}

impl PartialEq for WorkerLane {
    fn eq(&self, other: &Self) -> bool {
        match self {
            WorkerLane::Primary => matches!(other, WorkerLane::Primary),
            WorkerLane::Secondary => matches!(other, WorkerLane::Secondary),
        }
    }
}

impl Eq for WorkerLane {}

/// Per-pass worker budget accounting.
///
/// Move-only: a live pass cannot be duplicated.
#[must_use]
#[cfg_attr(not(charon), derive(Debug))]
pub struct WorkerWatchdog {
    primary_budget: u32,
    secondary_budget: u32,
    primary_spent: u32,
    secondary_spent: u32,
}

impl WorkerWatchdog {
    /// Start a pass with a reserved budget for each route.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_streamer_core::{WorkerLane, WorkerWatchdog};
    ///
    /// let mut pass = WorkerWatchdog::new(1, 1);
    /// assert!(pass.charge(WorkerLane::Primary) && !pass.charge(WorkerLane::Primary));
    /// assert!(pass.charge(WorkerLane::Secondary) && pass.is_exhausted());
    /// pass.rearm();
    /// assert!(pass.spent(WorkerLane::Primary) == 0 && !pass.is_exhausted());
    /// ```
    pub fn new(primary_budget: u32, secondary_budget: u32) -> WorkerWatchdog {
        WorkerWatchdog {
            primary_budget,
            secondary_budget,
            primary_spent: 0,
            secondary_spent: 0,
        }
    }

    /// Whether the pass has spent its whole budget.
    #[must_use]
    pub fn is_exhausted(&self) -> bool {
        let spent = (self.primary_spent as u64).saturating_add(self.secondary_spent as u64);
        let budget = (self.primary_budget as u64).saturating_add(self.secondary_budget as u64);
        spent >= budget
    }

    /// Grant one unit of work to `lane` if the pass and the lane's share allow it.
    #[must_use]
    pub fn charge(&mut self, lane: WorkerLane) -> bool {
        if self.is_exhausted() {
            return false;
        }
        match lane {
            WorkerLane::Primary => {
                if self.primary_spent >= self.primary_budget {
                    false
                } else {
                    self.primary_spent = self.primary_spent.saturating_add(1);
                    true
                }
            }
            WorkerLane::Secondary => {
                if self.secondary_spent >= self.secondary_budget {
                    false
                } else {
                    self.secondary_spent = self.secondary_spent.saturating_add(1);
                    true
                }
            }
        }
    }

    /// Units spent by `lane` in this pass.
    #[must_use]
    pub fn spent(&self, lane: WorkerLane) -> u32 {
        match lane {
            WorkerLane::Primary => self.primary_spent,
            WorkerLane::Secondary => self.secondary_spent,
        }
    }

    /// Begin the next pass with the same budgets.
    pub fn rearm(&mut self) {
        self.primary_spent = 0;
        self.secondary_spent = 0;
    }
}
