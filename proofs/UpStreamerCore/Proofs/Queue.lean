-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Forwarding

/-!
# Refinement of `up_streamer_core::queue` against the reservation order of `Streamer.lean`

A `ForwardQueue` with storage for `R` denotes the spec reservation order `State.owners`: its
entries in position order. `QueueWf` states the packed layout (the first `held` cells are the
entries, the rest are empty). `has_room`, `park`, `remove`, `mark_invoked` and `oldest_parked`
agree with `hasRoom`, `enqueue`, `settle`/`drop` (`owners.erase`), `invoke` and `State.parked`,
for every `R`. `PendingCarriers` connects each stored description to its open ticket. Parking
an existing owner preserves this relation and the exact value returned by `carrier`, regardless
of the supplied description.
-/

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore

namespace UpStreamerCoreProofs

variable {R : Std.Usize}

/-! ## Denotation -/

/-- The entries of a queue, in position order. -/
def entriesOf (q : queue.ForwardQueue R) : List queue.QueueEntry := q.entries.val.filterMap id

/-- Spec reservation order denoted by a queue. -/
def ownersOf (q : queue.ForwardQueue R) : List Nat := (entriesOf q).map (·.ordinal.val)

/-- `n` cells holding `xs` at the front. -/
def packed (n : Nat) (xs : List queue.QueueEntry) : List (Option queue.QueueEntry) :=
  xs.map some ++ List.replicate (n - xs.length) none

/-- Well-formed queue: packed, counted by `held`, unique ordinals, and a bound within `R`. -/
structure QueueWf (q : queue.ForwardQueue R) : Prop where
  packed : q.entries.val = packed R.val (entriesOf q)
  count : q.held.val = (entriesOf q).length
  nodup : (ownersOf q).Nodup
  bound : q.bound.val ≤ R.val

theorem packed_entries (n : Nat) (xs : List queue.QueueEntry) : (packed n xs).filterMap id = xs := by
  simp [packed, List.filterMap_append, List.filterMap_map]

theorem entries_length_le (q : queue.ForwardQueue R) : (entriesOf q).length ≤ R.val :=
  le_trans (List.length_filterMap_le _ _) (by simp)

theorem packed_get (n : Nat) (xs : List queue.QueueEntry) (i : Nat) (h : i < xs.length) :
    (packed n xs)[i]? = some (some xs[i]) := by
  unfold packed
  rw [List.getElem?_append_left (by simpa using h)]
  simp [List.getElem?_eq_getElem h]

theorem packed_get_none (n : Nat) (xs : List queue.QueueEntry) (i : Nat) (h : xs.length ≤ i) :
    ((packed n xs)[i]?).join = none := by
  unfold packed
  rw [List.getElem?_append_right (by simpa using h)]
  rw [List.getElem?_replicate]
  split <;> rfl

/-! ## Searching -/

/-- The ordinal of a cell. -/
def cellHolds (l : List (Option queue.QueueEntry)) (o : Std.U64) (i : Nat) : Bool :=
  (l[i]?.join).any (fun e => decide (e.ordinal = o))

