-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Forwarding

/-!
# Refinement of `up_streamer_core::queue` against the reservation order of `Streamer.lean`

The four positions of a `ForwardQueue` denote the spec reservation order `State.owners`:
the live entries in position order. `has_room`, `park`, `remove`, `mark_invoked` and
`oldest_parked` agree with `hasRoom`, `enqueue`, `settle`/`drop` (`owners.erase`), `invoke`
and `State.parked`.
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

/-! ## Denotation -/

/-- Live entries in position order. -/
def live : List (Option queue.QueueEntry) → List queue.QueueEntry
  | [] => []
  | none :: l => live l
  | some x :: l => x :: live l

/-- Spec reservation order denoted by a queue. -/
def ownersOf (q : queue.ForwardQueue) : List Nat := (live q.entries.val).map (·.ordinal.val)

/-- Packed layout: the live entries first, then empty positions. -/
def packedList (xs : List queue.QueueEntry) : List (Option queue.QueueEntry) :=
  xs.map some ++ List.replicate (4 - xs.length) none

/-- Well-formed queue: packed, unique ordinals, at most four live entries, bound at most four. -/
structure QueueWf (q : queue.ForwardQueue) : Prop where
  packed : q.entries.val = packedList (live q.entries.val)
  nodup : (ownersOf q).Nodup
  bound : q.bound.val ≤ 4

theorem live_length_le' (l : List (Option queue.QueueEntry)) : (live l).length ≤ l.length := by
  induction l with
  | nil => rfl
  | cons x xs ih => rcases x with _ | x <;> simp [live] <;> omega

