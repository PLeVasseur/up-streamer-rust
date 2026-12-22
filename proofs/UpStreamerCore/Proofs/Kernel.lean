-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Watchdog

/-!
# Refinement of `up_streamer_core::routing::UStreamerKernel` against Streamer.lean

A route lane denotes one spec route state through `LaneMatches`: the fresh ordinal, the
forward-slot occupancy, the reservation order with the stage and frame of each retained ticket,
the latched gate, and the live occurrences, which are exactly the open obligations (`pending`).
Ingest is proved against `receiveCore` and `park`, including the full-queue eviction of the
oldest runnable reservation (`evict_spec`, `RouteLane_ingest_spec`); closure against
`step .close`; settlement against `settle` and discard against `drop`/`account`, each preserving
`LaneMatches` and refusing any ordinal that is not an open obligation. Release frees one forward
slot and one release debt; it is not anchored to `step .release`, whose ordinal the lane does
not track.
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

/-! ## Live occurrences of a lane -/

theorem array8_index {α : Type} (a : Array α 8#usize) :
    ∃ x0 x1 x2 x3 x4 x5 x6 x7 : α,
      a.val = [x0, x1, x2, x3, x4, x5, x6, x7] ∧
      Array.index_usize a 0#usize = ok x0 ∧ Array.index_usize a 1#usize = ok x1 ∧
      Array.index_usize a 2#usize = ok x2 ∧ Array.index_usize a 3#usize = ok x3 ∧
      Array.index_usize a 4#usize = ok x4 ∧ Array.index_usize a 5#usize = ok x5 ∧
      Array.index_usize a 6#usize = ok x6 ∧ Array.index_usize a 7#usize = ok x7 := by
  have hlen : a.val.length = 8 := by simp
  rcases h : a.val with _ | ⟨x0, _ | ⟨x1, _ | ⟨x2, _ | ⟨x3, _ | ⟨x4, _ | ⟨x5, _ | ⟨x6, _ |
    ⟨x7, _ | _⟩⟩⟩⟩⟩⟩⟩⟩
  all_goals (try (simp [h] at hlen; done))
  refine ⟨x0, x1, x2, x3, x4, x5, x6, x7, rfl, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩ <;>
    simp [Array.index_usize, h]

/-- Live ordinals denoted by the live positions, in position order. -/
def liveList : List (Option Std.U64) → List Nat
  | [] => []
  | none :: l => liveList l
  | some x :: l => x.val :: liveList l

/-- Live ordinals of a lane: taken and neither settled nor discarded. -/
def liveOf (L : routing.RouteLane) : List Nat := liveList L.live.val

/-- Model of `marks`. -/
def marksM (o : Std.U64) : Option Std.U64 → Bool
  | some h => decide (h = o)
  | none => false

/-- Model of `fill`. -/
def fillM : Option Std.U64 → Option Std.U64 → Option Std.U64 × Option Std.U64
  | none, p => (p, none)
  | some h, p => (some h, p)

/-- Model of `go_live`: the pending ordinal takes the first vacant position. -/
def insertL : List (Option Std.U64) → Option Std.U64 → List (Option Std.U64)
  | [], _ => []
  | x :: l, p => (fillM x p).1 :: insertL l (fillM x p).2

/-- Model of `vacate`. -/
def vacateM (o : Std.U64) : Option Std.U64 → Option Std.U64
  | some h => if h = o then none else some h
  | none => none

theorem marks_eq (s : Option Std.U64) (o : Std.U64) : routing.marks s o = ok (marksM o s) := by
  cases s with
  | none => rfl
  | some h => unfold routing.marks marksM; by_cases e : h = o <;> simp [e]

theorem fill_eq (s p : Option Std.U64) :
    routing.fill s p = ok ((fillM s p).1, (fillM s p).2) := by
  cases s <;> rfl

theorem vacate_eq (s : Option Std.U64) (o : Std.U64) : routing.vacate s o = ok (vacateM o s) := by
  cases s with
  | none => rfl
  | some h => unfold routing.vacate vacateM; by_cases e : h = o <;> simp [e]

theorem vacant_eq (s : Option Std.U64) : routing.vacant s = ok s.isNone := by
  cases s <;> rfl

theorem ite_true_ok (b c : Bool) :
    (if b = true then (ok true : Result Bool) else ok c) = ok (b || c) := by
  cases b <;> rfl

theorem mem_liveList (l : List (Option Std.U64)) (o : Std.U64) :
    o.val ∈ liveList l ↔ l.any (marksM o) = true := by
  induction l with
  | nil => simp [liveList]
  | cons x l ih =>
    rcases x with _ | h
    · simpa [liveList, marksM] using ih
    · simp only [liveList, List.any_cons, marksM, List.mem_cons, Bool.or_eq_true, ← ih,
        decide_eq_true_eq]
      constructor
      · rintro (h' | h')
        · exact Or.inl (UScalar.eq_of_val_eq h'.symm)
        · exact Or.inr h'
      · rintro (h' | h')
        · exact Or.inl (by rw [h'])
        · exact Or.inr h'

theorem is_live_eq (L : routing.RouteLane) (o : Std.U64) :
    routing.RouteLane.impl.is_live L o = ok (L.live.val.any (marksM o)) := by
  obtain ⟨a, b, c, d, e, f, g, h, hl, h0, h1, h2, h3, h4, h5, h6, h7⟩ := array8_index L.live
  unfold routing.RouteLane.impl.is_live
  simp only [h0, h1, h2, h3, h4, h5, h6, h7, bind_ok, marks_eq, ite_true_ok, hl,
    List.any_cons, List.any_nil, Bool.or_false]

theorem has_vacancy_eq (L : routing.RouteLane) :
    routing.RouteLane.impl.has_vacancy L = ok (L.live.val.any Option.isNone) := by
  obtain ⟨a, b, c, d, e, f, g, h, hl, h0, h1, h2, h3, h4, h5, h6, h7⟩ := array8_index L.live
  unfold routing.RouteLane.impl.has_vacancy
  simp only [h0, h1, h2, h3, h4, h5, h6, h7, bind_ok, vacant_eq, ite_true_ok, hl,
    List.any_cons, List.any_nil, Bool.or_false]

theorem go_live_eq (L : routing.RouteLane) (o : Std.U64) :
    ∃ arr, routing.RouteLane.impl.go_live L o = ok { L with live := arr } ∧
      arr.val = insertL L.live.val (some o) := by
  obtain ⟨a, b, c, d, e, f, g, h, hl, h0, h1, h2, h3, h4, h5, h6, h7⟩ := array8_index L.live
  unfold routing.RouteLane.impl.go_live
  simp only [h0, h1, h2, h3, h4, h5, h6, h7, bind_ok, fill_eq]
  refine ⟨_, rfl, ?_⟩
  rw [hl]
  simp [insertL]

theorem retire_eq (L : routing.RouteLane) (o : Std.U64) :
    ∃ arr, routing.RouteLane.impl.retire L o = ok { L with live := arr } ∧
      arr.val = L.live.val.map (vacateM o) := by
  obtain ⟨a, b, c, d, e, f, g, h, hl, h0, h1, h2, h3, h4, h5, h6, h7⟩ := array8_index L.live
  unfold routing.RouteLane.impl.retire
  simp only [h0, h1, h2, h3, h4, h5, h6, h7, bind_ok, vacate_eq]
  refine ⟨_, rfl, ?_⟩
  rw [hl]
  simp

theorem mem_insertL (l : List (Option Std.U64)) (o : Std.U64) (hv : l.any Option.isNone = true)
    (n : Nat) : n ∈ liveList (insertL l (some o)) ↔ n = o.val ∨ n ∈ liveList l := by
  induction l with
  | nil => simp at hv
  | cons x l ih =>
    rcases x with _ | h
    · have hnone : insertL l none = l := by
        clear ih hv
        induction l with
        | nil => rfl
        | cons y l ih' => rcases y with _ | y <;> simp [insertL, fillM, ih']
      simp [insertL, fillM, liveList, hnone]
    · simp only [List.any_cons, Option.isNone_some, Bool.false_or] at hv
      simp only [insertL, fillM, liveList, List.mem_cons, ih hv]
      tauto

theorem mem_liveList_vacate (l : List (Option Std.U64)) (o : Std.U64) (n : Nat) :
    n ∈ liveList (l.map (vacateM o)) ↔ n ∈ liveList l ∧ n ≠ o.val := by
  induction l with
  | nil => simp [liveList]
  | cons x l ih =>
    rcases x with _ | h
    · simp [liveList, vacateM, ih]
    · by_cases e : h = o
      · subst e
        simp only [List.map_cons, vacateM, ite_true, liveList, List.mem_cons, ih]
        constructor
        · rintro ⟨h1, h2⟩; exact ⟨Or.inr h1, h2⟩
        · rintro ⟨h1 | h1, h2⟩
          · exact absurd h1 h2
          · exact ⟨h1, h2⟩
      · have : h.val ≠ o.val := fun h' => e (UScalar.eq_of_val_eq h')
        simp only [List.map_cons, vacateM, e, ite_false, liveList, List.mem_cons, ih]
        constructor
        · rintro (rfl | ⟨h1, h2⟩)
          · exact ⟨Or.inl rfl, this⟩
          · exact ⟨Or.inr h1, h2⟩
        · rintro ⟨rfl | h1, h2⟩
          · exact Or.inl rfl
          · exact Or.inr ⟨h1, h2⟩

theorem vacancy_vacate (l : List (Option Std.U64)) (o : Std.U64) (hv : l.any Option.isNone = true) :
    (l.map (vacateM o)).any Option.isNone = true := by
  induction l with
  | nil => simp at hv
  | cons x l ih =>
    rcases x with _ | h
    · simp [vacateM]
    · simp only [List.any_cons, Option.isNone_some, Bool.false_or] at hv
      simp only [List.map_cons, List.any_cons, ih hv, Bool.or_true]

/-- A lane denotes the spec state `s` of route `r`: the fresh ordinal, the forward-slot
occupancy, the reservation order with its retained tickets, the latched gate, and the live
occurrences, which are exactly the open obligations of `s`. -/
structure LaneMatches (key : Uri → Std.U64) (L : routing.RouteLane) (r : Route) (s : State) :
    Prop where
  route : RouteMatches key L.route r
  next : L.next.val = s.next
  occupied : L.occupied.val = s.occupied.length
  owners : ownersOf L.reservations = s.owners
  wf : QueueWf L.reservations
  bound : L.reservations.bound.val = r.slots
  gate : L.closure.map absClosure = s.gate
  fresh : ∀ o ∈ s.owners, o < s.next
  /-- The live positions name exactly the open obligations. -/
  alive : ∀ i, i ∈ liveOf L ↔ (s.pending i).isSome
  /-- An open obligation has no terminal journal entry and holds a forward slot. -/
  pendingOpen : ∀ i, (s.pending i).isSome → s.journal i = none ∧ i ∈ s.occupied
  /-- The reservation order never exceeds the retention. -/
  retained : s.owners.length ≤ r.slots
  /-- Every retained entry carries the stage and the frame of its open ticket. -/
  tickets : ∀ e ∈ live L.reservations.entries.val, ∃ t, s.pending e.ordinal.val = some t ∧
    t.stage = absStage e.stage ∧ CarrierMatches key r t.frame e.frame

/-! ## Lane helpers -/

theorem lane_gate_eq (L : routing.RouteLane) :
    routing.RouteLane.impl.gate L = ok (if L.closure.isSome then .Closed else .Open) := by
  unfold routing.RouteLane.impl.gate; cases L.closure <;> rfl

theorem gate_closed_iff (L : routing.RouteLane) (s : State) (h : L.closure.map absClosure = s.gate) :
    isClosed (if L.closure.isSome then .Closed else .Open) = s.gate.isSome := by
  rw [← h]; cases L.closure <;> rfl

theorem lane_gate_spec (key : Uri → Std.U64) (L : routing.RouteLane) (r : Route) (s : State)
    (h : LaneMatches key L r s) : isClosed (if L.closure.isSome then .Closed else .Open) = s.gate.isSome :=
  gate_closed_iff L s h.gate

theorem lane_discard_eq (L : routing.RouteLane) (e : forwarding.StreamerError) :
    ∃ b lc, forwarding.LossCounters.impl.record L.losses e = ok (b, lc) ∧
      routing.RouteLane.impl.discard L e =
        ok { L with losses := lc, debt := core.num.U32.saturating_add L.debt 1#u32 } := by
  obtain ⟨b, lc, h, _⟩ := LossCounters_record_spec L.losses e
  exact ⟨b, lc, h, by simp [routing.RouteLane.impl.discard, h, lift]⟩

theorem lane_refuse_full_eq (L : routing.RouteLane) (o : Std.U64) :
    ∃ b lc, forwarding.LossCounters.impl.record L.losses .Full = ok (b, lc) ∧
      routing.RouteLane.impl.refuse_full L o =
        ok (.Refused L.route.descriptor.id o .Full,
          { L with losses := lc, debt := core.num.U32.saturating_add L.debt 1#u32 }) := by
  obtain ⟨b, lc, h, hd⟩ := lane_discard_eq L .Full
  exact ⟨b, lc, h, by simp [routing.RouteLane.impl.refuse_full, hd, routing.ForwardRoute.impl.id]⟩

theorem u32_saturating_sub_one (x : Std.U32) :
    (core.num.U32.saturating_sub x 1#u32).val = x.val - 1 := by
  by_cases h : x.val = 0
  · have hx : x = 0#u32 := UScalar.eq_of_val_eq (by simpa using h)
    subst hx; rfl
  · exact u32_saturating_sub_exact x 1#u32 (by simp; omega)

theorem push_total (arr : Array (Option queue.QueueEntry) 4#usize) (e : Option queue.QueueEntry) :
    ∃ arr', queue.push arr e = ok arr' := by
  obtain ⟨a, b, c, d, _, h0, h1, h2, h3⟩ := array4_index arr
  unfold queue.push
  simp only [h0, h1, h2, h3, bind_ok]
  rcases a <;> rcases b <;> rcases c <;> rcases d <;> simp

theorem park_total' (q : queue.ForwardQueue) (i : Std.U64) (c : carrier.OpaqueCarrier) :
    ∃ v, queue.ForwardQueue.impl.park q i c = ok v := by
  obtain ⟨a, b, c', d, hl, h0, h1, h2, h3⟩ := array4_index q.entries
  obtain ⟨arr, harr, _⟩ := without_four q i a b c' d hl
  obtain ⟨arr', hp⟩ := push_total arr (some ⟨i, .Parked, c⟩)
  unfold queue.ForwardQueue.impl.park
  obtain ⟨b0, hb⟩ := ForwardQueue_has_room_total q i
  rw [hb]
  cases b0 <;> simp [h0, h1, h2, h3, without_eq, harr, hp]

theorem remove_total' (q : queue.ForwardQueue) (i : Std.U64) :
    ∃ v, queue.ForwardQueue.impl.remove q i = ok v := by
  obtain ⟨a, b, c', d, hl, h0, h1, h2, h3⟩ := array4_index q.entries
  obtain ⟨arr, harr, _⟩ := without_four q i a b c' d hl
  unfold queue.ForwardQueue.impl.remove
  rw [contains_eq]
  cases (live q.entries.val).any (fun x => x.ordinal == i) <;>
    simp [h0, h1, h2, h3, without_eq, harr]

theorem ForwardQueue_park_total (q : queue.ForwardQueue) (i : Std.U64)
    (c : carrier.OpaqueCarrier) : ∃ v, queue.ForwardQueue.impl.park q i c = ok v := park_total' q i c

theorem ForwardQueue_remove_total (q : queue.ForwardQueue) (i : Std.U64) :
    ∃ v, queue.ForwardQueue.impl.remove q i = ok v := remove_total' q i

theorem ForwardQueue_mark_invoked_total (q : queue.ForwardQueue) (i : Std.U64) :
    ∃ v, queue.ForwardQueue.impl.mark_invoked q i = ok v := by
  obtain ⟨a, b, c', d, _, h0, h1, h2, h3⟩ := array4_index q.entries
  unfold queue.ForwardQueue.impl.mark_invoked
  rw [contains_eq]
  cases (live q.entries.val).any (fun x => x.ordinal == i) <;> simp [h0, h1, h2, h3, invoke_eq]

/-- Totality of eviction and its frame conditions, for any lane. -/
theorem evict_total (L : routing.RouteLane) (c : carrier.OpaqueCarrier) (o : Std.U64)
    (p : carrier.CarrierPlacement) (wall : Option Std.U64) :
    ∃ v, routing.RouteLane.impl.evict L c o p wall = ok v ∧ v.2.next = L.next ∧
      v.2.occupied = L.occupied ∧ v.2.route = L.route ∧ v.2.closure = L.closure := by
  unfold routing.RouteLane.impl.evict
  rw [ForwardQueue_oldest_parked_eq]
  simp only [bind_ok]
  split
  · obtain ⟨_, lc, _, h⟩ := lane_refuse_full_eq L o; simp [h]
  · rename_i victim _
    rw [ForwardQueue_carrier_spec]
    simp only [bind_ok]
    split
    · obtain ⟨_, lc, _, h⟩ := lane_refuse_full_eq L o; simp [h]
    · rename_i held _
      obtain ⟨e, he⟩ := victim_cause_total held (if L.closure.isSome then .Closed else .Open) wall
      obtain ⟨⟨r1, q1⟩, hr⟩ := remove_total' L.reservations victim
      rcases r1 with _ | _
      · obtain ⟨arr, hre, _⟩ := retire_eq { L with reservations := q1 } victim
        obtain ⟨_, lc, _, hd⟩ := lane_discard_eq { L with reservations := q1, live := arr } e
        obtain ⟨⟨r2, q2⟩, hp⟩ := park_total' q1 o c
        rcases r2 with _ | _
        · obtain ⟨arr2, hgl, _⟩ := go_live_eq { L with reservations := q2, live := arr, losses := lc, debt := core.num.U32.saturating_add L.debt 1#u32 } o
          simp [lane_gate_eq, he, hr, hre, hd, hp, hgl, routing.ForwardRoute.impl.id]
        · obtain ⟨_, lc', _, h⟩ := lane_refuse_full_eq { L with reservations := q2, live := arr, losses := lc, debt := core.num.U32.saturating_add L.debt 1#u32 } o
          simp [lane_gate_eq, he, hr, hre, hd, hp, h]
      · obtain ⟨_, lc, _, h⟩ := lane_refuse_full_eq { L with reservations := q1 } o
        simp [lane_gate_eq, he, hr, h]

/-! ## Eviction -/

/-- On a full route under `oldest` overflow, eviction refines the full branch of `park`. With
no runnable reservation the newcomer is refused for `Full`. Otherwise the victim is the oldest
runnable reservation `x`, the head of `State.parked`: it is removed from the order, is no longer
live and is discarded with its own `victimCause`, which counts one loss and owes one release;
the newcomer is retained at the tail and goes live. -/
theorem evict_spec (key : Uri → Std.U64) (L : routing.RouteLane) (r : Route) (s : State)
    (hown : ownersOf L.reservations = s.owners) (hwf : QueueWf L.reservations)
    (hbound : L.reservations.bound.val = r.slots) (hgate : L.closure.map absClosure = s.gate)
    (htk : ∀ e ∈ live L.reservations.entries.val, ∃ t, s.pending e.ordinal.val = some t ∧
      t.stage = absStage e.stage ∧ CarrierMatches key r t.frame e.frame)
    (hret : s.owners.length ≤ r.slots) (hvac : L.live.val.any Option.isNone = true)
    (c : carrier.OpaqueCarrier) (o : Std.U64) (hfresh : o.val ∉ s.owners)
    (hroom : hasRoom r s o.val = false) (p : carrier.CarrierPlacement) (wall : Option Std.U64) :
    ∃ v, routing.RouteLane.impl.evict L c o p wall = ok v ∧ v.2.next = L.next ∧
      v.2.occupied = L.occupied ∧ v.2.route = L.route ∧ v.2.closure = L.closure ∧
      (s.parked = [] → v.1 = .Refused L.route.descriptor.id o .Full ∧
        v.2.reservations = L.reservations ∧ v.2.live = L.live ∧
        v.2.debt = core.num.U32.saturating_add L.debt 1#u32 ∧
        ∃ b, forwarding.LossCounters.impl.record L.losses .Full = ok (b, v.2.losses)) ∧
      (∀ x rest, s.parked = x :: rest → ∃ vi e, vi.val = x ∧
        v.1 = .Evicted L.route.descriptor.id o p vi e ∧
        absCause e = some (victimCause s x (wall.map (·.val))) ∧
        ownersOf v.2.reservations = s.owners.erase x ++ [o.val] ∧
        v.2.debt = core.num.U32.saturating_add L.debt 1#u32 ∧
        (∃ b, forwarding.LossCounters.impl.record L.losses e = ok (b, v.2.losses)) ∧
        ∀ n, n ∈ liveOf v.2 ↔ n = o.val ∨ (n ∈ liveOf L ∧ n ≠ x)) := by
  have hst : StagesMatch L.reservations s := by
    intro e he
    obtain ⟨t, ht, hs, _⟩ := htk e he
    simp [ht, hs]
  obtain ⟨vo, hvo, hvm⟩ := ForwardQueue_oldest_parked_spec L.reservations s hown hst
  rw [ForwardQueue_oldest_parked_eq] at hvo
  simp only [ok.injEq] at hvo
  unfold routing.RouteLane.impl.evict
  rw [ForwardQueue_oldest_parked_eq]
  simp only [bind_ok]
  rw [hvo]
  rcases hpk : s.parked with _ | ⟨x, rest⟩
  · have : vo = none := by rw [hpk] at hvm; cases vo <;> simp_all
    subst this
    obtain ⟨b, lc, hb, h⟩ := lane_refuse_full_eq L o
    simp only
    rw [h]
    exact ⟨_, rfl, rfl, rfl, rfl, rfl, fun _ => ⟨rfl, rfl, rfl, rfl, b, hb⟩,
      fun _ _ h => by cases h⟩
  · obtain ⟨vi, rfl, hvx⟩ : ∃ vi, vo = some vi ∧ vi.val = x := by
      rw [hpk] at hvm; cases vo <;> simp_all
    simp only
    -- the parked entry of the victim, and the entry `carrier` finds
    obtain ⟨e0, he0, he0o⟩ : ∃ e0, (live L.reservations.entries.val).find? isParkedEntry = some e0 ∧
        e0.ordinal = vi := by
      rw [Option.map_eq_some_iff] at hvo; exact hvo
    have he0m := List.mem_of_find?_eq_some he0
    obtain ⟨e1, he1⟩ : ∃ e1, (live L.reservations.entries.val).find? (fun y => y.ordinal == vi) = some e1 := by
      apply Option.isSome_iff_exists.mp
      rw [List.find?_isSome]
      exact ⟨e0, he0m, by simp [he0o]⟩
    have he1m := List.mem_of_find?_eq_some he1
    have he1o : e1.ordinal = vi := by simpa using List.find?_some he1
    rw [ForwardQueue_carrier_spec]
    simp only [heldBy, he1, Option.map_some, bind_ok]
    obtain ⟨t, ht, _, hcm⟩ := htk e1 he1m
    rw [he1o, hvx] at ht
    have hg := gate_closed_iff L s hgate
    obtain ⟨e, hve, hcause⟩ := victim_cause_spec key r t.frame e1.frame hcm s x t ht rfl
      (if L.closure.isSome then .Closed else .Open) hg.symm wall
    have hxo : x ∈ s.owners := by
      have : x ∈ s.parked := by rw [hpk]; exact List.mem_cons_self
      exact (List.mem_filter.mp this).1
    have hcont : s.owners.contains vi.val = true := by simpa [hvx] using hxo
    obtain ⟨res1, q1, hrm, hok1, _⟩ := ForwardQueue_remove_spec L.reservations hwf s hown vi
    obtain ⟨rfl, hown1, hwf1, hb1, _⟩ := hok1 hcont
    obtain ⟨arr, hre, harr⟩ := retire_eq { L with reservations := q1 } vi
    obtain ⟨b, lc, hrec, hd⟩ := lane_discard_eq { L with reservations := q1, live := arr } e
    -- room for the newcomer once the victim is gone
    have hlen := List.length_erase_of_mem hxo
    have hpos := List.length_pos_of_mem hxo
    have hroom' : hasRoom r { s with owners := s.owners.erase x } o.val = true := by
      unfold hasRoom at hroom ⊢
      simp only [Bool.or_eq_false_iff, decide_eq_false_iff_not, not_lt] at hroom
      simp only [Bool.or_eq_true, decide_eq_true_eq]
      right; omega
    obtain ⟨res2, q2, hpark, hok2, _⟩ := ForwardQueue_park_spec q1 hwf1 r
      { s with owners := s.owners.erase x } (by rw [hown1, hvx]) (by rw [hb1]; exact hbound) o c
    obtain ⟨rfl, hown2, _, _, _, _⟩ := hok2 hroom'
    obtain ⟨arr2, hgl, harr2⟩ := go_live_eq { L with reservations := q2, live := arr, losses := lc, debt := core.num.U32.saturating_add L.debt 1#u32 } o
    refine ⟨(.Evicted L.route.descriptor.id o p vi e, { L with reservations := q2, live := arr2, losses := lc, debt := core.num.U32.saturating_add L.debt 1#u32 }), ?_, rfl, rfl, rfl, rfl, ?_, ?_⟩
    · simp [lane_gate_eq, hve, hrm, hre, hd, hpark, hgl, routing.ForwardRoute.impl.id]
    · intro h; cases h
    intro x' rest' h
    simp only [List.cons.injEq] at h
    obtain ⟨rfl, rfl⟩ := h
    refine ⟨vi, e, hvx, rfl, hcause, ?_, rfl, ⟨b, hrec⟩, ?_⟩
    · rw [hown2]
      have : o.val ∉ s.owners.erase vi.val := fun h => hfresh (List.mem_of_mem_erase h)
      simp only [hvx] at this ⊢
      rw [List.erase_of_not_mem this]
    · intro n
      have hv2 : (arr.val).any Option.isNone = true := by rw [harr]; exact vacancy_vacate _ _ hvac
      show n ∈ liveList arr2.val ↔ _
      rw [harr2, mem_insertL _ _ hv2, harr, mem_liveList_vacate, hvx]
      rfl

/-! ## Ingest -/

/-- Spec `receiveCore` leaves the route untouched exactly under the first two conditions; the
Rust lane also defers once the 64-bit ordinal space is exhausted (fail-closed, never wraps) or
when no live position is vacant. The last cannot happen on a validated route: its capacity is
at most `LIVE_LIMIT`, and every live occurrence holds a forward slot. -/
def deferred (L : routing.RouteLane) (r : Route) (s : State) (cap : queue.QueueCapacity) : Prop :=
  absCapacity cap = .leave ∨ r.capacity ≤ s.occupied.length ∨ L.next.val = 2 ^ 64 - 1 ∨
    L.live.val.any Option.isNone = false

/-- Lane ingest refines `receiveCore`: deferral, the taken ordinal, the occupancy charge, the
refusal cause and placement of `refusal`/`transfer`, retention through `park` (`hasRoom`,
`enqueue`) and, on a full route under `oldest` overflow, the outcome of `park`'s eviction: the
oldest runnable reservation `x` (the head of `State.parked`) is evicted with `victimCause s x`,
one loss and one release debt, and the newcomer takes the tail (`owners.erase x ++ [next]`);
with no runnable reservation the newcomer is refused for `Full`. A taken frame goes live
exactly when it is admitted or retained. -/
theorem RouteLane_ingest_spec (key : Uri → Std.U64)
    (L : routing.RouteLane) (r : Route) (s : State) (hl : LaneMatches key L r s)
    (f : Frame) (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c)
    (hk : key f.source = key r.source → f.source = r.source) (cap : queue.QueueCapacity) (wall : Option Std.U64) :
    ∃ res L', routing.RouteLane.impl.ingest L c cap wall = ok (res, L') ∧
      (deferred L r s cap → res = .Deferred L.route.descriptor.id ∧ L' = L) ∧
      (¬ deferred L r s cap →
        L'.next.val = s.next + 1 ∧ L'.occupied.val = s.occupied.length + 1 ∧
        L'.route = L.route ∧ L'.closure = L.closure ∧
        (∀ why, refusal r s.gate.isSome (wall.map (·.val)) f = some why →
          ∃ e, res = .Refused L.route.descriptor.id L.next e ∧ absCause e = some why ∧
            L'.reservations = L.reservations ∧ L'.live = L.live ∧
            L'.debt = core.num.U32.saturating_add L.debt 1#u32 ∧
            ∃ b, forwarding.LossCounters.impl.record L.losses e = ok (b, L'.losses)) ∧
        (refusal r s.gate.isSome (wall.map (·.val)) f = none →
          ∃ p, PlacementMatches p (transfer r f) ∧
            (cap = .Available → res = .Admitted L.route.descriptor.id L.next p ∧
              L'.reservations = L.reservations ∧ L'.debt = L.debt ∧
              ∀ n, n ∈ liveOf L' ↔ n = s.next ∨ n ∈ liveOf L) ∧
            (cap = .Full → hasRoom r s s.next = true →
              res = .Parked L.route.descriptor.id L.next p ∧
              ownersOf L'.reservations = s.owners ++ [s.next] ∧ L'.debt = L.debt ∧
              ∀ n, n ∈ liveOf L' ↔ n = s.next ∨ n ∈ liveOf L) ∧
            (cap = .Full → hasRoom r s s.next = false → absOverflow L.route.descriptor.overflow ≠ .oldest →
              res = .Refused L.route.descriptor.id L.next .Full ∧
              L'.reservations = L.reservations ∧ L'.live = L.live ∧
              L'.debt = core.num.U32.saturating_add L.debt 1#u32) ∧
            (cap = .Full → hasRoom r s s.next = false → absOverflow L.route.descriptor.overflow = .oldest →
              (s.parked = [] → res = .Refused L.route.descriptor.id L.next .Full ∧
                L'.reservations = L.reservations ∧ L'.live = L.live ∧
                L'.debt = core.num.U32.saturating_add L.debt 1#u32) ∧
              (∀ x rest, s.parked = x :: rest → ∃ vi e, vi.val = x ∧
                res = .Evicted L.route.descriptor.id L.next p vi e ∧
                absCause e = some (victimCause s x (wall.map (·.val))) ∧
                ownersOf L'.reservations = s.owners.erase x ++ [s.next] ∧
                L'.debt = core.num.U32.saturating_add L.debt 1#u32 ∧
                (∃ b, forwarding.LossCounters.impl.record L.losses e = ok (b, L'.losses)) ∧
                ∀ n, n ∈ liveOf L' ↔ n = s.next ∨ (n ∈ liveOf L ∧ n ≠ x))))) := by
  have hroute := hl.route
  have hgate := lane_gate_spec key L r s hl
  obtain ⟨adm, hadm, hadmr⟩ := ForwardRoute_admit_spec key L.route r hroute f c hc hk
    (if L.closure.isSome then .Closed else .Open) wall
  rw [hgate] at hadmr
  have hcapv : L.route.descriptor.capacity.val = r.capacity := hroute.capacity
  unfold routing.RouteLane.impl.ingest
  simp only [routing.ForwardRoute.impl.id, bind_ok]
  cases cap with
  | Leave => exact ⟨_, _, by simp, fun _ => ⟨rfl, rfl⟩, fun h => absurd (Or.inl rfl) h⟩
  | Available =>
    simp only [bind_ok, Bool.false_eq_true, ite_false]
    by_cases hfull : r.capacity ≤ s.occupied.length
    · have : L.occupied ≥ L.route.descriptor.capacity := by
        simp [UScalar.le_equiv, hl.occupied, hcapv]; exact hfull
      exact ⟨_, _, by simp [this], fun _ => ⟨rfl, rfl⟩, fun h => absurd (Or.inr (Or.inl hfull)) h⟩
    have hnf : ¬ L.occupied ≥ L.route.descriptor.capacity := by
      simp [UScalar.le_equiv, hl.occupied, hcapv]; omega
    simp only [hnf, ite_false]
    by_cases hmax : L.next.val = 2 ^ 64 - 1
    · have : L.next = routing.ORDINAL_MAX := UScalar.eq_of_val_eq (by rw [hmax]; unfold routing.ORDINAL_MAX; rfl)
      exact ⟨_, _, by simp [this], fun _ => ⟨rfl, rfl⟩,
        fun h => absurd (Or.inr (Or.inr (Or.inl hmax))) h⟩
    have hnm : L.next ≠ routing.ORDINAL_MAX := fun e => hmax (by rw [e]; unfold routing.ORDINAL_MAX; rfl)
    simp only [hnm, ite_false, has_vacancy_eq, bind_ok]
    by_cases hvac : L.live.val.any Option.isNone = true
    swap
    · have hvf : L.live.val.any Option.isNone = false := by
        cases h : L.live.val.any Option.isNone
        · rfl
        · exact absurd h hvac
      exact ⟨_, _, by simp [hvf], fun _ => ⟨rfl, rfl⟩,
        fun h => absurd (Or.inr (Or.inr (Or.inr hvf))) h⟩
    have hnd : ¬ deferred L r s .Available := by
      unfold deferred
      rintro (h | h | h | h)
      · simp [absCapacity] at h
      · exact hfull h
      · exact hmax h
      · rw [hvac] at h; cases h
    simp only [hvac, ite_true, lift, bind_ok, lane_gate_eq, hadm]
    have hob := L.occupied.hBounds
    have hcb := L.route.descriptor.capacity.hBounds
    simp only [UScalarTy.numBits] at hob hcb
    have hnext := u64_saturating_add_exact L.next 1#u64
      (by have := L.next.hBounds; simp only [UScalarTy.numBits] at this; simp; omega)
    have hocc := u32_saturating_add_exact L.occupied 1#u32 (by simp; rw [hl.occupied]; omega)
    have hn1 : (core.num.U64.saturating_add L.next 1#u64).val = s.next + 1 := by
      rw [hnext, hl.next]; rfl
    have ho1 : (core.num.U32.saturating_add L.occupied 1#u32).val = s.occupied.length + 1 := by
      rw [hocc, hl.occupied]; rfl
    rcases adm with p | e
    · rcases hrs : refusal r s.gate.isSome (wall.map (·.val)) f with _ | why
      · rw [hrs] at hadmr
        simp only at hadmr
        obtain ⟨arr, hgl, harr⟩ := go_live_eq { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } L.next
        refine ⟨.Admitted L.route.descriptor.id L.next p, { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32, live := arr },
          by simp [hgl], fun h => absurd h hnd, fun _ => ⟨hn1, ho1, rfl, rfl,
          fun why h => (by rw [hrs] at h; cases h), fun _ => ⟨p, hadmr, fun _ => ⟨rfl, rfl, rfl, ?_⟩,
            fun h => (by cases h), fun h => (by cases h), fun h => (by cases h)⟩⟩⟩
        intro n
        show n ∈ liveList arr.val ↔ _
        rw [harr, mem_insertL _ _ hvac, hl.next]
        rfl
      · rw [hrs] at hadmr; simp at hadmr
    · rcases hrs : refusal r s.gate.isSome (wall.map (·.val)) f with _ | why
      · rw [hrs] at hadmr; simp at hadmr
      · rw [hrs] at hadmr
        simp only at hadmr
        obtain ⟨b, lc, hrec, hd⟩ := lane_discard_eq { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } e
        exact ⟨.Refused L.route.descriptor.id L.next e, { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32, losses := lc, debt := core.num.U32.saturating_add L.debt 1#u32 },
          by simp [hd], fun h => absurd h hnd, fun _ => ⟨hn1, ho1, rfl, rfl,
          fun why' h => ⟨e, rfl, (by rw [hrs] at h; cases h; exact hadmr), rfl, rfl, rfl, b, hrec⟩,
          fun h => (by rw [hrs] at h; cases h)⟩⟩
  | Full =>
    simp only [bind_ok, Bool.false_eq_true, ite_false]
    by_cases hfull : r.capacity ≤ s.occupied.length
    · have : L.occupied ≥ L.route.descriptor.capacity := by
        simp [UScalar.le_equiv, hl.occupied, hcapv]; exact hfull
      exact ⟨_, _, by simp [this], fun _ => ⟨rfl, rfl⟩, fun h => absurd (Or.inr (Or.inl hfull)) h⟩
    have hnf : ¬ L.occupied ≥ L.route.descriptor.capacity := by
      simp [UScalar.le_equiv, hl.occupied, hcapv]; omega
    simp only [hnf, ite_false]
    by_cases hmax : L.next.val = 2 ^ 64 - 1
    · have : L.next = routing.ORDINAL_MAX := UScalar.eq_of_val_eq (by rw [hmax]; unfold routing.ORDINAL_MAX; rfl)
      exact ⟨_, _, by simp [this], fun _ => ⟨rfl, rfl⟩,
        fun h => absurd (Or.inr (Or.inr (Or.inl hmax))) h⟩
    have hnm : L.next ≠ routing.ORDINAL_MAX := fun e => hmax (by rw [e]; unfold routing.ORDINAL_MAX; rfl)
    simp only [hnm, ite_false, has_vacancy_eq, bind_ok]
    by_cases hvac : L.live.val.any Option.isNone = true
    swap
    · have hvf : L.live.val.any Option.isNone = false := by
        cases h : L.live.val.any Option.isNone
        · rfl
        · exact absurd h hvac
      exact ⟨_, _, by simp [hvf], fun _ => ⟨rfl, rfl⟩,
        fun h => absurd (Or.inr (Or.inr (Or.inr hvf))) h⟩
    have hnd : ¬ deferred L r s .Full := by
      unfold deferred
      rintro (h | h | h | h)
      · simp [absCapacity] at h
      · exact hfull h
      · exact hmax h
      · rw [hvac] at h; cases h
    simp only [hvac, ite_true, lift, bind_ok, lane_gate_eq, hadm]
    have hob := L.occupied.hBounds
    have hcb := L.route.descriptor.capacity.hBounds
    simp only [UScalarTy.numBits] at hob hcb
    have hnext := u64_saturating_add_exact L.next 1#u64
      (by have := L.next.hBounds; simp only [UScalarTy.numBits] at this; simp; omega)
    have hocc := u32_saturating_add_exact L.occupied 1#u32 (by simp; rw [hl.occupied]; omega)
    have hn1 : (core.num.U64.saturating_add L.next 1#u64).val = s.next + 1 := by
      rw [hnext, hl.next]; rfl
    have ho1 : (core.num.U32.saturating_add L.occupied 1#u32).val = s.occupied.length + 1 := by
      rw [hocc, hl.occupied]; rfl
    have hfresh : L.next.val ∉ s.owners := by
      intro hm; exact absurd (hl.fresh _ hm) (by rw [hl.next]; exact lt_irrefl _)
    rcases adm with p | e
    · rcases hrs : refusal r s.gate.isSome (wall.map (·.val)) f with _ | why
      · rw [hrs] at hadmr
        simp only at hadmr
        obtain ⟨res1, q1, hpark, hok, herr⟩ :=
          ForwardQueue_park_spec L.reservations hl.wf r s hl.owners hl.bound L.next c
        simp only [hpark, bind_ok]
        cases hroom : hasRoom r s L.next.val
        · obtain ⟨rfl, rfl⟩ := herr hroom
          rw [hl.next] at hroom
          cases hov : L.route.descriptor.overflow with
          | Oldest =>
            obtain ⟨v, hv, hvn, hvo, hvr, hvc, hnone, hsome⟩ := evict_spec key
              { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } r s
              hl.owners hl.wf hl.bound hl.gate hl.tickets hl.retained hvac c L.next hfresh
              (by rw [hl.next]; exact hroom) p wall
            refine ⟨v.1, v.2, by simpa [hov] using hv, fun h => absurd h hnd, fun _ => ⟨?_, ?_, hvr, hvc,
              fun why h => (by rw [hrs] at h; cases h), fun _ => ⟨p, hadmr, fun h => (by cases h),
                fun _ h => (by rw [hroom] at h; cases h),
                fun _ _ h => absurd (by simp [absOverflow, hov]) h,
                fun _ _ _ => ⟨fun h => let ⟨a, b, c, d, _⟩ := hnone h; ⟨a, b, c, d⟩,
                  fun x rest hx => ?_⟩⟩⟩⟩
            · rw [hvn]; exact hn1
            · rw [hvo]; exact ho1
            · obtain ⟨vi, e, hvx, h1, h2, h3, h4, h5, h6⟩ := hsome x rest hx
              refine ⟨vi, e, hvx, h1, h2, by rw [h3, hl.next], h4, h5, fun n => ?_⟩
              rw [h6, hl.next]; rfl
          | Newest =>
            obtain ⟨b, lc, _, hrf⟩ := lane_refuse_full_eq { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } L.next
            exact ⟨.Refused L.route.descriptor.id L.next .Full, { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32, losses := lc, debt := core.num.U32.saturating_add L.debt 1#u32 },
              by simpa [hov] using hrf, fun h => absurd h hnd, fun _ => ⟨hn1, ho1, rfl, rfl,
              fun why h => (by rw [hrs] at h; cases h), fun _ => ⟨p, hadmr, fun h => (by cases h),
                fun _ h => (by rw [hroom] at h; cases h), fun _ _ _ => ⟨rfl, rfl, rfl, rfl⟩,
                fun _ _ h => absurd h (by simp [absOverflow])⟩⟩⟩
          | Atomic =>
            obtain ⟨b, lc, _, hrf⟩ := lane_refuse_full_eq { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } L.next
            exact ⟨.Refused L.route.descriptor.id L.next .Full, { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32, losses := lc, debt := core.num.U32.saturating_add L.debt 1#u32 },
              by simpa [hov] using hrf, fun h => absurd h hnd, fun _ => ⟨hn1, ho1, rfl, rfl,
              fun why h => (by rw [hrs] at h; cases h), fun _ => ⟨p, hadmr, fun h => (by cases h),
                fun _ h => (by rw [hroom] at h; cases h), fun _ _ _ => ⟨rfl, rfl, rfl, rfl⟩,
                fun _ _ h => absurd h (by simp [absOverflow])⟩⟩⟩
        · obtain ⟨rfl, howners, _⟩ := hok hroom
          rw [hl.next] at hroom
          have hfr : s.owners.erase s.next = s.owners := by
            apply List.erase_of_not_mem; rw [← hl.next]; exact hfresh
          obtain ⟨arr, hgl, harr⟩ := go_live_eq { L with reservations := q1, next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } L.next
          refine ⟨.Parked L.route.descriptor.id L.next p, { L with reservations := q1, next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32, live := arr },
            by simp [hgl], fun h => absurd h hnd, fun _ => ⟨hn1, ho1, rfl, rfl,
            fun why h => (by rw [hrs] at h; cases h), fun _ => ⟨p, hadmr, fun h => (by cases h),
              fun _ _ => ⟨rfl, ?_, rfl, ?_⟩, fun _ h => (by rw [hroom] at h; cases h),
              fun _ h => (by rw [hroom] at h; cases h)⟩⟩⟩
          · rw [howners, hl.next, hfr]
          · intro n
            show n ∈ liveList arr.val ↔ _
            rw [harr, mem_insertL _ _ hvac, hl.next]
            rfl
      · rw [hrs] at hadmr; simp at hadmr
    · rcases hrs : refusal r s.gate.isSome (wall.map (·.val)) f with _ | why
      · rw [hrs] at hadmr; simp at hadmr
      · rw [hrs] at hadmr
        simp only at hadmr
        obtain ⟨b, lc, hrec, hd⟩ := lane_discard_eq { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } e
        exact ⟨.Refused L.route.descriptor.id L.next e, { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32, losses := lc, debt := core.num.U32.saturating_add L.debt 1#u32 },
          by simp [hd], fun h => absurd h hnd, fun _ => ⟨hn1, ho1, rfl, rfl,
          fun why' h => ⟨e, rfl, (by rw [hrs] at h; cases h; exact hadmr), rfl, rfl, rfl, b, hrec⟩,
          fun h => (by rw [hrs] at h; cases h)⟩⟩

/-! ## Lane closure, settlement, discard and release -/

theorem RouteLane_close_spec (key : Uri → Std.U64) (L : routing.RouteLane) (r : Route) (s : State)
    (hl : LaneMatches key L r s) (cl : routing.RouteClosure) :
    ∃ res L', routing.RouteLane.impl.close L cl = ok (res, L') ∧
      L'.route = L.route ∧ L'.reservations = L.reservations ∧ L'.next = L.next ∧
      L'.occupied = L.occupied ∧ L'.debt = L.debt ∧ L'.losses = L.losses ∧ L'.live = L.live ∧
      (declared r (absClosure cl) = true → res = .Ok .Closed ∧
        L'.closure.map absClosure = (s.gate <|> some (absClosure cl))) ∧
      (declared r (absClosure cl) = false → res = .Err .InvalidRoute ∧ L' = L) := by
  have hd := ForwardRoute_declares_spec key L.route r hl.route cl
  unfold routing.RouteLane.impl.close
  rw [hd]
  have hg := hl.gate
  cases hdec : declared r (absClosure cl)
  · exact ⟨.Err .InvalidRoute, L, by simp, rfl, rfl, rfl, rfl, rfl, rfl, rfl, fun h => (by cases h),
      fun _ => ⟨rfl, rfl⟩⟩
  · rcases hc : L.closure with _ | old
    · rw [hc] at hg
      exact ⟨.Ok .Closed, { L with closure := some cl }, by simp [hc], rfl, rfl, rfl, rfl, rfl, rfl, rfl,
        fun _ => ⟨rfl, by simp [← hg]⟩, fun h => (by cases h)⟩
    · rw [hc] at hg
      exact ⟨.Ok .Closed, L, by simp [hc], rfl, rfl, rfl, rfl, rfl, rfl, rfl,
        fun _ => ⟨rfl, by simp [hc, ← hg]⟩, fun h => (by cases h)⟩

/-- `unreserve` accepts exactly a live ordinal: it is retired and its reservation, if any, is
freed. Anything else changes nothing. -/
theorem unreserve_spec (L : routing.RouteLane) (hw : QueueWf L.reservations) (o : Std.U64) :
    ∃ res L', routing.RouteLane.impl.unreserve L o = ok (res, L') ∧
      L'.route = L.route ∧ L'.next = L.next ∧ L'.occupied = L.occupied ∧ L'.debt = L.debt ∧
      L'.losses = L.losses ∧ L'.closure = L.closure ∧
      (o.val ∈ liveOf L → res = .Ok () ∧ (∀ n, n ∈ liveOf L' ↔ n ∈ liveOf L ∧ n ≠ o.val) ∧
        ownersOf L'.reservations = (ownersOf L.reservations).erase o.val ∧
        QueueWf L'.reservations ∧ L'.reservations.bound = L.reservations.bound ∧
        live L'.reservations.entries.val =
          (live L.reservations.entries.val).filter (fun e => e.ordinal != o)) ∧
      (o.val ∉ liveOf L → res = .Err .NothingPending ∧ L' = L) := by
  unfold routing.RouteLane.impl.unreserve
  rw [is_live_eq]
  by_cases hm : o.val ∈ liveOf L
  · have hb : L.live.val.any (marksM o) = true := (mem_liveList _ _).mp hm
    obtain ⟨arr, hre, harr⟩ := retire_eq L o
    have hlive : ∀ n, n ∈ liveList arr.val ↔ n ∈ liveOf L ∧ n ≠ o.val := by
      intro n; rw [harr, mem_liveList_vacate]; rfl
    obtain ⟨res, q', hrm, hok, herr⟩ :=
      ForwardQueue_remove_spec L.reservations hw { owners := ownersOf L.reservations } rfl o
    simp only [hb, ite_true, hre, bind_ok, hrm]
    refine ⟨.Ok (), { L with live := arr, reservations := q' }, rfl, rfl, rfl, rfl, rfl, rfl, rfl,
      fun _ => ⟨rfl, hlive, ?_⟩, fun h => absurd hm h⟩
    cases hc : (ownersOf L.reservations).contains o.val
    · obtain ⟨_, rfl⟩ := herr hc
      have hno : o.val ∉ ownersOf L.reservations := by simpa using hc
      refine ⟨(List.erase_of_not_mem hno).symm, hw, rfl, ?_⟩
      symm; apply List.filter_eq_self.mpr
      intro e he
      have : e.ordinal ≠ o := by
        intro h; apply hno; rw [← h]; exact List.mem_map_of_mem he
      simpa using this
    · obtain ⟨_, howners, hwf', hb, hl'⟩ := hok hc
      exact ⟨howners, hwf', hb, hl'⟩
  · have hb : L.live.val.any (marksM o) = false := by
      cases h : L.live.val.any (marksM o)
      · rfl
      · exact absurd ((mem_liveList _ _).mpr h) hm
    simp only [hb, Bool.false_eq_true, ite_false, bind_ok]
    exact ⟨_, _, rfl, rfl, rfl, rfl, rfl, rfl, rfl, fun h => absurd h hm, fun _ => ⟨rfl, rfl⟩⟩

/-- `settle` of an open obligation, written out. -/
theorem settle_open (s : State) (i : Nat) (res : Final) (hj : s.journal i = none) :
    settle s i res = { s with
      occupied := match res with
        | .forwarded _ => s.occupied.erase i
        | .discarded _ => s.occupied
      pending := fun n => if n == i then none else s.pending n,
      owners := s.owners.erase i,
      journal := fun n => if n == i then some res else s.journal n } := by
  cases res <;> simp [settle, hj]

/-- A worker `drop` of an open obligation, projected on what a lane denotes. -/
theorem drop_open (r : Route) (s : State) (i : Nat) (why : Cause) (rev : Reverse)
    (failure : Option FailureDetail) (t : Ticket) (hp : s.pending i = some t)
    (hj : s.journal i = none) :
    (drop r s i why rev failure).next = s.next ∧
    (drop r s i why rev failure).occupied = s.occupied ∧
    (drop r s i why rev failure).gate = s.gate ∧
    (drop r s i why rev failure).owners = s.owners.erase i ∧
    (∀ n, (drop r s i why rev failure).pending n = if n = i then none else s.pending n) ∧
    (∀ n, n ≠ i → (drop r s i why rev failure).journal n = s.journal n) ∧
    ∃ l, (drop r s i why rev failure).journal i = some (.discarded l) ∧ l.cause = why := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_⟩ <;> (try intro n) <;> (try intro hn) <;>
    simp [drop, account, settle, hp, hj] <;> (try simp [hn])

/-- The settled lane denotes the settled spec state: everything but the occurrence `o` and its
forward slot (when `fwd`) is unchanged. -/
theorem lane_settled (key : Uri → Std.U64) (L L' : routing.RouteLane) (r : Route) (s s' : State)
    (hl : LaneMatches key L r s) (o : Std.U64)
    (hr : L'.route = L.route) (hn : L'.next = L.next) (hc : L'.closure = L.closure)
    (hlive : ∀ n, n ∈ liveOf L' ↔ n ∈ liveOf L ∧ n ≠ o.val)
    (howners : ownersOf L'.reservations = (ownersOf L.reservations).erase o.val)
    (hwf : QueueWf L'.reservations) (hb : L'.reservations.bound = L.reservations.bound)
    (hent : live L'.reservations.entries.val =
      (live L.reservations.entries.val).filter (fun e => e.ordinal != o))
    (hocc : L'.occupied.val = s'.occupied.length)
    (hs'n : s'.next = s.next) (hs'g : s'.gate = s.gate) (hs'o : s'.owners = s.owners.erase o.val)
    (hs'p : ∀ n, s'.pending n = if n = o.val then none else s.pending n)
    (hs'j : ∀ n, n ≠ o.val → s'.journal n = s.journal n)
    (hs'occ : ∀ n, n ≠ o.val → n ∈ s.occupied → n ∈ s'.occupied) :
    LaneMatches key L' r s' where
  route := hr ▸ hl.route
  next := by rw [hn, hs'n]; exact hl.next
  occupied := hocc
  owners := by rw [howners, hl.owners, hs'o]
  wf := hwf
  bound := by rw [hb]; exact hl.bound
  gate := by rw [hc, hs'g]; exact hl.gate
  fresh := fun i hi => by
    rw [hs'n]; rw [hs'o] at hi; exact hl.fresh i (List.mem_of_mem_erase hi)
  alive := fun i => by
    rw [hlive, hl.alive, hs'p]
    by_cases h : i = o.val <;> simp [h]
  pendingOpen := fun i hi => by
    rw [hs'p] at hi
    by_cases h : i = o.val
    · simp [h] at hi
    · simp only [h, ite_false] at hi
      obtain ⟨hj, ho⟩ := hl.pendingOpen i hi
      exact ⟨by rw [hs'j i h]; exact hj, hs'occ i h ho⟩
  retained := by rw [hs'o]; exact le_trans List.length_erase_le hl.retained
  tickets := fun e he => by
    rw [hent] at he
    obtain ⟨he1, hne⟩ := List.mem_filter.mp he
    obtain ⟨t, ht, hst, hcm⟩ := hl.tickets e he1
    have hne' : e.ordinal.val ≠ o.val := fun h => by
      have : e.ordinal = o := UScalar.eq_of_val_eq h
      simp [this] at hne
    exact ⟨t, by rw [hs'p]; simp [hne', ht], hst, hcm⟩

/-- Settling a successful transfer refines `settle` with `Final.forwarded`: it is accepted
exactly for an open obligation, whose reservation and forward slot are freed and which is no
longer live; the settled lane denotes the settled spec state. Any other ordinal (never taken,
refused, evicted, already forwarded or discarded) is refused and changes nothing, so a duplicate
settlement cannot free another occurrence's slot. -/
theorem RouteLane_forwarded_spec (key : Uri → Std.U64) (L : routing.RouteLane) (r : Route)
    (s : State) (hl : LaneMatches key L r s) (o : Std.U64) :
    ∃ res L', routing.RouteLane.impl.forwarded L o = ok (res, L') ∧
      ((s.pending o.val).isSome → res = .Ok () ∧ L'.debt = L.debt ∧ L'.losses = L.losses ∧
        L'.occupied.val = L.occupied.val - 1 ∧
        ∀ x, LaneMatches key L' r (settle s o.val (.forwarded x))) ∧
      (s.pending o.val = none → res = .Err .NothingPending ∧ L' = L) := by
  obtain ⟨res, L1, hu, hr, hn, ho, hd, hlo, hc, hlive, hdead⟩ := unreserve_spec L hl.wf o
  unfold routing.RouteLane.impl.forwarded
  rw [hu]
  by_cases hp : (s.pending o.val).isSome
  · have hm : o.val ∈ liveOf L := (hl.alive _).mpr hp
    obtain ⟨rfl, hmem, howners, hwf, hb, hent⟩ := hlive hm
    obtain ⟨hj, hocc⟩ := hl.pendingOpen _ hp
    have hs := u32_saturating_sub_one L1.occupied
    refine ⟨.Ok (), { L1 with occupied := core.num.U32.saturating_sub L1.occupied 1#u32 },
      by simp [lift], fun _ => ⟨rfl, hd, hlo, by rw [hs, ho], fun x => ?_⟩,
      fun h => by simp [h] at hp⟩
    rw [settle_open s o.val _ hj]
    refine lane_settled key L _ r s _ hl o hr hn hc hmem howners hwf hb hent ?_ rfl rfl rfl
      (fun n => by simp) (fun n hne => by simp [hne]) (fun n hne hn' => List.mem_erase_of_ne hne |>.mpr hn')
    show (core.num.U32.saturating_sub L1.occupied 1#u32).val = (s.occupied.erase o.val).length
    rw [hs, ho, hl.occupied, List.length_erase_of_mem hocc]
  · have hm : o.val ∉ liveOf L := fun h => hp ((hl.alive _).mp h)
    obtain ⟨rfl, rfl⟩ := hdead hm
    exact ⟨_, _, by simp, fun h => absurd h hp, fun _ => ⟨rfl, rfl⟩⟩

/-- Discarding refines `drop`/`account`. A cause outside the route's loss domain (a
configuration error, or a denial by a filter the route does not declare) is refused with
`InvalidRoute`; an ordinal that is not an open obligation is refused with `NothingPending`;
both change nothing. Otherwise the loss is counted once in its cell, the storage awaits release
(the forward slot stays held) and the discarded lane denotes the spec state after `drop`. -/
theorem RouteLane_discard_live_spec (key : Uri → Std.U64) (L : routing.RouteLane) (r : Route)
    (s : State) (hl : LaneMatches key L r s) (o : Std.U64) (e : forwarding.StreamerError) :
    ∃ res L', routing.RouteLane.impl.discard_live L o e = ok (res, L') ∧
      (cellOf L.losses e = none → res = .Err .InvalidRoute ∧ L' = L) ∧
      ((cellOf L.losses e).isSome → s.pending o.val = none → res = .Err .NothingPending ∧ L' = L) ∧
      ((cellOf L.losses e).isSome → (s.pending o.val).isSome → res = .Ok () ∧
        L'.occupied = L.occupied ∧ L'.debt = core.num.U32.saturating_add L.debt 1#u32 ∧
        (∃ b, forwarding.LossCounters.impl.record L.losses e = ok (b, L'.losses)) ∧
        ∀ why rev failure, LaneMatches key L' r (drop r s o.val why rev failure)) := by
  obtain ⟨b, lc, hrec, hb, _, _⟩ := LossCounters_record_spec L.losses e
  obtain ⟨res, L1, hu, hr, hn, ho, hd, hlo, hc, hlive, hdead⟩ := unreserve_spec L hl.wf o
  unfold routing.RouteLane.impl.discard_live
  rw [hrec]
  simp only [bind_ok]
  cases hcell : cellOf L.losses e with
  | none =>
    have : b = false := by rw [hb, hcell]; rfl
    subst this
    exact ⟨_, _, by simp, fun _ => ⟨rfl, rfl⟩, fun h => by simp at h, fun h => by simp at h⟩
  | some k =>
    have : b = true := by rw [hb, hcell]; rfl
    subst this
    simp only [ite_true, hu, bind_ok]
    by_cases hp : (s.pending o.val).isSome
    · have hm : o.val ∈ liveOf L := (hl.alive _).mpr hp
      obtain ⟨rfl, hmem, howners, hwf, hb', hent⟩ := hlive hm
      obtain ⟨hj, hocc⟩ := hl.pendingOpen _ hp
      obtain ⟨t, ht⟩ := Option.isSome_iff_exists.mp hp
      refine ⟨.Ok (), { L1 with losses := lc, debt := core.num.U32.saturating_add L1.debt 1#u32 },
        by simp [lift], fun h => by simp at h, fun _ h => by simp [h] at hp,
        fun _ _ => ⟨rfl, ho, by rw [hd], ⟨true, rfl⟩, fun why rev failure => ?_⟩⟩
      obtain ⟨d1, d2, d3, d4, d5, d6, _⟩ := drop_open r s o.val why rev failure t ht hj
      exact lane_settled key L _ r s _ hl o hr hn hc hmem howners hwf hb' hent
        (by show L1.occupied.val = _; rw [ho, d2, hl.occupied]) d1 d3 d4 d5 d6
        (fun n _ hn' => by rw [d2]; exact hn')
    · have hm : o.val ∉ liveOf L := fun h => hp ((hl.alive _).mp h)
      obtain ⟨rfl, rfl⟩ := hdead hm
      exact ⟨_, _, by simp, fun h => by simp at h, fun _ _ => ⟨rfl, rfl⟩, fun _ h => absurd h hp⟩

/-- Releasing discarded storage frees one forward slot and one release debt, and touches neither
the reservations nor the live occurrences (the anonymous counterpart of `step .release`). -/
theorem RouteLane_release_spec (L : routing.RouteLane) :
    ∃ res L', routing.RouteLane.impl.release L = ok (res, L') ∧
      (0 < L.debt.val ∧ 0 < L.occupied.val → res = .Ok () ∧ L'.debt.val = L.debt.val - 1 ∧
        L'.occupied.val = L.occupied.val - 1 ∧ L'.reservations = L.reservations ∧
        L'.live = L.live) ∧
      (L.debt.val = 0 ∨ L.occupied.val = 0 → res = .Err .NothingPending ∧ L' = L) := by
  unfold routing.RouteLane.impl.release
  by_cases hd : L.debt.val = 0
  · have : L.debt = 0#u32 := UScalar.eq_of_val_eq (by simpa using hd)
    exact ⟨_, L, by simp [this], fun h => absurd h.1 (by omega), fun _ => ⟨rfl, rfl⟩⟩
  · have hd' : L.debt ≠ 0#u32 := fun e => hd (by rw [e]; rfl)
    by_cases ho : L.occupied.val = 0
    · have : L.occupied = 0#u32 := UScalar.eq_of_val_eq (by simpa using ho)
      exact ⟨_, L, by simp [hd', this], fun h => absurd h.2 (by omega), fun _ => ⟨rfl, rfl⟩⟩
    · have ho' : L.occupied ≠ 0#u32 := fun e => ho (by rw [e]; rfl)
      have s1 := u32_saturating_sub_exact L.debt 1#u32 (by simp; omega)
      have s2 := u32_saturating_sub_exact L.occupied 1#u32 (by simp; omega)
      refine ⟨.Ok (), { L with occupied := core.num.U32.saturating_sub L.occupied 1#u32, debt := core.num.U32.saturating_sub L.debt 1#u32 }, by simp [hd', ho', lift],
        fun _ => ⟨rfl, by rw [s1]; rfl, by rw [s2]; rfl, rfl, rfl⟩, fun h => absurd h (by omega)⟩

theorem RouteLane_new_spec (ρ : routing.ForwardRoute) :
    ∃ L, routing.RouteLane.impl.new ρ = ok L ∧ L.route = ρ ∧ ownersOf L.reservations = [] ∧
      QueueWf L.reservations ∧ L.reservations.bound.val = min ρ.descriptor.retention.val 4 ∧
      L.closure = none ∧ L.next = 0#u64 ∧ L.occupied = 0#u32 ∧ L.debt = 0#u32 ∧
      liveOf L = [] ∧ L.losses.filter = ρ.descriptor.encoding_filter.map (·.filter) ∧
      ∀ e, absTally (tallyModel L.losses e) = {} := by
  obtain ⟨q, hq, ho, hw, hb⟩ := with_bound_spec ρ.descriptor.retention
  obtain ⟨lc, hlc, hf, hz⟩ := LossCounters_new_spec (ρ.descriptor.encoding_filter.map (·.filter))
  refine ⟨⟨ρ, q, none, lc, 0#u64, 0#u32, 0#u32, routing.NO_LIVE⟩, ?_, rfl, ho, hw, hb, rfl, rfl,
    rfl, rfl, by simp [liveOf, routing.NO_LIVE, liveList], hf, hz⟩
  unfold routing.RouteLane.impl.new
  rcases h : ρ.descriptor.encoding_filter with _ | fl
  · simp only [h, Option.map_none] at hlc; simp [hq, hlc]
  · simp only [h, Option.map_some] at hlc; simp [hq, hlc]

/-! ## Kernel -/

/-- The lane a kernel holds for route identity `id`. -/
def laneOf (k : routing.UStreamerKernel) (id : Std.U32) : Option routing.RouteLane :=
  if k.primary.route.descriptor.id = id then some k.primary
  else match k.secondary with
    | some l => if l.route.descriptor.id = id then some l else none
    | none => none

theorem lane_eq (k : routing.UStreamerKernel) (id : Std.U32) :
    routing.UStreamerKernel.impl.lane k id = ok (laneOf k id) := by
  unfold routing.UStreamerKernel.impl.lane laneOf
  simp only [routing.ForwardRoute.impl.id, bind_ok]
  split
  · rfl
  · rcases k.secondary with _ | l
    · rfl
    · simp only [bind_ok]; split <;> rfl

theorem UStreamerKernel_new_spec (cfg : config.ValidatedStreamerConfig) :
    ∃ k, routing.UStreamerKernel.impl.new cfg = ok k ∧ k.primary.route = cfg.first ∧
      k.secondary.map (·.route) = cfg.second ∧ k.unreserved_total = 0#u32 ∧
      ownersOf k.primary.reservations = [] ∧ k.primary.next = 0#u64 ∧ k.primary.occupied = 0#u32 := by
  obtain ⟨L, hL, hr, ho, _, _, _, hn, hoc, _⟩ := RouteLane_new_spec cfg.first
  unfold routing.UStreamerKernel.impl.new
  simp only [config.ValidatedStreamerConfig.impl.primary, config.ValidatedStreamerConfig.impl.secondary,
    hL, bind_ok]
  rcases hs : cfg.second with _ | ρ
  · exact ⟨⟨L, none, 0#u32⟩, rfl, hr, rfl, rfl, ho, hn, hoc⟩
  · obtain ⟨L2, hL2, hr2, _⟩ := RouteLane_new_spec ρ
    exact ⟨⟨L, some L2, 0#u32⟩, by simp [hL2], hr, by simp [hr2], rfl, ho, hn, hoc⟩

theorem UStreamerKernel_new_total (cfg : config.ValidatedStreamerConfig) :
    ∃ k, routing.UStreamerKernel.impl.new cfg = ok k := by
  obtain ⟨k, h, _⟩ := UStreamerKernel_new_spec cfg; exact ⟨k, h⟩

/-- Route lookup refines the reservation search of `Streamer.ingest`. -/
theorem UStreamerKernel_route_for_spec (k : routing.UStreamerKernel) (c : carrier.OpaqueCarrier) :
    routing.UStreamerKernel.impl.route_for k c =
      ok (if c.header.source = k.primary.route.descriptor.source then
            some k.primary.route.descriptor.id
          else match k.secondary with
            | some l => if c.header.source = l.route.descriptor.source then
                some l.route.descriptor.id else none
            | none => none) := by
  unfold routing.UStreamerKernel.impl.route_for
  simp only [ForwardRoute_reserves_eq, routing.ForwardRoute.impl.id, bind_ok]
  by_cases h : c.header.source = k.primary.route.descriptor.source
  · simp [h]
  · simp only [h, decide_false, Bool.false_eq_true, ite_false]
    rcases k.secondary with _ | l
    · rfl
    · simp only [ForwardRoute_reserves_eq, bind_ok]
      by_cases h2 : c.header.source = l.route.descriptor.source <;> simp [h2]

theorem UStreamerKernel_route_for_total (k : routing.UStreamerKernel) (c : carrier.OpaqueCarrier) :
    ∃ v, routing.UStreamerKernel.impl.route_for k c = ok v := ⟨_, UStreamerKernel_route_for_spec k c⟩

theorem lane_ingest_total (L : routing.RouteLane) (c : carrier.OpaqueCarrier)
    (cap : queue.QueueCapacity) (wall : Option Std.U64) :
    ∃ v, routing.RouteLane.impl.ingest L c cap wall = ok v := by
  unfold routing.RouteLane.impl.ingest
  obtain ⟨adm, hadm⟩ := ForwardRoute_admit_total L.route c
    (if L.closure.isSome then .Closed else .Open) wall
  simp only [routing.ForwardRoute.impl.id, lane_gate_eq, hadm, lift, bind_ok, has_vacancy_eq]
  cases cap <;> simp only [bind_ok, ite_true, Bool.false_eq_true, ite_false]
  · exact ⟨_, rfl⟩
  · split_ifs
    all_goals try exact ⟨_, rfl⟩
    rcases adm with p | e
    · obtain ⟨⟨r1, q1⟩, hp⟩ := park_total' L.reservations L.next c
      simp only [hp, bind_ok]
      rcases r1 with _ | _
      · obtain ⟨arr, h, _⟩ := go_live_eq { L with reservations := q1, next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } L.next
        simp [h]
      · cases L.route.descriptor.overflow
        · obtain ⟨_, lc, _, h⟩ := lane_refuse_full_eq { L with reservations := q1, next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } L.next
          exact ⟨_, h⟩
        · obtain ⟨v, hv, _⟩ := evict_total { L with reservations := q1, next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } c L.next p wall
          exact ⟨_, hv⟩
        · obtain ⟨_, lc, _, h⟩ := lane_refuse_full_eq { L with reservations := q1, next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } L.next
          exact ⟨_, h⟩
    · obtain ⟨_, lc, _, hd⟩ := lane_discard_eq { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } e
      simp [hd]
  · split_ifs
    all_goals try exact ⟨_, rfl⟩
    rcases adm with p | e
    · obtain ⟨arr, h, _⟩ := go_live_eq { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } L.next
      simp [h]
    · obtain ⟨_, lc, _, hd⟩ := lane_discard_eq { L with next := core.num.U64.saturating_add L.next 1#u64, occupied := core.num.U32.saturating_add L.occupied 1#u32 } e
      simp [hd]

/-- Kernel ingest refines `Streamer.ingest`: the reserving route is found before any capacity is
taken; that lane alone transitions (`RouteLane_ingest_spec`); an unreserved carrier changes no
route and bumps the saturating Streamer-wide count of `Streamer.unreserved`. -/
theorem UStreamerKernel_ingest_spec (k : routing.UStreamerKernel) (c : carrier.OpaqueCarrier)
    (cap : queue.QueueCapacity) (wall : Option Std.U64) :
    ∃ res k', routing.UStreamerKernel.impl.ingest k c cap wall = ok (res, k') ∧
      (c.header.source = k.primary.route.descriptor.source →
        routing.RouteLane.impl.ingest k.primary c cap wall = ok (res, k'.primary) ∧
        k'.secondary = k.secondary ∧ k'.unreserved_total = k.unreserved_total) ∧
      (∀ l, k.secondary = some l → c.header.source ≠ k.primary.route.descriptor.source →
        c.header.source = l.route.descriptor.source →
        ∃ l', routing.RouteLane.impl.ingest l c cap wall = ok (res, l') ∧ k'.secondary = some l' ∧
          k'.primary = k.primary ∧ k'.unreserved_total = k.unreserved_total) ∧
      ((c.header.source ≠ k.primary.route.descriptor.source ∧
          ∀ l, k.secondary = some l → c.header.source ≠ l.route.descriptor.source) →
        res = .Unreserved ∧ k'.primary = k.primary ∧ k'.secondary = k.secondary ∧
        k'.unreserved_total.val = min (k.unreserved_total.val + 1) 4294967295) := by
  have ub := k.unreserved_total.hBounds
  simp only [UScalarTy.numBits] at ub
  have hsat : (core.num.U32.saturating_add k.unreserved_total 1#u32).val =
      min (k.unreserved_total.val + 1) 4294967295 := by
    simp only [core.num.U32.saturating_add, UScalar.saturating_add, UScalar.val, BitVec.toNat_ofNat,
      UScalar.max_def, UScalarTy.numBits] at ub ⊢
    rw [Nat.mod_eq_of_lt (by omega)]
    have : (1#u32 : Std.U32).bv.toNat = 1 := rfl
    rw [this]; omega
  unfold routing.UStreamerKernel.impl.ingest
  simp only [ForwardRoute_reserves_eq, bind_ok]
  by_cases h1 : c.header.source = k.primary.route.descriptor.source
  · obtain ⟨⟨res, L'⟩, hi⟩ := lane_ingest_total k.primary c cap wall
    exact ⟨res, { k with primary := L' }, by simp [h1, hi], fun _ => ⟨hi, rfl, rfl⟩,
      fun _ _ h => absurd h1 h, fun h => absurd h1 h.1⟩
  · simp only [h1, decide_false, Bool.false_eq_true, ite_false]
    rcases hs : k.secondary with _ | l
    · exact ⟨.Unreserved, { k with unreserved_total := core.num.U32.saturating_add k.unreserved_total 1#u32 },
        by simp [lift, hs], fun h => h.elim, fun _ h => (by cases h),
        fun _ => ⟨rfl, rfl, hs, hsat⟩⟩
    · simp only [ForwardRoute_reserves_eq, bind_ok]
      by_cases h2 : c.header.source = l.route.descriptor.source
      · obtain ⟨⟨res, L'⟩, hi⟩ := lane_ingest_total l c cap wall
        exact ⟨res, { k with secondary := some L' }, by simp [h2, hi], fun h => h.elim,
          fun l0 hl0 _ _ => by cases hl0; exact ⟨L', hi, rfl, rfl, rfl⟩,
          fun h => absurd h2 (h.2 l rfl)⟩
      · exact ⟨.Unreserved, { k with unreserved_total := core.num.U32.saturating_add k.unreserved_total 1#u32 },
          by simp [h2, lift, hs], fun h => h.elim,
          fun l0 hl0 _ h => by cases hl0; exact absurd h h2, fun _ => ⟨rfl, rfl, hs, hsat⟩⟩

theorem UStreamerKernel_ingest_total (k : routing.UStreamerKernel) (c : carrier.OpaqueCarrier)
    (cap : queue.QueueCapacity) (wall : Option Std.U64) :
    ∃ v, routing.UStreamerKernel.impl.ingest k c cap wall = ok v := by
  obtain ⟨res, k', h, _⟩ := UStreamerKernel_ingest_spec k c cap wall; exact ⟨_, h⟩

/-- The Streamer-wide unreserved report: a saturated count of the exact ordinal. -/
theorem unreserved_refines (n : Nat) (u : Std.U32) (h : u.val = min n 4294967295) :
    min (u.val + 1) 4294967295 = min (n + 1) 4294967295 ∧
      UInt32.ofNat u.val = (Tally.ofOrdinal n).count := by
  refine ⟨by omega, ?_⟩
  unfold Tally.ofOrdinal
  simp only [h]
  rw [Nat.min_comm]

theorem UStreamerKernel_unreserved_spec (k : routing.UStreamerKernel) (st : Streamer)
    (h : k.unreserved_total.val = min st.unreservedOrdinal 4294967295) :
    ∃ n, routing.UStreamerKernel.impl.unreserved k = ok n ∧ UInt32.ofNat n.val = st.unreserved :=
  ⟨_, rfl, (unreserved_refines _ _ h).2⟩

theorem UStreamerKernel_unreserved_total (k : routing.UStreamerKernel) :
    ∃ n, routing.UStreamerKernel.impl.unreserved k = ok n := ⟨_, rfl⟩

/-- Lane-addressed queries read the selected lane. -/
theorem UStreamerKernel_occupied_spec (k : routing.UStreamerKernel) (id : Std.U32) :
    routing.UStreamerKernel.impl.occupied k id = ok ((laneOf k id).map (·.occupied)) := by
  unfold routing.UStreamerKernel.impl.occupied; rw [lane_eq]; cases laneOf k id <;> simp

theorem UStreamerKernel_occupied_total (k : routing.UStreamerKernel) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.occupied k id = ok v := ⟨_, UStreamerKernel_occupied_spec k id⟩

theorem UStreamerKernel_awaiting_release_spec (k : routing.UStreamerKernel) (id : Std.U32) :
    routing.UStreamerKernel.impl.awaiting_release k id = ok ((laneOf k id).map (·.debt)) := by
  unfold routing.UStreamerKernel.impl.awaiting_release; rw [lane_eq]; cases laneOf k id <;> simp

theorem UStreamerKernel_awaiting_release_total (k : routing.UStreamerKernel) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.awaiting_release k id = ok v :=
  ⟨_, UStreamerKernel_awaiting_release_spec k id⟩

theorem UStreamerKernel_gate_spec (k : routing.UStreamerKernel) (id : Std.U32) :
    routing.UStreamerKernel.impl.gate k id =
      ok ((laneOf k id).map fun l => if l.closure.isSome then .Closed else .Open) := by
  unfold routing.UStreamerKernel.impl.gate; rw [lane_eq]
  cases laneOf k id <;> simp [lane_gate_eq]

theorem UStreamerKernel_gate_total (k : routing.UStreamerKernel) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.gate k id = ok v := ⟨_, UStreamerKernel_gate_spec k id⟩

theorem UStreamerKernel_closure_spec (k : routing.UStreamerKernel) (id : Std.U32) :
    routing.UStreamerKernel.impl.closure k id = ok ((laneOf k id).bind (·.closure)) := by
  unfold routing.UStreamerKernel.impl.closure; rw [lane_eq]; cases laneOf k id <;> simp

theorem UStreamerKernel_closure_total (k : routing.UStreamerKernel) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.closure k id = ok v := ⟨_, UStreamerKernel_closure_spec k id⟩

theorem UStreamerKernel_losses_spec (k : routing.UStreamerKernel) (id : Std.U32) :
    routing.UStreamerKernel.impl.losses k id = ok ((laneOf k id).map (·.losses)) := by
  unfold routing.UStreamerKernel.impl.losses; rw [lane_eq]; cases laneOf k id <;> simp

theorem UStreamerKernel_losses_total (k : routing.UStreamerKernel) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.losses k id = ok v := ⟨_, UStreamerKernel_losses_spec k id⟩

theorem UStreamerKernel_retained_spec (k : routing.UStreamerKernel) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.retained k id = ok v ∧
      v.map (·.val) = (laneOf k id).map fun l => (live l.reservations.entries.val).length := by
  unfold routing.UStreamerKernel.impl.retained; rw [lane_eq]
  rcases laneOf k id with _ | l
  · exact ⟨none, by simp, rfl⟩
  · obtain ⟨n, hn, hv⟩ := len_eq l.reservations
    exact ⟨some n, by simp [hn], by simp [hv]⟩

theorem UStreamerKernel_retained_total (k : routing.UStreamerKernel) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.retained k id = ok v := by
  obtain ⟨v, h, _⟩ := UStreamerKernel_retained_spec k id; exact ⟨v, h⟩

/-- Route-addressed mutations act on exactly the selected lane; an unknown route is refused with
`InvalidRoute` and changes nothing. -/
def Dispatches (op : routing.RouteLane → Result (core.result.Result α forwarding.StreamerError × routing.RouteLane))
    (kop : Result (core.result.Result α forwarding.StreamerError × routing.UStreamerKernel))
    (k : routing.UStreamerKernel) (id : Std.U32) : Prop :=
  ∃ res k', kop = ok (res, k') ∧ k'.unreserved_total = k.unreserved_total ∧
    (laneOf k id = none → res = .Err .InvalidRoute ∧ k' = k) ∧
    (k.primary.route.descriptor.id = id → op k.primary = ok (res, k'.primary) ∧ k'.secondary = k.secondary) ∧
    (∀ l, k.primary.route.descriptor.id ≠ id → k.secondary = some l → l.route.descriptor.id = id →
      ∃ l', op l = ok (res, l') ∧ k'.secondary = some l' ∧ k'.primary = k.primary)

theorem dispatch_lemma {α : Type} (op : routing.RouteLane → Result (core.result.Result α forwarding.StreamerError × routing.RouteLane))
    (hop : ∀ l, ∃ v, op l = ok v) (k : routing.UStreamerKernel) (id : Std.U32)
    (kop : Result (core.result.Result α forwarding.StreamerError × routing.UStreamerKernel))
    (hk : kop = (do
      let i ← routing.ForwardRoute.impl.id k.primary.route
      if i = id then
        let (r, rl) ← op k.primary
        ok (r, { k with primary := rl })
      else match k.secondary with
        | none => ok (core.result.Result.Err forwarding.StreamerError.InvalidRoute, k)
        | some lane => do
          let i1 ← routing.ForwardRoute.impl.id lane.route
          if i1 = id then
            let (r, rl) ← op lane
            ok (r, { k with secondary := some rl })
          else ok (core.result.Result.Err forwarding.StreamerError.InvalidRoute, k))) :
    Dispatches op kop k id := by
  subst hk
  simp only [routing.ForwardRoute.impl.id, bind_ok]
  by_cases h1 : k.primary.route.descriptor.id = id
  · obtain ⟨⟨r, L⟩, hL⟩ := hop k.primary
    exact ⟨r, { k with primary := L }, by simp [h1, hL], rfl, by simp [laneOf, h1],
      fun _ => ⟨hL, rfl⟩, fun _ h => absurd h1 h⟩
  · simp only [h1, ite_false]
    rcases hs : k.secondary with _ | l
    · exact ⟨_, k, rfl, rfl, fun _ => ⟨rfl, rfl⟩, fun h => absurd h h1,
        fun _ _ h _ => by rw [hs] at h; cases h⟩
    · simp only [bind_ok]
      by_cases h2 : l.route.descriptor.id = id
      · obtain ⟨⟨r, L⟩, hL⟩ := hop l
        exact ⟨r, { k with secondary := some L }, by simp [h2, hL], rfl,
          by simp [laneOf, h1, hs, h2], fun h => absurd h h1,
          fun l0 _ hl0 _ => by rw [hs] at hl0; cases hl0; exact ⟨L, hL, rfl, rfl⟩⟩
      · exact ⟨_, k, by simp [h2], rfl, fun _ => ⟨rfl, rfl⟩, fun h => absurd h h1,
          fun l0 _ hl0 h => by rw [hs] at hl0; cases hl0; exact absurd h h2⟩

theorem lane_close_total (l : routing.RouteLane) (cl : routing.RouteClosure) :
    ∃ v, routing.RouteLane.impl.close l cl = ok v := by
  unfold routing.RouteLane.impl.close
  obtain ⟨b, hb⟩ := ForwardRoute_declares_total l.route cl
  rw [hb]
  cases b
  · simp
  · rcases l.closure <;> simp

theorem unreserve_total (l : routing.RouteLane) (o : Std.U64) :
    ∃ v, routing.RouteLane.impl.unreserve l o = ok v := by
  unfold routing.RouteLane.impl.unreserve
  rw [is_live_eq]
  obtain ⟨arr, hre, _⟩ := retire_eq l o
  obtain ⟨⟨r1, q1⟩, hv⟩ := remove_total' l.reservations o
  cases l.live.val.any (marksM o) <;> simp [hre, hv]

theorem lane_forwarded_total (l : routing.RouteLane) (o : Std.U64) :
    ∃ v, routing.RouteLane.impl.forwarded l o = ok v := by
  obtain ⟨⟨r, l1⟩, h⟩ := unreserve_total l o
  unfold routing.RouteLane.impl.forwarded
  rw [h]; cases r <;> simp [lift]

theorem lane_discard_live_total (l : routing.RouteLane) (o : Std.U64) (e : forwarding.StreamerError) :
    ∃ v, routing.RouteLane.impl.discard_live l o e = ok v := by
  obtain ⟨⟨r, l1⟩, h⟩ := unreserve_total l o
  obtain ⟨b, lc, hrec, _⟩ := LossCounters_record_spec l.losses e
  unfold routing.RouteLane.impl.discard_live
  rw [hrec]
  cases b <;> simp [h] <;> cases r <;> simp [lift]

theorem lane_release_total (l : routing.RouteLane) : ∃ v, routing.RouteLane.impl.release l = ok v := by
  obtain ⟨res, l', h, _⟩ := RouteLane_release_spec l; exact ⟨_, h⟩

theorem UStreamerKernel_close_spec (k : routing.UStreamerKernel) (id : Std.U32)
    (cl : routing.RouteClosure) :
    Dispatches (fun l => routing.RouteLane.impl.close l cl) (routing.UStreamerKernel.impl.close k id cl) k id :=
  dispatch_lemma _ (fun l => lane_close_total l cl) k id _ rfl

theorem UStreamerKernel_close_total (k : routing.UStreamerKernel) (id : Std.U32)
    (cl : routing.RouteClosure) : ∃ v, routing.UStreamerKernel.impl.close k id cl = ok v := by
  obtain ⟨res, k', h, _⟩ := UStreamerKernel_close_spec k id cl; exact ⟨_, h⟩

theorem UStreamerKernel_forwarded_spec (k : routing.UStreamerKernel) (id : Std.U32) (o : Std.U64) :
    Dispatches (fun l => routing.RouteLane.impl.forwarded l o) (routing.UStreamerKernel.impl.forwarded k id o)
      k id :=
  dispatch_lemma _ (fun l => lane_forwarded_total l o) k id _ rfl

theorem UStreamerKernel_forwarded_total (k : routing.UStreamerKernel) (id : Std.U32) (o : Std.U64) :
    ∃ v, routing.UStreamerKernel.impl.forwarded k id o = ok v := by
  obtain ⟨res, k', h, _⟩ := UStreamerKernel_forwarded_spec k id o; exact ⟨_, h⟩

theorem UStreamerKernel_discard_spec (k : routing.UStreamerKernel) (id : Std.U32) (o : Std.U64)
    (e : forwarding.StreamerError) :
    Dispatches (fun l => routing.RouteLane.impl.discard_live l o e)
      (routing.UStreamerKernel.impl.discard k id o e) k id :=
  dispatch_lemma _ (fun l => lane_discard_live_total l o e) k id _ rfl

theorem UStreamerKernel_discard_total (k : routing.UStreamerKernel) (id : Std.U32) (o : Std.U64)
    (e : forwarding.StreamerError) : ∃ v, routing.UStreamerKernel.impl.discard k id o e = ok v := by
  obtain ⟨res, k', h, _⟩ := UStreamerKernel_discard_spec k id o e; exact ⟨_, h⟩

theorem UStreamerKernel_release_spec (k : routing.UStreamerKernel) (id : Std.U32) :
    Dispatches routing.RouteLane.impl.release (routing.UStreamerKernel.impl.release k id) k id :=
  dispatch_lemma _ lane_release_total k id _ rfl

theorem UStreamerKernel_release_total (k : routing.UStreamerKernel) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.release k id = ok v := by
  obtain ⟨res, k', h, _⟩ := UStreamerKernel_release_spec k id; exact ⟨_, h⟩

end UpStreamerCoreProofs