theorem position_spec (q : queue.ForwardQueue R) (o : Std.U64) :
    (∃ i : Std.Usize, i.val < R.val ∧ cellHolds q.entries.val o i.val = true ∧
        (∀ j < i.val, cellHolds q.entries.val o j = false) ∧
        queue.ForwardQueue.impl.position q o = ok (some i)) ∨
      ((∀ j < R.val, cellHolds q.entries.val o j = false) ∧
        queue.ForwardQueue.impl.position q o = ok none) := by
  have hlen : q.entries.val.length = R.val := by simp
  have hgo : ∀ i : Std.Usize, i.val < R.val → queue.ForwardQueue.impl.position_loop q o i =
      if cellHolds q.entries.val o i.val then ok (some i)
      else queue.ForwardQueue.impl.position_loop q o (core.num.Usize.saturating_add i 1#usize) := by
    intro i hi
    have hi' : i < R := by scalar_tac
    unfold queue.ForwardQueue.impl.position_loop
    conv_lhs => rw [loop.eq_1]
    simp only [queue.ForwardQueue.impl.position_loop.body, hi', ite_true, lift, bind_ok, slice_get,
      cellHolds]
    rcases q.entries.val[i.val]? with _ | _ | e
    · simp
    · simp
    · by_cases h : e.ordinal = o <;> simp [h]
  exact search_loop (n := R) (queue.ForwardQueue.impl.position_loop q o)
    (cellHolds q.entries.val o) some none
    (fun i hi hp => by rw [hgo i hi, hp]; rfl) (fun i hi hp => by rw [hgo i hi, hp]; rfl)
    (fun i hi => by
      have hi' : ¬ i < R := by scalar_tac
      unfold queue.ForwardQueue.impl.position_loop
      rw [loop.eq_1]
      simp [queue.ForwardQueue.impl.position_loop.body, hi'])

/-- On a well-formed queue `position` finds the entry that names `o`, if there is one. -/
theorem position_wf (q : queue.ForwardQueue R) (hw : QueueWf q) (o : Std.U64) :
    (∃ i : Std.Usize, ∃ h : i.val < (entriesOf q).length, (entriesOf q)[i.val].ordinal = o ∧
        (∀ j (hj : j < i.val), ((entriesOf q)[j]'(by omega)).ordinal ≠ o) ∧
        queue.ForwardQueue.impl.position q o = ok (some i)) ∨
      (o.val ∉ ownersOf q ∧ queue.ForwardQueue.impl.position q o = ok none) := by
  have hc : ∀ i (h : i < (entriesOf q).length), cellHolds q.entries.val o i =
      decide ((entriesOf q)[i].ordinal = o) := by
    intro i h; unfold cellHolds; rw [hw.packed, packed_get _ _ _ h]; rfl
  rcases position_spec q o with ⟨i, hi, hp, hb, h⟩ | ⟨hno, h⟩
  · have hlt : i.val < (entriesOf q).length := by
      by_contra hge
      unfold cellHolds at hp
      rw [hw.packed, packed_get_none _ _ _ (Nat.not_lt.mp hge)] at hp
      cases hp
    refine Or.inl ⟨i, hlt, by simpa [hc _ hlt] using hp, fun j hj => ?_, h⟩
    have := hb j hj
    rw [hc _ (by omega)] at this
    simpa using this
  · refine Or.inr ⟨fun hm => ?_, h⟩
    obtain ⟨e, he, heq⟩ := List.mem_map.mp hm
    obtain ⟨j, hj, hje⟩ := List.getElem_of_mem he
    have := hno j (lt_of_lt_of_le hj (entries_length_le q))
    rw [hc j hj, hje, UScalar.eq_of_val_eq heq] at this
    simp at this

/-! ## Queries -/

theorem ForwardQueue_len_spec (q : queue.ForwardQueue R) (hw : QueueWf q) (s : State)
    (h : ownersOf q = s.owners) :
    ∃ n, queue.ForwardQueue.impl.len q = ok n ∧ n.val = s.owners.length :=
  ⟨q.held, rfl, by rw [hw.count, ← h, ownersOf, List.length_map]⟩

theorem ForwardQueue_is_empty_spec (q : queue.ForwardQueue R) (hw : QueueWf q) (s : State)
    (h : ownersOf q = s.owners) :
    queue.ForwardQueue.impl.is_empty q = ok s.owners.isEmpty := by
  have hl : q.held.val = s.owners.length := by rw [hw.count, ← h, ownersOf, List.length_map]
  unfold queue.ForwardQueue.impl.is_empty
  congr 1
  rw [Bool.eq_iff_iff, decide_eq_true_eq, List.isEmpty_iff, ← List.length_eq_zero_iff, ← hl]
  exact ⟨fun e => by rw [e]; rfl, fun e => UScalar.eq_of_val_eq (by simpa using e)⟩

theorem ForwardQueue_contains_spec (q : queue.ForwardQueue R) (hw : QueueWf q) (s : State)
    (h : ownersOf q = s.owners) (i : Std.U64) :
    queue.ForwardQueue.impl.contains q i = ok (s.owners.contains i.val) := by
  unfold queue.ForwardQueue.impl.contains
  rcases position_wf q hw i with ⟨j, hj, he, _, hp⟩ | ⟨hno, hp⟩
  · have hm : i.val ∈ s.owners := by
      rw [← h, ← he]; exact List.mem_map_of_mem (List.getElem_mem hj)
    simp [hp, hm]
  · rw [h] at hno
    simp [hp, hno]

theorem ForwardQueue_has_room_spec (q : queue.ForwardQueue R) (hw : QueueWf q) (r : Route)
    (s : State) (h : ownersOf q = s.owners) (hb : q.bound.val = r.slots) (i : Std.U64) :
    queue.ForwardQueue.impl.has_room q i = ok (hasRoom r s i.val) := by
  have hl : q.held.val = s.owners.length := by rw [hw.count, ← h, ownersOf, List.length_map]
  unfold queue.ForwardQueue.impl.has_room hasRoom
  rw [ForwardQueue_contains_spec q hw s h]
  cases s.owners.contains i.val <;> simp [UScalar.lt_equiv, hl, hb]

theorem ForwardQueue_retention_spec (q : queue.ForwardQueue R) (r : Route)
    (hb : q.bound.val = r.slots) :
    ∃ n, queue.ForwardQueue.impl.retention q = ok n ∧ n.val = r.slots := ⟨q.bound, rfl, hb⟩

/-- The entry held by `i`. -/
def heldBy (q : queue.ForwardQueue R) (i : Std.U64) : Option queue.QueueEntry :=
  (entriesOf q).find? (fun x => decide (x.ordinal = i))

theorem heldBy_cases {R : Std.Usize} (q : queue.ForwardQueue R) (i : Std.U64) :
    (∃ e ∈ entriesOf q, e.ordinal = i ∧ heldBy q i = some e) ∨
      (i.val ∉ ownersOf q ∧ heldBy q i = none) := by
  unfold heldBy
  rcases h : (entriesOf q).find? (fun x => decide (x.ordinal = i)) with _ | e
  · refine Or.inr ⟨fun hm => ?_, h⟩
    obtain ⟨e, he, hv⟩ := List.mem_map.mp hm
    exact List.find?_eq_none.mp h e he (by simpa using UScalar.eq_of_val_eq hv)
  · exact Or.inl ⟨e, List.mem_of_find?_eq_some h, by simpa using List.find?_some h, h⟩

/-- Every held description matches the frame on its pending spec ticket. -/
def PendingCarriers (r : Route) (q : queue.ForwardQueue R)
    (s : State) : Prop :=
  ∀ e ∈ entriesOf q, ∃ t, s.pending e.ordinal.val = some t ∧ CarrierMatches r t.frame e.frame

/-- Only fresh owners receive the argument. Retry keeps the whole stored carrier. -/
def parkFrame (q : queue.ForwardQueue R) (i : Std.U64) (c : carrier.OpaqueCarrier) :=
  ((heldBy q i).map (·.frame)).getD c

theorem parkFrame_fresh (q : queue.ForwardQueue R) (i : Std.U64) (c : carrier.OpaqueCarrier)
    (hf : i.val ∉ ownersOf q) : parkFrame q i c = c := by
  rcases heldBy_cases q i with ⟨e, he, rfl, _⟩ | ⟨_, hn⟩
  · exact absurd (List.mem_map_of_mem he) hf
  · simp [parkFrame, hn]

theorem find_at {α : Type} (l : List α) (p : α → Bool) (i : Nat) (h : i < l.length)
    (hp : p l[i] = true) (hb : ∀ j (hj : j < i), p (l[j]'(by omega)) = false) :
    l.find? p = some l[i] := by
  induction l generalizing i with
  | nil => simp at h
  | cons x l ih =>
    cases i with
    | zero => simp at hp; simp [hp]
    | succ i =>
      have h0 : p x = false := hb 0 (by omega)
      rw [List.find?_cons, h0]
      exact ih i (by simpa using h) (by simpa using hp) (fun j hj => by simpa using hb (j + 1) (by omega))

theorem entry_eq (q : queue.ForwardQueue R) (hw : QueueWf q) (i : Std.U64) :
    queue.ForwardQueue.impl.entry q i = ok (heldBy q i) := by
  unfold queue.ForwardQueue.impl.entry heldBy
  rcases position_wf q hw i with ⟨j, hj, he, hb, hp⟩ | ⟨hno, hp⟩
  · rw [find_at _ _ j.val hj (by simpa using he) (fun k hk => by simpa using hb k hk)]
    have hg : q.entries.val[j.val]? = some (some (entriesOf q)[j.val]) := by
      conv_lhs => rw [hw.packed]
      exact packed_get _ _ _ hj
    simp only [hp, bind_ok, lift, slice_get, hg]
  · have : (entriesOf q).find? (fun x => decide (x.ordinal = i)) = none := by
      rw [List.find?_eq_none]
      intro e he hx
      exact hno (by rw [← of_decide_eq_true hx]; exact List.mem_map_of_mem he)
    simp [hp, this]

theorem ForwardQueue_stage_spec (q : queue.ForwardQueue R) (hw : QueueWf q) (i : Std.U64) :
    queue.ForwardQueue.impl.stage q i = ok ((heldBy q i).map (·.stage)) := by
  unfold queue.ForwardQueue.impl.stage
  rw [entry_eq q hw]; cases heldBy q i <;> simp

theorem ForwardQueue_carrier_spec (q : queue.ForwardQueue R) (hw : QueueWf q) (i : Std.U64) :
    queue.ForwardQueue.impl.carrier q i = ok ((heldBy q i).map (·.frame)) := by
  unfold queue.ForwardQueue.impl.carrier
  rw [entry_eq q hw]; cases heldBy q i <;> simp

/-! ## Construction -/

theorem ForwardQueue_new_spec (R n : Std.Usize) :
    ∃ v, queue.ForwardQueue.impl.new R n = ok v ∧
      (n.val ≤ R.val → ∃ q, v = .Ok q ∧ entriesOf q = [] ∧ QueueWf q ∧ q.bound = n) ∧
      (R.val < n.val → v = .Err .RetentionExceedsStorage) := by
  unfold queue.ForwardQueue.impl.new
  by_cases h : R.val < n.val
  · have : n > R := by scalar_tac
    exact ⟨_, by simp only [this, ite_true], fun h' => absurd h' (by omega), fun _ => rfl⟩
  · have hn : ¬ n > R := by scalar_tac
    obtain ⟨a, ha, hv⟩ := from_fn_const R
      (queue.ForwardQueue.new.closure.Insts.CoreOpsFunctionFnMutTupleUsizeOptionQueueEntry R) () none
      (fun _ => rfl)
    have he : a.val.filterMap id = [] := by rw [hv]; simp
    refine ⟨.Ok ⟨a, 0#usize, n⟩, by simp only [hn, ite_false, ha, bind_ok],
      fun hle => ⟨_, rfl, he, ?_, rfl⟩,
      fun h' => absurd h' h⟩
    refine ⟨?_, ?_, ?_, hle⟩
    · show a.val = packed R.val (a.val.filterMap id)
      rw [he, hv]; simp [packed]
    · show 0 = (a.val.filterMap id).length
      rw [he]; rfl
    · show ((a.val.filterMap id).map _).Nodup
      rw [he]; simp

/-! ## Eviction candidate -/

/-- Whether an entry is parked. -/
def isParkedEntry (x : queue.QueueEntry) : Bool :=
  match x.stage with
  | .Parked => true
  | _ => false

theorem oldest_parked_search (q : queue.ForwardQueue R) :
    (∃ i : Std.Usize, i.val < R.val ∧ (∀ j < i.val, (q.entries.val[j]?.join).any isParkedEntry = false) ∧
        ∃ e, q.entries.val[i.val]? = some (some e) ∧ isParkedEntry e = true ∧
          queue.ForwardQueue.impl.oldest_parked q = ok (some e.ordinal)) ∨
      ((∀ j < R.val, (q.entries.val[j]?.join).any isParkedEntry = false) ∧
        queue.ForwardQueue.impl.oldest_parked q = ok none) := by
  have hgo : ∀ i : Std.Usize, i.val < R.val → queue.ForwardQueue.impl.oldest_parked_loop q i =
      if (q.entries.val[i.val]?.join).any isParkedEntry then
        ok ((q.entries.val[i.val]?.join).map (·.ordinal))
      else queue.ForwardQueue.impl.oldest_parked_loop q (core.num.Usize.saturating_add i 1#usize) := by
    intro i hi
    have hi' : i < R := by scalar_tac
    unfold queue.ForwardQueue.impl.oldest_parked_loop
    conv_lhs => rw [loop.eq_1]
    simp only [queue.ForwardQueue.impl.oldest_parked_loop.body, hi', ite_true, lift, bind_ok, slice_get]
    rcases q.entries.val[i.val]? with _ | _ | ⟨o, st, fr⟩
    · simp
    · simp
    · cases st <;> simp [isParkedEntry]
  rcases search_loop (n := R) (queue.ForwardQueue.impl.oldest_parked_loop q)
      (fun i => (q.entries.val[i]?.join).any isParkedEntry)
      (fun i => (q.entries.val[i.val]?.join).map (·.ordinal)) none
      (fun i hi hp => by rw [hgo i hi, hp]; rfl) (fun i hi hp => by rw [hgo i hi, hp]; rfl)
      (fun i hi => by
        have hi' : ¬ i < R := by scalar_tac
        unfold queue.ForwardQueue.impl.oldest_parked_loop
        rw [loop.eq_1]
        simp [queue.ForwardQueue.impl.oldest_parked_loop.body, hi']) with
    ⟨i, hi, hp, hb, h⟩ | h
  · refine Or.inl ⟨i, hi, hb, ?_⟩
    rcases hg : q.entries.val[i.val]? with _ | _ | e <;> simp only [hg] at hp h
    · cases hp
    · cases hp
    · exact ⟨e, rfl, hp, h⟩
  · exact Or.inr h

theorem ForwardQueue_oldest_parked_eq (q : queue.ForwardQueue R) (hw : QueueWf q) :
    queue.ForwardQueue.impl.oldest_parked q =
      ok (((entriesOf q).find? isParkedEntry).map (·.ordinal)) := by
  have hc : ∀ i (h : i < (entriesOf q).length), (q.entries.val[i]?.join).any isParkedEntry =
      isParkedEntry (entriesOf q)[i] := by
    intro i h; conv_lhs => rw [hw.packed]
    rw [packed_get _ _ _ h]; rfl
  rcases oldest_parked_search q with ⟨i, _, hb, e, hg, hp, h⟩ | ⟨hno, h⟩
  · have hlt : i.val < (entriesOf q).length := by
      by_contra hge
      have := packed_get_none R.val (entriesOf q) i.val (Nat.not_lt.mp hge)
      rw [← hw.packed, hg] at this; cases this
    have he : (entriesOf q)[i.val] = e := by
      have := packed_get R.val (entriesOf q) i.val hlt
      rw [← hw.packed, hg] at this; simpa using this.symm
    rw [h, find_at _ _ i.val hlt (by rw [he]; exact hp)
      (fun j hj => by rw [← hc j (by omega)]; exact hb j hj), he]
    rfl
  · have : (entriesOf q).find? isParkedEntry = none := by
      rw [List.find?_eq_none]
      intro e he hx
      obtain ⟨j, hj, hje⟩ := List.getElem_of_mem he
      have := hno j (lt_of_lt_of_le hj (entries_length_le q))
      rw [hc j hj, hje, hx] at this; cases this
    rw [h, this]; rfl

/-- Every retained entry carries the stage of its spec ticket. -/
def StagesMatch (q : queue.ForwardQueue R) (s : State) : Prop :=
  ∀ e ∈ entriesOf q, (s.pending e.ordinal.val).map (·.stage) = some (absStage e.stage)

theorem find_parked (xs : List queue.QueueEntry) (s : State)
    (h : ∀ e ∈ xs, (s.pending e.ordinal.val).map (·.stage) = some (absStage e.stage)) :
    (xs.find? isParkedEntry).map (·.ordinal.val) =
      ((xs.map (·.ordinal.val)).filter fun i => (s.pending i).any (·.stage == .parked)).head? := by
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    have hx := h x (by simp)
    have hrest := ih (fun e he => h e (by simp [he]))
    have key : (s.pending x.ordinal.val).any (·.stage == .parked) = isParkedEntry x := by
      cases hp : s.pending x.ordinal.val with
      | none => rw [hp] at hx; cases hx
      | some t =>
        rw [hp] at hx
        simp only [Option.map_some, Option.some.injEq] at hx
        obtain ⟨o, st, fr⟩ := x
        cases st <;> simp_all [absStage, isParkedEntry]
    simp only [List.find?_cons, List.map_cons, List.filter_cons, key]
    cases isParkedEntry x <;> simp [hrest]

theorem ForwardQueue_oldest_parked_spec (q : queue.ForwardQueue R) (hw : QueueWf q) (s : State)
    (h : ownersOf q = s.owners) (hs : StagesMatch q s) :
    ∃ o, queue.ForwardQueue.impl.oldest_parked q = ok o ∧ o.map (·.val) = s.parked.head? := by
  refine ⟨_, ForwardQueue_oldest_parked_eq q hw, ?_⟩
  unfold State.parked
  rw [← h, ownersOf, ← find_parked _ s hs, Option.map_map]
  rfl

/-! ## Closing a gap -/

theorem list_set_opt_none {α : Type} : ∀ (l : List α) (i : Nat),
    l.set_opt i none = l
  | [], _ => rfl
  | _ :: _, 0 => rfl
  | _ :: tl, i + 1 => by
    simp only [List.set_opt, Nat.add_eq_zero_iff, one_ne_zero, and_false, ↓reduceIte,
      Nat.add_sub_cancel]
    rw [list_set_opt_none tl i]

theorem take_entry_eq (a : Array (Option queue.QueueEntry) R) (i : Std.Usize) :
    queue.take_entry a i =
      ok (a.val[i.val]?.join, if i.val < R.val then aset a i.val none else a) := by
  unfold queue.take_entry
  by_cases hi : i.val < R.val
  · have hlen : i.val < a.val.length := by simpa using hi
    obtain ⟨back, hg, hb⟩ := slice_get_mut a i hlen
    simp [lift, Array.to_slice_mut, hg, core.option.Option.take, hb, hi]
  · have hge : a.val.length ≤ i.val := by simp; omega
    have hnone : a.val[i.val]? = none := List.getElem?_eq_none hge
    have hback : Array.from_slice a (a.to_slice.set_opt i none) = a := by
      apply (Array.eq_iff _ _).mpr
      simp [Array.from_slice, Slice.set_opt, list_set_opt_none]
    simp [lift, Array.to_slice_mut, core.slice.Slice.get_mut, core.slice.index.Usize.get_mut,
      Slice.getElem?_Usize_eq, hi, hback]

theorem put_entry_eq (a : Array (Option queue.QueueEntry) R) (i : Std.Usize) (h : i.val < R.val)
    (v : Option queue.QueueEntry) : queue.put_entry a i v = ok (aset a i.val v) := by
  unfold queue.put_entry
  obtain ⟨back, hg, hb⟩ := slice_get_mut a i (by simpa using h)
  simp [lift, Array.to_slice_mut, hg, hb]

/-- `close_gap` moves every cell after the gap one position forward and empties the last. It never
reads cell `g` itself, so it agrees whether or not cell `g` was already cleared. -/
theorem close_gap_cells (q : queue.ForwardQueue R) (g : Std.Usize) :
    ∃ q', queue.ForwardQueue.impl.close_gap q g = ok q' ∧ q'.bound = q.bound ∧
      q'.held.val = q.held.val - 1 ∧
      ∀ j < R.val, q'.entries.val[j]? =
        some (if j < g.val then (q.entries.val[j]?).join else (q.entries.val[j + 1]?).join) := by
  have hlen : ∀ a : Array (Option queue.QueueEntry) R, a.val.length = R.val := fun a => by simp
  obtain ⟨q1, h1, hb, hh, hc⟩ : ∃ q1, queue.ForwardQueue.impl.close_gap_loop q g = ok q1 ∧
      q1.bound = q.bound ∧ q1.held = q.held ∧ ∀ j < R.val, q1.entries.val[j]? =
        some (if j < g.val then (q.entries.val[j]?).join else (q.entries.val[j + 1]?).join) := by
    refine loop_inv (n := R) (fun q1 i => queue.ForwardQueue.impl.close_gap_loop q1 i)
      (fun i q1 => q1.bound = q.bound ∧ q1.held = q.held ∧ g.val ≤ i ∧ ∀ j < R.val,
        (j < g.val → q1.entries.val[j]? = some (q.entries.val[j]?.join)) ∧
        (g.val ≤ j → j < i → q1.entries.val[j]? = some (q.entries.val[j + 1]?.join)) ∧
        (i < j → q1.entries.val[j]? = some (q.entries.val[j]?.join))) _ ?_ ?_ _ q g rfl ?_
    · rintro q1 i hi ⟨hb, hh, hge, hc⟩
      have hi' : i < R := by scalar_tac
      have hs := saturating_succ hi
      let next := core.num.Usize.saturating_add i 1#usize
      let a0 := if next.val < R.val then aset q1.entries next.val none else q1.entries
      let moved := q1.entries.val[next.val]?.join
      refine ⟨{ q1 with entries := aset a0 i.val moved }, ?_, hb, hh, by omega, fun j hj => ?_⟩
      · have hbody : queue.ForwardQueue.impl.close_gap_loop.body q1 i = ok (.cont
            ({ q1 with entries := aset a0 i.val moved }, next)) := by
          simp only [queue.ForwardQueue.impl.close_gap_loop.body, hi', ite_true, lift, bind_ok,
            take_entry_eq, put_entry_eq _ _ hi]
          rfl
        unfold queue.ForwardQueue.impl.close_gap_loop
        conv_lhs => rw [loop.eq_1]
        simp only [hbody, bind_ok]
        rfl
      · have hmoved : moved = q.entries.val[i.val + 1]?.join := by
          show q1.entries.val[next.val]?.join = _
          rw [hs]
          by_cases hn : i.val + 1 < R.val
          · rw [(hc (i.val + 1) hn).2.2 (by omega)]; rfl
          · rw [List.getElem?_eq_none (by rw [hlen]; omega),
                List.getElem?_eq_none (by rw [hlen]; omega)]
        have ha0 : ∀ k, k ≠ i.val + 1 → a0.val[k]? = q1.entries.val[k]? := by
          intro k hne
          show (if next.val < R.val then aset q1.entries next.val none else q1.entries).val[k]? = _
          split
          · have hne' : next.val ≠ k := by rw [hs]; exact fun e => hne e.symm
            simp [aset_val, hne']
          · rfl
        refine ⟨fun h1 => ?_, fun h1 h2 => ?_, fun h1 => ?_⟩
        · have hne1 : i.val ≠ j := by omega
          have hne2 : j ≠ i.val + 1 := by omega
          simp only [aset_val, List.getElem?_set, hne1, ite_false]
          rw [ha0 j hne2, (hc j hj).1 h1]
        · by_cases hij : i.val = j
          · subst hij
            simp only [aset_val, List.getElem?_set, ite_true, hlen, hi, hmoved]
          · have hne2 : j ≠ i.val + 1 := by omega
            simp only [aset_val, List.getElem?_set, hij, ite_false]
            rw [ha0 j hne2, (hc j hj).2.1 h1 (by omega)]
        · have hne1 : i.val ≠ j := by omega
          have hne2 : j ≠ i.val + 1 := by omega
          simp only [aset_val, List.getElem?_set, hne1, ite_false]
          rw [ha0 j hne2, (hc j hj).2.2 (by omega)]
    · rintro q1 i hi ⟨hb, hh, _, hc⟩
      have hi' : ¬ i < R := by scalar_tac
      refine ⟨q1, ?_, hb, hh, fun j hj => ?_⟩
      · unfold queue.ForwardQueue.impl.close_gap_loop
        rw [loop.eq_1]
        simp [queue.ForwardQueue.impl.close_gap_loop.body, hi']
      · by_cases h1 : j < g.val
        · simp only [h1, ite_true]; exact (hc j hj).1 h1
        · simp only [h1, ite_false]; exact (hc j hj).2.1 (by omega) (by omega)
    · refine ⟨rfl, rfl, le_refl _, fun j hj => ⟨?_, ?_, ?_⟩⟩
      · intro _; rw [List.getElem?_eq_getElem (by rw [hlen]; exact hj)]; rfl
      · intro h1 h2; omega
      · intro _; rw [List.getElem?_eq_getElem (by rw [hlen]; exact hj)]; rfl
  refine ⟨{ q1 with held := core.num.Usize.saturating_sub q1.held 1#usize },
    by simp [queue.ForwardQueue.impl.close_gap, h1, lift], hb, ?_, hc⟩
  show (core.num.Usize.saturating_sub q1.held 1#usize).val = _
  rw [usize_saturating_sub_one, hh]

theorem packed_eraseIdx (n : Nat) (xs : List queue.QueueEntry) (g : Nat) (hg : g < xs.length)
    (hx : xs.length ≤ n) (l : List (Option queue.QueueEntry)) (hl : l.length = n)
    (hc : ∀ j < n, l[j]? = some (if j < g then ((packed n xs)[j]?).join
      else ((packed n xs)[j + 1]?).join)) :
    l = packed n (xs.eraseIdx g) := by
  have he : (xs.eraseIdx g).length = xs.length - 1 := List.length_eraseIdx_of_lt hg
  apply List.ext_getElem?
  intro j
  by_cases hj : j < n
  · rw [hc j hj]
    have hp : ∀ (ys : List queue.QueueEntry), ys.length ≤ n → ∀ k < n,
        (packed n ys)[k]? = some (ys[k]?) := by
      intro ys hy k hk
      by_cases h : k < ys.length
      · rw [packed_get _ _ _ h, List.getElem?_eq_getElem h]
      · unfold packed
        rw [List.getElem?_append_right (by simpa using h), List.getElem?_eq_none (Nat.not_lt.mp h),
          List.getElem?_replicate]
        simp; omega
    rw [hp (xs.eraseIdx g) (by omega) j hj, List.getElem?_eraseIdx]
    congr 1
    split
    · rw [hp xs hx j hj]; rfl
    · by_cases h : j + 1 < n
      · rw [hp xs hx _ h]; rfl
      · rw [packed_get_none _ _ _ (by omega), List.getElem?_eq_none (by omega)]
  · rw [List.getElem?_eq_none (by omega), List.getElem?_eq_none (by simp [packed]; omega)]

theorem eraseIdx_eq_filter (xs : List queue.QueueEntry) (g : Nat) (hg : g < xs.length) (o : Std.U64)
    (ho : xs[g].ordinal = o) (hn : (xs.map (·.ordinal.val)).Nodup) :
    xs.eraseIdx g = xs.filter (fun e => e.ordinal != o) := by
  induction xs generalizing g with
  | nil => simp at hg
  | cons x xs ih =>
    simp only [List.map_cons, List.nodup_cons, List.mem_map, not_exists, not_and] at hn
    cases g with
    | zero =>
      have hx : x.ordinal = o := ho
      have : (x.ordinal != o) = false := by simp [hx]
      rw [List.eraseIdx_cons_zero, List.filter_cons, this]
      symm
      simp only [Bool.false_eq_true, ite_false]
      apply List.filter_eq_self.mpr
      intro e he
      have : e.ordinal ≠ o := fun h => hn.1 e he (by rw [h, hx])
      simpa using this
    | succ g =>
      have hg' : g < xs.length := by simpa using hg
      have ho' : xs[g].ordinal = o := by simpa using ho
      have hx : x.ordinal ≠ o := fun h => hn.1 xs[g] (List.getElem_mem hg') (by rw [ho', h])
      have : (x.ordinal != o) = true := by simpa using hx
      rw [List.eraseIdx_cons_succ, List.filter_cons, this, ih g hg' ho' hn.2]
      rfl

theorem filter_ordinals (xs : List queue.QueueEntry) (i : Std.U64) :
    (xs.filter fun e => e.ordinal != i).map (·.ordinal.val) =
      (xs.map (·.ordinal.val)).filter (· != i.val) := by
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    simp only [List.filter_cons, List.map_cons]
    by_cases hx : x.ordinal = i
    · simp [hx, ih]
    · have : (x.ordinal.val != i.val) = true := by
        simpa using fun e => hx (UScalar.eq_of_val_eq e)
      simp [hx, this, ih]

theorem erase_eq_filter' (l : List Nat) (a : Nat) (h : l.Nodup) :
    l.erase a = l.filter (· != a) := by
  rw [List.Nodup.erase_eq_filter h]

/-- Removing the entry that names `o` from a well-formed queue. -/
theorem close_gap_wf (q : queue.ForwardQueue R) (hw : QueueWf q) (g : Std.Usize)
    (hg : g.val < (entriesOf q).length) (o : Std.U64) (ho : (entriesOf q)[g.val].ordinal = o) :
    ∃ q', queue.ForwardQueue.impl.close_gap q g = ok q' ∧ QueueWf q' ∧ q'.bound = q.bound ∧
      entriesOf q' = (entriesOf q).filter (fun e => e.ordinal != o) ∧
      ownersOf q' = (ownersOf q).erase o.val ∧ (entriesOf q').length + 1 = (entriesOf q).length := by
  have hle := entries_length_le q
  obtain ⟨q', h, hb, hh, hc⟩ := close_gap_cells q g
  have hv : q'.entries.val = packed R.val ((entriesOf q).eraseIdx g.val) := by
    refine packed_eraseIdx R.val (entriesOf q) g.val hg hle _ (by simp) (fun j hj => ?_)
    rw [← hw.packed]; exact hc j hj
  have he : entriesOf q' = (entriesOf q).eraseIdx g.val := by
    show q'.entries.val.filterMap id = _
    rw [hv, packed_entries]
  have hf := eraseIdx_eq_filter (entriesOf q) g.val hg o ho hw.nodup
  have hown : ownersOf q' = (ownersOf q).erase o.val := by
    unfold ownersOf
    rw [he, hf, filter_ordinals]
    exact (erase_eq_filter' _ _ hw.nodup).symm
  have hl : (entriesOf q').length = (entriesOf q).length - 1 := by
    rw [he, List.length_eraseIdx_of_lt hg]
  refine ⟨q', h, ⟨by rw [he]; exact hv, by rw [hh, hw.count, hl], ?_, by rw [hb]; exact hw.bound⟩,
    hb, by rw [he, hf], hown, by omega⟩
  rw [hown]; exact List.Nodup.erase _ hw.nodup

/-! ## Park, remove and invoke -/

/-- Appending one entry behind the last one. -/
theorem append_wf (q : queue.ForwardQueue R) (hw : QueueWf q) (hroom : (entriesOf q).length < R.val)
    (e : queue.QueueEntry) (hfresh : e.ordinal.val ∉ ownersOf q) (n : Std.Usize)
    (hn : n.val = (entriesOf q).length + 1) :
    QueueWf ⟨aset q.entries q.held.val (some e), n, q.bound⟩ ∧
      entriesOf ⟨aset q.entries q.held.val (some e), n, q.bound⟩ = entriesOf q ++ [e] := by
  have hv : (aset q.entries q.held.val (some e)).val = packed R.val (entriesOf q ++ [e]) := by
    rw [aset_val]
    conv_lhs => rw [hw.packed, hw.count]
    unfold packed
    rw [List.set_append_right _ _ (by simp), List.length_map, Nat.sub_self,
      show R.val - (entriesOf q).length = (R.val - (entriesOf q ++ [e]).length) + 1 by simp; omega,
      List.replicate_succ]
    simp
  have he : entriesOf ⟨aset q.entries q.held.val (some e), n, q.bound⟩ = entriesOf q ++ [e] := by
    show (aset q.entries q.held.val (some e)).val.filterMap id = _
    rw [hv, packed_entries]
  refine ⟨⟨by rw [he]; exact hv, by rw [he]; simpa using hn, ?_, hw.bound⟩, he⟩
  unfold ownersOf
  rw [he, List.map_append]
  exact List.Nodup.append hw.nodup (List.nodup_singleton _) (by simpa [ownersOf] using hfresh)

/-- Spec reservation result of parking `i` when the route has room. -/
theorem ForwardQueue_park_spec (q : queue.ForwardQueue R) (hw : QueueWf q) (r : Route) (s : State)
    (h : ownersOf q = s.owners) (hb : q.bound.val = r.slots) (hret : s.owners.length ≤ r.slots)
    (i : Std.U64) (c : carrier.OpaqueCarrier) :
    ∃ res q', queue.ForwardQueue.impl.park q i c = ok (res, q') ∧
      (hasRoom r s i.val = true →
        res = .Ok () ∧ ownersOf q' = s.owners.erase i.val ++ [i.val] ∧ QueueWf q' ∧
          q'.bound = q.bound ∧
          entriesOf q' = (entriesOf q).filter (fun e => e.ordinal != i) ++
            [⟨i, .Parked, parkFrame q i c⟩]) ∧
      (hasRoom r s i.val = false → res = .Err .Full ∧ q' = q) := by
  have hl : q.held.val = s.owners.length := by rw [hw.count, ← h, ownersOf, List.length_map]
  have hlen : (entriesOf q).length = s.owners.length := by rw [← hl, hw.count]
  have hbR := hw.bound
  have hR : R.val ≤ Usize.max := by scalar_tac
  unfold queue.ForwardQueue.impl.park
  rcases position_wf q hw i with ⟨g, hg, ho, hbefore, hp⟩ | ⟨hno, hp⟩
  · have hm : i.val ∈ s.owners := by
      rw [← h, ← ho]; exact List.mem_map_of_mem (List.getElem_mem hg)
    have hroom : hasRoom r s i.val = true := by simp [hasRoom, hm]
    have hgR : g.val < R.val := lt_of_lt_of_le hg (entries_length_le q)
    have hget := packed_get R.val (entriesOf q) g.val hg
    rw [← hw.packed] at hget
    let q0 : queue.ForwardQueue R := { q with entries := aset q.entries g.val none }
    obtain ⟨q1, hc0, hb1, hh1, hcells0⟩ := close_gap_cells q0 g
    have hcells : ∀ j < R.val, q1.entries.val[j]? =
        some (if j < g.val then (q.entries.val[j]?).join else (q.entries.val[j + 1]?).join) := by
      intro j hj
      rw [hcells0 j hj]
      by_cases hlt : j < g.val
      · have hne : ¬ g.val = j := by omega
        simp [q0, aset_val, hlt, hne]
      · have hne : ¬ g.val = j + 1 := by omega
        simp [q0, aset_val, hlt, hne]
    have hle := entries_length_le q
    have hv : q1.entries.val = packed R.val ((entriesOf q).eraseIdx g.val) := by
      refine packed_eraseIdx R.val (entriesOf q) g.val hg hle _ (by simp) (fun j hj => ?_)
      rw [← hw.packed]; exact hcells j hj
    have he1 : entriesOf q1 = (entriesOf q).filter (fun e => e.ordinal != i) := by
      have : entriesOf q1 = (entriesOf q).eraseIdx g.val := by
        show q1.entries.val.filterMap id = _; rw [hv, packed_entries]
      rw [this, eraseIdx_eq_filter (entriesOf q) g.val hg i ho hw.nodup]
    have ho1 : ownersOf q1 = (ownersOf q).erase i.val := by
      unfold ownersOf
      rw [he1, filter_ordinals]
      exact (erase_eq_filter' _ _ hw.nodup).symm
    have hl1 : (entriesOf q1).length + 1 = (entriesOf q).length := by
      have : entriesOf q1 = (entriesOf q).eraseIdx g.val := by
        show q1.entries.val.filterMap id = _; rw [hv, packed_entries]
      rw [this, List.length_eraseIdx_of_lt hg]; omega
    have hw1 : QueueWf q1 := by
      refine ⟨?_, ?_, ?_, by rw [hb1]; exact hw.bound⟩
      · have : entriesOf q1 = (entriesOf q).eraseIdx g.val := by
          show q1.entries.val.filterMap id = _; rw [hv, packed_entries]
        rw [this]; exact hv
      · rw [hh1, show q0.held = q.held from rfl, hw.count]; omega
      · rw [ho1]; exact List.Nodup.erase _ hw.nodup
    have hlt : (entriesOf q1).length < R.val := by omega
    have hh1' : q1.held.val < q1.entries.val.length := by rw [hw1.count]; simpa using hlt
    obtain ⟨back, hgm, hbk⟩ := slice_get_mut q1.entries q1.held hh1'
    have hs := saturating_succ (i := q1.held) (n := R) (by rw [hw1.count]; exact hlt)
    have hfresh : i.val ∉ ownersOf q1 := by
      rw [ho1]; exact fun hx => (List.Nodup.mem_erase_iff hw.nodup).mp hx |>.1 rfl
    have hframe : parkFrame q i c = (entriesOf q)[g.val].frame := by
      unfold parkFrame heldBy
      rw [find_at _ _ g.val hg (by simpa using ho) (fun j hj => by simpa using hbefore j hj)]
      rfl
    obtain ⟨hw2, he2⟩ := append_wf q1 hw1 hlt ⟨i, .Parked, (entriesOf q)[g.val].frame⟩ hfresh
      (core.num.Usize.saturating_add q1.held 1#usize) (by rw [hs, hw1.count])
    have hgLen : g.val < q.entries.val.length := by simpa using hgR
    have hget' : q.entries.val[g.val]'hgLen = some (entriesOf q)[g.val] := by
      rw [List.getElem?_eq_getElem hgLen] at hget
      exact Option.some.inj hget
    refine ⟨.Ok (), _, by
      simp [hp, queue.ForwardQueue.impl.repark, take_entry_eq, hget', hgR,
        show { q with entries := aset q.entries g.val none } = q0 from rfl, hc0, ho,
        queue.ForwardQueue.impl.append_parked_owned, lift, Array.to_slice_mut, hgm, hbk]
      exact rfl, fun _ => ?_,
      fun hx => by rw [hroom] at hx; cases hx⟩
    refine ⟨rfl, ?_, hw2, hb1, by rw [he2, he1, hframe]⟩
    unfold ownersOf at ho1 ⊢
    rw [he2, List.map_append, ho1, ← h]; rfl
  · rw [parkFrame_fresh q i c hno]
    rw [h] at hno
    have hc : s.owners.contains i.val = false := by simpa using hno
    simp only [hp, bind_ok]
    by_cases hf : q.held.val < q.bound.val
    · have hroom : hasRoom r s i.val = true := by simp [hasRoom]; right; omega
      have hge : ¬ q.held ≥ q.bound := by scalar_tac
      have hlt : (entriesOf q).length < R.val := by omega
      have hh1 : q.held.val < q.entries.val.length := by simp; omega
      obtain ⟨back, hgm, hbk⟩ := slice_get_mut q.entries q.held hh1
      have hs := saturating_succ (i := q.held) (n := R) (by omega)
      obtain ⟨hw2, he2⟩ := append_wf q hw hlt ⟨i, .Parked, c⟩ (by rw [h]; exact hno)
        (core.num.Usize.saturating_add q.held 1#usize) (by rw [hs, hw.count])
      have hfil : (entriesOf q).filter (fun e => e.ordinal != i) = entriesOf q := by
        apply List.filter_eq_self.mpr
        intro e he
        have : e.ordinal ≠ i := fun hx => hno (by rw [← h, ← hx]; exact List.mem_map_of_mem he)
        simpa using this
      refine ⟨.Ok (), _, by
        simp [hge, OpaqueCarrier_clone_eq, queue.ForwardQueue.impl.append_parked_owned, lift,
          Array.to_slice_mut, hgm, hbk]
        exact rfl, fun _ => ?_,
        fun hx => by rw [hroom] at hx; cases hx⟩
      refine ⟨rfl, ?_, hw2, rfl, by rw [he2, hfil]⟩
      unfold ownersOf at h ⊢
      rw [he2, List.map_append, h, List.erase_of_not_mem hno]; rfl
    · have hroom : hasRoom r s i.val = false := by simp [hasRoom, hno]; omega
      have hge : q.held ≥ q.bound := by scalar_tac
      exact ⟨.Err .Full, q, by simp [hge], fun hx => absurd (hroom.symm.trans hx) (by decide),
        fun _ => ⟨rfl, rfl⟩⟩

/-- A fresh owner needs a faithful input description. For a retry, the ticket comes from
`pending` and there is no constraint on the caller's carrier. The retained value itself,
including its deadline, survives the move to the tail. -/
theorem ForwardQueue_park_refines (r : Route) (q : queue.ForwardQueue R)
    (hw : QueueWf q) (s : State) (h : ownersOf q = s.owners) (hb : q.bound.val = r.slots)
    (hret : s.owners.length ≤ r.slots) (ht : PendingCarriers r q s)
    (i : Std.U64) (c : carrier.OpaqueCarrier) (t : Ticket)
    (hretry : i.val ∈ s.owners → s.pending i.val = some t)
    (hfresh : i.val ∉ s.owners → CarrierMatches r t.frame c) :
    ∃ res q', queue.ForwardQueue.impl.park q i c = ok (res, q') ∧
      (hasRoom r s i.val = true →
        res = .Ok () ∧ QueueWf q' ∧ q'.bound = q.bound ∧
        ownersOf q' = (enqueue s i.val t).owners ∧
        PendingCarriers r q' (enqueue s i.val t) ∧
        queue.ForwardQueue.impl.stage q' i = ok (some .Parked) ∧
        (i.val ∈ s.owners → queue.ForwardQueue.impl.carrier q' i =
          queue.ForwardQueue.impl.carrier q i)) ∧
      (hasRoom r s i.val = false → res = .Err .Full ∧ q' = q) := by
  obtain ⟨res, q', hp, hok, herr⟩ := ForwardQueue_park_spec q hw r s h hb hret i c
  refine ⟨res, q', hp, fun room => ?_, herr⟩
  obtain ⟨hr, ho, hw', hb', he⟩ := hok room
  have held : heldBy q' i = some ⟨i, .Parked, parkFrame q i c⟩ := by
    have gone : ((entriesOf q).filter (fun e => e.ordinal != i)).find?
        (fun e => decide (e.ordinal = i)) = none := by
      rw [List.find?_eq_none]
      intro e hem
      simpa using (List.mem_filter.mp hem).2
    unfold heldBy
    simp [he, List.find?_append, gone]
  have old : ∀ _ : i.val ∈ s.owners, ∃ e ∈ entriesOf q, e.ordinal = i ∧ heldBy q i = some e := by
    intro hm
    rcases heldBy_cases q i with hsome | ⟨hn, _⟩
    · exact hsome
    · rw [h] at hn; exact absurd hm hn
  refine ⟨hr, hw', hb', ho, ?_, by rw [ForwardQueue_stage_spec q' hw', held]; rfl, ?_⟩
  · intro e hem
    rw [he, List.mem_append, List.mem_singleton] at hem
    rcases hem with hother | rfl
    · obtain ⟨hm, hne⟩ := List.mem_filter.mp hother
      have hdiff : e.ordinal.val ≠ i.val := fun eq =>
        (show e.ordinal ≠ i by simpa using hne) (UScalar.eq_of_val_eq eq)
      simpa [enqueue, hold, hdiff] using ht e hm
    · refine ⟨{ t with stage := .parked }, by simp [enqueue, hold], ?_⟩
      change CarrierMatches r t.frame (parkFrame q i c)
      by_cases hm : i.val ∈ s.owners
      · obtain ⟨prev, hmem, hi, hprev⟩ := old hm
        obtain ⟨u, hu, hc⟩ := ht prev hmem
        rw [hi, hretry hm] at hu
        cases hu
        simpa [parkFrame, hprev] using hc
      · rw [parkFrame_fresh q i c (by rw [h]; exact hm)]
        exact hfresh hm
  · intro hm
    obtain ⟨prev, _, _, hprev⟩ := old hm
    rw [ForwardQueue_carrier_spec q' hw', ForwardQueue_carrier_spec q hw, held]
    simp [parkFrame, hprev]

theorem ForwardQueue_remove_spec (q : queue.ForwardQueue R) (hw : QueueWf q) (s : State)
    (h : ownersOf q = s.owners) (i : Std.U64) :
    ∃ res q', queue.ForwardQueue.impl.remove q i = ok (res, q') ∧
      (s.owners.contains i.val = true → res = .Ok ()) ∧
      (s.owners.contains i.val = false → res = .Err .NotRetained ∧ q' = q) ∧
      ownersOf q' = s.owners.erase i.val ∧ QueueWf q' ∧ q'.bound = q.bound ∧
      entriesOf q' = (entriesOf q).filter fun e => e.ordinal != i := by
  unfold queue.ForwardQueue.impl.remove
  rcases position_wf q hw i with ⟨g, hg, ho, _, hp⟩ | ⟨hno, hp⟩
  · have hm : i.val ∈ s.owners := by
      rw [← h, ← ho]; exact List.mem_map_of_mem (List.getElem_mem hg)
    obtain ⟨q1, hc, hw1, hb1, he1, ho1, _⟩ := close_gap_wf q hw g hg i ho
    exact ⟨.Ok (), q1, by simp [hp, hc], fun _ => rfl, fun hx => absurd hm (by simpa using hx),
      by rw [ho1, h], hw1, hb1, he1⟩
  · rw [h] at hno
    refine ⟨.Err .NotRetained, q, by simp [hp], fun hx => absurd (by simpa using hx) hno,
      fun _ => ⟨rfl, rfl⟩, by rw [h, List.erase_of_not_mem hno], hw, rfl, ?_⟩
    symm; apply List.filter_eq_self.mpr
    intro e he
    have : e.ordinal ≠ i := fun hx => hno (by rw [← h, ← hx]; exact List.mem_map_of_mem he)
    simpa using this

theorem ForwardQueue_mark_invoked_entries (q : queue.ForwardQueue R) (hw : QueueWf q) (s : State)
    (h : ownersOf q = s.owners) (i : Std.U64) :
    ∃ res q', queue.ForwardQueue.impl.mark_invoked q i = ok (res, q') ∧
      (s.owners.contains i.val = true →
        res = .Ok () ∧ ownersOf q' = s.owners ∧ QueueWf q' ∧ q'.bound = q.bound ∧
          (heldBy q' i).map (·.stage) = some .Invoked ∧
          (∀ e ∈ entriesOf q', (e ∈ entriesOf q ∧ e.ordinal ≠ i) ∨
            ∃ e0 ∈ entriesOf q, e0.ordinal = i ∧ e = { e0 with stage := .Invoked })) ∧
      (s.owners.contains i.val = false → res = .Err .NotRetained ∧ q' = q) := by
  unfold queue.ForwardQueue.impl.mark_invoked
  rcases position_wf q hw i with ⟨g, hg, ho, hbf, hp⟩ | ⟨hno, hp⟩
  · have hm : i.val ∈ s.owners := by
      rw [← h, ← ho]; exact List.mem_map_of_mem (List.getElem_mem hg)
    have hle := entries_length_le q
    have hgR : g.val < q.entries.val.length := by simp; omega
    have hge : q.entries.val[g.val] = some (entriesOf q)[g.val] := by
      have := packed_get R.val (entriesOf q) g.val hg
      rw [← hw.packed, List.getElem?_eq_getElem hgR] at this
      simpa using this
    obtain ⟨back, hgm, hbk⟩ := slice_get_mut q.entries g hgR
    set e' : queue.QueueEntry := { (entriesOf q)[g.val] with stage := .Invoked } with he'
    refine ⟨.Ok (), { q with entries := aset q.entries g.val (some e') },
      by simp [hp, lift, Array.to_slice_mut, hgm, hge, hbk, he'], fun _ => ?_,
      fun hx => absurd hm (by simpa using hx)⟩
    have hv : (aset q.entries g.val (some e')).val = packed R.val ((entriesOf q).set g.val e') := by
      rw [aset_val]
      conv_lhs => rw [hw.packed]
      unfold packed
      rw [List.set_append_left _ _ (by simpa using hg), List.length_set, List.map_set]
    have hent : entriesOf { q with entries := aset q.entries g.val (some e') } =
        (entriesOf q).set g.val e' := by
      show (aset q.entries g.val (some e')).val.filterMap id = _
      rw [hv, packed_entries]
    have hown : ownersOf { q with entries := aset q.entries g.val (some e') } = ownersOf q := by
      unfold ownersOf
      rw [hent, List.map_set]
      apply List.ext_getElem (by simp)
      intro j h1 h2
      rw [List.getElem_set]
      split
      · rename_i hj; subst hj; simp [he']
      · rfl
    refine ⟨rfl, by rw [hown, h], ⟨by rw [hent]; exact hv, by rw [hent, List.length_set]; exact hw.count,
      by rw [hown]; exact hw.nodup, hw.bound⟩, rfl, ?_, ?_⟩
    · unfold heldBy
      have hg' : g.val < ((entriesOf q).set g.val e').length := by simpa using hg
      rw [hent, find_at _ _ g.val hg' (by simp [he', ho])
        (fun j hj => by
          rw [List.getElem_set_ne (by omega)]
          simpa using hbf j hj)]
      simp [he']
    · intro e hem
      rw [hent] at hem
      obtain ⟨j, hj, rfl⟩ := List.getElem_of_mem hem
      have hj' : j < (entriesOf q).length := by simpa using hj
      by_cases hgj : g.val = j
      · subst hgj
        rw [List.getElem_set_self]
        exact Or.inr ⟨(entriesOf q)[g.val], List.getElem_mem hg, ho, he'⟩
      · rw [List.getElem_set_ne hgj]
        refine Or.inl ⟨List.getElem_mem hj', fun hord => ?_⟩
        have hji : g.val = j :=
          (List.Nodup.getElem_inj_iff hw.nodup).mp (by
            show ((entriesOf q).map (·.ordinal.val))[g.val]'(by simp [hg]) =
              ((entriesOf q).map (·.ordinal.val))[j]'(by simp [hj'])
            simp only [List.getElem_map]; rw [ho, hord])
        exact hgj hji
  · rw [h] at hno
    exact ⟨.Err .NotRetained, q, by simp [hp], fun hx => absurd (by simpa using hx) hno,
      fun _ => ⟨rfl, rfl⟩⟩

theorem ForwardQueue_mark_invoked_spec (q : queue.ForwardQueue R) (hw : QueueWf q) (s : State)
    (h : ownersOf q = s.owners) (i : Std.U64) :
    ∃ res q', queue.ForwardQueue.impl.mark_invoked q i = ok (res, q') ∧
      (s.owners.contains i.val = true →
        res = .Ok () ∧ ownersOf q' = s.owners ∧ QueueWf q' ∧ q'.bound = q.bound ∧
          (heldBy q' i).map (·.stage) = some .Invoked) ∧
      (s.owners.contains i.val = false → res = .Err .NotRetained ∧ q' = q) := by
  obtain ⟨res, q', h1, h2, h3⟩ := ForwardQueue_mark_invoked_entries q hw s h i
  exact ⟨res, q', h1, fun ht => let ⟨a, b, c, d, e, _⟩ := h2 ht; ⟨a, b, c, d, e⟩, h3⟩

end UpStreamerCoreProofs
