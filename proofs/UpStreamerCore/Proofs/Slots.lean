-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Queue

/-!
# The forward-slot ledger of capacity `S`

`liveOf` and `awaitingOf` name the ordinals a ledger holds as live and as discarded, and each
live cell carries its `LiveOccurrence` (ordinal, settlement stage, remaining retry fuel, and
executed attempt count). `replace` moves one cell matching a `SlotKey`: taking an ordinal needs
a vacant cell, and updating, settling, discarding, or releasing one finds the unique cell that
names it. `SlotsWf` states that no ordinal is held twice, so a release can free only the slot
of the ordinal it names. Everything here holds for every `S`.
-/

open Aeneas Aeneas.Std Result
open UpStreamerCore

namespace UpStreamerCoreProofs

deriving instance DecidableEq for slots.LiveOccurrence
deriving instance DecidableEq for slots.SlotKey
deriving instance DecidableEq for slots.ForwardSlot

/-- The live ordinal of a cell. -/
def liveCell : slots.ForwardSlot → Option Nat
  | .Live occ => some occ.ordinal.val
  | _ => none

/-- The discarded ordinal of a cell. -/
def awaitingCell : slots.ForwardSlot → Option Nat
  | .Discarded o => some o.val
  | _ => none

/-- The ordinal that holds a cell, live or discarded. -/
def heldCell : slots.ForwardSlot → Option Nat
  | .Vacant => none
  | .Live occ => some occ.ordinal.val
  | .Discarded o => some o.val

/-- Pure model of `matches_slot`. -/
def matchesSlot : slots.ForwardSlot → slots.SlotKey → Bool
  | .Vacant, .Vacant => true
  | .Live occ, .Live o => occ.ordinal == o
  | .Discarded d, .Discarded o => d == o
  | _, _ => false

variable {S : Std.Usize}

/-- Ordinals taken and neither settled nor discarded. -/
def liveOf (L : slots.SlotLedger S) : List Nat := L.slots.val.filterMap liveCell

/-- Discarded ordinals whose storage awaits release. -/
def awaitingOf (L : slots.SlotLedger S) : List Nat := L.slots.val.filterMap awaitingCell

/-- Every ordinal that holds a forward slot. -/
def heldOf (L : slots.SlotLedger S) : List Nat := L.slots.val.filterMap heldCell

/-- No ordinal holds two slots. -/
def SlotsWf (L : slots.SlotLedger S) : Prop := (heldOf L).Nodup

/-! ## Searching, reading live state, and replacing -/

theorem matches_slot_eq (a : slots.ForwardSlot) (k : slots.SlotKey) :
    slots.matches_slot a k = ok (matchesSlot a k) := by
  cases a <;> cases k <;> simp [slots.matches_slot, matchesSlot]
  · rename_i x y; by_cases h : x.ordinal = y <;> simp [h]
  · rename_i x y; by_cases h : x = y <;> simp [h]

theorem counts_held (x : slots.ForwardSlot) : slots.counts x .Held = ok (heldCell x).isSome := by
  cases x <;> rfl

theorem counts_discarded (x : slots.ForwardSlot) :
    slots.counts x .Discarded = ok (awaitingCell x).isSome := by
  cases x <;> rfl

