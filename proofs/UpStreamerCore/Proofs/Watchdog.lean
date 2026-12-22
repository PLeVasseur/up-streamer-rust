-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Config

/-!
# Refinement of `up_streamer_core::watchdog` against `Streamer.dispatch`

One shared worker pass with a reserved budget per route: `charge` grants a unit exactly when
`dispatch` charges it, and the per-route spend follows `Pool.spentLeft` and `Pool.spentRight`.
-/

/- Style linters only; `--wfail` keeps every other warning fatal. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedTactic false
set_option linter.unreachableTactic false
set_option linter.unnecessarySeqFocus false

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore

namespace UpStreamerCoreProofs

/-- The watchdog denotes the spend of a spec pool. -/
def WatchMatches (w : watchdog.WorkerWatchdog) (p : Pool) : Prop :=
  w.primary_spent.val = p.spentLeft ∧ w.secondary_spent.val = p.spentRight

/-- Spec lane flag: `true` serves the first route. -/
def isPrimary : watchdog.WorkerLane → Bool
  | .Primary => true
  | .Secondary => false

theorem is_exhausted_eq (w : watchdog.WorkerWatchdog) :
    watchdog.WorkerWatchdog.impl.is_exhausted w =
      ok (decide (w.primary_budget.val + w.secondary_budget.val ≤
        w.primary_spent.val + w.secondary_spent.val)) := by
  unfold watchdog.WorkerWatchdog.impl.is_exhausted
  have c1 := UScalar.cast_val_mod_pow_greater_numBits_eq UScalarTy.U64 w.primary_spent
    (by simp [UScalarTy.numBits])
  have c2 := UScalar.cast_val_mod_pow_greater_numBits_eq UScalarTy.U64 w.secondary_spent
    (by simp [UScalarTy.numBits])
  have c3 := UScalar.cast_val_mod_pow_greater_numBits_eq UScalarTy.U64 w.primary_budget
    (by simp [UScalarTy.numBits])
  have c4 := UScalar.cast_val_mod_pow_greater_numBits_eq UScalarTy.U64 w.secondary_budget
    (by simp [UScalarTy.numBits])
  have b1 := w.primary_spent.hBounds; have b2 := w.secondary_spent.hBounds
  have b3 := w.primary_budget.hBounds; have b4 := w.secondary_budget.hBounds
  simp only [UScalarTy.numBits] at b1 b2 b3 b4
  have s1 := u64_saturating_add_exact (UScalar.cast UScalarTy.U64 w.primary_spent)
    (UScalar.cast UScalarTy.U64 w.secondary_spent) (by rw [c1, c2]; omega)
  have s2 := u64_saturating_add_exact (UScalar.cast UScalarTy.U64 w.primary_budget)
    (UScalar.cast UScalarTy.U64 w.secondary_budget) (by rw [c3, c4]; omega)
  simp only [lift, bind_ok, ge_iff_le, UScalar.le_equiv, s1, s2, c1, c2, c3, c4]

theorem WorkerWatchdog_is_exhausted_spec (w : watchdog.WorkerWatchdog) (p : Pool)
    (h : WatchMatches w p) :
    watchdog.WorkerWatchdog.impl.is_exhausted w =
      ok (decide (p.spentLeft + p.spentRight ≥ w.primary_budget.val + w.secondary_budget.val)) := by
  rw [is_exhausted_eq, h.1, h.2]

theorem WorkerWatchdog_is_exhausted_total (w : watchdog.WorkerWatchdog) :
    ∃ b, watchdog.WorkerWatchdog.impl.is_exhausted w = ok b := ⟨_, is_exhausted_eq w⟩

