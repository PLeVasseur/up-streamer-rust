-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Accounting

/-!
# Refinement of one route lane against the route state of `Streamer.lean`

A `RouteLane` denotes a spec `State` through `LaneMatches`: the fresh ordinal, the forward slots
(the ledger's held ordinals are a permutation of `State.occupied`), the reservation order with the
stage and frame of each retained ticket, the latched gate, the live ordinals (exactly the open
obligations `pending`) and the ordinals that await release (exactly the occupied ones whose
journal entry is a discard), and each loss tally including its overflow bit.

Every lane operation is proved to carry `LaneMatches` from `s` to the spec's next state:
`ingest` to `receiveCore`, `forwarded` to `settle`, `discard` to `drop`, `release` to
`step .release` of the ordinal it names, and `close` to `step .close`. So the relation holds
after any history, and a release can free only the slot of the ordinal it names.
-/

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore

namespace UpStreamerCoreProofs

variable {S R M E : Std.Usize}

/-- The spec's journal records ordinal `i` as discarded. -/
def IsDiscarded (s : State) (i : Nat) : Prop := ∃ l, s.journal i = some (.discarded l)

/-- A lane denotes the spec state `s` of route `r`. -/
structure LaneMatches (key : Uri → Std.U64) (L : routing.RouteLane S R M E) (r : Route) (s : State) :
    Prop where
  route : RouteMatches key L.route r
  /-- The lane has storage for every forward slot of the route. -/
  storage : r.capacity ≤ S.val
  next : L.next.val = s.next
  /-- The held ordinals are the spec's occupied forward slots. -/
  held : (heldOf L.slots).Perm s.occupied
  /-- No ordinal holds two slots. -/
  slotsWf : SlotsWf L.slots
  /-- The live ordinals are exactly the open obligations. -/
  alive : ∀ i, i ∈ liveOf L.slots ↔ (s.pending i).isSome
  /-- The ordinals that await release are exactly the occupied, discarded ones. -/
  awaiting : ∀ i, i ∈ awaitingOf L.slots ↔ i ∈ s.occupied ∧ IsDiscarded s i
  /-- An open obligation has no terminal journal entry. -/
  opened : ∀ i, (s.pending i).isSome → s.journal i = none
  /-- Every ordinal the state knows was taken. -/
  known : ∀ i, i ∈ s.occupied ∨ (s.pending i).isSome ∨ (s.journal i).isSome → i < s.next
  owners : ownersOf L.reservations = s.owners
  wf : QueueWf L.reservations
  bound : L.reservations.bound.val = r.slots
  /-- The reservation order never exceeds the retention. -/
  retained : s.owners.length ≤ r.slots
  /-- Every retained entry carries the stage and the frame of its open ticket. -/
  tickets : ∀ e ∈ entriesOf L.reservations, ∃ t, s.pending e.ordinal.val = some t ∧
    t.stage = absStage e.stage ∧ CarrierMatches key r t.frame e.frame
  gate : L.closure.map absClosure = s.gate
  /-- The encoding-denial cell belongs to the route's own filter. -/
  filter : L.losses.filter.map (·.val) = r.encoding.map (·.1)
  /-- Every public bucket reflects the complete journal, including released losses. -/
  losses : LossesMatch L.losses r s
  /-- No internal slot, reservation, or loss-accounting invariant fault has latched. -/
  noFault : L.internal_fault = false

/-! ## Facts about a matched state -/

theorem owner_open {key : Uri → Std.U64} {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches key L r s) {o : Nat} (ho : o ∈ s.owners) : (s.pending o).isSome := by
  rw [← hl.owners] at ho
  obtain ⟨e, he, rfl⟩ := List.mem_map.mp ho
  obtain ⟨t, ht, _⟩ := hl.tickets e he
  simp [ht]

theorem next_fresh {key : Uri → Std.U64} {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches key L r s) :
    s.next ∉ s.occupied ∧ s.pending s.next = none ∧ s.journal s.next = none ∧ s.next ∉ s.owners := by
  have hp : s.pending s.next = none := by
    cases h : s.pending s.next with
    | none => rfl
    | some t => exact absurd (hl.known _ (Or.inr (Or.inl (by simp [h])))) (lt_irrefl _)
  refine ⟨fun h => absurd (hl.known _ (Or.inl h)) (lt_irrefl _), hp, ?_, fun h => ?_⟩
  · cases h : s.journal s.next with
    | none => rfl
    | some t => exact absurd (hl.known _ (Or.inr (Or.inr (by simp [h])))) (lt_irrefl _)
  · have := owner_open hl h; rw [hp] at this; cases this

theorem open_occupied {key : Uri → Std.U64} {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches key L r s) {i : Nat} (h : (s.pending i).isSome) : i ∈ s.occupied :=
  hl.held.mem_iff.mp ((held_iff _ _).mpr (Or.inl ((hl.alive i).mpr h)))

/-- Occupancy as the kernel counts it. -/
theorem occupied_count {key : Uri → Std.U64} {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches key L r s) :
    ∃ n, slots.SlotLedger.impl.count L.slots .Held = ok n ∧ n.val = s.occupied.length := by
  obtain ⟨n, h, hn⟩ := count_held_spec L.slots
  exact ⟨n, h, by rw [hn, hl.held.length_eq]⟩

/-- Release debt as the kernel counts it: the occupied ordinals whose journal entry is a discard. -/
theorem awaiting_count {key : Uri → Std.U64} {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches key L r s) :
    ∃ n, slots.SlotLedger.impl.count L.slots .Discarded = ok n ∧
      n.val = (s.occupied.filter fun i => match s.journal i with
        | some (.discarded _) => true
        | _ => false).length := by
  obtain ⟨n, h, hn⟩ := count_discarded_spec L.slots
  refine ⟨n, h, ?_⟩
  rw [hn]
  apply List.Perm.length_eq
  have hnd : s.occupied.Nodup := hl.held.nodup_iff.mp hl.slotsWf
  rw [List.perm_ext_iff_of_nodup (wf_split _ hl.slotsWf).2.1 (hnd.filter _)]
  intro i
  rw [hl.awaiting, List.mem_filter]
  apply and_congr_right
  intro _
  unfold IsDiscarded
  rcases s.journal i with _ | (_ | l) <;> simp

/-! ## Lane helpers -/

theorem lane_gate_eq (L : routing.RouteLane S R M E) :
    routing.RouteLane.impl.gate L = ok (if L.closure.isSome then .Closed else .Open) := by
  unfold routing.RouteLane.impl.gate; cases L.closure <;> rfl

theorem lane_gate_spec (key : Uri → Std.U64) (L : routing.RouteLane S R M E) (r : Route) (s : State)
    (h : LaneMatches key L r s) :
    isClosed (if L.closure.isSome then .Closed else .Open) = s.gate.isSome := by
  rw [← h.gate]; cases L.closure <;> rfl

/-! ## State changes

Each lemma carries `LaneMatches` across one kind of change. It asks only for the projections of the
new spec state, so it applies to whichever spec transition produced that state. -/

/-- A fresh occurrence was taken and refused. -/
theorem lane_refused {key : Uri → Std.U64} {L L' : routing.RouteLane S R M E} {r : Route}
    {s s' : State} (hl : LaneMatches key L r s)
    (hr : L'.route = L.route) (hc : L'.closure = L.closure) (hq : L'.reservations = L.reservations)
    (hf : L'.losses.filter = L.losses.filter) (hn : L'.next.val = s.next + 1)
    (hflt : L'.internal_fault = false)
    (hsw : SlotsWf L'.slots) (hsh : (heldOf L'.slots).Perm (s.next :: heldOf L.slots))
    (hsl : ∀ n, n ∈ liveOf L'.slots ↔ n ∈ liveOf L.slots)
    (hsa : ∀ n, n ∈ awaitingOf L'.slots ↔ n = s.next ∨ n ∈ awaitingOf L.slots)
    (hs'n : s'.next = s.next + 1) (hs'o : s'.occupied = s.next :: s.occupied)
    (hs'g : s'.gate = s.gate) (hs'w : s'.owners = s.owners)
    (hs'p : ∀ n, s'.pending n = s.pending n)
    (hs'j : ∀ n, n ≠ s.next → s'.journal n = s.journal n) (hs'd : IsDiscarded s' s.next)
    (hloss : LossesMatch L'.losses r s') :
    LaneMatches key L' r s' := by
  obtain ⟨f1, f2, f3, f4⟩ := next_fresh hl
  exact {
    route := hr ▸ hl.route
    storage := hl.storage
    next := by rw [hn, hs'n]
    held := by rw [hs'o]; exact hsh.trans (List.Perm.cons _ hl.held)
    slotsWf := hsw
    alive := fun i => by rw [hsl, hl.alive, hs'p]
    awaiting := fun i => by
      rw [hsa, hl.awaiting, hs'o, List.mem_cons]
      by_cases hi : i = s.next
      · subst hi; simp [hs'd]
      · simp only [hi, false_or, IsDiscarded, hs'j i hi]
    opened := fun i hi => by
      rw [hs'p] at hi
      have : i ≠ s.next := fun h => by rw [h, f2] at hi; cases hi
      rw [hs'j i this]; exact hl.opened i hi
    known := fun i hi => by
      rw [hs'n]
      by_cases h : i = s.next
      · omega
      · rw [hs'o, List.mem_cons, hs'p, hs'j i h] at hi
        have := hl.known i (by tauto)
        omega
    owners := by rw [hq, hs'w]; exact hl.owners
    wf := by rw [hq]; exact hl.wf
    bound := by rw [hq]; exact hl.bound
    retained := by rw [hs'w]; exact hl.retained
    tickets := fun e he => by rw [hq] at he; rw [hs'p]; exact hl.tickets e he
    gate := by rw [hc, hs'g]; exact hl.gate
    filter := by rw [hf]; exact hl.filter
    losses := hloss
    noFault := hflt }

/-- A fresh occurrence was taken and is open, with or without a reservation. -/
theorem lane_taken {key : Uri → Std.U64} {L L' : routing.RouteLane S R M E} {r : Route}
    {s s' : State} (hl : LaneMatches key L r s) (t : Ticket)
    (hr : L'.route = L.route) (hc : L'.closure = L.closure)
    (hf : L'.losses = L.losses) (hn : L'.next.val = s.next + 1)
    (hflt : L'.internal_fault = false)
    (hsw : SlotsWf L'.slots) (hsh : (heldOf L'.slots).Perm (s.next :: heldOf L.slots))
    (hsl : ∀ n, n ∈ liveOf L'.slots ↔ n = s.next ∨ n ∈ liveOf L.slots)
    (hsa : ∀ n, n ∈ awaitingOf L'.slots ↔ n ∈ awaitingOf L.slots)
    (hown : ownersOf L'.reservations = s'.owners) (hwf : QueueWf L'.reservations)
    (hb : L'.reservations.bound = L.reservations.bound) (hret : s'.owners.length ≤ r.slots)
    (hent : ∀ e ∈ entriesOf L'.reservations, e ∈ entriesOf L.reservations ∨
      (e.ordinal.val = s.next ∧ t.stage = absStage e.stage ∧ CarrierMatches key r t.frame e.frame))
    (hs'n : s'.next = s.next + 1) (hs'o : s'.occupied = s.next :: s.occupied)
    (hs'g : s'.gate = s.gate)
    (hs'p : ∀ n, s'.pending n = if n = s.next then some t else s.pending n)
    (hs'j : ∀ n, s'.journal n = s.journal n) :
    LaneMatches key L' r s' := by
  obtain ⟨f1, f2, f3, f4⟩ := next_fresh hl
  exact {
    route := hr ▸ hl.route
    storage := hl.storage
    next := by rw [hn, hs'n]
    held := by rw [hs'o]; exact hsh.trans (List.Perm.cons _ hl.held)
    slotsWf := hsw
    alive := fun i => by
      rw [hsl, hl.alive, hs'p]
      by_cases hi : i = s.next <;> simp [hi]
    awaiting := fun i => by
      rw [hsa, hl.awaiting, hs'o, List.mem_cons]
      simp only [IsDiscarded, hs'j]
      constructor
      · rintro ⟨h1, h2⟩; exact ⟨Or.inr h1, h2⟩
      · rintro ⟨h1 | h1, h2⟩
        · rw [h1, f3] at h2; obtain ⟨_, h⟩ := h2; cases h
        · exact ⟨h1, h2⟩
    opened := fun i hi => by
      rw [hs'j]
      by_cases h : i = s.next
      · rw [h]; exact f3
      · rw [hs'p, ite_eq_right h] at hi; exact hl.opened i hi
    known := fun i hi => by
      rw [hs'n]
      by_cases h : i = s.next
      · omega
      · rw [hs'o, List.mem_cons, hs'p, ite_eq_right h, hs'j] at hi
        have := hl.known i (by tauto)
        omega
    owners := hown
    wf := hwf
    bound := by rw [hb]; exact hl.bound
    retained := hret
    tickets := fun e he => by
      rcases hent e he with h | ⟨h1, h2, h3⟩
      · obtain ⟨t', ht, h2, h3⟩ := hl.tickets e h
        have : e.ordinal.val ≠ s.next := fun h => by rw [h, f2] at ht; cases ht
        exact ⟨t', by rw [hs'p, ite_eq_right this]; exact ht, h2, h3⟩
      · exact ⟨t, by rw [hs'p, ite_eq_left h1], h2, h3⟩
    gate := by rw [hc, hs'g]; exact hl.gate
    filter := by rw [hf]; exact hl.filter
    losses := by rw [hf]; exact hl.losses.take hs'n hs'j f3
    noFault := hflt }

/-- The open occurrence `o` was settled (`gone`, its slot is freed) or discarded (its slot is kept). -/
theorem lane_closed {key : Uri → Std.U64} {L L' : routing.RouteLane S R M E} {r : Route}
    {s s' : State} (hl : LaneMatches key L r s) (o : Std.U64) (ho : (s.pending o.val).isSome)
    (gone : Bool) (hr : L'.route = L.route) (hc : L'.closure = L.closure) (hn : L'.next = L.next)
    (hf : L'.losses.filter = L.losses.filter) (hflt : L'.internal_fault = false)
    (hsw : SlotsWf L'.slots)
    (hsh : (heldOf L'.slots).Perm (if gone then (heldOf L.slots).erase o.val else heldOf L.slots))
    (hsl : ∀ n, n ∈ liveOf L'.slots ↔ n ∈ liveOf L.slots ∧ n ≠ o.val)
    (hsa : ∀ n, n ∈ awaitingOf L'.slots ↔ (gone = false ∧ n = o.val) ∨ n ∈ awaitingOf L.slots)
    (hown : ownersOf L'.reservations = s.owners.erase o.val) (hwf : QueueWf L'.reservations)
    (hb : L'.reservations.bound = L.reservations.bound)
    (hent : entriesOf L'.reservations =
      (entriesOf L.reservations).filter (fun e => e.ordinal != o))
    (hs'n : s'.next = s.next)
    (hs'o : s'.occupied = if gone then s.occupied.erase o.val else s.occupied)
    (hs'g : s'.gate = s.gate) (hs'w : s'.owners = s.owners.erase o.val)
    (hs'p : ∀ n, s'.pending n = if n = o.val then none else s.pending n)
    (hs'j : ∀ n, n ≠ o.val → s'.journal n = s.journal n)
    (hs'e : gone = false → IsDiscarded s' o.val)
    (hloss : LossesMatch L'.losses r s') :
    LaneMatches key L' r s' := by
  have hocc := open_occupied hl ho
  have hnd : s.occupied.Nodup := hl.held.nodup_iff.mp hl.slotsWf
  exact {
    route := hr ▸ hl.route
    storage := hl.storage
    next := by rw [hn, hs'n]; exact hl.next
    held := by
      rw [hs'o]
      cases gone
      · exact hsh.trans hl.held
      · exact hsh.trans (hl.held.erase _)
    slotsWf := hsw
    alive := fun i => by
      rw [hsl, hl.alive, hs'p]
      by_cases hi : i = o.val <;> simp [hi]
    awaiting := fun i => by
      rw [hsa, hl.awaiting, hs'o]
      by_cases hi : i = o.val
      · subst hi
        cases gone
        · simp [hocc, hs'e rfl]
        · have h1 : ¬ IsDiscarded s o.val := by
            rintro ⟨l, h⟩; rw [hl.opened _ ho] at h; cases h
          have h2 : o.val ∉ s.occupied.erase o.val := fun h => (hnd.mem_erase_iff.mp h).1 rfl
          simp [h1, h2]
      · simp only [hi, and_false, false_or, IsDiscarded, hs'j i hi]
        cases gone
        · simp
        · simp [List.mem_erase_of_ne hi]
    opened := fun i hi => by
      rw [hs'p] at hi
      by_cases h : i = o.val
      · rw [ite_eq_left h] at hi; cases hi
      · rw [ite_eq_right h] at hi; rw [hs'j i h]; exact hl.opened i hi
    known := fun i hi => by
      rw [hs'n]
      by_cases h : i = o.val
      · rw [h]; exact hl.known _ (Or.inr (Or.inl ho))
      · rw [hs'p, ite_eq_right h, hs'j i h] at hi
        refine hl.known i ?_
        rcases hi with h1 | h1
        · left; rw [hs'o] at h1
          cases gone
          · exact h1
          · exact List.mem_of_mem_erase h1
        · exact Or.inr h1
    owners := by rw [hown, hs'w]
    wf := hwf
    bound := by rw [hb]; exact hl.bound
    retained := by rw [hs'w]; exact le_trans List.length_erase_le hl.retained
    tickets := fun e he => by
      rw [hent] at he
      obtain ⟨he1, hne⟩ := List.mem_filter.mp he
      obtain ⟨t, ht, hst, hcm⟩ := hl.tickets e he1
      have hne' : e.ordinal.val ≠ o.val := fun h => by simp [UScalar.eq_of_val_eq h] at hne
      exact ⟨t, by rw [hs'p, ite_eq_right hne']; exact ht, hst, hcm⟩
    gate := by rw [hc, hs'g]; exact hl.gate
    filter := by rw [hf]; exact hl.filter
    losses := hloss
    noFault := hflt }

/-! ## Projections of the spec transitions -/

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

/-- `account` of an occurrence without a journal entry, projected on what a lane denotes. -/
theorem account_open (r : Route) (s : State) (i : Nat) (input : Option Frame) (why : Cause)
    (who : CounterOwner) (rev : Reverse) (failure : Option FailureDetail)
    (hj : s.journal i = none) :
    (account r s i input why who rev failure).next = s.next ∧
    (account r s i input why who rev failure).occupied = s.occupied ∧
    (account r s i input why who rev failure).gate = s.gate ∧
    (account r s i input why who rev failure).owners = s.owners.erase i ∧
    (∀ n, (account r s i input why who rev failure).pending n =
      if n = i then none else s.pending n) ∧
    (∀ n, n ≠ i → (account r s i input why who rev failure).journal n = s.journal n) ∧
    ∃ l, (account r s i input why who rev failure).journal i = some (.discarded l) ∧
      l.cause = why := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_⟩ <;> (try intro n) <;> (try intro hn) <;>
    simp [account, settle, hj]; simp [hn]

theorem drop_eq_account (r : Route) (s : State) (i : Nat) (why : Cause) (rev : Reverse)
    (failure : Option FailureDetail) (t : Ticket) (hp : s.pending i = some t) :
    drop r s i why rev failure = account r s i (some t.frame) why .worker rev failure := by
  simp [drop, hp]

/-! ## Settlement, discard, release and closure -/

theorem not_live {key : Uri → Std.U64} {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches key L r s) {o : Std.U64} (hp : s.pending o.val = none) :
    o.val ∉ liveOf L.slots := fun h => by have := (hl.alive _).mp h; rw [hp] at this; cases this

/-- Settling a successful transfer refines `settle` with `Final.forwarded`: it is accepted exactly
for an open obligation. Any other ordinal (never taken, refused, evicted, already forwarded or
discarded) is refused and changes nothing. -/
theorem RouteLane_forwarded_spec (key : Uri → Std.U64) (L : routing.RouteLane S R M E) (r : Route)
    (s : State) (hl : LaneMatches key L r s) (o : Std.U64) :
    ∃ res L', routing.RouteLane.impl.forwarded L o = ok (res, L') ∧
      ((s.pending o.val).isSome → res = .Ok () ∧ L'.route = L.route ∧ L'.next = L.next ∧
        ∀ x, LaneMatches key L' r (settle s o.val (.forwarded x))) ∧
      (s.pending o.val = none → res = .Err .NotLive ∧ L' = L) := by
  unfold routing.RouteLane.impl.forwarded
  by_cases hp : (s.pending o.val).isSome
  · obtain ⟨sl, h1, hw, hh, hlv, haw⟩ := ledger_forward L.slots hl.slotsWf o ((hl.alive _).mpr hp)
    obtain ⟨res, q, h2, hremOk, hremErr, ho, hwf, hb, he⟩ :=
      ForwardQueue_remove_spec L.reservations hl.wf s hl.owners o
    have hres : res = .Ok () ∨ res = .Err .NotRetained := by
      cases hmem : s.owners.contains o.val
      · exact Or.inr (hremErr hmem).1
      · exact Or.inl (hremOk hmem)
    have hstep : routing.RouteLane.impl.forwarded L o =
        ok (.Ok (), { L with reservations := q, slots := sl }) := by
      unfold routing.RouteLane.impl.forwarded
      rcases hres with rfl | rfl <;> simp [h1, h2]
    refine ⟨.Ok (), { L with reservations := q, slots := sl }, hstep,
      fun _ => ⟨rfl, rfl, rfl, fun x => ?_⟩, fun h => (by rw [h] at hp; cases hp)⟩
    rw [settle_open s _ _ (hl.opened _ hp)]
    exact lane_closed (L' := { L with reservations := q, slots := sl }) hl o hp true rfl rfl rfl rfl
      hl.noFault hw hh hlv (fun n => by simp [haw n]) ho hwf hb he rfl rfl rfl rfl
      (fun n => by by_cases h : n = o.val <;> simp [h]) (fun n hn => by simp [hn])
      (fun h => (by cases h)) (hl.losses.forward o.val (hl.opened _ hp) x)
  · have hp' : s.pending o.val = none := by simpa using hp
    exact ⟨_, L, by simp [ledger_not_live L.slots o _ (not_live hl hp')], fun h => absurd h hp,
      fun _ => ⟨rfl, rfl⟩⟩

theorem cell_inDomain {key : Uri → Std.U64} {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches key L r s) (e : forwarding.ForwardError) :
    (cellOf L.losses e).isSome = inDomain r (absCause e) := cell_domain hl.filter e

/-- Discarding refines `drop`. A denial by a filter the route does not declare is refused with
`ForeignCause`, an ordinal that is not an open obligation with `NotLive`; both change nothing.
Otherwise the loss is counted once and the occurrence keeps its forward slot until its own
release. -/
theorem RouteLane_discard_spec (key : Uri → Std.U64) (L : routing.RouteLane S R M E) (r : Route)
    (s : State) (hl : LaneMatches key L r s) (o : Std.U64) (e : forwarding.ForwardError) :
    ∃ res L', routing.RouteLane.impl.discard L o e = ok (res, L') ∧
      (inDomain r (absCause e) = false → res = .Err .ForeignCause ∧ L' = L) ∧
      (inDomain r (absCause e) = true → s.pending o.val = none → res = .Err .NotLive ∧ L' = L) ∧
      (inDomain r (absCause e) = true → (s.pending o.val).isSome → res = .Ok () ∧
        L'.route = L.route ∧ L'.next = L.next ∧
        forwarding.LossCounters.impl.record L.losses e = ok (true, L'.losses) ∧
        ∀ rev failure, LaneMatches key L' r (drop r s o.val (absCause e) rev failure)) := by
  unfold routing.RouteLane.impl.discard
  rw [LossCounters_covers_spec, cell_inDomain hl]
  cases hd : inDomain r (absCause e)
  · exact ⟨_, L, by simp, fun _ => ⟨rfl, rfl⟩, fun h => (by cases h), fun h => (by cases h)⟩
  · by_cases hp : (s.pending o.val).isSome
    · obtain ⟨sl, h1, hw, hh, hlv, haw⟩ := ledger_discard L.slots hl.slotsWf o ((hl.alive _).mpr hp)
      obtain ⟨res, q, h2, hremOk, hremErr, ho, hwf, hb, he⟩ :=
        ForwardQueue_remove_spec L.reservations hl.wf s hl.owners o
      have hres : res = .Ok () ∨ res = .Err .NotRetained := by
        cases hmem : s.owners.contains o.val
        · exact Or.inr (hremErr hmem).1
        · exact Or.inl (hremOk hmem)
      obtain ⟨b, lc, h3, hb3, hf, _⟩ := LossCounters_record_spec L.losses e
      rw [cell_inDomain hl, hd] at hb3
      subst hb3
      refine ⟨.Ok (), { L with reservations := q, slots := sl, losses := lc },
        by rcases hres with rfl | rfl <;> simp [h1, h2, h3],
        fun h => (by cases h), fun _ h => (by rw [h] at hp; cases hp),
        fun _ _ => ⟨rfl, rfl, rfl, h3, fun rev failure => ?_⟩⟩
      obtain ⟨t, ht⟩ := Option.isSome_iff_exists.mp hp
      rw [drop_eq_account r s _ _ rev failure t ht]
      obtain ⟨d1, d2, d3, d4, d5, d6, l, d7, dc⟩ := account_open r s o.val (some t.frame) (absCause e)
        .worker rev failure (hl.opened _ hp)
      exact lane_closed (L' := { L with reservations := q, slots := sl, losses := lc }) hl o hp false
        rfl rfl rfl hf hl.noFault hw hh hlv (fun n => by simp [haw n]) ho hwf hb he
        d1 d2 d3 d4 d5 d6 (fun _ => ⟨l, d7⟩)
        (hl.losses.record hl.filter h3 (Or.inr ⟨hl.known _ (Or.inr (Or.inl hp)), d1⟩)
          (hl.opened _ hp) d7 d6 dc)
    · have hp' : s.pending o.val = none := by simpa using hp
      exact ⟨_, L, by simp [ledger_not_live L.slots o _ (not_live hl hp')], fun h => (by cases h),
        fun _ _ => ⟨rfl, rfl⟩, fun _ h => absurd h hp⟩

/-- Releasing names its ordinal and refines `step .release` of that ordinal. It is accepted exactly
when the ordinal is occupied and discarded, and then frees that slot and no other. A live, foreign
or already released ordinal is refused and changes nothing. -/
theorem RouteLane_release_spec (key : Uri → Std.U64) (L : routing.RouteLane S R M E) (r : Route)
    (s : State) (hl : LaneMatches key L r s) (o : Std.U64) (wall : Option Nat) (rev : Reverse) :
    ∃ res L', routing.RouteLane.impl.release L o = ok (res, L') ∧
      L'.route = L.route ∧ L'.next = L.next ∧
      LaneMatches key L' r (step r s wall rev (.release o.val)) ∧
      (o.val ∈ s.occupied ∧ IsDiscarded s o.val → res = .Ok () ∧
        (heldOf L'.slots).Perm (s.occupied.erase o.val)) ∧
      (¬ (o.val ∈ s.occupied ∧ IsDiscarded s o.val) → res = .Err .NotAwaitingRelease ∧ L' = L) := by
  have hnd : s.occupied.Nodup := hl.held.nodup_iff.mp hl.slotsWf
  -- a release event of an occurrence whose slot is already free touches only `released`
  have hsame : ¬ (o.val ∈ s.occupied ∧ IsDiscarded s o.val) →
      LaneMatches key L r (step r s wall rev (.release o.val)) := by
    intro hno
    unfold step
    simp only
    rcases hj : s.journal o.val with _ | (_ | l)
    · exact hl
    · exact hl
    · have hx : o.val ∉ s.occupied := fun h => hno ⟨h, l, hj⟩
      exact { hl with
        held := by simp only [List.erase_of_not_mem hx]; exact hl.held
        awaiting := fun i => by simp only [List.erase_of_not_mem hx]; exact hl.awaiting i
        known := fun i hi => by
          simp only [List.erase_of_not_mem hx] at hi; exact hl.known i hi }
  unfold routing.RouteLane.impl.release
  by_cases ha : o.val ∈ s.occupied ∧ IsDiscarded s o.val
  · obtain ⟨sl, h1, hw, hh, hlv, haw⟩ := ledger_release L.slots hl.slotsWf o ((hl.awaiting _).mpr ha)
    refine ⟨.Ok (), { L with slots := sl }, by simp [h1], rfl, rfl, ?_,
      fun _ => ⟨rfl, hh.trans (hl.held.erase _)⟩, fun h => absurd ha h⟩
    obtain ⟨hocc, l, hj⟩ := ha
    unfold step
    simp only [hj]
    exact { hl with
      held := hh.trans (hl.held.erase _)
      slotsWf := hw
      alive := fun i => by rw [hlv]; exact hl.alive i
      awaiting := fun i => by
        rw [haw, hl.awaiting, hnd.mem_erase_iff]
        exact ⟨fun ⟨⟨a, b⟩, c⟩ => ⟨⟨c, a⟩, b⟩, fun ⟨⟨c, a⟩, b⟩ => ⟨⟨a, b⟩, c⟩⟩
      known := fun i hi => hl.known i (by
        rcases hi with h | h
        · exact Or.inl (List.mem_of_mem_erase h)
        · exact Or.inr h) }
  · have hx : o.val ∉ awaitingOf L.slots := fun h => ha ((hl.awaiting _).mp h)
    exact ⟨_, L, by simp [ledger_not_awaiting L.slots o _ hx], rfl, rfl, hsame ha,
      fun h => absurd h ha, fun _ => ⟨rfl, rfl⟩⟩

/-- Closing refines `step .close`: a declared closure latches the first one and reports it; an
undeclared one is refused and changes nothing. -/
theorem RouteLane_close_spec (key : Uri → Std.U64) (L : routing.RouteLane S R M E) (r : Route)
    (s : State) (hl : LaneMatches key L r s) (cl : routing.RouteClosure) (wall : Option Nat)
    (rev : Reverse) :
    ∃ res L', routing.RouteLane.impl.close L cl = ok (res, L') ∧ L'.route = L.route ∧
      L'.next = L.next ∧ LaneMatches key L' r (step r s wall rev (.close (absClosure cl))) ∧
      (declared r (absClosure cl) = true → ∃ first, res = .Ok first ∧
        some (absClosure first) = (step r s wall rev (.close (absClosure cl))).gate) ∧
      (declared r (absClosure cl) = false → res = .Err .UndeclaredClosure ∧ L' = L) := by
  have hd := ForwardRoute_declares_spec key L.route r hl.route cl
  have hg := hl.gate
  unfold routing.RouteLane.impl.close step
  rw [hd]
  cases hdec : declared r (absClosure cl)
  · exact ⟨.Err .UndeclaredClosure, L, by simp, rfl, rfl, by simpa [hdec] using hl, fun h => (by cases h),
      fun _ => ⟨rfl, rfl⟩⟩
  · rcases hc : L.closure with _ | old
    · rw [hc] at hg
      refine ⟨.Ok cl, { L with closure := some cl }, by simp, rfl, rfl, ?_,
        fun _ => ⟨cl, rfl, by simp [hdec, ← hg]⟩, fun h => (by cases h)⟩
      simp only [hdec, ite_true]
      exact { hl with gate := by simp [← hg] }
    · rw [hc] at hg
      refine ⟨.Ok old, L, by simp, rfl, rfl, ?_, fun _ => ⟨old, rfl, by simp [hdec, ← hg]⟩,
        fun h => (by cases h)⟩
      simp only [hdec, ite_true]
      exact { hl with gate := by simp [hc, ← hg] }

end UpStreamerCoreProofs
