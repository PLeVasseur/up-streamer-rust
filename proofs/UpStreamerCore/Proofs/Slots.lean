-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Queue

/-!
# The forward-slot ledger of capacity `S`

`liveOf` and `awaitingOf` name the ordinals a ledger holds as live and as discarded. `replace`
moves one cell: taking an ordinal needs a vacant cell, and settling, discarding or releasing one
finds exactly the cell that names it. `SlotsWf` states that no ordinal is held twice, so a
release can free only the slot of the ordinal it names. Everything here holds for every `S`.
-/

/- Style linters only; `--wfail` keeps every other warning fatal. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedTactic false
set_option linter.unreachableTactic false
set_option linter.unnecessarySeqFocus false

open Aeneas Aeneas.Std Result
open UpStreamerCore

namespace UpStreamerCoreProofs

deriving instance DecidableEq for slots.ForwardSlot

/-- The live ordinal of a cell. -/
def liveCell : slots.ForwardSlot → Option Nat
  | .Live o => some o.val
  | _ => none

/-- The discarded ordinal of a cell. -/
def awaitingCell : slots.ForwardSlot → Option Nat
  | .Discarded o => some o.val
  | _ => none

/-- The ordinal that holds a cell, live or discarded. -/
def heldCell : slots.ForwardSlot → Option Nat
  | .Vacant => none
  | .Live o => some o.val
  | .Discarded o => some o.val

variable {S : Std.Usize}

/-- Ordinals taken and neither settled nor discarded. -/
def liveOf (L : slots.SlotLedger S) : List Nat := L.slots.val.filterMap liveCell

/-- Discarded ordinals whose storage awaits release. -/
def awaitingOf (L : slots.SlotLedger S) : List Nat := L.slots.val.filterMap awaitingCell

/-- Every ordinal that holds a forward slot. -/
def heldOf (L : slots.SlotLedger S) : List Nat := L.slots.val.filterMap heldCell

/-- No ordinal holds two slots. -/
def SlotsWf (L : slots.SlotLedger S) : Prop := (heldOf L).Nodup

/-! ## Searching and replacing -/

theorem same_eq (a b : slots.ForwardSlot) : slots.same a b = ok (decide (a = b)) := by
  cases a <;> cases b <;> simp [slots.same] <;> rename_i x y <;> by_cases h : x = y <;> simp [h]

theorem counts_held (x : slots.ForwardSlot) : slots.counts x .Held = ok (heldCell x).isSome := by
  cases x <;> rfl

theorem counts_discarded (x : slots.ForwardSlot) :
    slots.counts x .Discarded = ok (awaitingCell x).isSome := by
  cases x <;> rfl