/-- `charge` refines the budget accounting of `dispatch`: the spend after the call is the spend
of the dispatched pool, and the grant is reported exactly when `dispatch` charged a unit. -/
theorem WorkerWatchdog_charge_spec (rl rr : Route) (w : watchdog.WorkerWatchdog) (p : Pool)
    (h : WatchMatches w p) (lane : watchdog.WorkerLane) (a : Input) :
    ∃ b w', watchdog.WorkerWatchdog.impl.charge w lane = ok (b, w') ∧
      w'.primary_budget = w.primary_budget ∧ w'.secondary_budget = w.secondary_budget ∧
      WatchMatches w' (dispatch rl rr w.primary_budget.val w.secondary_budget.val p
        (isPrimary lane, a)) ∧
      (b = true ↔ (dispatch rl rr w.primary_budget.val w.secondary_budget.val p
        (isPrimary lane, a)).spentLeft + (dispatch rl rr w.primary_budget.val w.secondary_budget.val p
        (isPrimary lane, a)).spentRight = p.spentLeft + p.spentRight + 1) := by
  obtain ⟨hl, hr⟩ := h
  have b1 := w.primary_spent.hBounds; have b2 := w.secondary_spent.hBounds
  have b3 := w.primary_budget.hBounds; have b4 := w.secondary_budget.hBounds
  simp only [UScalarTy.numBits] at b1 b2 b3 b4
  unfold watchdog.WorkerWatchdog.impl.charge dispatch
  rw [is_exhausted_eq]
  by_cases hx : w.primary_budget.val + w.secondary_budget.val ≤
      w.primary_spent.val + w.secondary_spent.val
  · have : p.spentLeft + p.spentRight ≥ w.primary_budget.val + w.secondary_budget.val := by omega
    exact ⟨false, w, by simp [hx], rfl, rfl, by simp [this, WatchMatches, hl, hr], by simp [this]⟩
  · have : ¬ p.spentLeft + p.spentRight ≥ w.primary_budget.val + w.secondary_budget.val := by omega
    cases lane with
    | Primary =>
      by_cases hp : w.primary_budget.val ≤ w.primary_spent.val
      · have hp' : w.primary_spent ≥ w.primary_budget := by simp [UScalar.le_equiv]; exact hp
        have hP : w.primary_budget.val ≤ p.spentLeft := hl ▸ hp
        exact ⟨false, w, by simp [hx, hp'], rfl, rfl,
          by simp [this, isPrimary, WatchMatches, hl, hr, hP],
          by simp [this, isPrimary, hP]⟩
      · have hp' : ¬ w.primary_spent ≥ w.primary_budget := by simp [UScalar.le_equiv]; omega
        have hP : ¬ w.primary_budget.val ≤ p.spentLeft := hl ▸ hp
        have hs := u32_saturating_add_exact w.primary_spent 1#u32 (by simp; omega)
        refine ⟨true, { w with primary_spent := core.num.U32.saturating_add w.primary_spent 1#u32 },
          by simp [hx, hp', lift], rfl, rfl, ?_, ?_⟩
        · simp only [WatchMatches, this, isPrimary, ite_false, ite_true]
          rw [hs]; simp [hP]; omega
        · simp [this, isPrimary, hP]; omega
    | Secondary =>
      by_cases hp : w.secondary_budget.val ≤ w.secondary_spent.val
      · have hp' : w.secondary_spent ≥ w.secondary_budget := by simp [UScalar.le_equiv]; exact hp
        have hP : w.secondary_budget.val ≤ p.spentRight := hr ▸ hp
        exact ⟨false, w, by simp [hx, hp'], rfl, rfl,
          by simp [this, isPrimary, WatchMatches, hl, hr, hP],
          by simp [this, isPrimary, hP]⟩
      · have hp' : ¬ w.secondary_spent ≥ w.secondary_budget := by simp [UScalar.le_equiv]; omega
        have hP : ¬ w.secondary_budget.val ≤ p.spentRight := hr ▸ hp
        have hs := u32_saturating_add_exact w.secondary_spent 1#u32 (by simp; omega)
        refine ⟨true, { w with secondary_spent := core.num.U32.saturating_add w.secondary_spent 1#u32 },
          by simp [hx, hp', lift], rfl, rfl, ?_, ?_⟩
        · simp only [WatchMatches, this, isPrimary, ite_false, Bool.false_eq_true]
          rw [hs]; simp [hP]; omega
        · simp [this, isPrimary, hP]; omega

theorem WorkerWatchdog_charge_total (w : watchdog.WorkerWatchdog) (lane : watchdog.WorkerLane) :
    ∃ v, watchdog.WorkerWatchdog.impl.charge w lane = ok v := by
  obtain ⟨b, w', h, _⟩ := WorkerWatchdog_charge_spec
    { id := 0, source := ⟨"", 0, 0, 0, 0⟩ } { id := 0, source := ⟨"", 0, 0, 0, 0⟩ } w
    { spentLeft := w.primary_spent.val, spentRight := w.secondary_spent.val } ⟨rfl, rfl⟩ lane
    { event := .drain 0 }
  exact ⟨_, h⟩

theorem WorkerWatchdog_new_spec (a b : Std.U32) :
    ∃ w, watchdog.WorkerWatchdog.impl.new a b = ok w ∧ WatchMatches w {} ∧
      w.primary_budget = a ∧ w.secondary_budget = b := ⟨_, rfl, ⟨rfl, rfl⟩, rfl, rfl⟩

theorem WorkerWatchdog_new_total (a b : Std.U32) : ∃ w, watchdog.WorkerWatchdog.impl.new a b = ok w :=
  ⟨_, rfl⟩

theorem WorkerWatchdog_spent_spec (w : watchdog.WorkerWatchdog) (p : Pool) (h : WatchMatches w p)
    (lane : watchdog.WorkerLane) :
    ∃ n, watchdog.WorkerWatchdog.impl.spent w lane = ok n ∧
      n.val = (if isPrimary lane then p.spentLeft else p.spentRight) := by
  cases lane
  · exact ⟨_, rfl, h.1⟩
  · exact ⟨_, rfl, h.2⟩

theorem WorkerWatchdog_spent_total (w : watchdog.WorkerWatchdog) (lane : watchdog.WorkerLane) :
    ∃ n, watchdog.WorkerWatchdog.impl.spent w lane = ok n := by
  cases lane <;> exact ⟨_, rfl⟩

/-- A new pass starts from the zero spend of a fresh `shared` pool. -/
theorem WorkerWatchdog_rearm_spec (w : watchdog.WorkerWatchdog) (a b : State) :
    ∃ w', watchdog.WorkerWatchdog.impl.rearm w = ok w' ∧ WatchMatches w' { left := a, right := b } ∧
      w'.primary_budget = w.primary_budget ∧ w'.secondary_budget = w.secondary_budget :=
  ⟨_, rfl, ⟨rfl, rfl⟩, rfl, rfl⟩

theorem WorkerWatchdog_rearm_total (w : watchdog.WorkerWatchdog) :
    ∃ w', watchdog.WorkerWatchdog.impl.rearm w = ok w' := ⟨_, rfl⟩

theorem WorkerLane_eq_spec (a b : watchdog.WorkerLane) :
    ∃ v, watchdog.WorkerLane.Insts.CoreCmpPartialEqWorkerLane.eq a b = ok v ∧ (v = true ↔ a = b) := by
  cases a <;> cases b <;> simp [watchdog.WorkerLane.Insts.CoreCmpPartialEqWorkerLane.eq]

theorem QueueCapacity_eq_spec (a b : queue.QueueCapacity) :
    ∃ v, queue.QueueCapacity.Insts.CoreCmpPartialEqQueueCapacity.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  cases a <;> cases b <;> simp [queue.QueueCapacity.Insts.CoreCmpPartialEqQueueCapacity.eq]

end UpStreamerCoreProofs
