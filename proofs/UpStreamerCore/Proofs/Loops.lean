-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Common

/-!
# Bounded loops over the `n` cells of an array

Every container loop of the crate counts `index` up from its start to the const generic `n`. The
three lemmas here prove such a loop from one step lemma, for every `n`: `search_loop` finds the
first cell that satisfies a predicate, `count_loop` counts the cells that do, and `loop_inv`
carries an invariant. `slice_get` and `slice_get_mut` give the array reads and writes.
-/

set_option linter.unusedSimpArgs false

open Aeneas Aeneas.Std Result

namespace UpStreamerCoreProofs

theorem usize_saturating_add_exact (x y : Std.Usize) (h : x.val + y.val ≤ Usize.max) :
    (core.num.Usize.saturating_add x y).val = x.val + y.val := by
  have hm : Usize.max < 2 ^ UScalarTy.Usize.numBits := by scalar_tac
  simp only [core.num.Usize.saturating_add, UScalar.saturating_add]
  show (BitVec.ofNat _ (min (UScalar.max _) (x.val + y.val))).toNat = _
  rw [BitVec.toNat_ofNat, UScalar.max_USize_eq, Nat.min_eq_right h, Nat.mod_eq_of_lt (by omega)]

theorem saturating_succ {i n : Std.Usize} (h : i.val < n.val) :
    (core.num.Usize.saturating_add i 1#usize).val = i.val + 1 := by
  have hn : n.val ≤ Usize.max := by scalar_tac
  exact usize_saturating_add_exact i 1#usize (by simp; omega)

theorem usize_saturating_sub_one (x : Std.Usize) :
    (core.num.Usize.saturating_sub x 1#usize).val = x.val - 1 := by
  simp only [core.num.Usize.saturating_sub, UScalar.saturating_sub]
  have hx := x.hBounds
  show (BitVec.ofNat _ (max 0 (x.val - (1#usize : Std.Usize).val))).toNat = _
  rw [BitVec.toNat_ofNat, Nat.zero_max, Nat.mod_eq_of_lt (lt_of_le_of_lt (Nat.sub_le _ _) hx)]
  rfl

/-! ## Loops -/

/-- An invariant `P index acc` carried by a counting loop. -/
theorem loop_inv {α β : Type} {n : Std.Usize} (L : α → Std.Usize → Result β) (P : Nat → α → Prop)
    (Q : β → Prop)
    (hstep : ∀ acc (i : Std.Usize), i.val < n.val → P i.val acc →
      ∃ acc', L acc i = L acc' (core.num.Usize.saturating_add i 1#usize) ∧ P (i.val + 1) acc')
    (hdone : ∀ acc (i : Std.Usize), ¬ i.val < n.val → P i.val acc → ∃ r, L acc i = ok r ∧ Q r) :
    ∀ (k : Nat) acc (i : Std.Usize), n.val - i.val = k → P i.val acc → ∃ r, L acc i = ok r ∧ Q r := by
  intro k
  induction k with
  | zero => intro acc i hk hp; exact hdone acc i (by omega) hp
  | succ k ih =>
    intro acc i hk hp
    have hlt : i.val < n.val := by omega
    obtain ⟨acc', hL, hp'⟩ := hstep acc i hlt hp
    have hs := saturating_succ hlt
    rw [hL]
    exact ih acc' _ (by omega) (by rw [hs]; exact hp')

/-- A search returns at the first cell that satisfies `p`, or reports that none does. -/
theorem search_loop {β : Type} {n : Std.Usize} (L : Std.Usize → Result β) (p : Nat → Bool)
    (hit : Std.Usize → β) (miss : β)
    (hstep : ∀ i : Std.Usize, i.val < n.val → p i.val = false →
      L i = L (core.num.Usize.saturating_add i 1#usize))
    (hhit : ∀ i : Std.Usize, i.val < n.val → p i.val = true → L i = ok (hit i))
    (hdone : ∀ i : Std.Usize, ¬ i.val < n.val → L i = ok miss) :
    (∃ i : Std.Usize, i.val < n.val ∧ p i.val = true ∧ (∀ j < i.val, p j = false) ∧
        L 0#usize = ok (hit i)) ∨
      ((∀ j < n.val, p j = false) ∧ L 0#usize = ok miss) := by
  suffices h : ∀ (k : Nat) (i : Std.Usize), n.val - i.val = k → (∀ j < i.val, p j = false) →
      (∃ i' : Std.Usize, i'.val < n.val ∧ p i'.val = true ∧ (∀ j < i'.val, p j = false) ∧
        L i = ok (hit i')) ∨ ((∀ j < n.val, p j = false) ∧ L i = ok miss) by
    exact h _ 0#usize rfl (fun j hj => absurd hj (by simp))
  intro k
  induction k with
  | zero =>
    intro i hk hb
    exact Or.inr ⟨fun j hj => hb j (by omega), hdone i (by omega)⟩
  | succ k ih =>
    intro i hk hb
    have hlt : i.val < n.val := by omega
    cases hp : p i.val
    · have hs := saturating_succ hlt
      rw [hstep i hlt hp]
      refine ih _ (by omega) (fun j hj => ?_)
      rw [hs] at hj
      rcases Nat.lt_succ_iff_lt_or_eq.mp hj with h | h
      · exact hb j h
      · rw [h]; exact hp
    · exact Or.inl ⟨i, hlt, hp, hb, hhit i hlt hp⟩

/-- A counting loop returns the number of cells that satisfy `p`. -/
theorem count_loop {α : Type} {n : Std.Usize} (l : List α) (hl : l.length = n.val) (p : α → Bool)
    (L : Std.Usize → Std.Usize → Result Std.Usize)
    (hstep : ∀ (t i : Std.Usize) (hi : i.val < n.val),
      L t i = L (if p (l[i.val]'(by omega)) then core.num.Usize.saturating_add t 1#usize else t)
        (core.num.Usize.saturating_add i 1#usize))
    (hdone : ∀ t i : Std.Usize, ¬ i.val < n.val → L t i = ok t) :
    ∃ t, L 0#usize 0#usize = ok t ∧ t.val = l.countP p := by
  refine loop_inv (n := n) (fun t i => L t i) (fun i t => t.val = (l.take i).countP p) _ ?_ ?_
    _ 0#usize 0#usize rfl (by simp)
  · intro t i hi ht
    refine ⟨_, hstep t i hi, ?_⟩
    have hi' : i.val < l.length := by omega
    have hn : n.val ≤ Usize.max := by scalar_tac
    have hle : (l.take i.val).countP p ≤ i.val :=
      le_trans List.countP_le_length (by simp)
    rw [List.take_add_one, List.getElem?_eq_getElem hi']
    simp only [Option.toList_some, List.countP_append, List.countP_singleton]
    split
    · rw [usize_saturating_add_exact t 1#usize (by simp; omega), ht]; simp
    · rw [ht]; simp
  · intro t i hi ht
    exact ⟨t, hdone t i hi, by rw [ht, List.take_of_length_le (by omega)]⟩

/-! ## Array reads and writes -/

theorem slice_get {α : Type} {n : Std.Usize} (a : Array α n) (i : Std.Usize) :
    core.slice.Slice.get (core.slice.index.SliceIndexUsizeSlice α) (Array.to_slice a) i =
      ok (a.val[i.val]?) := by
  simp [core.slice.Slice.get, core.slice.index.Usize.get, Slice.getElem?_Usize_eq]

theorem list_set_opt_some {α : Type} : ∀ (l : List α) (i : Nat) (v : α),
    l.set_opt i (some v) = l.set i v
  | [], _, _ => rfl
  | _ :: _, 0, _ => rfl
  | hd :: tl, i + 1, v => by
    simp only [List.set_opt, Nat.add_eq_zero_iff, one_ne_zero, and_false, ↓reduceIte,
      Nat.add_sub_cancel, List.set_cons_succ]
    rw [list_set_opt_some tl i v]

/-- The array with cell `i` replaced. -/
def aset {α : Type} {n : Std.Usize} (a : Array α n) (i : Nat) (v : α) : Array α n :=
  Array.from (a.val.set i v) (by simp)

@[simp] theorem aset_val {α : Type} {n : Std.Usize} (a : Array α n) (i : Nat) (v : α) :
    (aset a i v).val = a.val.set i v := by simp [aset]

/-- A mutable borrow of a cell in bounds reads it and writes it back. -/
theorem slice_get_mut {α : Type} {n : Std.Usize} (a : Array α n) (i : Std.Usize)
    (h : i.val < a.val.length) :
    ∃ back, core.slice.Slice.get_mut (core.slice.index.SliceIndexUsizeSlice α) (Array.to_slice a) i =
        ok (some a.val[i.val], back) ∧
      ∀ v, Array.from_slice a (back (some v)) = aset a i.val v := by
  refine ⟨_, by simp [core.slice.Slice.get_mut, core.slice.index.Usize.get_mut,
    Slice.getElem?_Usize_eq, List.getElem?_eq_getElem h]; rfl, fun v => ?_⟩
  apply (Array.eq_iff _ _).mpr
  simp [Array.from_slice, list_set_opt_some]

/-- A mutable borrow past the end yields nothing and writes nothing. -/
theorem slice_get_mut_none {α : Type} {n : Std.Usize} (a : Array α n) (i : Std.Usize)
    (h : ¬ i.val < a.val.length) :
    ∃ back, core.slice.Slice.get_mut (core.slice.index.SliceIndexUsizeSlice α) (Array.to_slice a) i =
      ok (none, back) := by
  exact ⟨_, by simp [core.slice.Slice.get_mut, core.slice.index.Usize.get_mut,
    Slice.getElem?_Usize_eq, List.getElem?_eq_none (Nat.not_lt.mp h)]; rfl⟩

/-- `core::array::from_fn` with a constant closure fills the array. -/
theorem from_fn_const {α F : Type} (n : Std.Usize) (inst : core.ops.function.FnMut F Std.Usize α)
    (f : F) (v : α) (h : ∀ i, inst.call_mut f i = ok (v, f)) :
    ∃ a, core.array.from_fn n inst f = ok a ∧ a.val = List.replicate n.val v := by
  have hs := core.array.from_fn.spec n inst f (fun _ g => g = f) (fun _ x => x = v) rfl
    (by rintro i g _ rfl; rw [h i]; simp)
  obtain ⟨a, ha, hv⟩ := spec_value hs
  refine ⟨a, ha, List.ext_getElem (by simp) (fun j h1 h2 => ?_)⟩
  rw [hv j h1]; simp

end UpStreamerCoreProofs
