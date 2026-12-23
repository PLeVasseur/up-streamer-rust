-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Routing

/-!
# Refinement of `up_streamer_core::watchdog` against `Streamer.dispatch`

The spec's `Pool` interleaves two routes on one worker budget. A `WorkerWatchdog` serves `N`
routes, so every theorem is about an arbitrary pair of distinct shares `i` and `j`: the pair
denotes a spec pool, and a charge to either share is one `dispatch` step of that pool. A share
never spends more than its budget (`WatchWf`), so the spec's joint exhaustion test follows from
the two share tests.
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

variable {N : Std.Usize}

/-- Reserved budget of share `i`. -/
def budgetAt (w : watchdog.WorkerWatchdog N) (i : Nat) : Nat := (w.budgets.val.map (·.val)).getD i 0

/-- Units spent by share `i`. -/
def spentAt (w : watchdog.WorkerWatchdog N) (i : Nat) : Nat := (w.spent.val.map (·.val)).getD i 0

/-- No share has spent more than its budget. -/
def WatchWf (w : watchdog.WorkerWatchdog N) : Prop := ∀ i < N.val, spentAt w i ≤ budgetAt w i

/-- Shares `i` and `j` denote the spend of a spec pool. -/
def WatchMatches (w : watchdog.WorkerWatchdog N) (i j : Nat) (p : Pool) : Prop :=
  spentAt w i = p.spentLeft ∧ spentAt w j = p.spentRight

theorem budget_get (w : watchdog.WorkerWatchdog N) (i : Nat) (h : i < N.val) :
    ∃ b : Std.U32, w.budgets.val[i]? = some b ∧ b.val = budgetAt w i := by
  have hl : i < w.budgets.val.length := by simpa using h
  exact ⟨_, List.getElem?_eq_getElem hl, by simp [budgetAt, List.getD, List.getElem?_eq_getElem hl]⟩

theorem spent_get (w : watchdog.WorkerWatchdog N) (i : Nat) (h : i < N.val) :
    ∃ b : Std.U32, w.spent.val[i]? = some b ∧ b.val = spentAt w i := by
  have hl : i < w.spent.val.length := by simpa using h
  exact ⟨_, List.getElem?_eq_getElem hl, by simp [spentAt, List.getD, List.getElem?_eq_getElem hl]⟩