/-- `find` returns the first cell matching `k`. -/
theorem find_spec (L : slots.SlotLedger S) (k : slots.SlotKey) :
    (∃ i : Std.Usize, ∃ h : i.val < L.slots.val.length, matchesSlot L.slots.val[i.val] k = true ∧
        slots.SlotLedger.impl.find L k = ok (some i)) ∨
      ((∀ x ∈ L.slots.val, matchesSlot x k = false) ∧ slots.SlotLedger.impl.find L k = ok none) := by
  have hlen : L.slots.val.length = S.val := by simp
  have hgo : ∀ i : Std.Usize, ∀ hi : i.val < S.val, slots.SlotLedger.impl.find_loop L k i =
      if matchesSlot (L.slots.val[i.val]'(by omega)) k then ok (some i)
      else slots.SlotLedger.impl.find_loop L k (core.num.Usize.saturating_add i 1#usize) := by
    intro i hi
    have hi' : i < S := by scalar_tac
    have hg : L.slots.val[i.val]? = some (L.slots.val[i.val]'(by omega)) :=
      List.getElem?_eq_getElem _
    unfold slots.SlotLedger.impl.find_loop
    conv_lhs => rw [loop.eq_1]
    simp only [slots.SlotLedger.impl.find_loop.body, hi', ite_true, lift, bind_ok, slice_get, hg,
      matches_slot_eq]
    cases matchesSlot (L.slots.val[i.val]'(by omega)) k <;> simp
  rcases search_loop (n := S) (slots.SlotLedger.impl.find_loop L k)
      (fun i => (L.slots.val[i]?).any (fun x => matchesSlot x k)) some none
      (fun i hi hp => by
        rw [List.getElem?_eq_getElem (show i.val < L.slots.val.length by omega)] at hp
        rw [hgo i hi, ite_eq_right]; simpa using hp)
      (fun i hi hp => by
        rw [List.getElem?_eq_getElem (show i.val < L.slots.val.length by omega)] at hp
        rw [hgo i hi, ite_eq_left]; simpa using hp)
      (fun i hi => by
        have hi' : ¬ i < S := by scalar_tac
        unfold slots.SlotLedger.impl.find_loop
        rw [loop.eq_1]
        simp [slots.SlotLedger.impl.find_loop.body, hi']) with ⟨i, hi, hp, _, h⟩ | ⟨hno, h⟩
  · have hi' : i.val < L.slots.val.length := by omega
    exact Or.inl ⟨i, hi', by simpa [List.getElem?_eq_getElem hi'] using hp, h⟩
  · refine Or.inr ⟨fun x hm => ?_, h⟩
    obtain ⟨j, hj, rfl⟩ := List.getElem_of_mem hm
    simpa [List.getElem?_eq_getElem hj] using hno j (by omega)

/-- `live` returns the `LiveOccurrence` of a live ordinal, or `none` if it is not live. -/
theorem live_spec (L : slots.SlotLedger S) (o : Std.U64) :
    (∃ occ, slots.ForwardSlot.Live occ ∈ L.slots.val ∧ occ.ordinal = o ∧
        slots.SlotLedger.impl.live L o = ok (some occ)) ∨
      (o.val ∉ liveOf L ∧ slots.SlotLedger.impl.live L o = ok none) := by
  unfold slots.SlotLedger.impl.live
  rcases find_spec L (.Live o) with ⟨i, hi, hm, hf⟩ | ⟨hno, hf⟩
  · have hg : L.slots.val[i.val]? = some L.slots.val[i.val] := List.getElem?_eq_getElem hi
    rcases hslot : L.slots.val[i.val] with _ | occ | d
    · rw [hslot] at hm; simp [matchesSlot] at hm
    · rw [hslot] at hm hg
      have ho : occ.ordinal = o := by simpa [matchesSlot] using hm
      exact Or.inl ⟨occ, hslot ▸ List.getElem_mem hi, ho,
        by simp [hf, lift, slice_get, hg]⟩
    · rw [hslot] at hm; simp [matchesSlot] at hm
  · refine Or.inr ⟨fun hm => ?_, by simp [hf]⟩
    obtain ⟨x, hx, hlc⟩ := List.mem_filterMap.mp hm
    cases x with
    | Vacant => cases hlc
    | Discarded _ => cases hlc
    | Live occ =>
      simp only [liveCell, Option.some.injEq] at hlc
      have := hno (.Live occ) hx
      simp [matchesSlot, UScalar.eq_of_val_eq hlc] at this

/-- `replace` overwrites the first cell matching `k`, or changes nothing. -/
theorem replace_spec (L : slots.SlotLedger S) (k : slots.SlotKey) (y : slots.ForwardSlot) :
    (∃ i : Nat, ∃ h : i < L.slots.val.length, matchesSlot L.slots.val[i] k = true ∧
        slots.SlotLedger.impl.replace L k y = ok (true, ⟨aset L.slots i y⟩)) ∨
      ((∀ x ∈ L.slots.val, matchesSlot x k = false) ∧
        slots.SlotLedger.impl.replace L k y = ok (false, L)) := by
  unfold slots.SlotLedger.impl.replace
  rcases find_spec L k with ⟨i, hi, he, h⟩ | ⟨hno, h⟩
  · obtain ⟨back, hg, hb⟩ := slice_get_mut L.slots i hi
    exact Or.inl ⟨i.val, hi, he, by simp [h, lift, Array.to_slice_mut, hg, hb]⟩
  · exact Or.inr ⟨hno, by simp [h]⟩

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
  | cons x l ih => cases hx : cell x <;> simp [hx, ih]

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
      | Live _ => simp [heldCell, ih hno.2]
      | Discarded _ => simp [heldCell, ih hno.2]
  simp at this; omega

theorem SlotLedger_new_spec : ∃ L, slots.SlotLedger.impl.new S = ok L ∧ liveOf L = [] ∧
    awaitingOf L = [] ∧ heldOf L = [] ∧ ∀ occ, slots.ForwardSlot.Live occ ∉ L.slots.val := by
  refine ⟨_, rfl, ?_, ?_, ?_, ?_⟩
  · simp [liveOf, List.filterMap_replicate, liveCell]
  · simp [awaitingOf, List.filterMap_replicate, awaitingCell]
  · simp [heldOf, List.filterMap_replicate, heldCell]
  · intro occ hm
    simp at hm

/-! ## What one move does to the ordinals and live occurrences -/

theorem perm_filterMap_set {β : Type} (f : slots.ForwardSlot → Option β) (l : List slots.ForwardSlot)
    (i : Nat) (h : i < l.length) (y : slots.ForwardSlot) :
    ((f l[i]).toList ++ (l.set i y).filterMap f).Perm ((f y).toList ++ l.filterMap f) := by
  induction l generalizing i with
  | nil => simp at h
  | cons x l ih =>
    cases i with
    | zero =>
      cases hx : f x <;> cases hy : f y <;> simp [hx, hy]
      exact List.Perm.swap _ _ _
    | succ i =>
      have := ih i (by simpa using h)
      simp only [List.getElem_cons_succ, List.set_cons_succ, List.filterMap_cons]
      cases hx : f x
      · simpa using this
      · simp only
        refine (List.perm_middle.trans ?_).trans List.perm_middle.symm
        exact List.Perm.cons _ this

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
    | Live occ =>
      simp only [List.filterMap_cons, heldCell, List.nodup_cons, mem_heldCells, not_or] at h
      obtain ⟨h1, h2, h3⟩ := ih h.2
      simp only [List.filterMap_cons, liveCell, awaitingCell, List.nodup_cons, List.mem_cons]
      exact ⟨⟨h.1.1, h1⟩, h2, by rintro n (rfl | hn); exacts [h.1.2, h3 n hn]⟩
    | Discarded o =>
      simp only [List.filterMap_cons, heldCell, List.nodup_cons, mem_heldCells, not_or] at h
      obtain ⟨h1, h2, h3⟩ := ih h.2
      simp only [List.filterMap_cons, liveCell, awaitingCell, List.nodup_cons, List.mem_cons, not_or]
      exact ⟨h1, ⟨h.1.2, h2⟩, fun n hn => ⟨fun e => h.1.1 (e ▸ hn), h3 n hn⟩⟩

theorem live_unique_index (L : slots.SlotLedger S) (hw : SlotsWf L) {i j : Nat}
    (hi : i < L.slots.val.length) (hj : j < L.slots.val.length)
    {occ1 occ2 : slots.LiveOccurrence}
    (h1 : L.slots.val[i] = .Live occ1) (h2 : L.slots.val[j] = .Live occ2)
    (hord : occ1.ordinal = occ2.ordinal) : i = j := by
  have hnd : (L.slots.val.filterMap heldCell).Nodup := hw
  generalize L.slots.val = l at hnd hi hj h1 h2
  induction l generalizing i j with
  | nil => simp at hi
  | cons x l ih =>
    cases i with
    | zero =>
      cases j with
      | zero => rfl
      | succ j =>
        simp only [List.getElem_cons_zero] at h1
        simp only [List.getElem_cons_succ] at h2
        subst h1
        simp only [List.filterMap_cons, heldCell, List.nodup_cons] at hnd
        have hm : occ1.ordinal.val ∈ l.filterMap heldCell := by
          rw [List.mem_filterMap]
          exact ⟨.Live occ2, h2 ▸ List.getElem_mem (by simpa using hj), by simp [heldCell, hord]⟩
        exact absurd hm hnd.1
    | succ i =>
      cases j with
      | zero =>
        simp only [List.getElem_cons_succ] at h1
        simp only [List.getElem_cons_zero] at h2
        subst h2
        simp only [List.filterMap_cons, heldCell, List.nodup_cons] at hnd
        have hm : occ2.ordinal.val ∈ l.filterMap heldCell := by
          rw [List.mem_filterMap]
          exact ⟨.Live occ1, h1 ▸ List.getElem_mem (by simpa using hi), by simp [heldCell, hord]⟩
        exact absurd hm hnd.1
      | succ j =>
        have hnd' : (l.filterMap heldCell).Nodup := by
          cases x <;> simp [List.filterMap_cons, heldCell] at hnd
          · exact hnd
          · exact hnd.2
          · exact hnd.2
        exact congrArg Nat.succ (ih hnd' (by simpa using hi) (by simpa using hj)
          (by simpa using h1) (by simpa using h2))

theorem live_unique (L : slots.SlotLedger S) (hw : SlotsWf L) {occ1 occ2 : slots.LiveOccurrence}
    (h1 : slots.ForwardSlot.Live occ1 ∈ L.slots.val)
    (h2 : slots.ForwardSlot.Live occ2 ∈ L.slots.val)
    (hord : occ1.ordinal = occ2.ordinal) : occ1 = occ2 := by
  obtain ⟨i, hi, he1⟩ := List.getElem_of_mem h1
  obtain ⟨j, hj, he2⟩ := List.getElem_of_mem h2
  have hij := live_unique_index L hw hi hj he1 he2 hord
  subst hij
  rw [he1] at he2
  cases he2; rfl

theorem mem_set_live_of_vacant_or_discarded (L : slots.SlotLedger S) {i : Nat}
    (hi : i < L.slots.val.length) (hnotlive : ∀ occ, L.slots.val[i] ≠ .Live occ)
    (y : slots.ForwardSlot) (x : slots.LiveOccurrence) :
    slots.ForwardSlot.Live x ∈ (aset L.slots i y).val ↔
      slots.ForwardSlot.Live x = y ∨ slots.ForwardSlot.Live x ∈ L.slots.val := by
  rw [aset_val]
  constructor
  · intro hm
    obtain ⟨j, hj, he⟩ := List.getElem_of_mem hm
    have hj' : j < L.slots.val.length := by simpa using hj
    by_cases hij : i = j
    · subst hij; rw [List.getElem_set_self] at he; exact Or.inl he.symm
    · rw [List.getElem_set_ne hij] at he; exact Or.inr (he ▸ List.getElem_mem hj')
  · rintro (rfl | hm)
    · rw [List.mem_iff_getElem]
      exact ⟨i, by simpa using hi, by rw [List.getElem_set_self]⟩
    · obtain ⟨j, hj, he⟩ := List.getElem_of_mem hm
      have hij : i ≠ j := fun h => hnotlive x (by subst h; exact he)
      rw [List.mem_iff_getElem]
      exact ⟨j, by simpa using hj, by rw [List.getElem_set_ne hij, he]⟩

theorem mem_set_live_of_live (L : slots.SlotLedger S) (hw : SlotsWf L) {i : Nat}
    (hi : i < L.slots.val.length) {occ : slots.LiveOccurrence}
    (hlive : L.slots.val[i] = .Live occ) (y : slots.ForwardSlot) (x : slots.LiveOccurrence) :
    slots.ForwardSlot.Live x ∈ (aset L.slots i y).val ↔
      slots.ForwardSlot.Live x = y ∨
        (slots.ForwardSlot.Live x ∈ L.slots.val ∧ x.ordinal ≠ occ.ordinal) := by
  rw [aset_val]
  constructor
  · intro hm
    obtain ⟨j, hj, he⟩ := List.getElem_of_mem hm
    have hj' : j < L.slots.val.length := by simpa using hj
    by_cases hij : i = j
    · subst hij; rw [List.getElem_set_self] at he; exact Or.inl he.symm
    · rw [List.getElem_set_ne hij] at he
      refine Or.inr ⟨he ▸ List.getElem_mem hj', fun hord => ?_⟩
      exact hij (live_unique_index L hw hi hj' hlive he hord.symm)
  · rintro (rfl | ⟨hm, hne⟩)
    · rw [List.mem_iff_getElem]
      exact ⟨i, by simpa using hi, by rw [List.getElem_set_self]⟩
    · obtain ⟨j, hj, he⟩ := List.getElem_of_mem hm
      have hij : i ≠ j := fun h => by subst h; rw [hlive] at he; cases he; exact hne rfl
      rw [List.mem_iff_getElem]
      exact ⟨j, by simpa using hj, by rw [List.getElem_set_ne hij, he]⟩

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

/-! ## The six ledger moves -/

/-- A fresh ordinal taken as live. -/
theorem ledger_take_live (L : slots.SlotLedger S) (hw : SlotsWf L)
    (hv : (heldOf L).length < S.val) (occ : slots.LiveOccurrence) (hf : occ.ordinal.val ∉ heldOf L) :
    ∃ L', slots.SlotLedger.impl.replace L .Vacant (.Live occ) = ok (true, L') ∧ SlotsWf L' ∧
      (heldOf L').Perm (occ.ordinal.val :: heldOf L) ∧
      (∀ n, n ∈ liveOf L' ↔ n = occ.ordinal.val ∨ n ∈ liveOf L) ∧
      (∀ n, n ∈ awaitingOf L' ↔ n ∈ awaitingOf L) ∧
      (∀ x, slots.ForwardSlot.Live x ∈ L'.slots.val ↔
        x = occ ∨ slots.ForwardSlot.Live x ∈ L.slots.val) := by
  have hvac := vacant_of_lt L hv
  rcases replace_spec L .Vacant (.Live occ) with ⟨i, hi, hm, hr⟩ | ⟨hno, _⟩
  · have hvi : L.slots.val[i] = .Vacant := by cases h : L.slots.val[i] <;> simp [h, matchesSlot] at hm ⊢
    have h1 := perm_filterMap_set liveCell L.slots.val i hi (.Live occ)
    have h2 := perm_filterMap_set awaitingCell L.slots.val i hi (.Live occ)
    have h3 := perm_filterMap_set heldCell L.slots.val i hi (.Live occ)
    rw [hvi] at h1 h2 h3
    simp only [liveCell, awaitingCell, heldCell, Option.toList_none, Option.toList_some,
      List.nil_append, List.cons_append] at h1 h2 h3
    have h3' : (heldOf ⟨aset L.slots i (.Live occ)⟩).Perm (occ.ordinal.val :: heldOf L) := by
      simpa [heldOf] using h3
    refine ⟨⟨aset L.slots i (.Live occ)⟩, hr,
      h3'.nodup_iff.mpr (List.nodup_cons.mpr ⟨hf, hw⟩), h3',
      fun n => by show n ∈ (aset L.slots i (.Live occ)).val.filterMap liveCell ↔ _; rw [aset_val, h1.mem_iff]; simp [liveOf],
      fun n => by show n ∈ (aset L.slots i (.Live occ)).val.filterMap awaitingCell ↔ _; rw [aset_val, h2.mem_iff]; simp [awaitingOf],
      fun x => ?_⟩
    have hm' := mem_set_live_of_vacant_or_discarded L hi (fun _ h => by rw [hvi] at h; cases h) (.Live occ) x
    simpa using hm'
  · exact absurd (hno .Vacant hvac) (by decide)

/-- A fresh ordinal taken and refused: it holds its slot as discarded. -/
theorem ledger_take_discarded (L : slots.SlotLedger S) (hw : SlotsWf L)
    (hv : (heldOf L).length < S.val) (o : Std.U64) (hf : o.val ∉ heldOf L) :
    ∃ L', slots.SlotLedger.impl.replace L .Vacant (.Discarded o) = ok (true, L') ∧ SlotsWf L' ∧
      (heldOf L').Perm (o.val :: heldOf L) ∧
      (∀ n, n ∈ liveOf L' ↔ n ∈ liveOf L) ∧
      (∀ n, n ∈ awaitingOf L' ↔ n = o.val ∨ n ∈ awaitingOf L) ∧
      (∀ x, slots.ForwardSlot.Live x ∈ L'.slots.val ↔ slots.ForwardSlot.Live x ∈ L.slots.val) := by
  have hvac := vacant_of_lt L hv
  rcases replace_spec L .Vacant (.Discarded o) with ⟨i, hi, hm, hr⟩ | ⟨hno, _⟩
  · have hvi : L.slots.val[i] = .Vacant := by cases h : L.slots.val[i] <;> simp [h, matchesSlot] at hm ⊢
    have h1 := perm_filterMap_set liveCell L.slots.val i hi (.Discarded o)
    have h2 := perm_filterMap_set awaitingCell L.slots.val i hi (.Discarded o)
    have h3 := perm_filterMap_set heldCell L.slots.val i hi (.Discarded o)
    rw [hvi] at h1 h2 h3
    simp only [liveCell, awaitingCell, heldCell, Option.toList_none, Option.toList_some,
      List.nil_append, List.cons_append] at h1 h2 h3
    have h3' : (heldOf ⟨aset L.slots i (.Discarded o)⟩).Perm (o.val :: heldOf L) := by
      simpa [heldOf] using h3
    refine ⟨⟨aset L.slots i (.Discarded o)⟩, hr,
      h3'.nodup_iff.mpr (List.nodup_cons.mpr ⟨hf, hw⟩), h3',
      fun n => by show n ∈ (aset L.slots i (.Discarded o)).val.filterMap liveCell ↔ _; rw [aset_val, h1.mem_iff]; simp [liveOf],
      fun n => by show n ∈ (aset L.slots i (.Discarded o)).val.filterMap awaitingCell ↔ _; rw [aset_val, h2.mem_iff]; simp [awaitingOf],
      fun x => ?_⟩
    have hm' := mem_set_live_of_vacant_or_discarded L hi (fun _ h => by rw [hvi] at h; cases h) (.Discarded o) x
    simpa using hm'
  · exact absurd (hno .Vacant hvac) (by decide)

/-- Updating a live ordinal's metadata in place (`start_submit` / `finish_submit` retain). -/
theorem ledger_update_live (L : slots.SlotLedger S) (hw : SlotsWf L) (o : Std.U64)
    (hm : o.val ∈ liveOf L) (occ' : slots.LiveOccurrence) (hord : occ'.ordinal = o) :
    ∃ L', slots.SlotLedger.impl.replace L (.Live o) (.Live occ') = ok (true, L') ∧ SlotsWf L' ∧
      (heldOf L').Perm (heldOf L) ∧
      (∀ n, n ∈ liveOf L' ↔ n ∈ liveOf L) ∧
      (∀ n, n ∈ awaitingOf L' ↔ n ∈ awaitingOf L) ∧
      (∀ x, slots.ForwardSlot.Live x ∈ L'.slots.val ↔
        x = occ' ∨ (slots.ForwardSlot.Live x ∈ L.slots.val ∧ x.ordinal ≠ o)) := by
  obtain ⟨oldSlot, holdMem, hlc⟩ := List.mem_filterMap.mp hm
  cases oldSlot with
  | Vacant => cases hlc
  | Discarded _ => cases hlc
  | Live occ0 =>
    simp only [liveCell, Option.some.injEq] at hlc
    have ho0 : occ0.ordinal = o := UScalar.eq_of_val_eq hlc
    rcases replace_spec L (.Live o) (.Live occ') with ⟨i, hi, hmatch, hr⟩ | ⟨hno, _⟩
    · rcases hsi : L.slots.val[i] with _ | occ | _
      · rw [hsi] at hmatch; simp [matchesSlot] at hmatch
      · rw [hsi] at hmatch
        have ho : occ.ordinal = o := by simpa [matchesSlot] using hmatch
        have h1 := perm_filterMap_set liveCell L.slots.val i hi (.Live occ')
        have h2 := perm_filterMap_set awaitingCell L.slots.val i hi (.Live occ')
        have h3 := perm_filterMap_set heldCell L.slots.val i hi (.Live occ')
        rw [hsi] at h1 h2 h3
        simp only [liveCell, awaitingCell, heldCell, ho, hord, Option.toList_none, Option.toList_some,
          List.nil_append, List.cons_append] at h1 h2 h3
        have hp3 : (heldOf ⟨aset L.slots i (.Live occ')⟩).Perm (heldOf L) :=
          (List.perm_cons o.val).mp (by simpa [heldOf] using h3)
        have hp1 : (liveOf ⟨aset L.slots i (.Live occ')⟩).Perm (liveOf L) :=
          (List.perm_cons o.val).mp (by simpa [liveOf] using h1)
        refine ⟨⟨aset L.slots i (.Live occ')⟩, hr, hp3.nodup_iff.mpr hw, hp3,
          fun n => hp1.mem_iff,
          fun n => by show n ∈ (aset L.slots i (.Live occ')).val.filterMap awaitingCell ↔ _; rw [aset_val, h2.mem_iff]; rfl,
          fun x => ?_⟩
        have hm' := mem_set_live_of_live L hw hi hsi (.Live occ') x
        rw [ho] at hm'
        simpa using hm'
      · rw [hsi] at hmatch; simp [matchesSlot] at hmatch
    · have := hno (.Live occ0) holdMem
      simp [matchesSlot, ho0] at this

/-- Settling a live ordinal frees its slot. -/
theorem ledger_forward (L : slots.SlotLedger S) (hw : SlotsWf L) (o : Std.U64)
    (hm : o.val ∈ liveOf L) :
    ∃ L', slots.SlotLedger.impl.replace L (.Live o) .Vacant = ok (true, L') ∧ SlotsWf L' ∧
      (heldOf L').Perm ((heldOf L).erase o.val) ∧
      (∀ n, n ∈ liveOf L' ↔ n ∈ liveOf L ∧ n ≠ o.val) ∧
      (∀ n, n ∈ awaitingOf L' ↔ n ∈ awaitingOf L) ∧
      (∀ x, slots.ForwardSlot.Live x ∈ L'.slots.val ↔
        slots.ForwardSlot.Live x ∈ L.slots.val ∧ x.ordinal ≠ o) := by
  obtain ⟨oldSlot, holdMem, hlc⟩ := List.mem_filterMap.mp hm
  cases oldSlot with
  | Vacant => cases hlc
  | Discarded _ => cases hlc
  | Live occ0 =>
    simp only [liveCell, Option.some.injEq] at hlc
    have ho0 : occ0.ordinal = o := UScalar.eq_of_val_eq hlc
    rcases replace_spec L (.Live o) .Vacant with ⟨i, hi, hmatch, hr⟩ | ⟨hno, _⟩
    · rcases hsi : L.slots.val[i] with _ | occ | _
      · rw [hsi] at hmatch; simp [matchesSlot] at hmatch
      · rw [hsi] at hmatch
        have ho : occ.ordinal = o := by simpa [matchesSlot] using hmatch
        have h1 := perm_filterMap_set liveCell L.slots.val i hi .Vacant
        have h2 := perm_filterMap_set awaitingCell L.slots.val i hi .Vacant
        have h3 := perm_filterMap_set heldCell L.slots.val i hi .Vacant
        rw [hsi] at h1 h2 h3
        simp only [liveCell, awaitingCell, heldCell, ho, Option.toList_none, Option.toList_some,
          List.nil_append, List.cons_append] at h1 h2 h3
        have hp3 := perm_erase_of_cons (show (o.val :: heldOf ⟨aset L.slots i .Vacant⟩).Perm (heldOf L) by simpa [heldOf] using h3)
        refine ⟨⟨aset L.slots i .Vacant⟩, hr, hp3.nodup_iff.mpr (List.Nodup.erase _ hw), hp3,
          fun n => mem_of_cons_perm (by simpa [liveOf] using h1) (wf_split L hw).1,
          fun n => by show n ∈ (aset L.slots i .Vacant).val.filterMap awaitingCell ↔ _; rw [aset_val, h2.mem_iff]; rfl,
          fun x => ?_⟩
        have hm' := mem_set_live_of_live L hw hi hsi .Vacant x
        rw [ho] at hm'
        simpa using hm'
      · rw [hsi] at hmatch; simp [matchesSlot] at hmatch
    · have := hno (.Live occ0) holdMem
      simp [matchesSlot, ho0] at this

/-- Discarding a live ordinal keeps its slot and marks it as awaiting release. -/
theorem ledger_discard (L : slots.SlotLedger S) (hw : SlotsWf L) (o : Std.U64)
    (hm : o.val ∈ liveOf L) :
    ∃ L', slots.SlotLedger.impl.replace L (.Live o) (.Discarded o) = ok (true, L') ∧ SlotsWf L' ∧
      (heldOf L').Perm (heldOf L) ∧
      (∀ n, n ∈ liveOf L' ↔ n ∈ liveOf L ∧ n ≠ o.val) ∧
      (∀ n, n ∈ awaitingOf L' ↔ n = o.val ∨ n ∈ awaitingOf L) ∧
      (∀ x, slots.ForwardSlot.Live x ∈ L'.slots.val ↔
        slots.ForwardSlot.Live x ∈ L.slots.val ∧ x.ordinal ≠ o) := by
  obtain ⟨oldSlot, holdMem, hlc⟩ := List.mem_filterMap.mp hm
  cases oldSlot with
  | Vacant => cases hlc
  | Discarded _ => cases hlc
  | Live occ0 =>
    simp only [liveCell, Option.some.injEq] at hlc
    have ho0 : occ0.ordinal = o := UScalar.eq_of_val_eq hlc
    rcases replace_spec L (.Live o) (.Discarded o) with ⟨i, hi, hmatch, hr⟩ | ⟨hno, _⟩
    · rcases hsi : L.slots.val[i] with _ | occ | _
      · rw [hsi] at hmatch; simp [matchesSlot] at hmatch
      · rw [hsi] at hmatch
        have ho : occ.ordinal = o := by simpa [matchesSlot] using hmatch
        have h1 := perm_filterMap_set liveCell L.slots.val i hi (.Discarded o)
        have h2 := perm_filterMap_set awaitingCell L.slots.val i hi (.Discarded o)
        have h3 := perm_filterMap_set heldCell L.slots.val i hi (.Discarded o)
        rw [hsi] at h1 h2 h3
        simp only [liveCell, awaitingCell, heldCell, ho, Option.toList_none, Option.toList_some,
          List.nil_append, List.cons_append] at h1 h2 h3
        have hp3 : (heldOf ⟨aset L.slots i (.Discarded o)⟩).Perm (heldOf L) :=
          (List.perm_cons o.val).mp (by simpa [heldOf] using h3)
        refine ⟨⟨aset L.slots i (.Discarded o)⟩, hr, hp3.nodup_iff.mpr hw, hp3,
          fun n => mem_of_cons_perm (by simpa [liveOf] using h1) (wf_split L hw).1,
          fun n => by show n ∈ (aset L.slots i (.Discarded o)).val.filterMap awaitingCell ↔ _; rw [aset_val, h2.mem_iff]; simp [awaitingOf],
          fun x => ?_⟩
        have hm' := mem_set_live_of_live L hw hi hsi (.Discarded o) x
        rw [ho] at hm'
        simpa using hm'
      · rw [hsi] at hmatch; simp [matchesSlot] at hmatch
    · have := hno (.Live occ0) holdMem
      simp [matchesSlot, ho0] at this

/-- Releasing a discarded ordinal frees exactly its slot. -/
theorem ledger_release (L : slots.SlotLedger S) (hw : SlotsWf L) (o : Std.U64)
    (hm : o.val ∈ awaitingOf L) :
    ∃ L', slots.SlotLedger.impl.replace L (.Discarded o) .Vacant = ok (true, L') ∧ SlotsWf L' ∧
      (heldOf L').Perm ((heldOf L).erase o.val) ∧
      (∀ n, n ∈ liveOf L' ↔ n ∈ liveOf L) ∧
      (∀ n, n ∈ awaitingOf L' ↔ n ∈ awaitingOf L ∧ n ≠ o.val) ∧
      (∀ x, slots.ForwardSlot.Live x ∈ L'.slots.val ↔ slots.ForwardSlot.Live x ∈ L.slots.val) := by
  obtain ⟨oldSlot, holdMem, hlc⟩ := List.mem_filterMap.mp hm
  cases oldSlot with
  | Vacant => cases hlc
  | Live _ => cases hlc
  | Discarded d0 =>
    simp only [awaitingCell, Option.some.injEq] at hlc
    have hd0 : d0 = o := UScalar.eq_of_val_eq hlc
    subst hd0
    rcases replace_spec L (.Discarded d0) .Vacant with ⟨i, hi, hmatch, hr⟩ | ⟨hno, _⟩
    · rcases hsi : L.slots.val[i] with _ | _ | d
      · rw [hsi] at hmatch; simp [matchesSlot] at hmatch
      · rw [hsi] at hmatch; simp [matchesSlot] at hmatch
      · rw [hsi] at hmatch
        have hd : d = d0 := by simpa [matchesSlot] using hmatch
        subst hd
        have h1 := perm_filterMap_set liveCell L.slots.val i hi .Vacant
        have h2 := perm_filterMap_set awaitingCell L.slots.val i hi .Vacant
        have h3 := perm_filterMap_set heldCell L.slots.val i hi .Vacant
        rw [hsi] at h1 h2 h3
        simp only [liveCell, awaitingCell, heldCell, Option.toList_none, Option.toList_some,
          List.nil_append, List.cons_append] at h1 h2 h3
        have hp3 := perm_erase_of_cons (show (d.val :: heldOf ⟨aset L.slots i .Vacant⟩).Perm (heldOf L) by simpa [heldOf] using h3)
        refine ⟨⟨aset L.slots i .Vacant⟩, hr, hp3.nodup_iff.mpr (List.Nodup.erase _ hw), hp3,
          fun n => by show n ∈ (aset L.slots i .Vacant).val.filterMap liveCell ↔ _; rw [aset_val, h1.mem_iff]; rfl,
          fun n => mem_of_cons_perm (by simpa [awaitingOf] using h2) (wf_split L hw).2.1,
          fun x => ?_⟩
        have hm' := mem_set_live_of_vacant_or_discarded L hi (fun _ h => by rw [hsi] at h; cases h) .Vacant x
        simpa using hm'
    · have := hno (.Discarded d0) holdMem
      simp [matchesSlot] at this

theorem ledger_not_live (L : slots.SlotLedger S) (o : Std.U64) (y : slots.ForwardSlot)
    (hm : o.val ∉ liveOf L) :
    slots.SlotLedger.impl.replace L (.Live o) y = ok (false, L) := by
  rcases replace_spec L (.Live o) y with ⟨i, hi, hmatch, _⟩ | ⟨_, hr⟩
  · rcases hsi : L.slots.val[i] with _ | occ | _
    · rw [hsi] at hmatch; simp [matchesSlot] at hmatch
    · rw [hsi] at hmatch
      have ho : occ.ordinal = o := by simpa [matchesSlot] using hmatch
      exfalso; apply hm
      rw [liveOf, List.mem_filterMap]
      exact ⟨.Live occ, hsi ▸ List.getElem_mem hi, by simp [liveCell, ho]⟩
    · rw [hsi] at hmatch; simp [matchesSlot] at hmatch
  · exact hr

theorem ledger_not_awaiting (L : slots.SlotLedger S) (o : Std.U64) (y : slots.ForwardSlot)
    (hm : o.val ∉ awaitingOf L) :
    slots.SlotLedger.impl.replace L (.Discarded o) y = ok (false, L) := by
  rcases replace_spec L (.Discarded o) y with ⟨i, hi, hmatch, _⟩ | ⟨_, hr⟩
  · rcases hsi : L.slots.val[i] with _ | _ | d
    · rw [hsi] at hmatch; simp [matchesSlot] at hmatch
    · rw [hsi] at hmatch; simp [matchesSlot] at hmatch
    · rw [hsi] at hmatch
      have hd : d = o := by simpa [matchesSlot] using hmatch
      exfalso; apply hm
      rw [awaitingOf, List.mem_filterMap]
      exact ⟨.Discarded d, hsi ▸ List.getElem_mem hi, by simp [awaitingCell, hd]⟩
  · exact hr

end UpStreamerCoreProofs