theorem live_length_le (q : queue.ForwardQueue) : (live q.entries.val).length ≤ 4 := by
  exact le_of_le_of_eq (live_length_le' _) (by simp)

theorem live_append (a b : List (Option queue.QueueEntry)) : live (a ++ b) = live a ++ live b := by
  induction a with
  | nil => rfl
  | cons x xs ih => rcases x with _ | x <;> simp [live, ih]

theorem live_map_some (xs : List queue.QueueEntry) : live (xs.map some) = xs := by
  induction xs with
  | nil => rfl
  | cons x xs ih => simp [live, ih]

theorem live_replicate (n : Nat) : live (List.replicate n none) = [] := by
  induction n with
  | zero => rfl
  | succ n ih => simp [List.replicate_succ, live, ih]

theorem live_packedList (xs : List queue.QueueEntry) : live (packedList xs) = xs := by
  simp [packedList, live_append, live_map_some, live_replicate]

/-! ## Helper models -/

def withoutM (i : Std.U64) : Option queue.QueueEntry → Option queue.QueueEntry
  | some e => if e.ordinal = i then none else some e
  | none => none

theorem without_eq (e : Option queue.QueueEntry) (i : Std.U64) :
    queue.without e i = ok (withoutM i e) := by
  cases e with
  | none => rfl
  | some x =>
    unfold queue.without withoutM
    by_cases h : x.ordinal = i <;> simp [h]

theorem live_without (l : List (Option queue.QueueEntry)) (i : Std.U64) :
    live (l.map (withoutM i)) = (live l).filter (fun e => e.ordinal != i) := by
  induction l with
  | nil => rfl
  | cons x xs ih =>
    rcases x with _ | e
    · simp [live, withoutM, ih]
    · by_cases h : e.ordinal = i <;> simp [live, withoutM, h, ih]

def invokeM (i : Std.U64) : Option queue.QueueEntry → Option queue.QueueEntry
  | some e => if e.ordinal = i then some { e with stage := .Invoked } else some e
  | none => none

theorem invoke_eq (e : Option queue.QueueEntry) (i : Std.U64) :
    queue.invoke e i = ok (invokeM i e) := by
  cases e with
  | none => rfl
  | some x =>
    unfold queue.invoke invokeM
    by_cases h : x.ordinal = i <;> simp [h]

theorem live_invoke (l : List (Option queue.QueueEntry)) (i : Std.U64) :
    live (l.map (invokeM i)) =
      (live l).map (fun e => if e.ordinal = i then { e with stage := .Invoked } else e) := by
  induction l with
  | nil => rfl
  | cons x xs ih =>
    rcases x with _ | e
    · simp [live, invokeM, ih]
    · by_cases h : e.ordinal = i <;> simp [live, invokeM, h, ih]

theorem holds_eq (e : Option queue.QueueEntry) (i : Std.U64) :
    queue.holds e i = ok ((live [e]).any (fun x => x.ordinal == i)) := by
  cases e with
  | none => rfl
  | some x =>
    unfold queue.holds
    by_cases h : x.ordinal = i <;> simp [h, live]

theorem occupied_eq (e : Option queue.QueueEntry) :
    queue.occupied e = ok (if e.isSome then 1#u8 else 0#u8) := by
  cases e <;> rfl

theorem first_held_eq (acc e : Option queue.QueueEntry) (i : Std.U64) :
    queue.first_held acc e i = ok (acc.or ((live [e]).find? (fun x => x.ordinal == i))) := by
  rcases acc with _ | a
  · rcases e with _ | x
    · rfl
    · unfold queue.first_held
      by_cases h : x.ordinal = i <;> simp [h, live]
  · rfl

/-- Whether an entry is parked. -/
def isParkedEntry (x : queue.QueueEntry) : Bool :=
  match x.stage with
  | .Parked => true
  | _ => false

theorem first_parked_eq (acc e : Option queue.QueueEntry) :
    queue.first_parked acc e = ok (acc.or ((live [e]).find? isParkedEntry)) := by
  rcases acc with _ | a
  · rcases e with _ | x
    · rfl
    · unfold queue.first_parked
      obtain ⟨o, st, fr⟩ := x
      cases st <;> simp [live, isParkedEntry]
  · rfl

/-! ## Packing -/

theorem push_eq (xs : List queue.QueueEntry) (h : xs.length < 4)
    (arr : Array (Option queue.QueueEntry) 4#usize) (harr : arr.val = packedList xs)
    (e : Option queue.QueueEntry) :
    ∃ arr', queue.push arr e = ok arr' ∧ arr'.val = packedList (xs ++ live [e]) := by
  obtain ⟨a, b, c, d, hl, h0, h1, h2, h3⟩ := array4_index arr
  unfold queue.push
  simp only [h0, h1, h2, h3, bind_ok]
  rw [hl] at harr
  rcases xs with _ | ⟨x1, _ | ⟨x2, _ | ⟨x3, _ | ⟨x4, rest⟩⟩⟩⟩
  all_goals simp [packedList] at harr h ⊢
  all_goals (try omega)
  all_goals (obtain ⟨rfl, rfl, rfl, rfl⟩ := harr; rcases e with _ | e <;> simp [live, packedList])

theorem push_full (arr : Array (Option queue.QueueEntry) 4#usize) (xs : List queue.QueueEntry)
    (harr : arr.val = packedList xs) (h : xs.length = 4) (e : Option queue.QueueEntry) :
    queue.push arr e = ok arr := by
  obtain ⟨a, b, c, d, hl, h0, h1, h2, h3⟩ := array4_index arr
  unfold queue.push
  simp only [h0, h1, h2, h3, bind_ok]
  rw [hl] at harr
  rcases xs with _ | ⟨x1, _ | ⟨x2, _ | ⟨x3, _ | ⟨x4, _ | ⟨x5, rest⟩⟩⟩⟩⟩
  all_goals simp [packedList] at harr h ⊢
  obtain ⟨rfl, rfl, rfl, rfl⟩ := harr
  apply congrArg ok
  rw [Std.Array.eq_iff]
  simp [hl]

theorem empty_val : queue.EMPTY.val = packedList [] := by
  unfold queue.EMPTY; rfl

theorem pack_eq (a b c d : Option queue.QueueEntry) :
    ∃ arr, queue.pack a b c d = ok arr ∧ arr.val = packedList (live [a, b, c, d]) := by
  unfold queue.pack
  obtain ⟨a1, h1, v1⟩ := push_eq [] (by show 0 < 4; omega) queue.EMPTY empty_val a
  have l1 : ([] ++ live [a]).length ≤ 1 := by rcases a <;> simp [live]
  obtain ⟨a2, h2, v2⟩ := push_eq _ (by omega) a1 v1 b
  have l2 : ([] ++ live [a] ++ live [b]).length ≤ 2 := by rcases a <;> rcases b <;> simp [live]
  obtain ⟨a3, h3, v3⟩ := push_eq _ (by omega) a2 v2 c
  have l3 : ([] ++ live [a] ++ live [b] ++ live [c]).length ≤ 3 := by
    rcases a <;> rcases b <;> rcases c <;> simp [live]
  obtain ⟨a4, h4, v4⟩ := push_eq _ (by omega) a3 v3 d
  refine ⟨a4, by simp [h1, h2, h3, h4], ?_⟩
  rw [v4]
  congr 1
  rcases a <;> rcases b <;> rcases c <;> rcases d <;> simp [live]

/-! ## Queries -/

theorem occ_val (e : Option queue.QueueEntry) :
    (if e.isSome = true then 1#u8 else 0#u8).val = (live [e]).length := by
  cases e <;> rfl

theorem occ_le (e : Option queue.QueueEntry) : (live [e]).length ≤ 1 := by
  cases e <;> simp [live]

theorem len_eq (q : queue.ForwardQueue) :
    ∃ n, queue.ForwardQueue.impl.len q = ok n ∧ n.val = (live q.entries.val).length := by
  obtain ⟨a, b, c, d, hl, h0, h1, h2, h3⟩ := array4_index q.entries
  unfold queue.ForwardQueue.impl.len
  simp only [h0, h1, h2, h3, bind_ok, occupied_eq, lift, hl]
  refine ⟨_, rfl, ?_⟩
  have la := occ_le a; have lb := occ_le b; have lc := occ_le c; have ld := occ_le d
  have hA := u8_saturating_add_exact (if a.isSome = true then 1#u8 else 0#u8)
    (if b.isSome = true then 1#u8 else 0#u8) (by rw [occ_val a, occ_val b]; omega)
  rw [occ_val a, occ_val b] at hA
  have hB := u8_saturating_add_exact _ (if c.isSome = true then 1#u8 else 0#u8)
    (by rw [hA, occ_val c]; omega)
  rw [hA, occ_val c] at hB
  have hC := u8_saturating_add_exact _ (if d.isSome = true then 1#u8 else 0#u8)
    (by rw [hB, occ_val d]; omega)
  rw [hB, occ_val d] at hC
  rw [hC]
  have : live [a, b, c, d] = live [a] ++ live [b] ++ live [c] ++ live [d] := by
    rcases a <;> rcases b <;> rcases c <;> rcases d <;> simp [live]
  rw [this]; simp only [List.length_append]

theorem live_four (a b c d : Option queue.QueueEntry) :
    live [a, b, c, d] = live [a] ++ live [b] ++ live [c] ++ live [d] := by
  simp only [← live_append, List.cons_append, List.nil_append]

theorem contains_eq (q : queue.ForwardQueue) (i : Std.U64) :
    queue.ForwardQueue.impl.contains q i = ok ((live q.entries.val).any (fun x => x.ordinal == i)) := by
  obtain ⟨a, b, c, d, hl, h0, h1, h2, h3⟩ := array4_index q.entries
  unfold queue.ForwardQueue.impl.contains
  simp only [h0, h1, h2, h3, bind_ok, holds_eq, hl, live_four, List.any_append]
  generalize (live [a]).any (fun x => x.ordinal == i) = x1
  generalize (live [b]).any (fun x => x.ordinal == i) = x2
  generalize (live [c]).any (fun x => x.ordinal == i) = x3
  generalize (live [d]).any (fun x => x.ordinal == i) = x4
  cases x1 <;> cases x2 <;> cases x3 <;> cases x4 <;> rfl

theorem ownersOf_contains (q : queue.ForwardQueue) (i : Std.U64) :
    (live q.entries.val).any (fun x => x.ordinal == i) = (ownersOf q).contains i.val := by
  unfold ownersOf
  generalize live q.entries.val = xs
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    rw [List.any_cons, ih, List.map_cons, List.contains_cons]
    by_cases h : x.ordinal = i
    · simp [h]
    · have e1 : (x.ordinal == i) = false := by simpa using h
      have e2 : (i.val == x.ordinal.val) = false := by
        simpa using fun e => h (UScalar.eq_of_val_eq e.symm)
      rw [e1, e2]

theorem ForwardQueue_len_spec (q : queue.ForwardQueue) (s : State) (h : ownersOf q = s.owners) :
    ∃ n, queue.ForwardQueue.impl.len q = ok n ∧ n.val = s.owners.length := by
  obtain ⟨n, hn, hv⟩ := len_eq q
  exact ⟨n, hn, by rw [hv, ← h, ownersOf, List.length_map]⟩

theorem ForwardQueue_len_total (q : queue.ForwardQueue) :
    ∃ n, queue.ForwardQueue.impl.len q = ok n := by
  obtain ⟨n, hn, _⟩ := len_eq q; exact ⟨n, hn⟩

theorem ForwardQueue_is_empty_spec (q : queue.ForwardQueue) (s : State)
    (h : ownersOf q = s.owners) :
    queue.ForwardQueue.impl.is_empty q = ok s.owners.isEmpty := by
  obtain ⟨n, hn, hv⟩ := ForwardQueue_len_spec q s h
  unfold queue.ForwardQueue.impl.is_empty
  rw [hn]
  simp only [bind_ok]
  cases ho : s.owners with
  | nil =>
    rw [ho] at hv
    have : n = 0#u8 := UScalar.eq_of_val_eq (by simpa using hv)
    simp [this]
  | cons x xs =>
    rw [ho] at hv
    have : n ≠ 0#u8 := fun e => by rw [e] at hv; simp at hv
    simp [this]

theorem ForwardQueue_is_empty_total (q : queue.ForwardQueue) :
    ∃ b, queue.ForwardQueue.impl.is_empty q = ok b :=
  ⟨_, ForwardQueue_is_empty_spec q { owners := ownersOf q } rfl⟩

theorem ForwardQueue_contains_spec (q : queue.ForwardQueue) (s : State)
    (h : ownersOf q = s.owners) (i : Std.U64) :
    queue.ForwardQueue.impl.contains q i = ok (s.owners.contains i.val) := by
  rw [contains_eq, ownersOf_contains, h]

theorem ForwardQueue_contains_total (q : queue.ForwardQueue) (i : Std.U64) :
    ∃ b, queue.ForwardQueue.impl.contains q i = ok b := ⟨_, contains_eq q i⟩

theorem ForwardQueue_has_room_spec (q : queue.ForwardQueue) (r : Route) (s : State)
    (h : ownersOf q = s.owners) (hb : q.bound.val = r.slots) (i : Std.U64) :
    queue.ForwardQueue.impl.has_room q i = ok (hasRoom r s i.val) := by
  unfold queue.ForwardQueue.impl.has_room hasRoom
  rw [ForwardQueue_contains_spec q s h]
  obtain ⟨n, hn, hv⟩ := ForwardQueue_len_spec q s h
  cases hc : s.owners.contains i.val
  · simp [hn, UScalar.lt_equiv, hv, hb]
  · simp

theorem ForwardQueue_has_room_total (q : queue.ForwardQueue) (i : Std.U64) :
    ∃ b, queue.ForwardQueue.impl.has_room q i = ok b := by
  unfold queue.ForwardQueue.impl.has_room
  obtain ⟨n, hn, _⟩ := len_eq q
  rw [contains_eq]
  cases (live q.entries.val).any (fun x => x.ordinal == i) <;> simp [hn]

theorem ForwardQueue_retention_spec (q : queue.ForwardQueue) (r : Route)
    (hb : q.bound.val = r.slots) :
    ∃ n, queue.ForwardQueue.impl.retention q = ok n ∧ n.val = r.slots := ⟨q.bound, rfl, hb⟩

theorem ForwardQueue_retention_total (q : queue.ForwardQueue) :
    ∃ n, queue.ForwardQueue.impl.retention q = ok n := ⟨_, rfl⟩

/-- The first live entry held by `i`. -/
def heldBy (q : queue.ForwardQueue) (i : Std.U64) : Option queue.QueueEntry :=
  (live q.entries.val).find? (fun x => x.ordinal == i)

theorem ForwardQueue_stage_spec (q : queue.ForwardQueue) (i : Std.U64) :
    queue.ForwardQueue.impl.stage q i = ok ((heldBy q i).map (·.stage)) := by
  obtain ⟨a, b, c, d, hl, h0, h1, h2, h3⟩ := array4_index q.entries
  unfold queue.ForwardQueue.impl.stage heldBy
  simp only [h0, h1, h2, h3, bind_ok, first_held_eq, hl, live_four, List.find?_append,
    Option.none_or, Option.or_assoc]
  cases ((live [a]).find? (fun x => x.ordinal == i)).or (((live [b]).find? (fun x => x.ordinal == i)).or
    (((live [c]).find? (fun x => x.ordinal == i)).or ((live [d]).find? (fun x => x.ordinal == i)))) <;> rfl

theorem ForwardQueue_stage_total (q : queue.ForwardQueue) (i : Std.U64) :
    ∃ o, queue.ForwardQueue.impl.stage q i = ok o := ⟨_, ForwardQueue_stage_spec q i⟩

theorem ForwardQueue_carrier_spec (q : queue.ForwardQueue) (i : Std.U64) :
    queue.ForwardQueue.impl.carrier q i = ok ((heldBy q i).map (·.frame)) := by
  obtain ⟨a, b, c, d, hl, h0, h1, h2, h3⟩ := array4_index q.entries
  unfold queue.ForwardQueue.impl.carrier heldBy
  simp only [h0, h1, h2, h3, bind_ok, first_held_eq, hl, live_four, List.find?_append,
    Option.none_or, Option.or_assoc]
  cases ((live [a]).find? (fun x => x.ordinal == i)).or (((live [b]).find? (fun x => x.ordinal == i)).or
    (((live [c]).find? (fun x => x.ordinal == i)).or ((live [d]).find? (fun x => x.ordinal == i)))) <;> rfl

theorem ForwardQueue_carrier_total (q : queue.ForwardQueue) (i : Std.U64) :
    ∃ o, queue.ForwardQueue.impl.carrier q i = ok o := ⟨_, ForwardQueue_carrier_spec q i⟩

/-! ## Construction -/

theorem ForwardQueue_new_spec (n : Std.U8) :
    ∃ v, queue.ForwardQueue.impl.new n = ok v ∧
      (n.val ≤ 4 → ∃ q, v = .Ok q ∧ ownersOf q = [] ∧ QueueWf q ∧ q.bound = n) ∧
      (4 < n.val → v = .Err .InvalidRoute) := by
  unfold queue.ForwardQueue.impl.new
  by_cases h : 4 < n.val
  · have : n > queue.RETENTION_LIMIT := by simp [global_simps, UScalar.lt_equiv]; exact h
    exact ⟨.Err .InvalidRoute, by simp [this], fun h' => absurd h' (by omega), fun _ => rfl⟩
  · have : ¬ n > queue.RETENTION_LIMIT := by simp [global_simps, UScalar.lt_equiv]; omega
    refine ⟨.Ok ⟨queue.EMPTY, n⟩, by simp [this], fun _ => ⟨_, rfl, ?_, ?_, rfl⟩,
      fun h' => absurd h' h⟩
    · simp [ownersOf, empty_val, live_packedList]
    · exact ⟨by rw [empty_val, live_packedList], by simp [ownersOf, empty_val, live_packedList],
        by omega⟩

theorem ForwardQueue_new_total (n : Std.U8) : ∃ v, queue.ForwardQueue.impl.new n = ok v := by
  obtain ⟨v, h, _⟩ := ForwardQueue_new_spec n; exact ⟨v, h⟩

theorem with_bound_spec (n : Std.U8) :
    ∃ q, queue.ForwardQueue.impl.with_bound n = ok q ∧ ownersOf q = [] ∧ QueueWf q ∧
      q.bound.val = min n.val 4 := by
  unfold queue.ForwardQueue.impl.with_bound
  have hw : ∀ b : Std.U8, b.val ≤ 4 → QueueWf ⟨queue.EMPTY, b⟩ := fun b hb =>
    ⟨by rw [empty_val, live_packedList], by simp [ownersOf, empty_val, live_packedList], hb⟩
  by_cases h : 4 < n.val
  · have : n > queue.RETENTION_LIMIT := by simp [global_simps, UScalar.lt_equiv]; exact h
    refine ⟨⟨queue.EMPTY, queue.RETENTION_LIMIT⟩, by simp [this],
      by simp [ownersOf, empty_val, live_packedList], hw _ ?_, ?_⟩
    · simp [global_simps]
    · simp [global_simps]; omega
  · have : ¬ n > queue.RETENTION_LIMIT := by simp [global_simps, UScalar.lt_equiv]; omega
    exact ⟨⟨queue.EMPTY, n⟩, by simp [this], by simp [ownersOf, empty_val, live_packedList],
      hw _ (by omega), by simp; omega⟩

/-! ## Eviction candidate -/

theorem ForwardQueue_oldest_parked_eq (q : queue.ForwardQueue) :
    queue.ForwardQueue.impl.oldest_parked q =
      ok (((live q.entries.val).find? isParkedEntry).map (·.ordinal)) := by
  obtain ⟨a, b, c, d, hl, h0, h1, h2, h3⟩ := array4_index q.entries
  unfold queue.ForwardQueue.impl.oldest_parked
  simp only [h0, h1, h2, h3, bind_ok, first_parked_eq, hl, live_four, List.find?_append,
    Option.none_or, Option.or_assoc]
  cases ((live [a]).find? isParkedEntry).or (((live [b]).find? isParkedEntry).or
    (((live [c]).find? isParkedEntry).or ((live [d]).find? isParkedEntry))) <;> rfl

/-- Every retained entry carries the stage of its spec ticket. -/
def StagesMatch (q : queue.ForwardQueue) (s : State) : Prop :=
  ∀ e ∈ live q.entries.val, (s.pending e.ordinal.val).map (·.stage) = some (absStage e.stage)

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
    cases isParkedEntry x <;> simp [hrest] <;> rfl

theorem ForwardQueue_oldest_parked_spec (q : queue.ForwardQueue) (s : State)
    (h : ownersOf q = s.owners) (hs : StagesMatch q s) :
    ∃ o, queue.ForwardQueue.impl.oldest_parked q = ok o ∧ o.map (·.val) = s.parked.head? := by
  refine ⟨_, ForwardQueue_oldest_parked_eq q, ?_⟩
  unfold State.parked
  rw [← h, ownersOf, ← find_parked _ s hs, Option.map_map]
  rfl

theorem ForwardQueue_oldest_parked_total (q : queue.ForwardQueue) :
    ∃ o, queue.ForwardQueue.impl.oldest_parked q = ok o := ⟨_, ForwardQueue_oldest_parked_eq q⟩

/-! ## Park, remove and invoke -/

theorem filter_ordinals (xs : List queue.QueueEntry) (i : Std.U64) :
    (xs.filter fun e => e.ordinal != i).map (·.ordinal.val) =
      (xs.map (·.ordinal.val)).filter (· != i.val) := by
  induction xs with
  | nil => rfl
  | cons x xs ih =>
    simp only [List.filter_cons, List.map_cons]
    by_cases hx : x.ordinal = i
    · have : (x.ordinal.val != i.val) = false := by simp [hx]
      simp [hx, this, ih]
    · have : (x.ordinal.val != i.val) = true := by
        simpa using fun e => hx (UScalar.eq_of_val_eq e)
      simp [hx, this, ih]

theorem erase_eq_filter' (l : List Nat) (a : Nat) (h : l.Nodup) :
    l.erase a = l.filter (· != a) := by
  rw [List.Nodup.erase_eq_filter h]

theorem without_four (q : queue.ForwardQueue) (i : Std.U64)
    (a b c d : Option queue.QueueEntry) (hl : q.entries.val = [a, b, c, d]) :
    ∃ arr, queue.pack (withoutM i a) (withoutM i b) (withoutM i c) (withoutM i d) = ok arr ∧
      arr.val = packedList ((live q.entries.val).filter fun e => e.ordinal != i) := by
  obtain ⟨arr, h, hv⟩ := pack_eq (withoutM i a) (withoutM i b) (withoutM i c) (withoutM i d)
  refine ⟨arr, h, ?_⟩
  rw [hv, hl, ← live_without]
  rfl

/-- Spec reservation result of parking `i` when the route has room. -/
theorem ForwardQueue_park_spec (q : queue.ForwardQueue) (hw : QueueWf q) (r : Route) (s : State)
    (h : ownersOf q = s.owners) (hb : q.bound.val = r.slots) (i : Std.U64)
    (c : carrier.OpaqueCarrier) :
    ∃ res q', queue.ForwardQueue.impl.park q i c = ok (res, q') ∧
      (hasRoom r s i.val = true →
        res = .Ok () ∧ ownersOf q' = s.owners.erase i.val ++ [i.val] ∧ QueueWf q' ∧
          q'.bound = q.bound ∧ heldBy q' i = some ⟨i, .Parked, c⟩ ∧
          (∀ e ∈ live q'.entries.val, e.ordinal ≠ i → e ∈ live q.entries.val)) ∧
      (hasRoom r s i.val = false → res = .Err .Full ∧ q' = q) := by
  have hroom := ForwardQueue_has_room_spec q r s h hb i
  unfold queue.ForwardQueue.impl.park
  rw [hroom]
  cases hr : hasRoom r s i.val
  · exact ⟨.Err .Full, q, by simp, (by intro h; cases h), fun _ => ⟨rfl, rfl⟩⟩
  · obtain ⟨a, b, c', d, hl, h0, h1, h2, h3⟩ := array4_index q.entries
    obtain ⟨arr, harr, hv⟩ := without_four q i a b c' d hl
    set xs := (live q.entries.val).filter fun e => e.ordinal != i with hxs
    have hlen : xs.length < 4 := by
      unfold hasRoom at hr
      have hle := live_length_le q
      have hsub : xs.length ≤ (live q.entries.val).length := List.length_filter_le _ _
      by_cases hc : s.owners.contains i.val
      · have hmem : i.val ∈ (live q.entries.val).map (·.ordinal.val) := by
          rw [← ownersOf, h]; simpa using hc
        obtain ⟨e, he, heq⟩ := List.mem_map.mp hmem
        have hei : e.ordinal = i := UScalar.eq_of_val_eq heq
        have : xs.length < (live q.entries.val).length := by
          apply List.length_filter_lt_length_iff_exists.mpr
          exact ⟨e, he, by simp [hei]⟩
        omega
      · simp only [hc, Bool.false_or, decide_eq_true_eq] at hr
        have : (live q.entries.val).length = s.owners.length := by
          rw [← h, ownersOf, List.length_map]
        have := hw.bound
        omega
    obtain ⟨arr', hpush, hv'⟩ := push_eq xs hlen arr hv (some ⟨i, .Parked, c⟩)
    refine ⟨.Ok (), ⟨arr', q.bound⟩, by simp [h0, h1, h2, h3, without_eq, harr, hpush],
      fun _ => ?_, (by intro h; cases h)⟩
    have hlive : live arr'.val = xs ++ [⟨i, .Parked, c⟩] := by
      rw [hv', live_packedList]; rfl
    have howners : ownersOf ⟨arr', q.bound⟩ = s.owners.erase i.val ++ [i.val] := by
      unfold ownersOf
      simp only [hlive, List.map_append, hxs, filter_ordinals, List.map_cons, List.map_nil]
      rw [← ownersOf, h, erase_eq_filter' _ _ (h ▸ hw.nodup)]
    refine ⟨rfl, howners, ⟨by rw [hv', live_packedList], ?_, hw.bound⟩, rfl, ?_, ?_⟩
    · rw [howners, ← h]
      have hn := hw.nodup
      apply List.Nodup.append (List.Nodup.erase _ hn) (List.nodup_singleton _)
      simp [List.Nodup.mem_erase_iff hn]
    · unfold heldBy
      simp only [hlive, List.find?_append]
      have : xs.find? (fun x => x.ordinal == i) = none := by
        rw [List.find?_eq_none]
        intro x hx
        simp only [hxs, List.mem_filter, bne_iff_ne, ne_eq, decide_eq_true_eq] at hx
        simpa using hx.2
      simp [this]
    · intro e he hne
      rw [hlive] at he
      simp only [List.mem_append, List.mem_singleton] at he
      rcases he with he | he
      · exact (List.mem_filter.mp he).1
      · rw [he] at hne; exact absurd rfl hne

theorem ForwardQueue_park_total_wf (q : queue.ForwardQueue) (hw : QueueWf q) (i : Std.U64)
    (c : carrier.OpaqueCarrier) : ∃ v, queue.ForwardQueue.impl.park q i c = ok v := by
  obtain ⟨res, q', h, _⟩ := ForwardQueue_park_spec q hw
    { id := 0, source := ⟨"", 0, 0, 0, 0⟩, slots := q.bound.val } { owners := ownersOf q } rfl rfl i c
  exact ⟨_, h⟩

theorem ForwardQueue_remove_spec (q : queue.ForwardQueue) (hw : QueueWf q) (s : State)
    (h : ownersOf q = s.owners) (i : Std.U64) :
    ∃ res q', queue.ForwardQueue.impl.remove q i = ok (res, q') ∧
      (s.owners.contains i.val = true →
        res = .Ok () ∧ ownersOf q' = s.owners.erase i.val ∧ QueueWf q' ∧ q'.bound = q.bound ∧
          live q'.entries.val = (live q.entries.val).filter fun e => e.ordinal != i) ∧
      (s.owners.contains i.val = false → res = .Err .NothingPending ∧ q' = q) := by
  unfold queue.ForwardQueue.impl.remove
  rw [ForwardQueue_contains_spec q s h]
  cases hc : s.owners.contains i.val
  · exact ⟨.Err .NothingPending, q, by simp, (by intro h; cases h), fun _ => ⟨rfl, rfl⟩⟩
  · obtain ⟨a, b, c', d, hl, h0, h1, h2, h3⟩ := array4_index q.entries
    obtain ⟨arr, harr, hv⟩ := without_four q i a b c' d hl
    refine ⟨.Ok (), ⟨arr, q.bound⟩, by simp [h0, h1, h2, h3, without_eq, harr], fun _ => ?_,
      (by intro h; cases h)⟩
    have hlive : live arr.val = (live q.entries.val).filter fun e => e.ordinal != i := by
      rw [hv, live_packedList]
    have howners : ownersOf ⟨arr, q.bound⟩ = s.owners.erase i.val := by
      unfold ownersOf
      simp only [hlive, filter_ordinals]
      rw [← ownersOf, h, erase_eq_filter' _ _ (h ▸ hw.nodup)]
    refine ⟨rfl, howners, ⟨by rw [hv, live_packedList], ?_, hw.bound⟩, rfl, hlive⟩
    rw [howners, ← h]
    exact List.Nodup.erase _ hw.nodup

theorem ForwardQueue_remove_total_wf (q : queue.ForwardQueue) (hw : QueueWf q) (i : Std.U64) :
    ∃ v, queue.ForwardQueue.impl.remove q i = ok v := by
  obtain ⟨res, q', h, _⟩ := ForwardQueue_remove_spec q hw { owners := ownersOf q } rfl i
  exact ⟨_, h⟩

theorem ForwardQueue_mark_invoked_spec (q : queue.ForwardQueue) (hw : QueueWf q) (s : State)
    (h : ownersOf q = s.owners) (i : Std.U64) :
    ∃ res q', queue.ForwardQueue.impl.mark_invoked q i = ok (res, q') ∧
      (s.owners.contains i.val = true →
        res = .Ok () ∧ ownersOf q' = s.owners ∧ QueueWf q' ∧ q'.bound = q.bound ∧
          (heldBy q' i).map (·.stage) = some .Invoked) ∧
      (s.owners.contains i.val = false → res = .Err .NothingPending ∧ q' = q) := by
  unfold queue.ForwardQueue.impl.mark_invoked
  rw [ForwardQueue_contains_spec q s h]
  cases hc : s.owners.contains i.val
  · exact ⟨.Err .NothingPending, q, by simp, (by intro h; cases h), fun _ => ⟨rfl, rfl⟩⟩
  · obtain ⟨a, b, c', d, hl, h0, h1, h2, h3⟩ := array4_index q.entries
    refine ⟨.Ok (), ⟨Array.make 4#usize [invokeM i a, invokeM i b, invokeM i c', invokeM i d]
        (by simp), q.bound⟩, by simp [h0, h1, h2, h3, invoke_eq], fun _ => ?_, (by intro h; cases h)⟩
    have hval : (Array.make 4#usize [invokeM i a, invokeM i b, invokeM i c', invokeM i d]
        (by simp)).val = q.entries.val.map (invokeM i) := by simp [hl]
    have hlive := live_invoke q.entries.val i
    rw [← hval] at hlive
    have howners : ownersOf ⟨Array.make 4#usize [invokeM i a, invokeM i b, invokeM i c', invokeM i d]
        (by simp), q.bound⟩ = s.owners := by
      unfold ownersOf
      rw [hlive, List.map_map, ← h, ownersOf]
      congr 1; funext e; by_cases he : e.ordinal = i <;> simp [he]
    refine ⟨rfl, howners, ⟨?_, by rw [howners, ← h]; exact hw.nodup, hw.bound⟩, rfl, ?_⟩
    · rw [hval, live_invoke]
      have hp := hw.packed
      generalize hL : live q.entries.val = L at hp
      rw [hp]
      unfold packedList
      simp only [List.map_append, List.map_map, List.map_replicate, List.length_map]
      congr 1
      · congr 1; funext e; by_cases he : e.ordinal = i <;> simp [invokeM, he]
    · unfold heldBy
      rw [hlive]
      have hmem : i.val ∈ (live q.entries.val).map (·.ordinal.val) := by
        rw [← ownersOf, h]; simpa using hc
      generalize live q.entries.val = L at hmem ⊢
      induction L with
      | nil => simp at hmem
      | cons x xs ih =>
        by_cases hx : x.ordinal = i
        · simp [hx]
        · have : (x.ordinal == i) = false := by simpa using hx
          simp only [List.map_cons, hx, ite_false, List.find?_cons, this]
          apply ih
          simp only [List.map_cons, List.mem_cons] at hmem
          rcases hmem with hm | hm
          · exact absurd (UScalar.eq_of_val_eq hm.symm) hx
          · exact hm

theorem ForwardQueue_mark_invoked_total_wf (q : queue.ForwardQueue) (hw : QueueWf q) (i : Std.U64) :
    ∃ v, queue.ForwardQueue.impl.mark_invoked q i = ok v := by
  obtain ⟨res, q', h, _⟩ := ForwardQueue_mark_invoked_spec q hw { owners := ownersOf q } rfl i
  exact ⟨_, h⟩

end UpStreamerCoreProofs