theorem is_exhausted_eq (w : watchdog.WorkerWatchdog N) :
    ∃ b, watchdog.WorkerWatchdog.impl.is_exhausted w = ok b ∧
      (b = true ↔ ∀ i < N.val, budgetAt w i ≤ spentAt w i) := by
  have hgo : ∀ i : Std.Usize, i.val < N.val → watchdog.WorkerWatchdog.impl.is_exhausted_loop w i =
      if spentAt w i.val < budgetAt w i.val then ok false
      else watchdog.WorkerWatchdog.impl.is_exhausted_loop w (core.num.Usize.saturating_add i 1#usize) := by
    intro i hi
    have hi' : i < N := by scalar_tac
    obtain ⟨b, hb, vb⟩ := budget_get w i.val hi
    obtain ⟨x, hx, vx⟩ := spent_get w i.val hi
    unfold watchdog.WorkerWatchdog.impl.is_exhausted_loop
    conv_lhs => rw [loop.eq_1]
    simp only [watchdog.WorkerWatchdog.impl.is_exhausted_loop.body, hi', ite_true, lift, bind_ok,
      slice_get, hb, hx, UScalar.lt_equiv, vb, vx]
    by_cases h : spentAt w i.val < budgetAt w i.val <;> simp [h]
  rcases search_loop (n := N) (watchdog.WorkerWatchdog.impl.is_exhausted_loop w)
      (fun i => decide (spentAt w i < budgetAt w i)) (fun _ => false) true
      (fun i hi hp => by rw [hgo i hi, ite_eq_right (of_decide_eq_false hp)])
      (fun i hi hp => by rw [hgo i hi, ite_eq_left (of_decide_eq_true hp)])
      (fun i hi => by
        have hi' : ¬ i < N := by scalar_tac
        unfold watchdog.WorkerWatchdog.impl.is_exhausted_loop
        rw [loop.eq_1]
        simp [watchdog.WorkerWatchdog.impl.is_exhausted_loop.body, hi']) with ⟨i, hi, hp, _, h⟩ | ⟨hno, h⟩
  · refine ⟨false, h, by simp, fun hall => ?_⟩
    have := of_decide_eq_true hp; have := hall i.val hi; omega
  · exact ⟨true, h, fun _ i hi => Nat.not_lt.mp (of_decide_eq_false (hno i hi)), fun _ => rfl⟩

/-- An exhausted pass grants no further unit to any pair of routes, and a pass over two routes is
exhausted exactly when their spec pool is. -/
theorem WorkerWatchdog_is_exhausted_spec (rl rr : Route) (w : watchdog.WorkerWatchdog N)
    (hw : WatchWf w) (i j : Std.Usize) (hi : i.val < N.val) (hj : j.val < N.val) (p : Pool)
    (h : WatchMatches w i.val j.val p) :
    ∃ b, watchdog.WorkerWatchdog.impl.is_exhausted w = ok b ∧
      (b = true → ∀ a, dispatch rl rr (budgetAt w i.val) (budgetAt w j.val) p a = p) ∧
      ((∀ k < N.val, k = i.val ∨ k = j.val) → (b = true ↔
        p.spentLeft + p.spentRight ≥ budgetAt w i.val + budgetAt w j.val)) := by
  obtain ⟨b, hb, hiff⟩ := is_exhausted_eq w
  have wi := hw i.val hi; have wj := hw j.val hj
  obtain ⟨h1, h2⟩ := h
  refine ⟨b, hb, fun ht a => ?_, fun hall => ?_⟩
  · have e1 := hiff.mp ht i.val hi; have e2 := hiff.mp ht j.val hj
    unfold dispatch
    rw [ite_eq_left (by omega)]
  · rw [hiff]
    constructor
    · intro hx; have := hx i.val hi; have := hx j.val hj; omega
    · intro hx k hk
      rcases hall k hk with rfl | rfl <;> omega

theorem WorkerWatchdog_is_exhausted_total (w : watchdog.WorkerWatchdog N) :
    ∃ b, watchdog.WorkerWatchdog.impl.is_exhausted w = ok b := by
  obtain ⟨b, h, _⟩ := is_exhausted_eq w; exact ⟨b, h⟩

/-- `charge` in terms of the share it names. -/
theorem charge_eq (w : watchdog.WorkerWatchdog N) (k : Std.Usize) :
    (k.val < N.val → spentAt w k.val < budgetAt w k.val → ∃ w',
      watchdog.WorkerWatchdog.impl.charge w k = ok (.Ok (), w') ∧ w'.budgets = w.budgets ∧
        ∀ n < N.val, spentAt w' n = if n = k.val then spentAt w n + 1 else spentAt w n) ∧
    (k.val < N.val → ¬ spentAt w k.val < budgetAt w k.val → ∃ w',
      watchdog.WorkerWatchdog.impl.charge w k = ok (.Err .BudgetSpent, w') ∧ w' = w) ∧
    (¬ k.val < N.val → watchdog.WorkerWatchdog.impl.charge w k = ok (.Err .UnknownShare, w)) := by
  unfold watchdog.WorkerWatchdog.impl.charge
  by_cases hk : k.val < N.val
  · obtain ⟨b, hb, vb⟩ := budget_get w k.val hk
    obtain ⟨x, hx, vx⟩ := spent_get w k.val hk
    have hlen : k.val < w.spent.val.length := by simpa using hk
    obtain ⟨back, hg, hbk⟩ := slice_get_mut w.spent k hlen
    have hxe : w.spent.val[k.val] = x := by
      rw [List.getElem?_eq_getElem hlen] at hx; exact Option.some.inj hx
    rw [hxe] at hg
    refine ⟨fun _ hlt => ?_, fun _ hge => ?_, fun h => absurd hk h⟩
    · have hn : ¬ x ≥ b := by simp only [ge_iff_le, UScalar.le_equiv]; omega
      have hn' : x.val < b.val := by omega
      have hbb := b.hBounds
      simp only [UScalarTy.numBits] at hbb
      have hs := u32_saturating_add_exact x 1#u32 (by simp; omega)
      refine ⟨{ w with spent := aset w.spent k.val (core.num.U32.saturating_add x 1#u32) },
        by simp [lift, slice_get, hb, Array.to_slice_mut, hg, hn, hn', hbk], rfl, fun n _ => ?_⟩
      simp only [spentAt, aset_val, List.getD_eq_getElem?_getD, List.getElem?_map, List.getElem?_set]
      by_cases he : k.val = n
      · subst he
        simp only [ite_true, hlen, Option.map_some, Option.getD_some, hs, hx]
        rfl
      · have : ¬ n = k.val := fun h => he h.symm
        simp [he, this]
    · have hn : x ≥ b := by simp only [ge_iff_le, UScalar.le_equiv]; omega
      have hn' : b.val ≤ x.val := by omega
      refine ⟨w, ?_, rfl⟩
      have hself : aset w.spent k.val x = w.spent := by
        apply (Array.eq_iff _ _).mpr
        rw [aset_val, ← hxe, List.set_getElem_self]
      simp [lift, slice_get, hb, Array.to_slice_mut, hg, hn, hn', hbk, hself]
  · have : w.budgets.val[k.val]? = none := List.getElem?_eq_none (by simpa using hk)
    refine ⟨fun h => absurd h hk, fun h => absurd h hk, fun _ => ?_⟩
    simp [lift, slice_get, this]

/-- `charge` refines `dispatch` on every pair of distinct shares: a charge to `i` (the pool's
first route) or `j` (its second) leaves the dispatched pool, and it is granted exactly when
`dispatch` charged a unit. Budgets and the well-formedness of the pass are kept. -/
theorem WorkerWatchdog_charge_spec (rl rr : Route) (w : watchdog.WorkerWatchdog N) (hw : WatchWf w)
    (i j : Std.Usize) (hi : i.val < N.val) (hj : j.val < N.val) (hij : i.val ≠ j.val) (p : Pool)
    (h : WatchMatches w i.val j.val p) (first : Bool) (a : Input) :
    ∃ res w', watchdog.WorkerWatchdog.impl.charge w (if first then i else j) = ok (res, w') ∧
      w'.budgets = w.budgets ∧ WatchWf w' ∧
      WatchMatches w' i.val j.val
        (dispatch rl rr (budgetAt w i.val) (budgetAt w j.val) p (first, a)) ∧
      (res = .Ok () ↔
        (dispatch rl rr (budgetAt w i.val) (budgetAt w j.val) p (first, a)).spentLeft +
          (dispatch rl rr (budgetAt w i.val) (budgetAt w j.val) p (first, a)).spentRight =
        p.spentLeft + p.spentRight + 1) := by
  obtain ⟨h1, h2⟩ := h
  have wi := hw i.val hi; have wj := hw j.val hj
  have key : ∀ k : Std.Usize, k.val < N.val → ∃ res w',
      watchdog.WorkerWatchdog.impl.charge w k = ok (res, w') ∧ w'.budgets = w.budgets ∧
        WatchWf w' ∧ (res = .Ok () ↔ spentAt w k.val < budgetAt w k.val) ∧
        ∀ n < N.val, spentAt w' n =
          if n = k.val ∧ spentAt w k.val < budgetAt w k.val then spentAt w n + 1 else spentAt w n := by
    intro k hk
    obtain ⟨c1, c2, _⟩ := charge_eq w k
    by_cases hlt : spentAt w k.val < budgetAt w k.val
    · obtain ⟨w', hc, hb, hs⟩ := c1 hk hlt
      have hs' : ∀ n < N.val, spentAt w' n = if n = k.val ∧ spentAt w k.val < budgetAt w k.val then
          spentAt w n + 1 else spentAt w n := fun n hn => by rw [hs n hn]; simp [hlt]
      refine ⟨_, w', hc, hb, fun n hn => ?_, by simp [hlt], hs'⟩
      have hbn : budgetAt w' n = budgetAt w n := by unfold budgetAt; rw [hb]
      rw [hs n hn, hbn]
      split
      · rename_i he; subst he; exact hlt
      · exact hw n hn
    · obtain ⟨w', hc, rfl⟩ := c2 hk hlt
      exact ⟨_, _, hc, rfl, hw, by simp [hlt], fun n hn => by simp [hlt]⟩
  have hji : ¬ j.val = i.val := fun e => hij e.symm
  cases first
  · obtain ⟨res, w', hc, hb, hwf, hres, hs⟩ := key j hj
    refine ⟨res, w', hc, hb, hwf, ?_, ?_⟩ <;> unfold dispatch <;>
      simp only [WatchMatches, hs i.val hi, hs j.val hj, hres, hij, false_and, ite_false, true_and,
        Bool.false_eq_true]
    · by_cases hx : p.spentLeft + p.spentRight ≥ budgetAt w i.val + budgetAt w j.val
      · rw [ite_eq_left hx, ite_eq_right (by omega)]; exact ⟨h1, h2⟩
      · by_cases hy : p.spentRight ≥ budgetAt w j.val
        · rw [ite_eq_right hx, ite_eq_left hy, ite_eq_right (by omega)]; exact ⟨h1, h2⟩
        · rw [ite_eq_right hx, ite_eq_right hy, ite_eq_left (by omega)]; exact ⟨h1, by simp [h2]⟩
    · by_cases hx : p.spentLeft + p.spentRight ≥ budgetAt w i.val + budgetAt w j.val
      · rw [ite_eq_left hx]; omega
      · by_cases hy : p.spentRight ≥ budgetAt w j.val
        · rw [ite_eq_right hx, ite_eq_left hy]; omega
        · rw [ite_eq_right hx, ite_eq_right hy]; simp only; omega
  · obtain ⟨res, w', hc, hb, hwf, hres, hs⟩ := key i hi
    refine ⟨res, w', hc, hb, hwf, ?_, ?_⟩ <;> unfold dispatch <;>
      simp only [WatchMatches, hs i.val hi, hs j.val hj, hres, hji, false_and, ite_false, true_and,
        ite_true]
    · by_cases hx : p.spentLeft + p.spentRight ≥ budgetAt w i.val + budgetAt w j.val
      · rw [ite_eq_left hx, ite_eq_right (by omega)]; exact ⟨h1, h2⟩
      · by_cases hy : p.spentLeft ≥ budgetAt w i.val
        · rw [ite_eq_right hx, ite_eq_left hy, ite_eq_right (by omega)]; exact ⟨h1, h2⟩
        · rw [ite_eq_right hx, ite_eq_right hy, ite_eq_left (by omega)]; exact ⟨by simp [h1], h2⟩
    · by_cases hx : p.spentLeft + p.spentRight ≥ budgetAt w i.val + budgetAt w j.val
      · rw [ite_eq_left hx]; omega
      · by_cases hy : p.spentLeft ≥ budgetAt w i.val
        · rw [ite_eq_right hx, ite_eq_left hy]; omega
        · rw [ite_eq_right hx, ite_eq_right hy]; simp only; omega

theorem WorkerWatchdog_charge_total (w : watchdog.WorkerWatchdog N) (k : Std.Usize) :
    ∃ v, watchdog.WorkerWatchdog.impl.charge w k = ok v := by
  obtain ⟨c1, c2, c3⟩ := charge_eq w k
  by_cases hk : k.val < N.val
  · by_cases hlt : spentAt w k.val < budgetAt w k.val
    · obtain ⟨w', h, _⟩ := c1 hk hlt; exact ⟨_, h⟩
    · obtain ⟨w', h, _⟩ := c2 hk hlt; exact ⟨_, h⟩
  · exact ⟨_, c3 hk⟩

theorem spent_zero (w : watchdog.WorkerWatchdog N) (h : w.spent = Array.repeat N 0#u32) (i : Nat) :
    spentAt w i = 0 := by
  unfold spentAt
  rw [h, List.getD_eq_getElem?_getD]
  simp [List.getElem?_replicate]
  split <;> rfl

/-- A new pass starts every pair of shares from the zero spend of a fresh pool. -/
theorem WorkerWatchdog_new_spec (budgets : Array Std.U32 N) :
    ∃ w, watchdog.WorkerWatchdog.impl.new budgets = ok w ∧ w.budgets = budgets ∧ WatchWf w ∧
      ∀ i j, WatchMatches w i j {} := by
  refine ⟨⟨budgets, Array.repeat N 0#u32⟩, rfl, rfl, fun i _ => ?_, fun i j => ⟨?_, ?_⟩⟩
  · rw [spent_zero _ rfl]; exact Nat.zero_le _
  · exact spent_zero _ rfl i
  · exact spent_zero _ rfl j

theorem WorkerWatchdog_new_total (budgets : Array Std.U32 N) :
    ∃ w, watchdog.WorkerWatchdog.impl.new budgets = ok w := ⟨_, rfl⟩

theorem WorkerWatchdog_spent_spec (w : watchdog.WorkerWatchdog N) (i j : Std.Usize)
    (hi : i.val < N.val) (p : Pool) (h : WatchMatches w i.val j.val p) :
    ∃ n, watchdog.WorkerWatchdog.impl.spent w i = ok (some n) ∧ n.val = p.spentLeft := by
  obtain ⟨x, hx, vx⟩ := spent_get w i.val hi
  exact ⟨x, by simp [watchdog.WorkerWatchdog.impl.spent, lift, slice_get, hx], by rw [vx, h.1]⟩

theorem WorkerWatchdog_spent_total (w : watchdog.WorkerWatchdog N) (i : Std.Usize) :
    ∃ n, watchdog.WorkerWatchdog.impl.spent w i = ok n := by
  unfold watchdog.WorkerWatchdog.impl.spent
  simp only [lift, bind_ok, slice_get]
  cases w.spent.val[i.val]? <;> simp

/-- Rearming keeps the budgets and starts the next pass like a fresh `shared` pool. -/
theorem WorkerWatchdog_rearm_spec (w : watchdog.WorkerWatchdog N) (a b : State) :
    ∃ w', watchdog.WorkerWatchdog.impl.rearm w = ok w' ∧ w'.budgets = w.budgets ∧ WatchWf w' ∧
      ∀ i j, WatchMatches w' i j { left := a, right := b } := by
  refine ⟨{ w with spent := Array.repeat N 0#u32 }, rfl, rfl, fun i _ => ?_, fun i j => ⟨?_, ?_⟩⟩
  · rw [spent_zero _ rfl]; exact Nat.zero_le _
  · exact spent_zero _ rfl i
  · exact spent_zero _ rfl j

theorem WorkerWatchdog_rearm_total (w : watchdog.WorkerWatchdog N) :
    ∃ w', watchdog.WorkerWatchdog.impl.rearm w = ok w' := ⟨_, rfl⟩

theorem QueueCapacity_eq_spec (a b : queue.QueueCapacity) :
    ∃ v, queue.QueueCapacity.Insts.CoreCmpPartialEqQueueCapacity.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  cases a <;> cases b <;> simp [queue.QueueCapacity.Insts.CoreCmpPartialEqQueueCapacity.eq]

end UpStreamerCoreProofs
