-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Ingest

/-!
# The lane table of up to `N` routes

`find` returns the first lane that matches a key, and `lane_mut` borrows it and writes it back.
`lanesOf` lists the deployed lanes in position order; replacing the lane at one position replaces
one element of that list, and filling a free position inserts one.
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

variable {N S R M E : Std.Usize}

/-- The deployed lanes, in position order. -/
def lanesOf (t : routing.LaneTable N S R M E) : List (routing.RouteLane S R M E) :=
  t.lanes.val.filterMap id

/-- Model of `lane_matches`. -/
def matchesKey (l : Option (routing.RouteLane S R M E)) : routing.LaneKey → Bool
  | .Id i => l.any fun x => decide (x.route.descriptor.id = i)
  | .Source a => l.any fun x => decide (x.route.descriptor.source = a)
  | .Free => l.isNone

theorem lane_matches_eq (l : Option (routing.RouteLane S R M E)) (k : routing.LaneKey) :
    routing.lane_matches l k = ok (matchesKey l k) := by
  cases l <;> cases k <;> simp [routing.lane_matches, matchesKey]

theorem table_find_spec (t : routing.LaneTable N S R M E) (k : routing.LaneKey) :
    (∃ i : Std.Usize, ∃ h : i.val < t.lanes.val.length, matchesKey t.lanes.val[i.val] k = true ∧
        routing.LaneTable.impl.find t k = ok (some i)) ∨
      ((∀ l ∈ t.lanes.val, matchesKey l k = false) ∧ routing.LaneTable.impl.find t k = ok none) := by
  have hlen : t.lanes.val.length = N.val := by simp
  have hgo : ∀ i : Std.Usize, ∀ hi : i.val < N.val, routing.LaneTable.impl.find_loop t k i =
      if matchesKey (t.lanes.val[i.val]'(by omega)) k then ok (some i)
      else routing.LaneTable.impl.find_loop t k (core.num.Usize.saturating_add i 1#usize) := by
    intro i hi
    have hi' : i < N := by scalar_tac
    have hg : t.lanes.val[i.val]? = some (t.lanes.val[i.val]'(by omega)) :=
      List.getElem?_eq_getElem _
    unfold routing.LaneTable.impl.find_loop
    conv_lhs => rw [loop.eq_1]
    simp only [routing.LaneTable.impl.find_loop.body, hi', ite_true, lift, bind_ok, slice_get, hg,
      lane_matches_eq]
    cases matchesKey (t.lanes.val[i.val]'(by omega)) k <;> simp
  rcases search_loop (n := N) (routing.LaneTable.impl.find_loop t k)
      (fun i => (t.lanes.val[i]?).any (matchesKey · k)) some none
      (fun i hi hp => by
        rw [List.getElem?_eq_getElem (show i.val < t.lanes.val.length by omega)] at hp
        rw [hgo i hi, ite_eq_right]; simpa using hp)
      (fun i hi hp => by
        rw [List.getElem?_eq_getElem (show i.val < t.lanes.val.length by omega)] at hp
        rw [hgo i hi, ite_eq_left]; simpa using hp)
      (fun i hi => by
        have hi' : ¬ i < N := by scalar_tac
        unfold routing.LaneTable.impl.find_loop
        rw [loop.eq_1]
        simp [routing.LaneTable.impl.find_loop.body, hi']) with ⟨i, hi, hp, _, h⟩ | ⟨hno, h⟩
  · have hi' : i.val < t.lanes.val.length := by omega
    exact Or.inl ⟨i, hi', by simpa [List.getElem?_eq_getElem hi'] using hp, h⟩
  · refine Or.inr ⟨fun l hm => ?_, h⟩
    obtain ⟨j, hj, rfl⟩ := List.getElem_of_mem hm
    simpa [List.getElem?_eq_getElem hj] using hno j (by omega)

theorem table_find_total (t : routing.LaneTable N S R M E) (k : routing.LaneKey) :
    ∃ v, routing.LaneTable.impl.find t k = ok v := by
  rcases table_find_spec t k with ⟨_, _, _, h⟩ | ⟨_, h⟩ <;> exact ⟨_, h⟩

/-- Replacing the lane at one position replaces one element of the list of lanes. -/
theorem lanes_split {α : Type} (l : List (Option α)) (i : Nat) (h : i < l.length) :
    ∃ pre post, l.filterMap id = pre ++ (l[i]).toList ++ post ∧
      ∀ a, (l.set i (some a)).filterMap id = pre ++ a :: post := by
  induction l generalizing i with
  | nil => simp at h
  | cons x l ih =>
    cases i with
    | zero => exact ⟨[], l.filterMap id, by cases x <;> simp, fun a => by simp⟩
    | succ i =>
      obtain ⟨pre, post, h1, h2⟩ := ih i (by simpa using h)
      refine ⟨x.toList ++ pre, post, ?_, fun a => ?_⟩
      · cases x <;> simpa using h1
      · have := h2 a
        cases x <;> simpa using this

/-- A lane found by `find` is borrowed mutably and written back in place; without one the table is
unchanged. -/
theorem lane_mut_spec (t : routing.LaneTable N S R M E) (k : routing.LaneKey) (hk : k ≠ .Free) :
    (∃ pre L post back, lanesOf t = pre ++ L :: post ∧ matchesKey (some L) k = true ∧
        routing.LaneTable.impl.lane t k = ok (some L) ∧
        routing.LaneTable.impl.lane_mut t k = ok (some L, back) ∧
        ∀ L', lanesOf (back (some L')) = pre ++ L' :: post) ∨
      ((∀ L ∈ lanesOf t, matchesKey (some L) k = false) ∧
        routing.LaneTable.impl.lane t k = ok none ∧
        ∃ back, routing.LaneTable.impl.lane_mut t k = ok (none, back) ∧ back none = t) := by
  unfold routing.LaneTable.impl.lane_mut routing.LaneTable.impl.lane
  rcases table_find_spec t k with ⟨i, hi, hp, h⟩ | ⟨hno, h⟩
  · obtain ⟨back, hg, hb⟩ := slice_get_mut t.lanes i hi
    obtain ⟨pre, post, h1, h2⟩ := lanes_split t.lanes.val i.val hi
    have hr : t.lanes.val[i.val]? = some (t.lanes.val[i.val]) := List.getElem?_eq_getElem hi
    rcases hL : t.lanes.val[i.val] with _ | L
    · rw [hL] at hp; cases k <;> simp [matchesKey] at hp hk
    · rw [hL] at hp h1 hg hr
      refine Or.inl ⟨pre, L, post, _, by simpa [lanesOf] using h1, hp,
        by simp [h, lift, slice_get, hr], by simp [h, lift, Array.to_slice_mut, hg]; rfl, fun L' => ?_⟩
      show (Array.from_slice t.lanes (back (some (some L')))).val.filterMap id = _
      rw [hb, aset_val]; exact h2 L'
  · refine Or.inr ⟨fun L hm => ?_, by simp [h], fun _ => t, by simp [h], rfl⟩
    exact hno _ (by simpa [lanesOf] using hm)

theorem lane_total (t : routing.LaneTable N S R M E) (k : routing.LaneKey) (hk : k ≠ .Free) :
    ∃ v, routing.LaneTable.impl.lane t k = ok v := by
  rcases lane_mut_spec t k hk with ⟨_, _, _, _, _, _, h, _⟩ | ⟨_, h, _⟩ <;> exact ⟨_, h⟩

theorem LaneTable_new_spec : ∃ t, routing.LaneTable.impl.new N S R M E = ok t ∧ lanesOf t = [] := by
  obtain ⟨a, ha, hv⟩ := from_fn_const N
    (routing.LaneTable.new.closure.Insts.CoreOpsFunctionFnMutTupleUsizeOptionRouteLane N S R M E) ()
    none (fun _ => rfl)
  exact ⟨⟨a⟩, by simp [routing.LaneTable.impl.new, ha],
    by simp [lanesOf, hv, List.filterMap_replicate]⟩

end UpStreamerCoreProofs