/-- `find` returns the first cell equal to the one sought. -/
theorem find_spec (L : slots.SlotLedger S) (x : slots.ForwardSlot) :
    (∃ i : Std.Usize, ∃ h : i.val < L.slots.val.length, L.slots.val[i.val] = x ∧
        slots.SlotLedger.impl.find L x = ok (some i)) ∨
      (x ∉ L.slots.val ∧ slots.SlotLedger.impl.find L x = ok none) := by
  have hlen : L.slots.val.length = S.val := by simp
  have hgo : ∀ i : Std.Usize, ∀ hi : i.val < S.val, slots.SlotLedger.impl.find_loop L x i =
      if L.slots.val[i.val]'(by omega) = x then ok (some i)
      else slots.SlotLedger.impl.find_loop L x (core.num.Usize.saturating_add i 1#usize) := by
    intro i hi
    have hi' : i < S := by scalar_tac
    have hg : L.slots.val[i.val]? = some (L.slots.val[i.val]'(by omega)) :=
      List.getElem?_eq_getElem _
    unfold slots.SlotLedger.impl.find_loop
    conv_lhs => rw [loop.eq_1]
    simp only [slots.SlotLedger.impl.find_loop.body, hi', ite_true, lift, bind_ok, slice_get, hg,
      same_eq]
    by_cases h : L.slots.val[i.val]'(by omega) = x <;> simp [h]
  rcases search_loop (n := S) (slots.SlotLedger.impl.find_loop L x)
      (fun i => decide (L.slots.val[i]? = some x)) some none
      (fun i hi hp => by
        rw [hgo i hi, ite_eq_right]
        intro h; simp [List.getElem?_eq_getElem (show i.val < L.slots.val.length by omega), h] at hp)
      (fun i hi hp => by
        rw [hgo i hi, ite_eq_left]
        simpa [List.getElem?_eq_getElem (show i.val < L.slots.val.length by omega)] using hp)
      (fun i hi => by
        have hi' : ¬ i < S := by scalar_tac
        unfold slots.SlotLedger.impl.find_loop
        rw [loop.eq_1]
        simp [slots.SlotLedger.impl.find_loop.body, hi']) with ⟨i, hi, hp, _, h⟩ | ⟨hno, h⟩
  · have hi' : i.val < L.slots.val.length := by omega
    exact Or.inl ⟨i, hi', by simpa [List.getElem?_eq_getElem hi'] using hp, h⟩
  · refine Or.inr ⟨fun hm => ?_, h⟩
    obtain ⟨j, hj, he⟩ := List.getElem_of_mem hm
    have := hno j (by omega)
    simp [List.getElem?_eq_getElem hj, he] at this

/-- `replace` moves the first cell equal to `x`, or changes nothing. -/
theorem replace_spec (L : slots.SlotLedger S) (x y : slots.ForwardSlot) :
    (∃ i : Nat, ∃ h : i < L.slots.val.length, L.slots.val[i] = x ∧
        slots.SlotLedger.impl.replace L x y = ok (true, ⟨aset L.slots i y⟩)) ∨
      (x ∉ L.slots.val ∧ slots.SlotLedger.impl.replace L x y = ok (false, L)) := by
  unfold slots.SlotLedger.impl.replace
  rcases find_spec L x with ⟨i, hi, he, h⟩ | ⟨hno, h⟩
  · obtain ⟨back, hg, hb⟩ := slice_get_mut L.slots i hi
    exact Or.inl ⟨i.val, hi, he, by simp [h, lift, Array.to_slice_mut, hg, hb]⟩
  · exact Or.inr ⟨hno, by simp [h]⟩

theorem replace_total (L : slots.SlotLedger S) (x y : slots.ForwardSlot) :
    ∃ v, slots.SlotLedger.impl.replace L x y = ok v := by
  rcases replace_spec L x y with ⟨_, _, _, h⟩ | ⟨_, h⟩ <;> exact ⟨_, h⟩

/-! ## Counting -/

theorem count_spec (L : slots.SlotLedger S) (tally : slots.SlotTally)
    (cell : slots.ForwardSlot → Option Nat)
    (hc : ∀ x, slots.counts x tally = ok (cell x).isSome) :
    ∃ n, slots.SlotLedger.impl.count L tally = ok n ∧ n.val = (L.slots.val.filterMap cell).length := by
  obtain ⟨t, h, ht⟩ := count_loop (n := S) L.slots.val (by simp) (fun x => (cell x).isSome)
    (slots.SlotLedger.impl.count_loop L tally)
    (fun t i hi => by
      have hi' : i < S := by scalar_tac
      have hg : L.slots.val[i.val]? = some (L.slots.val[i.val]'(by simp; omega)) :=
        List.getElem?_eq_getElem _
      unfold slots.SlotLedger.impl.count_loop
      conv_lhs => rw [loop.eq_1]
      simp only [slots.SlotLedger.impl.count_loop.body, hi', ite_true, lift, bind_ok, slice_get, hg, hc]
      cases (cell (L.slots.val[i.val]'(by simp; omega))).isSome <;> simp)
    (fun t i hi => by
      have hi' : ¬ i < S := by scalar_tac
      unfold slots.SlotLedger.impl.count_loop
      rw [loop.eq_1]
      simp [slots.SlotLedger.impl.count_loop.body, hi'])
  refine ⟨t, h, ?_⟩
  rw [ht]
  generalize L.slots.val = l
  induction l with
  | nil => rfl
  | cons x l ih => cases hx : cell x <;> simp [List.countP_cons, List.filterMap_cons, hx, ih]

theorem count_held_spec (L : slots.SlotLedger S) :
    ∃ n, slots.SlotLedger.impl.count L .Held = ok n ∧ n.val = (heldOf L).length :=
  count_spec L .Held heldCell counts_held

theorem count_discarded_spec (L : slots.SlotLedger S) :
    ∃ n, slots.SlotLedger.impl.count L .Discarded = ok n ∧ n.val = (awaitingOf L).length :=
  count_spec L .Discarded awaitingCell counts_discarded

theorem heldOf_length_le (L : slots.SlotLedger S) : (heldOf L).length ≤ S.val :=
  le_trans (List.length_filterMap_le _ _) (by simp)

/-- A ledger with fewer than `S` held slots has a vacant one. -/
theorem vacant_of_lt (L : slots.SlotLedger S) (h : (heldOf L).length < S.val) :
    slots.ForwardSlot.Vacant ∈ L.slots.val := by
  by_contra hno
  have : (heldOf L).length = L.slots.val.length := by
    unfold heldOf
    generalize L.slots.val = l at hno
    induction l with
    | nil => rfl
    | cons x l ih =>
      simp only [List.mem_cons, not_or] at hno
      cases x with
      | Vacant => exact absurd rfl hno.1
      | Live o => simp [List.filterMap_cons, heldCell, ih hno.2]
      | Discarded o => simp [List.filterMap_cons, heldCell, ih hno.2]
  simp at this; omega

theorem SlotLedger_new_spec : ∃ L, slots.SlotLedger.impl.new S = ok L ∧ liveOf L = [] ∧
    awaitingOf L = [] ∧ heldOf L = [] := by
  refine ⟨_, rfl, ?_, ?_, ?_⟩ <;>
    simp [liveOf, awaitingOf, heldOf, List.filterMap_replicate, liveCell, awaitingCell, heldCell]

/-! ## What one move does to the ordinals -/

theorem perm_filterMap_set {β : Type} (f : slots.ForwardSlot → Option β) (l : List slots.ForwardSlot)
    (i : Nat) (h : i < l.length) (y : slots.ForwardSlot) :
    ((f l[i]).toList ++ (l.set i y).filterMap f).Perm ((f y).toList ++ l.filterMap f) := by
  induction l generalizing i with
  | nil => simp at h
  | cons x l ih =>
    cases i with
    | zero =>
      cases hx : f x <;> cases hy : f y <;> simp [List.filterMap_cons, hx, hy]
      exact List.Perm.swap _ _ _
    | succ i =>
      have := ih i (by simpa using h)
      simp only [List.getElem_cons_succ, List.set_cons_succ, List.filterMap_cons]
      cases hx : f x
      · simpa using this
      · simp only
        refine (List.perm_middle.trans ?_).trans List.perm_middle.symm
        exact List.Perm.cons _ this

/-- Taking an ordinal into a vacant cell, as live or as discarded. -/
theorem take_spec (L : slots.SlotLedger S) (h : slots.ForwardSlot.Vacant ∈ L.slots.val)
    (y : slots.ForwardSlot) :
    ∃ L', slots.SlotLedger.impl.replace L .Vacant y = ok (true, L') ∧
      (liveOf L').Perm ((liveCell y).toList ++ liveOf L) ∧
      (awaitingOf L').Perm ((awaitingCell y).toList ++ awaitingOf L) ∧
      (heldOf L').Perm ((heldCell y).toList ++ heldOf L) := by
  rcases replace_spec L .Vacant y with ⟨i, hi, he, hr⟩ | ⟨hno, _⟩
  · refine ⟨_, hr, ?_, ?_, ?_⟩
    · have := perm_filterMap_set liveCell L.slots.val i hi y
      rw [he] at this; simpa [liveCell, liveOf] using this
    · have := perm_filterMap_set awaitingCell L.slots.val i hi y
      rw [he] at this; simpa [awaitingCell, awaitingOf] using this
    · have := perm_filterMap_set heldCell L.slots.val i hi y
      rw [he] at this; simpa [heldCell, heldOf] using this
  · exact absurd h hno

/-- Moving the cell that names an ordinal `o`, for each of the three kinds of list. -/
theorem move_spec (L : slots.SlotLedger S) (x y : slots.ForwardSlot) :
    (x ∈ L.slots.val → ∃ L', slots.SlotLedger.impl.replace L x y = ok (true, L') ∧
      ((liveCell x).toList ++ liveOf L').Perm ((liveCell y).toList ++ liveOf L) ∧
      ((awaitingCell x).toList ++ awaitingOf L').Perm ((awaitingCell y).toList ++ awaitingOf L) ∧
      ((heldCell x).toList ++ heldOf L').Perm ((heldCell y).toList ++ heldOf L)) ∧
    (x ∉ L.slots.val → slots.SlotLedger.impl.replace L x y = ok (false, L)) := by
  rcases replace_spec L x y with ⟨i, hi, he, hr⟩ | ⟨hno, hr⟩
  · refine ⟨fun _ => ⟨_, hr, ?_, ?_, ?_⟩, fun h => absurd (he ▸ List.getElem_mem hi) h⟩
    · have := perm_filterMap_set liveCell L.slots.val i hi y
      rw [he] at this; simp only [liveOf, aset_val]; exact this
    · have := perm_filterMap_set awaitingCell L.slots.val i hi y
      rw [he] at this; simp only [awaitingOf, aset_val]; exact this
    · have := perm_filterMap_set heldCell L.slots.val i hi y
      rw [he] at this; simp only [heldOf, aset_val]; exact this
  · exact ⟨fun h => absurd h hno, fun _ => hr⟩

theorem live_mem (L : slots.SlotLedger S) (o : Std.U64) :
    slots.ForwardSlot.Live o ∈ L.slots.val ↔ o.val ∈ liveOf L := by
  unfold liveOf
  rw [List.mem_filterMap]
  constructor
  · intro h; exact ⟨_, h, rfl⟩
  · rintro ⟨x, hx, he⟩
    cases x <;> simp [liveCell] at he
    rwa [he] at hx

theorem awaiting_mem (L : slots.SlotLedger S) (o : Std.U64) :
    slots.ForwardSlot.Discarded o ∈ L.slots.val ↔ o.val ∈ awaitingOf L := by
  unfold awaitingOf
  rw [List.mem_filterMap]
  constructor
  · intro h; exact ⟨_, h, rfl⟩
  · rintro ⟨x, hx, he⟩
    cases x <;> simp [awaitingCell] at he
    rwa [he] at hx

theorem mem_heldCells (l : List slots.ForwardSlot) (n : Nat) :
    n ∈ l.filterMap heldCell ↔ n ∈ l.filterMap liveCell ∨ n ∈ l.filterMap awaitingCell := by
  induction l with
  | nil => simp
  | cons x l ih =>
    cases x <;> simp only [List.filterMap_cons, heldCell, liveCell, awaitingCell, List.mem_cons, ih]
    · exact or_assoc.symm
    · exact or_left_comm

/-- A held ordinal is live or discarded. -/
theorem held_iff (L : slots.SlotLedger S) (n : Nat) :
    n ∈ heldOf L ↔ n ∈ liveOf L ∨ n ∈ awaitingOf L := mem_heldCells L.slots.val n

/-- In a well-formed ledger an ordinal is not both live and discarded, and each list has it once. -/
theorem wf_split (L : slots.SlotLedger S) (h : SlotsWf L) :
    (liveOf L).Nodup ∧ (awaitingOf L).Nodup ∧ ∀ n, n ∈ liveOf L → n ∉ awaitingOf L := by
  unfold SlotsWf heldOf at h
  unfold liveOf awaitingOf
  generalize L.slots.val = l at h
  induction l with
  | nil => simp
  | cons x l ih =>
    cases x with
    | Vacant => exact ih (by simpa [List.filterMap_cons, heldCell] using h)
    | Live o =>
      simp only [List.filterMap_cons, heldCell, List.nodup_cons, mem_heldCells, not_or] at h
      obtain ⟨h1, h2, h3⟩ := ih h.2
      simp only [List.filterMap_cons, liveCell, awaitingCell, List.nodup_cons, List.mem_cons]
      exact ⟨⟨h.1.1, h1⟩, h2, by rintro n (rfl | hn); exacts [h.1.2, h3 n hn]⟩
    | Discarded o =>
      simp only [List.filterMap_cons, heldCell, List.nodup_cons, mem_heldCells, not_or] at h
      obtain ⟨h1, h2, h3⟩ := ih h.2
      simp only [List.filterMap_cons, liveCell, awaitingCell, List.nodup_cons, List.mem_cons, not_or]
      exact ⟨h1, ⟨h.1.2, h2⟩, fun n hn => ⟨fun e => h.1.1 (e ▸ hn), h3 n hn⟩⟩

/-! ## The five ledger moves -/

theorem mem_of_cons_perm {o n : Nat} {a b : List Nat} (h : (o :: a).Perm b) (hb : b.Nodup) :
    n ∈ a ↔ n ∈ b ∧ n ≠ o := by
  have hn := h.nodup_iff.mpr hb
  rw [List.nodup_cons] at hn
  rw [← h.mem_iff, List.mem_cons]
  constructor
  · intro ha; exact ⟨Or.inr ha, fun e => hn.1 (e ▸ ha)⟩
  · rintro ⟨h1 | h1, h2⟩
    · exact absurd h1 h2
    · exact h1

theorem perm_erase_of_cons {o : Nat} {a b : List Nat} (h : (o :: a).Perm b) :
    a.Perm (b.erase o) := by
  have := h.erase o
  rwa [List.erase_cons_head] at this

/-- A fresh ordinal taken as live. -/
theorem ledger_take_live (L : slots.SlotLedger S) (hw : SlotsWf L)
    (hv : (heldOf L).length < S.val) (o : Std.U64) (hf : o.val ∉ heldOf L) :
    ∃ L', slots.SlotLedger.impl.replace L .Vacant (.Live o) = ok (true, L') ∧ SlotsWf L' ∧
      (heldOf L').Perm (o.val :: heldOf L) ∧ (∀ n, n ∈ liveOf L' ↔ n = o.val ∨ n ∈ liveOf L) ∧
      ∀ n, n ∈ awaitingOf L' ↔ n ∈ awaitingOf L := by
  obtain ⟨L', h, h1, h2, h3⟩ := take_spec L (vacant_of_lt L hv) (.Live o)
  have h3 : (heldOf L').Perm (o.val :: heldOf L) := h3
  exact ⟨L', h, h3.nodup_iff.mpr (List.nodup_cons.mpr ⟨hf, hw⟩), h3,
    fun n => by rw [h1.mem_iff]; simp [liveCell], fun n => by rw [h2.mem_iff]; simp [awaitingCell]⟩

/-- A fresh ordinal taken and refused: it holds its slot as discarded. -/
theorem ledger_take_discarded (L : slots.SlotLedger S) (hw : SlotsWf L)
    (hv : (heldOf L).length < S.val) (o : Std.U64) (hf : o.val ∉ heldOf L) :
    ∃ L', slots.SlotLedger.impl.replace L .Vacant (.Discarded o) = ok (true, L') ∧ SlotsWf L' ∧
      (heldOf L').Perm (o.val :: heldOf L) ∧ (∀ n, n ∈ liveOf L' ↔ n ∈ liveOf L) ∧
      ∀ n, n ∈ awaitingOf L' ↔ n = o.val ∨ n ∈ awaitingOf L := by
  obtain ⟨L', h, h1, h2, h3⟩ := take_spec L (vacant_of_lt L hv) (.Discarded o)
  have h3 : (heldOf L').Perm (o.val :: heldOf L) := h3
  exact ⟨L', h, h3.nodup_iff.mpr (List.nodup_cons.mpr ⟨hf, hw⟩), h3,
    fun n => by rw [h1.mem_iff]; simp [liveCell], fun n => by rw [h2.mem_iff]; simp [awaitingCell]⟩

/-- Settling a live ordinal frees its slot. -/
theorem ledger_forward (L : slots.SlotLedger S) (hw : SlotsWf L) (o : Std.U64)
    (hm : o.val ∈ liveOf L) :
    ∃ L', slots.SlotLedger.impl.replace L (.Live o) .Vacant = ok (true, L') ∧ SlotsWf L' ∧
      (heldOf L').Perm ((heldOf L).erase o.val) ∧
      (∀ n, n ∈ liveOf L' ↔ n ∈ liveOf L ∧ n ≠ o.val) ∧
      ∀ n, n ∈ awaitingOf L' ↔ n ∈ awaitingOf L := by
  obtain ⟨L', h, h1, h2, h3⟩ := (move_spec L (.Live o) .Vacant).1 ((live_mem L o).mpr hm)
  have h1 : (o.val :: liveOf L').Perm (liveOf L) := h1
  have h3 : (o.val :: heldOf L').Perm (heldOf L) := h3
  have h2 : (awaitingOf L').Perm (awaitingOf L) := h2
  have hp := perm_erase_of_cons h3
  exact ⟨L', h, hp.nodup_iff.mpr (List.Nodup.erase _ hw), hp,
    fun n => mem_of_cons_perm h1 (wf_split L hw).1, fun n => h2.mem_iff⟩

/-- Discarding a live ordinal keeps its slot and marks it as awaiting release. -/
theorem ledger_discard (L : slots.SlotLedger S) (hw : SlotsWf L) (o : Std.U64)
    (hm : o.val ∈ liveOf L) :
    ∃ L', slots.SlotLedger.impl.replace L (.Live o) (.Discarded o) = ok (true, L') ∧ SlotsWf L' ∧
      (heldOf L').Perm (heldOf L) ∧ (∀ n, n ∈ liveOf L' ↔ n ∈ liveOf L ∧ n ≠ o.val) ∧
      ∀ n, n ∈ awaitingOf L' ↔ n = o.val ∨ n ∈ awaitingOf L := by
  obtain ⟨L', h, h1, h2, h3⟩ := (move_spec L (.Live o) (.Discarded o)).1 ((live_mem L o).mpr hm)
  have h1 : (o.val :: liveOf L').Perm (liveOf L) := h1
  have h3 : (o.val :: heldOf L').Perm (o.val :: heldOf L) := h3
  have h2 : (awaitingOf L').Perm (o.val :: awaitingOf L) := h2
  have hp := (List.perm_cons _).mp h3
  exact ⟨L', h, hp.nodup_iff.mpr hw, hp, fun n => mem_of_cons_perm h1 (wf_split L hw).1,
    fun n => by rw [h2.mem_iff, List.mem_cons]⟩

/-- Releasing a discarded ordinal frees exactly its slot. -/
theorem ledger_release (L : slots.SlotLedger S) (hw : SlotsWf L) (o : Std.U64)
    (hm : o.val ∈ awaitingOf L) :
    ∃ L', slots.SlotLedger.impl.replace L (.Discarded o) .Vacant = ok (true, L') ∧ SlotsWf L' ∧
      (heldOf L').Perm ((heldOf L).erase o.val) ∧ (∀ n, n ∈ liveOf L' ↔ n ∈ liveOf L) ∧
      ∀ n, n ∈ awaitingOf L' ↔ n ∈ awaitingOf L ∧ n ≠ o.val := by
  obtain ⟨L', h, h1, h2, h3⟩ := (move_spec L (.Discarded o) .Vacant).1 ((awaiting_mem L o).mpr hm)
  have h2 : (o.val :: awaitingOf L').Perm (awaitingOf L) := h2
  have h3 : (o.val :: heldOf L').Perm (heldOf L) := h3
  have h1 : (liveOf L').Perm (liveOf L) := h1
  have hp := perm_erase_of_cons h3
  exact ⟨L', h, hp.nodup_iff.mpr (List.Nodup.erase _ hw), hp, fun n => h1.mem_iff,
    fun n => mem_of_cons_perm h2 (wf_split L hw).2.1⟩

theorem ledger_not_live (L : slots.SlotLedger S) (o : Std.U64) (y : slots.ForwardSlot)
    (hm : o.val ∉ liveOf L) :
    slots.SlotLedger.impl.replace L (.Live o) y = ok (false, L) :=
  (move_spec L (.Live o) y).2 (fun h => hm ((live_mem L o).mp h))

theorem ledger_not_awaiting (L : slots.SlotLedger S) (o : Std.U64) (y : slots.ForwardSlot)
    (hm : o.val ∉ awaitingOf L) :
    slots.SlotLedger.impl.replace L (.Discarded o) y = ok (false, L) :=
  (move_spec L (.Discarded o) y).2 (fun h => hm ((awaiting_mem L o).mp h))

end UpStreamerCoreProofs
