// SPDX-License-Identifier: Apache-2.0

//! Worker liveness: one pass over `N` routes with a reserved share per route,
//! so no route can spend another's work.

/// Why a unit of work was not granted. The pass is unchanged in every case.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash))]
pub enum WatchdogError {
    /// The pass has no share at this index.
    UnknownShare,
    /// The share has spent its budget for this pass.
    BudgetSpent,
}

#[cfg(not(charon))]
impl core::fmt::Display for WatchdogError {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::UnknownShare => "the pass has no share at this index",
            Self::BudgetSpent => "the share has spent its budget for this pass",
        })
    }
}

#[cfg(not(charon))]
impl core::error::Error for WatchdogError {}

/// Per-pass worker budget accounting for `N` routes.
///
/// Move-only: a copy could grant the same unit twice.
///
/// ```compile_fail,E0599
/// let pass = up_streamer_core::WorkerWatchdog::new([1, 1]);
/// let duplicate = pass.clone();
/// ```
#[must_use]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct WorkerWatchdog<const N: usize> {
    budgets: [u32; N],
    spent: [u32; N],
}

impl<const N: usize> WorkerWatchdog<N> {
    /// Start a pass with a reserved budget for each route.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_streamer_core::{WatchdogError, WorkerWatchdog};
    ///
    /// let mut pass = WorkerWatchdog::new([1, 1, 2]);
    /// pass.charge(0)?;
    /// assert_eq!(pass.charge(0), Err(WatchdogError::BudgetSpent));
    /// assert_eq!(pass.charge(3), Err(WatchdogError::UnknownShare));
    /// pass.charge(1)?;
    /// assert!(!pass.is_exhausted() && pass.spent(1) == Some(1));
    /// pass.rearm();
    /// assert_eq!(pass.spent(0), Some(0));
    /// # Ok::<(), WatchdogError>(())
    /// ```
    pub const fn new(budgets: [u32; N]) -> WorkerWatchdog<N> {
        WorkerWatchdog {
            budgets,
            spent: [0; N],
        }
    }

    /// Whether every share has spent its budget.
    #[must_use]
    pub fn is_exhausted(&self) -> bool {
        let mut index: usize = 0;
        while index < N {
            match (self.spent.get(index), self.budgets.get(index)) {
                (Some(spent), Some(budget)) if *spent < *budget => return false,
                _ => {}
            }
            index = index.saturating_add(1);
        }
        true
    }

    /// Grant one unit of work from the share at `index`.
    ///
    /// # Errors
    ///
    /// [`WatchdogError::UnknownShare`] when `index` is not below `N`, and
    /// [`WatchdogError::BudgetSpent`] when the share has no unit left.
    pub fn charge(&mut self, index: usize) -> Result<(), WatchdogError> {
        let budget = match self.budgets.get(index) {
            Some(budget) => *budget,
            None => return Err(WatchdogError::UnknownShare),
        };
        match self.spent.get_mut(index) {
            Some(spent) => {
                if *spent >= budget {
                    Err(WatchdogError::BudgetSpent)
                } else {
                    *spent = spent.saturating_add(1);
                    Ok(())
                }
            }
            None => Err(WatchdogError::UnknownShare),
        }
    }

    /// Units the share at `index` has spent in this pass, or `None` when there
    /// is no such share.
    #[must_use]
    pub fn spent(&self, index: usize) -> Option<u32> {
        match self.spent.get(index) {
            Some(spent) => Some(*spent),
            None => None,
        }
    }

    /// Begin the next pass with the same budgets.
    pub fn rearm(&mut self) {
        self.spent = [0; N];
    }
}
