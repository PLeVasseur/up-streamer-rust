-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Accounting

/-!
# Refinement of one route lane against the route state of `Streamer.lean`

A `RouteLane` denotes a spec `State` through `LaneMatches`: the fresh ordinal, the forward slots
(the ledger's held ordinals are a permutation of `State.occupied`), the reservation order with the
stage and frame of each retained ticket, each live slot's settlement stage, retry fuel, and
attempt count, the latched gate, the live ordinals (exactly the open obligations `pending`) and
the ordinals that await release (exactly the occupied ones whose journal entry is a discard), and
each loss tally including its overflow bit.

Every lane operation is proved to carry `LaneMatches` from `s` to the spec's next state:
`ingest` to `receiveCore`, `start_submit` to `submit`, `finish_submit` to `returned`,
`forwarded` to `settle`, `discard` to `drop`, `release` to `step .release` of the ordinal it
names, and `close` to `step .close`.
-/

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore

namespace UpStreamerCoreProofs

variable {S R M E : Std.Usize}

/-- The spec's journal records ordinal `i` as discarded. -/
def IsDiscarded (s : State) (i : Nat) : Prop := ∃ l, s.journal i = some (.discarded l)

/-- A lane denotes the spec state `s` of route `r`. -/
structure LaneMatches (L : routing.RouteLane S R M E) (r : Route) (s : State) : Prop where
  route : RouteMatches L.route r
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
    t.stage = absStage e.stage ∧ CarrierMatches r t.frame e.frame
  /-- Every live slot carries the stage, retry fuel, and attempt count of its open ticket. -/
  liveTickets : ∀ occ, slots.ForwardSlot.Live occ ∈ L.slots.slots.val →
    ∃ t, s.pending occ.ordinal.val = some t ∧ t.stage = absStage occ.stage ∧
      t.fuel = occ.fuel.val ∧ (s.tx occ.ordinal.val).length = occ.attempts.val
  /-- Unused ordinals have empty transmit logs. -/
  txFresh : ∀ i, s.next ≤ i → s.tx i = []
  /-- Every parked ticket holds a reservation in `s.owners`. -/
  parkedOwned : ∀ i t, s.pending i = some t → t.stage = .parked → i ∈ s.owners
  /-- Every open ticket carries a faithful transfer for the route's semantics. -/
  faithful : ∀ i t, s.pending i = some t → faithfulUnder r.semantics r t.frame t.carrier = true
  gate : L.closure.map absClosure = s.gate
  /-- The encoding-denial cell belongs to the route's own filter. -/
  filter : L.losses.filter.map (·.val) = r.encoding.map (·.1)
  /-- Every public bucket reflects the complete journal, including released losses. -/
  losses : LossesMatch L.losses r s
  /-- No internal slot, reservation, or loss-accounting invariant fault has latched. -/
  noFault : L.internal_fault = false

/-! ## Facts about a matched state -/

theorem lane_physical {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches L r s) (p : List Nat) : LaneMatches L r { s with physical := p } :=
  { hl with }

theorem owner_open {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches L r s) {o : Nat} (ho : o ∈ s.owners) : (s.pending o).isSome := by
  rw [← hl.owners] at ho
  obtain ⟨e, he, rfl⟩ := List.mem_map.mp ho
  obtain ⟨t, ht, _⟩ := hl.tickets e he
  simp [ht]

theorem next_fresh {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches L r s) :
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

theorem open_occupied {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches L r s) {i : Nat} (h : (s.pending i).isSome) : i ∈ s.occupied :=
  hl.held.mem_iff.mp ((held_iff _ _).mpr (Or.inl ((hl.alive i).mpr h)))

/-- Occupancy as the kernel counts it. -/
theorem occupied_count {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches L r s) :
    ∃ n, slots.SlotLedger.impl.count L.slots .Held = ok n ∧ n.val = s.occupied.length := by
  obtain ⟨n, h, hn⟩ := count_held_spec L.slots
  exact ⟨n, h, by rw [hn, hl.held.length_eq]⟩

/-- Release debt as the kernel counts it: the occupied ordinals whose journal entry is a discard. -/
theorem awaiting_count {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches L r s) :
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

/-! ## Domain helpers for spec refusal causes -/

theorem expiry_ne_encoding (f : Frame) (wall : Option Nat) (k : Nat) :
    expiry f wall ≠ some (.encoding k) := by
  unfold expiry
  by_cases h1 : (f.ttl == 0) = true
  · simp [h1]
  · simp only [h1, Bool.false_eq_true, ite_false]
    cases wall with
    | none => simp
    | some now =>
      by_cases h2 : now > f.id.created + f.ttl.toNat <;> simp [h2]

/-- Any refusal produced by `refusalNative` for route `r` lies in `r`'s loss-counter domain. -/
theorem refusalNative_inDomain (r : Route) (declared : List NativeIdentity)
    (ing eg : NativeIdentity) (closed : Bool) (wall : Option Nat) (f : Frame)
    (why : Cause) (h : refusalNative r declared ing eg closed wall f = some why) :
    inDomain r why = true := by
  cases why with
  | encoding k =>
    unfold refusalNative at h
    rcases hxp : expiry f wall with _ | e
    · rw [hxp] at h
      cases closed
      · simp only [Bool.false_eq_true, ite_false] at h
        unfold limitsNative limitsNativeUnder at h
        by_cases h1 : (f.source == r.source && decide (headerWidth f > r.envelopeSlots)) = true
        · simp [h1] at h
        · simp only [h1, Bool.false_eq_true, ite_false] at h
          by_cases h2 : (f.source != r.source) = true
          · simp [h2] at h
          · simp only [h2, Bool.false_eq_true, ite_false] at h
            by_cases h3 : (!envelope f || decide (width f > r.envelopeSlots)) = true
            · simp [h3] at h
            · simp only [h3, Bool.false_eq_true, ite_false] at h
              by_cases h4 : (!metadataOK r.semantics r f) = true
              · simp [h4] at h
              · simp only [h4, Bool.false_eq_true, ite_false] at h
                cases hp : f.payload with
                | absent =>
                  simp only [checkNative, checkPayload, hp] at h
                  split_ifs at h <;> cases h
                | native n x i st =>
                  simp only [checkNative, checkPayload, hp, HOrElse.hOrElse, OrElse.orElse,
                    Option.orElse] at h
                  split_ifs at h <;> cases h
                | serialized enc bs =>
                  simp only [checkNative, checkPayload, hp] at h
                  rcases henc : r.encoding with _ | ⟨filt, admitted⟩
                  · simp only [henc] at h; split_ifs at h <;> cases h
                  · simp only [henc] at h
                    by_cases hmem : admitted.contains enc = true
                    · simp only [hmem, ite_true] at h; split_ifs at h <;> cases h
                    · simp only [hmem, Bool.false_eq_true, ite_false] at h
                      cases h
                      simp [inDomain, henc]
      · simp at h
    · rw [hxp] at h
      simp only [Option.some.injEq] at h
      subst h
      exact absurd hxp (expiry_ne_encoding f wall k)
  | _ => rfl

/-- Any refusal produced by `routeRefusal` for route `r` lies in `r`'s loss-counter domain. -/
theorem routeRefusal_inDomain (r : Route) (closed : Bool) (wall : Option Nat) (f : Frame)
    (why : Cause) (h : routeRefusal r closed wall f = some why) : inDomain r why = true := by
  unfold routeRefusal at h
  cases hi : r.ingressNative <;> cases he : r.egressNative <;> simp only [hi, he] at h
  all_goals exact refusalNative_inDomain r _ _ _ closed wall f why h

/-- Retaining after a failed submit implies room in the reservation order. -/
theorem postFailure_retain_hasRoom (r : Route) (closed : Bool) (t : Ticket)
    (wall : Option Nat) (status : UCode) (room : Bool)
    (h : postFailure r closed t wall status room = .retain) : room = true := by
  unfold postFailure at h
  cases hx : expiry t.frame wall with
  | some _ => rw [hx] at h; cases h
  | none =>
    rw [hx] at h
    cases closed with
    | true => cases h
    | false =>
      simp only [Bool.false_eq_true, ite_false] at h
      unfold failed at h
      cases room with
      | true => rfl
      | false =>
        simp only [Bool.false_eq_true, ite_false] at h
        split_ifs at h

/-- Any refusal produced by `postFailure` lies in every route's loss-counter domain. -/
theorem postFailure_inDomain (r : Route) (closed : Bool) (t : Ticket)
    (wall : Option Nat) (status : UCode) (room : Bool) (why : Cause)
    (h : postFailure r closed t wall status room = .refuse why) :
    inDomain r why = true := by
  unfold postFailure at h
  cases hx : expiry t.frame wall with
  | some e =>
    rw [hx] at h; cases h
    cases why with
    | encoding k => exact absurd hx (expiry_ne_encoding t.frame wall k)
    | _ => rfl
  | none =>
    rw [hx] at h
    cases closed with
    | true => cases h; rfl
    | false =>
      simp only [Bool.false_eq_true, ite_false] at h
      unfold failed at h
      split_ifs at h <;> cases h <;> rfl

/-! ## Lane helpers -/

theorem lane_gate_eq (L : routing.RouteLane S R M E) :
    routing.RouteLane.impl.gate L = ok (if L.closure.isSome then .Closed else .Open) := by
  unfold routing.RouteLane.impl.gate; cases L.closure <;> rfl

theorem lane_gate_spec (L : routing.RouteLane S R M E) (r : Route) (s : State)
    (h : LaneMatches L r s) :
    isClosed (if L.closure.isSome then .Closed else .Open) = s.gate.isSome := by
  rw [← h.gate]; cases L.closure <;> rfl

/-! ## State changes

Each lemma carries `LaneMatches` across one kind of change. It asks only for the projections of the
new spec state, so it applies to whichever spec transition produced that state. -/

/-- A fresh occurrence was taken and refused. -/
theorem lane_refused {L L' : routing.RouteLane S R M E} {r : Route}
    {s s' : State} (hl : LaneMatches L r s)
    (hr : L'.route = L.route) (hc : L'.closure = L.closure) (hq : L'.reservations = L.reservations)
    (hf : L'.losses.filter = L.losses.filter) (hn : L'.next.val = s.next + 1)
    (hflt : L'.internal_fault = false)
    (hsw : SlotsWf L'.slots) (hsh : (heldOf L'.slots).Perm (s.next :: heldOf L.slots))
    (hsl : ∀ n, n ∈ liveOf L'.slots ↔ n ∈ liveOf L.slots)
    (hsa : ∀ n, n ∈ awaitingOf L'.slots ↔ n = s.next ∨ n ∈ awaitingOf L.slots)
    (hslive : ∀ occ, slots.ForwardSlot.Live occ ∈ L'.slots.slots.val ↔
      slots.ForwardSlot.Live occ ∈ L.slots.slots.val)
    (hs'n : s'.next = s.next + 1) (hs'o : s'.occupied = s.next :: s.occupied)
    (hs'g : s'.gate = s.gate) (hs'w : s'.owners = s.owners) (hs'tx : s'.tx = s.tx)
    (hs'p : ∀ n, s'.pending n = s.pending n)
    (hs'j : ∀ n, n ≠ s.next → s'.journal n = s.journal n) (hs'd : IsDiscarded s' s.next)
    (hloss : LossesMatch L'.losses r s') :
    LaneMatches L' r s' := by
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
    liveTickets := fun occ hm => by
      rw [hslive] at hm
      rw [hs'p, hs'tx]
      exact hl.liveTickets occ hm
    txFresh := fun i hi => by rw [hs'tx]; exact hl.txFresh i (by omega)
    parkedOwned := fun i t hp hst => by
      rw [hs'p] at hp; rw [hs'w]; exact hl.parkedOwned i t hp hst
    faithful := fun i t hp => by rw [hs'p] at hp; exact hl.faithful i t hp
    gate := by rw [hc, hs'g]; exact hl.gate
    filter := by rw [hf]; exact hl.filter
    losses := hloss
    noFault := hflt }

/-- A fresh occurrence was taken and is open, with or without a reservation. -/
theorem lane_taken {L L' : routing.RouteLane S R M E} {r : Route}
    {s s' : State} (hl : LaneMatches L r s) (t : Ticket) (occ0 : slots.LiveOccurrence)
    (hr : L'.route = L.route) (hc : L'.closure = L.closure)
    (hf : L'.losses = L.losses) (hn : L'.next.val = s.next + 1)
    (hflt : L'.internal_fault = false)
    (hsw : SlotsWf L'.slots) (hsh : (heldOf L'.slots).Perm (s.next :: heldOf L.slots))
    (hsl : ∀ n, n ∈ liveOf L'.slots ↔ n = s.next ∨ n ∈ liveOf L.slots)
    (hsa : ∀ n, n ∈ awaitingOf L'.slots ↔ n ∈ awaitingOf L.slots)
    (hslive : ∀ occ, slots.ForwardSlot.Live occ ∈ L'.slots.slots.val ↔
      occ = occ0 ∨ slots.ForwardSlot.Live occ ∈ L.slots.slots.val)
    (hocc0 : occ0.ordinal.val = s.next ∧ t.stage = absStage occ0.stage ∧
      t.fuel = occ0.fuel.val ∧ occ0.attempts.val = 0)
    (hown : ownersOf L'.reservations = s'.owners) (hwf : QueueWf L'.reservations)
    (hb : L'.reservations.bound = L.reservations.bound) (hret : s'.owners.length ≤ r.slots)
    (hent : ∀ e ∈ entriesOf L'.reservations, e ∈ entriesOf L.reservations ∨
      (e.ordinal.val = s.next ∧ t.stage = absStage e.stage ∧ CarrierMatches r t.frame e.frame))
    (hs'n : s'.next = s.next + 1) (hs'o : s'.occupied = s.next :: s.occupied)
    (hs'g : s'.gate = s.gate) (hs'tx : s'.tx = s.tx)
    (hs'p : ∀ n, s'.pending n = if n = s.next then some t else s.pending n)
    (hs'j : ∀ n, s'.journal n = s.journal n)
    (hparkedNew : t.stage = .parked → s.next ∈ s'.owners)
    (hownersSub : ∀ i, i ∈ s.owners → i ∈ s'.owners)
    (hfaith : faithfulUnder r.semantics r t.frame t.carrier = true) :
    LaneMatches L' r s' := by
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
    liveTickets := fun occ hm => by
      rw [hslive] at hm
      rcases hm with rfl | hm
      · refine ⟨t, by rw [hs'p, ite_eq_left hocc0.1], hocc0.2.1, hocc0.2.2.1, ?_⟩
        rw [hs'tx, hocc0.1, hl.txFresh s.next (le_refl _), hocc0.2.2.2]; rfl
      · obtain ⟨t', ht', hs', hf', ha'⟩ := hl.liveTickets occ hm
        have hne : occ.ordinal.val ≠ s.next := fun h => by rw [h, f2] at ht'; cases ht'
        exact ⟨t', by rw [hs'p, ite_eq_right hne]; exact ht', hs', hf', by rw [hs'tx]; exact ha'⟩
    txFresh := fun i hi => by rw [hs'tx]; exact hl.txFresh i (by omega)
    parkedOwned := fun i t' hp hst => by
      rw [hs'p] at hp
      by_cases h : i = s.next
      · subst h; rw [ite_eq_left rfl] at hp; cases hp; exact hparkedNew hst
      · rw [ite_eq_right h] at hp; exact hownersSub i (hl.parkedOwned i t' hp hst)
    faithful := fun i t' hp => by
      rw [hs'p] at hp
      by_cases h : i = s.next
      · rw [ite_eq_left h] at hp; cases hp; exact hfaith
      · rw [ite_eq_right h] at hp; exact hl.faithful i t' hp
    gate := by rw [hc, hs'g]; exact hl.gate
    filter := by rw [hf]; exact hl.filter
    losses := by rw [hf]; exact hl.losses.take hs'n hs'j f3
    noFault := hflt }

/-- The open occurrence `o` was settled (`gone`, its slot is freed) or discarded (its slot is kept). -/
theorem lane_closed {L L' : routing.RouteLane S R M E} {r : Route}
    {s s' : State} (hl : LaneMatches L r s) (o : Std.U64) (ho : (s.pending o.val).isSome)
    (gone : Bool) (hr : L'.route = L.route) (hc : L'.closure = L.closure) (hn : L'.next = L.next)
    (hf : L'.losses.filter = L.losses.filter) (hflt : L'.internal_fault = false)
    (hsw : SlotsWf L'.slots)
    (hsh : (heldOf L'.slots).Perm (if gone then (heldOf L.slots).erase o.val else heldOf L.slots))
    (hsl : ∀ n, n ∈ liveOf L'.slots ↔ n ∈ liveOf L.slots ∧ n ≠ o.val)
    (hsa : ∀ n, n ∈ awaitingOf L'.slots ↔ (gone = false ∧ n = o.val) ∨ n ∈ awaitingOf L.slots)
    (hslive : ∀ occ, slots.ForwardSlot.Live occ ∈ L'.slots.slots.val ↔
      slots.ForwardSlot.Live occ ∈ L.slots.slots.val ∧ occ.ordinal ≠ o)
    (hown : ownersOf L'.reservations = s.owners.erase o.val) (hwf : QueueWf L'.reservations)
    (hb : L'.reservations.bound = L.reservations.bound)
    (hent : entriesOf L'.reservations =
      (entriesOf L.reservations).filter (fun e => e.ordinal != o))
    (hs'n : s'.next = s.next)
    (hs'o : s'.occupied = if gone then s.occupied.erase o.val else s.occupied)
    (hs'g : s'.gate = s.gate) (hs'w : s'.owners = s.owners.erase o.val) (hs'tx : s'.tx = s.tx)
    (hs'p : ∀ n, s'.pending n = if n = o.val then none else s.pending n)
    (hs'j : ∀ n, n ≠ o.val → s'.journal n = s.journal n)
    (hs'e : gone = false → IsDiscarded s' o.val)
    (hloss : LossesMatch L'.losses r s') :
    LaneMatches L' r s' := by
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
    liveTickets := fun occ hm => by
      obtain ⟨hm1, hne⟩ := (hslive occ).mp hm
      obtain ⟨t, ht, hst, hfu, ha⟩ := hl.liveTickets occ hm1
      have hne' : occ.ordinal.val ≠ o.val := fun h => hne (UScalar.eq_of_val_eq h)
      exact ⟨t, by rw [hs'p, ite_eq_right hne']; exact ht, hst, hfu, by rw [hs'tx]; exact ha⟩
    txFresh := fun i hi => by rw [hs'tx]; exact hl.txFresh i (by omega)
    parkedOwned := fun i t hp hst => by
      rw [hs'p] at hp
      by_cases h : i = o.val
      · rw [ite_eq_left h] at hp; cases hp
      · rw [ite_eq_right h] at hp
        rw [hs'w]
        exact (List.mem_erase_of_ne h).mpr (hl.parkedOwned i t hp hst)
    faithful := fun i t hp => by
      rw [hs'p] at hp
      by_cases h : i = o.val
      · rw [ite_eq_left h] at hp; cases hp
      · rw [ite_eq_right h] at hp; exact hl.faithful i t hp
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
    (account r s i input why who rev failure).tx = s.tx ∧
    (∀ n, (account r s i input why who rev failure).pending n =
      if n = i then none else s.pending n) ∧
    (∀ n, n ≠ i → (account r s i input why who rev failure).journal n = s.journal n) ∧
    ∃ l, (account r s i input why who rev failure).journal i = some (.discarded l) ∧
      l.cause = why := by
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩ <;> (try intro n) <;> (try intro hn) <;>
    simp [account, settle, hj]; simp [hn]

theorem drop_eq_account (r : Route) (s : State) (i : Nat) (why : Cause) (rev : Reverse)
    (failure : Option FailureDetail) (t : Ticket) (hp : s.pending i = some t) :
    drop r s i why rev failure = account r s i (some t.frame) why .worker rev failure := by
  simp [drop, hp]

/-! ## Settlement, submit custody, discard, release and closure -/

theorem not_live {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches L r s) {o : Std.U64} (hp : s.pending o.val = none) :
    o.val ∉ liveOf L.slots := fun h => by have := (hl.alive _).mp h; rw [hp] at this; cases this

theorem cell_inDomain {L : routing.RouteLane S R M E} {r : Route} {s : State}
    (hl : LaneMatches L r s) (e : forwarding.ForwardError) :
    (cellOf L.losses e).isSome = inDomain r (absCause e) := cell_domain hl.filter e

/-- Unchecked live discard used inside `start_submit` and `finish_submit` once `inDomain` is
guaranteed by the preceding check. -/
theorem discard_live_unchecked_spec (L : routing.RouteLane S R M E) (r : Route) (s : State)
    (hl : LaneMatches L r s) (o : Std.U64) (t : Ticket) (ht : s.pending o.val = some t)
    (e : forwarding.ForwardError) (hdom : inDomain r (absCause e) = true) :
    ∃ L', routing.RouteLane.impl.discard_live_unchecked L o e = ok L' ∧
      L'.route = L.route ∧ L'.next = L.next ∧
      forwarding.LossCounters.impl.record L.losses e = ok (true, L'.losses) ∧
      ∀ rev failure, LaneMatches L' r (drop r s o.val (absCause e) rev failure) := by
  have hp : (s.pending o.val).isSome := by simp [ht]
  obtain ⟨sl, h1, hw, hh, hlv, haw, hslive⟩ := ledger_discard L.slots hl.slotsWf o ((hl.alive _).mpr hp)
  obtain ⟨res, q, h2, hremOk, hremErr, ho, hwf, hb, he⟩ :=
    ForwardQueue_remove_spec L.reservations hl.wf s hl.owners o
  have hres : res = .Ok () ∨ res = .Err .NotRetained := by
    cases hmem : s.owners.contains o.val
    · exact Or.inr (hremErr hmem).1
    · exact Or.inl (hremOk hmem)
  obtain ⟨b, lc, h3, hb3, hf, _⟩ := LossCounters_record_spec L.losses e
  rw [cell_inDomain hl, hdom] at hb3
  subst hb3
  refine ⟨{ L with reservations := q, slots := sl, losses := lc, internal_fault := L.internal_fault },
    ?_, rfl, rfl, h3, fun rev failure => ?_⟩
  · unfold routing.RouteLane.impl.discard_live_unchecked
    rcases hres with rfl | rfl <;> simp [h1, h2, h3]
  · rw [drop_eq_account r s _ _ rev failure t ht]
    obtain ⟨d1, d2, d3, d4, dtx, d5, d6, l, d7, dc⟩ := account_open r s o.val (some t.frame) (absCause e)
      .worker rev failure (hl.opened _ hp)
    exact lane_closed
      (L' := { L with reservations := q, slots := sl, losses := lc, internal_fault := L.internal_fault })
      hl o hp false
      rfl rfl rfl hf hl.noFault hw hh hlv (fun n => by simp [haw n]) hslive ho hwf hb he
      d1 d2 d3 d4 dtx d5 d6 (fun _ => ⟨l, d7⟩)
      (hl.losses.record hl.filter h3 (Or.inr ⟨hl.known _ (Or.inr (Or.inl hp)), d1⟩)
        (hl.opened _ hp) d7 d6 dc)

/-- Helper: resolving the authoritative carrier (retained if in queue, otherwise caller's frame). -/
theorem resolve_carrier_matches (L : routing.RouteLane S R M E) (r : Route) (s : State)
    (hl : LaneMatches L r s) (o : Std.U64) (t : Ticket) (ht : s.pending o.val = some t)
    (frame : carrier.OpaqueCarrier) (hframe : o.val ∉ s.owners → CarrierMatches r t.frame frame) :
    (∃ retained, queue.ForwardQueue.impl.carrier L.reservations o = ok (some retained) ∧
        CarrierMatches r t.frame retained) ∨
      (queue.ForwardQueue.impl.carrier L.reservations o = ok none ∧
        CarrierMatches r t.frame frame) := by
  rw [ForwardQueue_carrier_spec L.reservations hl.wf o]
  rcases heldBy_cases L.reservations o with ⟨e, he, hord, hb⟩ | ⟨hno, hb⟩
  · obtain ⟨t', ht', _, hcm⟩ := hl.tickets e he
    rw [hord, ht] at ht'; cases ht'
    exact Or.inl ⟨e.frame, by simp [hb], hcm⟩
  · rw [hl.owners] at hno
    exact Or.inr ⟨by simp [hb], hframe hno⟩

/-- `check_submit_frame` validates the authoritative carrier and builds the attempt plan. -/
theorem check_submit_frame_spec (L : routing.RouteLane S R M E) (r : Route) (s : State)
    (hl : LaneMatches L r s) (o : Std.U64) (t : Ticket) (ht : s.pending o.val = some t)
    (n : Std.U32) (frame : carrier.OpaqueCarrier)
    (hframe : o.val ∉ s.owners → CarrierMatches r t.frame frame) (wall : Option Std.U64) :
    ∃ res, routing.RouteLane.impl.check_submit_frame L o n frame wall = ok res ∧
      match res, routeRefusal r s.gate.isSome (wall.map (·.val)) t.frame with
      | .Ok plan, none =>
        plan.loan.map (fun k => (k.route.val, k.ordinal.val, k.attempt.val)) =
          (attempt r o.val t.frame n.val).slot ∧
        plan.copies.val = (attempt r o.val t.frame n.val).copies
      | .Err cause, some why => absCause cause = why
      | _, _ => False := by
  have check_with : ∀ c, CarrierMatches r t.frame c →
      ∃ res, (do
        let rg ← routing.RouteLane.impl.gate L
        let r1 ← routing.ForwardRoute.impl.check_frame L.route c rg wall
        match r1 with
        | .Ok _ =>
          let cb ← carrier.OpaqueCarrier.impl.body c
          let fa ← forwarding.ForwardAttempt.impl.plan L.route o n cb
          ok (core.result.Result.Ok fa)
        | .Err cause => ok (core.result.Result.Err cause)) = ok res ∧
        match res, routeRefusal r s.gate.isSome (wall.map (·.val)) t.frame with
        | .Ok plan, none =>
          plan.loan.map (fun k => (k.route.val, k.ordinal.val, k.attempt.val)) =
            (attempt r o.val t.frame n.val).slot ∧
          plan.copies.val = (attempt r o.val t.frame n.val).copies
        | .Err cause, some why => absCause cause = why
        | _, _ => False := by
    intro c hc
    obtain ⟨chk, hchk, href⟩ := ForwardRoute_check_frame_spec L.route r hl.route t.frame c hc
      (if L.closure.isSome then .Closed else .Open) wall
    rw [lane_gate_spec L r s hl] at href
    rcases chk with _ | cause
    · obtain ⟨plan, hplan, hloan, hcop⟩ :=
        ForwardAttempt_plan_spec L.route r hl.route c.payload t.frame hc.body o n
      refine ⟨.Ok plan, by simp [lane_gate_eq, hchk, carrier.OpaqueCarrier.impl.body, hplan], ?_⟩
      rw [← href]; exact ⟨hloan, hcop⟩
    · refine ⟨.Err cause, by simp [lane_gate_eq, hchk], ?_⟩
      rw [← href]; rfl
  unfold routing.RouteLane.impl.check_submit_frame
  rcases resolve_carrier_matches L r s hl o t ht frame hframe with ⟨c, hc, hcm⟩ | ⟨hc, hcm⟩
  · simp only [hc, bind_ok]
    exact check_with c hcm
  · simp only [hc, bind_ok]
    exact check_with frame hcm

/-- `evaluate_finish_failure` refines `postFailure` on the authoritative carrier. -/
theorem evaluate_finish_failure_spec (L : routing.RouteLane S R M E) (r : Route) (s : State)
    (hl : LaneMatches L r s) (o : Std.U64) (t : Ticket) (ht : s.pending o.val = some t)
    (fuel : Std.U16) (hfuel : t.fuel = fuel.val) (frame : carrier.OpaqueCarrier)
    (hframe : o.val ∉ s.owners → CarrierMatches r t.frame frame)
    (status : up_core.status.RefusalCode) (wall : Option Std.U64) :
    ∃ d, routing.RouteLane.impl.evaluate_finish_failure L o fuel frame status wall = ok d ∧
      absDisposition d =
        postFailure r s.gate.isSome t (wall.map (·.val)) (absStatus status) (hasRoom r s o.val) := by
  let flag : Std.U8 := if fuel > 0#u16 then 1#u8 else 0#u8
  have hflag : decide (0 < t.fuel) = decide (0 < flag.val) := by
    rw [hfuel]
    by_cases h : fuel > 0#u16
    · have hlt : 0 < fuel.val := by scalar_tac
      simp [flag, h, hlt]
    · have hle : fuel.val = 0 := by scalar_tac
      simp [flag, h, hle]
  have eval_with : ∀ c, CarrierMatches r t.frame c →
      ∃ d, (do
        let rg ← routing.RouteLane.impl.gate L
        forwarding.failure_disposition L.route c rg wall
          { status, has_room := hasRoom r s o.val, fuel := flag }) = ok d ∧
        absDisposition d =
          postFailure r s.gate.isSome t (wall.map (·.val)) (absStatus status) (hasRoom r s o.val) := by
    intro c hc
    obtain ⟨d, hd, had⟩ := failure_disposition_flag_spec L.route r hl.route t.frame c hc t rfl
      { status, has_room := hasRoom r s o.val, fuel := flag } hflag
      (if L.closure.isSome then .Closed else .Open) wall
    rw [lane_gate_spec L r s hl] at had
    exact ⟨d, by simp [lane_gate_eq, hd], had⟩
  unfold routing.RouteLane.impl.evaluate_finish_failure
  rw [ForwardQueue_has_room_spec L.reservations hl.wf r s hl.owners hl.bound o]
  simp only [bind_ok]
  have hflag_eq : (if fuel > 0#u16 then ok 1#u8 else ok 0#u8) = ok flag := by
    by_cases h : fuel > 0#u16 <;> simp [flag, h]
  rw [hflag_eq, bind_ok]
  rcases resolve_carrier_matches L r s hl o t ht frame hframe with ⟨c, hc, hcm⟩ | ⟨hc, hcm⟩
  · simp only [hc, bind_ok]
    exact eval_with c hcm
  · simp only [hc, bind_ok]
    exact eval_with frame hcm

/-- Starting a submit attempt refines `Streamer.submit`: marks any retained reservation invoked
(so `Oldest` overflow cannot evict an in-flight occurrence), decrements parked retry fuel,
increments the attempt counter, and returns the exact attempt plan; or discards and accounts
any pre-submit refusal. -/
theorem RouteLane_start_submit_spec (L : routing.RouteLane S R M E) (r : Route) (s : State)
    (hl : LaneMatches L r s) (o : Std.U64) (frame : carrier.OpaqueCarrier)
    (hframe : ∀ t, s.pending o.val = some t → o.val ∉ s.owners → CarrierMatches r t.frame frame)
    (hatt : (s.tx o.val).length < 2 ^ 32 - 1)
    (wall : Option Std.U64) (rev : Reverse) :
    ∃ res L', routing.RouteLane.impl.start_submit L o frame wall = ok (res, L') ∧
      L'.route = L.route ∧ L'.next = L.next ∧
      LaneMatches L' r ((s.pending o.val).elim s fun t =>
        submit r s o.val t (wall.map (·.val)) rev) ∧
      (s.pending o.val = none → res = .Err .NotLive ∧ L' = L) ∧
      (∀ t, s.pending o.val = some t →
        (t.stage = .invoked → res = .Err .AlreadyInvoked ∧ L' = L) ∧
        (t.stage ≠ .invoked →
          (∀ why, routeRefusal r s.gate.isSome (wall.map (·.val)) t.frame = some why →
            ∃ cause, res = .Ok (.Discarded cause) ∧ absCause cause = why ∧
              forwarding.LossCounters.impl.record L.losses cause = ok (true, L'.losses)) ∧
          (routeRefusal r s.gate.isSome (wall.map (·.val)) t.frame = none →
            ∃ attempts plan, res = .Ok (.Invoked attempts plan) ∧
              attempts.val = (s.tx o.val).length ∧
              plan.loan.map (fun k => (k.route.val, k.ordinal.val, k.attempt.val)) =
                (attempt r o.val t.frame (s.tx o.val).length).slot ∧
              plan.copies.val = (attempt r o.val t.frame (s.tx o.val).length).copies))) := by
  unfold routing.RouteLane.impl.start_submit
  rcases live_spec L.slots o with ⟨occ, hoccMem, hord, hlive⟩ | ⟨hnotLive, hlive⟩
  · obtain ⟨t, ht, hstage, hfuel, hatts⟩ := hl.liveTickets occ hoccMem
    rw [hord] at ht hatts
    have hpSome : (s.pending o.val).isSome := by simp [ht]
    simp only [hlive, bind_ok]
    by_cases hinv : occ.stage = .Invoked
    · rw [hinv] at hstage
      refine ⟨.Err .AlreadyInvoked, L, by simp [hinv], rfl, rfl, ?_,
        fun h => (by rw [ht] at h; cases h), fun t' ht' => ?_⟩
      · simp [ht, submit, hstage]; exact hl
      · rw [ht] at ht'; cases ht'
        exact ⟨fun _ => ⟨rfl, rfl⟩, fun h => absurd hstage h⟩
    · have htNotInv : t.stage ≠ .invoked := by
        cases h : occ.stage <;> simp_all [absStage]
      have htParked : (t.stage == .parked) = decide (occ.stage = .Parked) := by
        cases h : occ.stage <;> simp_all [absStage]
      have htNotCheck : (t.stage != .preparing && t.stage != .parked) = false := by
        cases h : occ.stage <;> simp_all [absStage]
      obtain ⟨chkRes, hchk, hchkSpec⟩ :=
        check_submit_frame_spec L r s hl o t ht occ.attempts frame (hframe t ht) wall
      rcases chkRes with plan | cause
      · rcases href : routeRefusal r s.gate.isSome (wall.map (·.val)) t.frame with _ | why
        swap
        · rw [href] at hchkSpec; exact hchkSpec.elim
        rw [href] at hchkSpec
        obtain ⟨hloan, hcop⟩ := hchkSpec
        let newFuel : Std.U16 :=
          if decide (occ.stage = .Parked) = true then core.num.U16.saturating_sub occ.fuel 1#u16
          else occ.fuel
        have hfuelVal : newFuel.val = if t.stage == .parked then t.fuel - 1 else t.fuel := by
          rw [htParked]
          by_cases hp : occ.stage = .Parked
          · simp [newFuel, hp, hfuel, u16_saturating_sub_one]
          · simp [newFuel, hp, hfuel]
        let newAtt := core.num.U32.saturating_add occ.attempts 1#u32
        have hattVal : newAtt.val = (s.tx o.val).length + 1 := by
          have h1 : (1#u32 : Std.U32).val = 1 := rfl
          have := u32_saturating_add_exact occ.attempts 1#u32 (by rw [h1, ← hatts]; omega)
          rw [this, h1, ← hatts]
        let occ' : slots.LiveOccurrence :=
          { ordinal := o, stage := .Invoked, fuel := newFuel, attempts := newAtt }
        obtain ⟨sl, hsl, hsw, hsh, hlv, haw, hslive⟩ :=
          ledger_update_live L.slots hl.slotsWf o ((hl.alive _).mpr hpSome) occ' rfl
        have hqStep :
            ∃ (rmk : core.result.Result Unit queue.QueueError) (q' : queue.ForwardQueue R),
              queue.ForwardQueue.impl.mark_invoked L.reservations o = ok (rmk, q') ∧
              (rmk = .Ok () ∨ (rmk = .Err .NotRetained ∧ occ.stage = .Preparing)) ∧
              ownersOf q' = s.owners ∧ QueueWf q' ∧ q'.bound = L.reservations.bound ∧
              (∀ e ∈ entriesOf q', (e ∈ entriesOf L.reservations ∧ e.ordinal ≠ o) ∨
                ∃ e0 ∈ entriesOf L.reservations, e0.ordinal = o ∧
                  e = { e0 with stage := .Invoked }) := by
          obtain ⟨rmk, q', hmk, hmkOk, hmkErr⟩ :=
            ForwardQueue_mark_invoked_entries L.reservations hl.wf s hl.owners o
          by_cases hmem : s.owners.contains o.val = true
          · obtain ⟨hrmk, hown', hwf', hb', _, hent'⟩ := hmkOk hmem
            exact ⟨rmk, q', hmk, Or.inl hrmk, hown', hwf', hb', hent'⟩
          · have hmemF : s.owners.contains o.val = false := by simpa using hmem
            obtain ⟨hrmk, hq'⟩ := hmkErr hmemF
            have hnotOwn : o.val ∉ s.owners := by simpa using hmemF
            have hprep : occ.stage = .Preparing := by
              cases hst : occ.stage with
              | Preparing => rfl
              | Invoked => exact absurd hst hinv
              | Parked =>
                rw [hst] at hstage
                exact absurd (hl.parkedOwned o.val t ht hstage) hnotOwn
            subst hq'
            exact ⟨rmk, L.reservations, hmk, Or.inr ⟨hrmk, hprep⟩, hl.owners, hl.wf, rfl,
              fun e he => Or.inl ⟨he, fun hord =>
                hnotOwn (by rw [← hl.owners, ← hord]; exact List.mem_map_of_mem he)⟩⟩
        obtain ⟨rmk, q', hmk, hrmkCase, hown', hwf', hb', hent'⟩ := hqStep
        let L' : routing.RouteLane S R M E :=
          { L with reservations := q', slots := sl, internal_fault := L.internal_fault }
        have hstep : (do
            let (ss, b) ← match occ.stage with
              | .Preparing => ok (forwarding.SettlementState.Preparing, false)
              | .Invoked => ok (forwarding.SettlementState.Invoked, true)
              | .Parked => ok (forwarding.SettlementState.Parked, false)
            if b then ok (core.result.Result.Err routing.RouteError.AlreadyInvoked, L)
            else
              let r1 ← routing.RouteLane.impl.check_submit_frame L o occ.attempts frame wall
              match r1 with
              | .Ok plan1 =>
                let b1 ← match ss with
                  | .Preparing => ok false
                  | .Invoked => ok false
                  | .Parked => ok true
                let fuel ← if b1 then ok (core.num.U16.saturating_sub occ.fuel 1#u16) else ok occ.fuel
                let (r2, fq) ← queue.ForwardQueue.impl.mark_invoked L.reservations o
                let (fq1, b2) ← match r2 with
                  | .Ok _ => ok (fq, L.internal_fault)
                  | .Err qe => match qe with
                    | .Full => ok (fq, true)
                    | .NotRetained => do
                      let b3 ← match ss with
                        | .Preparing => ok false
                        | .Invoked => ok false
                        | .Parked => ok true
                      let b4 ← if b3 then ok true else ok L.internal_fault
                      ok (fq, b4)
                let i ← lift (core.num.U32.saturating_add occ.attempts 1#u32)
                let (b3, sl1) ← slots.SlotLedger.impl.replace L.slots (.Live o)
                  (.Live { ordinal := o, stage := .Invoked, fuel, attempts := i })
                if b3 then ok (core.result.Result.Ok (routing.SubmitStart.Invoked occ.attempts plan1),
                  { L with reservations := fq1, slots := sl1, internal_fault := b2 })
                else ok (core.result.Result.Ok (routing.SubmitStart.Invoked occ.attempts plan1),
                  { L with reservations := fq1, slots := sl1, internal_fault := true })
              | .Err cause1 =>
                let self1 ← routing.RouteLane.impl.discard_live_unchecked L o cause1
                ok (core.result.Result.Ok (routing.SubmitStart.Discarded cause1), self1)) =
            ok (.Ok (.Invoked occ.attempts plan), L') := by
          rcases hrmkCase with rfl | ⟨rfl, hprep⟩
          · cases hst : occ.stage with
            | Preparing =>
              have hsl' : slots.SlotLedger.impl.replace L.slots (.Live o)
                  (.Live ⟨o, .Invoked, occ.fuel, core.num.U32.saturating_add occ.attempts 1#u32⟩) =
                  ok (true, sl) := by
                simpa [occ', newFuel, newAtt, hst] using hsl
              simp [hchk, hmk, lift, hsl', L']
            | Invoked => exact absurd hst hinv
            | Parked =>
              have hsl' : slots.SlotLedger.impl.replace L.slots (.Live o)
                  (.Live ⟨o, .Invoked, core.num.U16.saturating_sub occ.fuel 1#u16,
                    core.num.U32.saturating_add occ.attempts 1#u32⟩) =
                  ok (true, sl) := by
                simpa [occ', newFuel, newAtt, hst] using hsl
              simp [hchk, hmk, lift, hsl', L']
          · have hsl' : slots.SlotLedger.impl.replace L.slots (.Live o)
                (.Live ⟨o, .Invoked, occ.fuel, core.num.U32.saturating_add occ.attempts 1#u32⟩) =
                ok (true, sl) := by
              simpa [occ', newFuel, newAtt, hprep] using hsl
            simp [hprep, hchk, hmk, lift, hsl', L']
        refine ⟨.Ok (.Invoked occ.attempts plan), L', hstep, rfl, rfl, ?_,
          fun h => (by rw [ht] at h; cases h), fun t' ht' => ?_⟩
        · have hsub : ((s.pending o.val).elim s fun t => submit r s o.val t (wall.map (·.val)) rev) =
              invoke r s o.val t := by
            rw [ht]; simp only [Option.elim_some]; unfold submit; rw [htNotCheck]; simp [href]
          rw [hsub]
          have htx_o : (invoke r s o.val t).tx o.val =
              s.tx o.val ++ [attempt r o.val t.frame (s.tx o.val).length] := by
            simp [invoke, hold]
          let tInv : Ticket :=
            { t with fuel := if t.stage == .parked then t.fuel - 1 else t.fuel, stage := .invoked }
          exact {
            route := hl.route
            storage := hl.storage
            next := hl.next
            held := hsh.trans hl.held
            slotsWf := hsw
            alive := fun i => by
              rw [hlv, hl.alive]
              by_cases h : i = o.val <;> simp [invoke, hold, h, ht]
            awaiting := fun i => by rw [haw]; exact hl.awaiting i
            opened := fun i hi => by
              by_cases h : i = o.val
              · subst h; exact hl.opened o.val hpSome
              · simp [invoke, hold, h] at hi; exact hl.opened i hi
            known := fun i hi => by
              by_cases h : i = o.val
              · subst h; exact hl.known o.val (Or.inr (Or.inl hpSome))
              · simp [invoke, hold, h] at hi; exact hl.known i hi
            owners := hown'
            wf := hwf'
            bound := by rw [hb']; exact hl.bound
            retained := hl.retained
            tickets := fun e he => by
              rcases hent' e he with ⟨he0, hne⟩ | ⟨e0, he0, hord0, rfl⟩
              · obtain ⟨t', ht', hs', hc'⟩ := hl.tickets e he0
                have hne' : e.ordinal.val ≠ o.val := fun h => hne (UScalar.eq_of_val_eq h)
                exact ⟨t', by simp [invoke, hold, hne', ht'], hs', hc'⟩
              · obtain ⟨t', ht', _, hc'⟩ := hl.tickets e0 he0
                rw [hord0, ht] at ht'; cases ht'
                exact ⟨tInv, by simp [invoke, hold, hord0, tInv], rfl, hc'⟩
            liveTickets := fun x hx => by
              rcases (hslive x).mp hx with rfl | ⟨hx0, hne⟩
              · refine ⟨tInv, by simp [occ', invoke, hold, tInv], rfl, hfuelVal.symm, ?_⟩
                simp [occ', htx_o, hattVal]
              · obtain ⟨t', ht', hs', hf', ha'⟩ := hl.liveTickets x hx0
                have hne' : x.ordinal.val ≠ o.val := fun h => hne (UScalar.eq_of_val_eq h)
                exact ⟨t', by simp [invoke, hold, hne', ht'], hs', hf',
                  by simp [invoke, hold, hne', ha']⟩
            txFresh := fun i hi => by
              simp only [invoke, hold] at hi
              have hlt : o.val < s.next := hl.known o.val (Or.inr (Or.inl hpSome))
              have hne : i ≠ o.val := by omega
              simp [invoke, hold, hne, hl.txFresh i hi]
            parkedOwned := fun i t' hp' hpk => by
              by_cases h : i = o.val
              · subst h; simp [invoke, hold] at hp'; rw [← hp'] at hpk; cases hpk
              · simp [invoke, hold, h] at hp'; exact hl.parkedOwned i t' hp' hpk
            faithful := fun i t' hp' => by
              by_cases h : i = o.val
              · subst h; simp [invoke, hold] at hp'; rw [← hp']; exact hl.faithful o.val t ht
              · simp [invoke, hold, h] at hp'; exact hl.faithful i t' hp'
            gate := hl.gate
            filter := hl.filter
            losses := hl.losses
            noFault := hl.noFault }
        · rw [ht] at ht'; cases ht'
          refine ⟨fun h => absurd h htNotInv, fun _ => ⟨fun why hw => (by rw [href] at hw; cases hw),
            fun _ => ⟨occ.attempts, plan, rfl, hatts.symm, by rw [hatts]; exact hloan,
              by rw [hatts]; exact hcop⟩⟩⟩
      · rcases href : routeRefusal r s.gate.isSome (wall.map (·.val)) t.frame with _ | why
        · rw [href] at hchkSpec; exact hchkSpec.elim
        rw [href] at hchkSpec
        have hdom : inDomain r (absCause cause) = true := by
          rw [hchkSpec]; exact routeRefusal_inDomain r s.gate.isSome (wall.map (·.val)) t.frame why href
        obtain ⟨L', hdisc, hrt, hnx, hrec, hml⟩ := discard_live_unchecked_spec L r s hl o t ht cause hdom
        refine ⟨.Ok (.Discarded cause), L', by cases hst : occ.stage <;> simp_all, hrt, hnx, ?_,
          fun h => (by rw [ht] at h; cases h), fun t' ht' => ?_⟩
        · have hsub : ((s.pending o.val).elim s fun t => submit r s o.val t (wall.map (·.val)) rev) =
              drop r s o.val (absCause cause) rev none := by
            rw [ht]; simp only [Option.elim_some]; unfold submit; rw [htNotCheck]; simp [href, hchkSpec]
          rw [hsub]; exact hml rev none
        · rw [ht] at ht'; cases ht'
          refine ⟨fun h => absurd h htNotInv, fun _ => ⟨fun why' hw => ?_,
            fun h => by rw [href] at h; cases h⟩⟩
          rw [href] at hw; cases hw
          exact ⟨cause, rfl, hchkSpec, hrec⟩
  · have hpNone : s.pending o.val = none := by
      cases h : s.pending o.val with
      | none => rfl
      | some _ => exact absurd ((hl.alive o.val).mpr (by simp [h])) hnotLive
    exact ⟨.Err .NotLive, L, by simp [hlive], rfl, rfl, by simp [hpNone]; exact hl,
      fun _ => ⟨rfl, rfl⟩, fun _ h => by rw [hpNone] at h; cases h⟩

/-- Finishing an invoked submit attempt refines `Streamer.returned`: `.Success` settles the
occurrence as forwarded (freeing its slot), while `.Failure` and `.AckLost` (mapped to
`.unknown`) evaluate `postFailure` and either park the occurrence for retry or discard and
account it. -/
theorem RouteLane_finish_submit_spec (L : routing.RouteLane S R M E) (r : Route) (s : State)
    (hl : LaneMatches L r s) (o : Std.U64) (frame : carrier.OpaqueCarrier)
    (hframe : ∀ t, s.pending o.val = some t → o.val ∉ s.owners → CarrierMatches r t.frame frame)
    (report : forwarding.ForwardReport) (wall : Option Std.U64) (rev : Reverse) :
    ∃ res L', routing.RouteLane.impl.finish_submit L o frame report wall = ok (res, L') ∧
      L'.route = L.route ∧ L'.next = L.next ∧
      LaneMatches L' r ((s.pending o.val).elim s fun t =>
        returned r s o.val t (wall.map (·.val)) (absReport report) rev) ∧
      (s.pending o.val = none → res = .Err .NotLive ∧ L' = L) ∧
      (∀ t, s.pending o.val = some t →
        (t.stage ≠ .invoked → res = .Err .NotInvoked ∧ L' = L) ∧
        (t.stage = .invoked →
          (report = .Success → res = .Ok .Forwarded) ∧
          (∀ st, (absReport report).failureStatus = some st →
            (postFailure r s.gate.isSome t (wall.map (·.val)) st (hasRoom r s o.val) = .retain →
              res = .Ok .Retained) ∧
            (∀ why, postFailure r s.gate.isSome t (wall.map (·.val)) st (hasRoom r s o.val) =
                .refuse why →
              ∃ cause, res = .Ok (.Discarded cause) ∧ absCause cause = why ∧
                forwarding.LossCounters.impl.record L.losses cause = ok (true, L'.losses))))) := by
  unfold routing.RouteLane.impl.finish_submit
  rcases live_spec L.slots o with ⟨occ, hoccMem, hord, hlive⟩ | ⟨hnotLive, hlive⟩
  · obtain ⟨t, ht, hstage, hfuel, hatts⟩ := hl.liveTickets occ hoccMem
    rw [hord] at ht hatts
    have hpSome : (s.pending o.val).isSome := by simp [ht]
    simp only [hlive, bind_ok]
    by_cases hinv : occ.stage = .Invoked
    swap
    · have htNotInv : t.stage ≠ .invoked := by
        cases h : occ.stage <;> simp_all [absStage]
      refine ⟨.Err .NotInvoked, L, by cases h : occ.stage <;> simp_all, rfl, rfl, ?_,
        fun h => (by rw [ht] at h; cases h), fun t' ht' => ?_⟩
      · simp [ht, returned, htNotInv]; exact hl
      · rw [ht] at ht'; cases ht'
        exact ⟨fun _ => ⟨rfl, rfl⟩, fun h => absurd h htNotInv⟩
    · rw [hinv] at hstage
      simp only [hinv, bind_ok, ite_true]
      -- Shared proof for both failure branches (`.Failure status` and `.AckLost`)
      have finish_failure : ∀ (status : up_core.status.RefusalCode) (s0 : State),
          (s0 = s ∨ s0 = { s with physical := s.physical ++ [o.val] }) →
          ∃ (res : core.result.Result routing.SubmitFinish routing.RouteError)
            (L' : routing.RouteLane S R M E),
            (do
              let fd ← routing.RouteLane.impl.evaluate_finish_failure L o occ.fuel frame status wall
              match fd with
              | .Retain => do
                let (r1, fq) ← queue.ForwardQueue.impl.park L.reservations o frame
                match r1 with
                | .Ok _ => do
                  let (b1, sl) ← slots.SlotLedger.impl.replace L.slots (.Live o)
                    (.Live { occ with ordinal := o, stage := .Parked })
                  if b1 then ok (core.result.Result.Ok routing.SubmitFinish.Retained,
                    { L with reservations := fq, slots := sl })
                  else ok (core.result.Result.Ok routing.SubmitFinish.Retained,
                    { L with reservations := fq, slots := sl, internal_fault := true })
                | .Err _ => do
                  let self1 ← routing.RouteLane.impl.discard_live_unchecked
                    { L with reservations := fq, internal_fault := true } o (.RetentionFull status)
                  ok (core.result.Result.Ok (routing.SubmitFinish.Discarded (.RetentionFull status)), self1)
              | .Discard cause => do
                let self1 ← routing.RouteLane.impl.discard_live_unchecked L o cause
                ok (core.result.Result.Ok (routing.SubmitFinish.Discarded cause), self1)) = ok (res, L') ∧
            L'.route = L.route ∧ L'.next = L.next ∧
            LaneMatches L' r (onFailure r s0 o.val t (wall.map (·.val)) (absStatus status) rev) ∧
            (postFailure r s.gate.isSome t (wall.map (·.val)) (absStatus status) (hasRoom r s o.val) = .retain →
              res = .Ok .Retained) ∧
            (∀ why, postFailure r s.gate.isSome t (wall.map (·.val)) (absStatus status)
                (hasRoom r s o.val) = .refuse why →
              ∃ cause, res = .Ok (.Discarded cause) ∧ absCause cause = why ∧
                forwarding.LossCounters.impl.record L.losses cause = ok (true, L'.losses)) := by
        intro status s0 hs0
        have hl0 : LaneMatches L r s0 := by
          rcases hs0 with rfl | rfl
          · exact hl
          · exact lane_physical hl (s.physical ++ [o.val])
        have h0eq : s0.gate = s.gate ∧ s0.owners = s.owners ∧ s0.pending = s.pending ∧
            s0.next = s.next ∧ s0.occupied = s.occupied ∧ s0.journal = s.journal ∧
            s0.tx = s.tx := by
          rcases hs0 with rfl | rfl <;> exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩
        obtain ⟨fd, hfd, hfdSpec⟩ :=
          evaluate_finish_failure_spec L r s hl o t ht occ.fuel hfuel frame (hframe t ht) status wall
        cases fd with
        | Retain =>
          have hpf : postFailure r s.gate.isSome t (wall.map (·.val)) (absStatus status)
              (hasRoom r s o.val) = .retain := hfdSpec.symm
          have hroom : hasRoom r s o.val = true :=
            postFailure_retain_hasRoom r s.gate.isSome t (wall.map (·.val)) (absStatus status)
              (hasRoom r s o.val) hpf
          obtain ⟨resPk, q', hpk, hokPk, _⟩ :=
            ForwardQueue_park_spec L.reservations hl.wf r s hl.owners hl.bound hl.retained o frame
          obtain ⟨rfl, hown', hwf', hb', hent'⟩ := hokPk hroom
          let occ' : slots.LiveOccurrence := { occ with ordinal := o, stage := .Parked }
          obtain ⟨sl, hsl, hsw, hsh, hlv, haw, hslive⟩ :=
            ledger_update_live L.slots hl.slotsWf o ((hl.alive _).mpr hpSome) occ' rfl
          let L' : routing.RouteLane S R M E := { L with reservations := q', slots := sl }
          refine ⟨.Ok .Retained, L', by simp [hfd, hpk, hsl, L', occ'], rfl, rfl, ?_,
            fun _ => rfl, fun why hw => by rw [hpf] at hw; cases hw⟩
          have hpf0 : postFailure r s0.gate.isSome t (wall.map (·.val)) (absStatus status)
              (hasRoom r s0 o.val) = .retain := by
            unfold hasRoom; rw [h0eq.1, h0eq.2.1]; exact hpf
          have hroom0 : hasRoom r s0 o.val = true := by
            unfold hasRoom; rw [h0eq.2.1]; exact hroom
          have honF : onFailure r s0 o.val t (wall.map (·.val)) (absStatus status) rev =
              enqueue s0 o.val t := by
            unfold onFailure; dsimp only; rw [hpf0]; simp [park, hroom0]
          rw [honF]
          have hlenRet : (s0.owners.erase o.val ++ [o.val]).length ≤ r.slots := by
            by_cases hm : o.val ∈ s0.owners
            · rw [List.length_append, List.length_singleton, List.length_erase_of_mem hm]
              have hpos := List.length_pos_of_mem hm
              have := hl0.retained; omega
            · have hlt : s0.owners.length < r.slots := by simpa [hasRoom, hm] using hroom0
              rw [List.erase_of_not_mem hm, List.length_append, List.length_singleton]; omega
          exact {
            route := hl0.route
            storage := hl0.storage
            next := hl0.next
            held := hsh.trans hl0.held
            slotsWf := hsw
            alive := fun i => by
              rw [hlv, hl0.alive]
              by_cases h : i = o.val <;> simp [enqueue, hold, h, h0eq.2.2.1, ht]
            awaiting := fun i => by rw [haw]; exact hl0.awaiting i
            opened := fun i hi => by
              by_cases h : i = o.val
              · subst h; exact hl0.opened o.val (by rw [h0eq.2.2.1]; exact hpSome)
              · simp [enqueue, hold, h] at hi; exact hl0.opened i hi
            known := fun i hi => by
              by_cases h : i = o.val
              · subst h; exact hl0.known o.val (Or.inr (Or.inl (by rw [h0eq.2.2.1]; exact hpSome)))
              · simp [enqueue, hold, h] at hi; exact hl0.known i hi
            owners := by rw [hown', ← h0eq.2.1]; rfl
            wf := hwf'
            bound := by rw [hb']; exact hl0.bound
            retained := hlenRet
            tickets := fun e he => by
              rw [hent', List.mem_append, List.mem_singleton] at he
              rcases he with hfilt | rfl
              · obtain ⟨he0, hne⟩ := List.mem_filter.mp hfilt
                obtain ⟨t', ht', hs', hc'⟩ := hl0.tickets e he0
                have hne' : e.ordinal.val ≠ o.val := fun h => by simp [UScalar.eq_of_val_eq h] at hne
                exact ⟨t', by simp [enqueue, hold, hne', ht'], hs', hc'⟩
              · refine ⟨{ t with stage := .parked }, by simp [enqueue, hold], rfl, ?_⟩
                show CarrierMatches r t.frame (parkFrame L.reservations o frame)
                rcases heldBy_cases L.reservations o with ⟨prev, hpmem, hpord, hprev⟩ | ⟨hno, hprev⟩
                · obtain ⟨t', ht', _, hcm⟩ := hl.tickets prev hpmem
                  rw [hpord, ht] at ht'; cases ht'
                  simpa [parkFrame, hprev] using hcm
                · rw [hl.owners] at hno
                  rw [parkFrame_fresh L.reservations o frame (by rw [hl.owners]; exact hno)]
                  exact hframe t ht hno
            liveTickets := fun x hx => by
              rcases (hslive x).mp hx with rfl | ⟨hx0, hne⟩
              · exact ⟨{ t with stage := .parked }, by simp [occ', enqueue, hold], rfl,
                  hfuel, by simp [occ', enqueue, hold, h0eq.2.2.2.2.2.2, hatts]⟩
              · obtain ⟨t', ht', hs', hf', ha'⟩ := hl0.liveTickets x hx0
                have hne' : x.ordinal.val ≠ o.val := fun h => hne (UScalar.eq_of_val_eq h)
                exact ⟨t', by simp [enqueue, hold, hne', ht'], hs', hf', ha'⟩
            txFresh := hl0.txFresh
            parkedOwned := fun i t' hp' hpk => by
              by_cases h : i = o.val
              · subst h; simp [enqueue]
              · simp [enqueue, hold, h] at hp'
                have hoi := hl0.parkedOwned i t' hp' hpk
                simp [enqueue, List.mem_erase_of_ne h, hoi]
            faithful := fun i t' hp' => by
              by_cases h : i = o.val
              · subst h; simp [enqueue, hold] at hp'; rw [← hp']; exact hl0.faithful o.val t (by rw [h0eq.2.2.1]; exact ht)
              · simp [enqueue, hold, h] at hp'; exact hl0.faithful i t' hp'
            gate := hl0.gate
            filter := hl0.filter
            losses := hl0.losses
            noFault := hl0.noFault }
        | Discard cause =>
          have hpf : postFailure r s.gate.isSome t (wall.map (·.val)) (absStatus status)
              (hasRoom r s o.val) = .refuse (absCause cause) := hfdSpec.symm
          have hdom : inDomain r (absCause cause) = true :=
            postFailure_inDomain r s.gate.isSome t (wall.map (·.val)) (absStatus status)
              (hasRoom r s o.val) (absCause cause) hpf
          have ht0 : s0.pending o.val = some t := by rw [h0eq.2.2.1]; exact ht
          obtain ⟨L', hdisc, hrt, hnx, hrec, hml⟩ :=
            discard_live_unchecked_spec L r s0 hl0 o t ht0 cause hdom
          refine ⟨.Ok (.Discarded cause), L', by simp [hfd, hdisc], hrt, hnx, ?_,
            fun h => (by rw [hpf] at h; cases h), fun why hw => ?_⟩
          · have hpf0 : postFailure r s0.gate.isSome t (wall.map (·.val)) (absStatus status)
                (hasRoom r s0 o.val) = .refuse (absCause cause) := by
              unfold hasRoom; rw [h0eq.1, h0eq.2.1]; exact hpf
            unfold onFailure
            simp only [hpf0]
            exact hml rev _
          · rw [hpf] at hw; cases hw
            exact ⟨cause, rfl, rfl, hrec⟩
      cases report with
      | Success =>
        have hfs : forwarding.ForwardReport.impl.failure_status .Success = ok none := rfl
        rw [hfs, bind_ok]
        obtain ⟨sl, h1, hw, hh, hlv, haw, hslive⟩ :=
          ledger_forward L.slots hl.slotsWf o ((hl.alive _).mpr hpSome)
        obtain ⟨resRm, q, h2, hremOk, hremErr, ho, hwf, hb, he⟩ :=
          ForwardQueue_remove_spec L.reservations hl.wf s hl.owners o
        have hres : resRm = .Ok () ∨ resRm = .Err .NotRetained := by
          cases hmem : s.owners.contains o.val
          · exact Or.inr (hremErr hmem).1
          · exact Or.inl (hremOk hmem)
        let L' : routing.RouteLane S R M E :=
          { L with reservations := q, slots := sl, internal_fault := L.internal_fault }
        have hstep : (do
            let (b1, sl1) ← slots.SlotLedger.impl.replace L.slots (.Live o) .Vacant
            let b2 ← if b1 then ok L.internal_fault else ok true
            let (r1, fq) ← queue.ForwardQueue.impl.remove L.reservations o
            match r1 with
            | .Ok _ => ok (core.result.Result.Ok routing.SubmitFinish.Forwarded,
                { L with reservations := fq, slots := sl1, internal_fault := b2 })
            | .Err qe => match qe with
              | .Full => ok (core.result.Result.Ok routing.SubmitFinish.Forwarded,
                  { L with reservations := fq, slots := sl1, internal_fault := true })
              | .NotRetained => ok (core.result.Result.Ok routing.SubmitFinish.Forwarded,
                  { L with reservations := fq, slots := sl1, internal_fault := b2 })) =
            ok ((.Ok .Forwarded : core.result.Result routing.SubmitFinish routing.RouteError), L') := by
          rcases hres with rfl | rfl <;> simp [L', h1, h2]
        refine ⟨.Ok .Forwarded, L', hstep, rfl, rfl, ?_,
          fun h => (by rw [ht] at h; cases h), fun t' ht' => ?_⟩
        · have hfaith := hl.faithful o.val t ht
          have hret : ((s.pending o.val).elim s fun t =>
              returned r s o.val t (wall.map (·.val)) (absReport .Success) rev) =
              settle { s with physical := s.physical ++ [o.val] } o.val (.forwarded t.carrier) := by
            rw [ht]; simp only [Option.elim_some, returned, absReport, hstage, hfaith, ite_true]; rfl
          rw [hret, settle_open { s with physical := s.physical ++ [o.val] } o.val (.forwarded t.carrier)
            (hl.opened _ hpSome)]
          exact lane_closed (L' := L') (lane_physical hl (s.physical ++ [o.val])) o hpSome true
            rfl rfl rfl rfl hl.noFault hw hh hlv (fun n => by simp [L', haw n]) hslive ho hwf hb he
            rfl rfl rfl rfl rfl (fun n => by by_cases h : n = o.val <;> simp [h])
            (fun n hn => by simp [hn]) (fun h => by cases h)
            (hl.losses.forward o.val (hl.opened _ hpSome) t.carrier)
        · rw [ht] at ht'; cases ht'
          exact ⟨fun h => absurd hstage h, fun _ => ⟨fun _ => rfl, fun st hst => by cases hst⟩⟩
      | Failure st =>
        have hfs : forwarding.ForwardReport.impl.failure_status (.Failure st) = ok (some st) := rfl
        rw [hfs, bind_ok]
        obtain ⟨res, L', hstep, hrt, hnx, hml, hret, hdisc⟩ := finish_failure st s (Or.inl rfl)
        refine ⟨res, L', hstep, hrt, hnx, ?_,
          fun h => (by rw [ht] at h; cases h), fun t' ht' => ?_⟩
        · simp [ht, returned, hstage, absReport]; exact hml
        · rw [ht] at ht'; cases ht'
          refine ⟨fun h => absurd hstage h, fun _ => ⟨fun h => (by cases h), fun st' hst' => ?_⟩⟩
          simp [absReport, Return.failureStatus] at hst'; subst hst'
          exact ⟨hret, hdisc⟩
      | AckLost =>
        have hfs : forwarding.ForwardReport.impl.failure_status .AckLost = ok (some ⟨.Unknown⟩) := by
          simp [forwarding.ForwardReport.impl.failure_status, from_code_eq]
        rw [hfs, bind_ok]
        obtain ⟨res, L', hstep, hrt, hnx, hml, hret, hdisc⟩ :=
          finish_failure ⟨.Unknown⟩ { s with physical := s.physical ++ [o.val] } (Or.inr rfl)
        refine ⟨res, L', hstep, hrt, hnx, ?_,
          fun h => (by rw [ht] at h; cases h), fun t' ht' => ?_⟩
        · simp [ht, returned, hstage, absReport]; exact hml
        · rw [ht] at ht'; cases ht'
          refine ⟨fun h => absurd hstage h, fun _ => ⟨fun h => (by cases h), fun st' hst' => ?_⟩⟩
          simp [absReport, Return.failureStatus] at hst'; subst hst'
          exact ⟨hret, hdisc⟩
  · have hpNone : s.pending o.val = none := by
      cases h : s.pending o.val with
      | none => rfl
      | some _ => exact absurd ((hl.alive o.val).mpr (by simp [h])) hnotLive
    exact ⟨.Err .NotLive, L, by simp [hlive], rfl, rfl, by simp [hpNone]; exact hl,
      fun _ => ⟨rfl, rfl⟩, fun _ h => by rw [hpNone] at h; cases h⟩

/-- Settling a successful transfer refines `settle` with `Final.forwarded`: it is accepted exactly
for an open obligation. Any other ordinal (never taken, refused, evicted, already forwarded or
discarded) is refused and changes nothing. -/
theorem RouteLane_forwarded_spec (L : routing.RouteLane S R M E) (r : Route)
    (s : State) (hl : LaneMatches L r s) (o : Std.U64) :
    ∃ res L', routing.RouteLane.impl.forwarded L o = ok (res, L') ∧
      ((s.pending o.val).isSome → res = .Ok () ∧ L'.route = L.route ∧ L'.next = L.next ∧
        ∀ x, LaneMatches L' r (settle s o.val (.forwarded x))) ∧
      (s.pending o.val = none → res = .Err .NotLive ∧ L' = L) := by
  unfold routing.RouteLane.impl.forwarded
  by_cases hp : (s.pending o.val).isSome
  · obtain ⟨sl, h1, hw, hh, hlv, haw, hslive⟩ := ledger_forward L.slots hl.slotsWf o ((hl.alive _).mpr hp)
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
      hl.noFault hw hh hlv (fun n => by simp [haw n]) hslive ho hwf hb he rfl rfl rfl rfl rfl
      (fun n => by by_cases h : n = o.val <;> simp [h]) (fun n hn => by simp [hn])
      (fun h => (by cases h)) (hl.losses.forward o.val (hl.opened _ hp) x)
  · have hp' : s.pending o.val = none := by simpa using hp
    exact ⟨_, L, by simp [ledger_not_live L.slots o _ (not_live hl hp')], fun h => absurd h hp,
      fun _ => ⟨rfl, rfl⟩⟩

/-- Discarding refines `drop`. A denial by a filter the route does not declare is refused with
`ForeignCause`, an ordinal that is not an open obligation with `NotLive`; both change nothing.
Otherwise the loss is counted once and the occurrence keeps its forward slot until its own
release. -/
theorem RouteLane_discard_spec (L : routing.RouteLane S R M E) (r : Route)
    (s : State) (hl : LaneMatches L r s) (o : Std.U64) (e : forwarding.ForwardError) :
    ∃ res L', routing.RouteLane.impl.discard L o e = ok (res, L') ∧
      (inDomain r (absCause e) = false → res = .Err .ForeignCause ∧ L' = L) ∧
      (inDomain r (absCause e) = true → s.pending o.val = none → res = .Err .NotLive ∧ L' = L) ∧
      (inDomain r (absCause e) = true → (s.pending o.val).isSome → res = .Ok () ∧
        L'.route = L.route ∧ L'.next = L.next ∧
        forwarding.LossCounters.impl.record L.losses e = ok (true, L'.losses) ∧
        ∀ rev failure, LaneMatches L' r (drop r s o.val (absCause e) rev failure)) := by
  unfold routing.RouteLane.impl.discard
  rw [LossCounters_covers_spec, cell_inDomain hl]
  cases hd : inDomain r (absCause e)
  · exact ⟨_, L, by simp, fun _ => ⟨rfl, rfl⟩, fun h => (by cases h), fun h => (by cases h)⟩
  · by_cases hp : (s.pending o.val).isSome
    · obtain ⟨sl, h1, hw, hh, hlv, haw, hslive⟩ := ledger_discard L.slots hl.slotsWf o ((hl.alive _).mpr hp)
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
      obtain ⟨d1, d2, d3, d4, dtx, d5, d6, l, d7, dc⟩ := account_open r s o.val (some t.frame) (absCause e)
        .worker rev failure (hl.opened _ hp)
      exact lane_closed (L' := { L with reservations := q, slots := sl, losses := lc }) hl o hp false
        rfl rfl rfl hf hl.noFault hw hh hlv (fun n => by simp [haw n]) hslive ho hwf hb he
        d1 d2 d3 d4 dtx d5 d6 (fun _ => ⟨l, d7⟩)
        (hl.losses.record hl.filter h3 (Or.inr ⟨hl.known _ (Or.inr (Or.inl hp)), d1⟩)
          (hl.opened _ hp) d7 d6 dc)
    · have hp' : s.pending o.val = none := by simpa using hp
      exact ⟨_, L, by simp [ledger_not_live L.slots o _ (not_live hl hp')], fun h => (by cases h),
        fun _ _ => ⟨rfl, rfl⟩, fun _ h => absurd h hp⟩

/-- Releasing names its ordinal and refines `step .release` of that ordinal. It is accepted exactly
when the ordinal is occupied and discarded, and then frees that slot and no other. A live, foreign
or already released ordinal is refused and changes nothing. -/
theorem RouteLane_release_spec (L : routing.RouteLane S R M E) (r : Route)
    (s : State) (hl : LaneMatches L r s) (o : Std.U64) (wall : Option Nat) (rev : Reverse) :
    ∃ res L', routing.RouteLane.impl.release L o = ok (res, L') ∧
      L'.route = L.route ∧ L'.next = L.next ∧
      LaneMatches L' r (step r s wall rev (.release o.val)) ∧
      (o.val ∈ s.occupied ∧ IsDiscarded s o.val → res = .Ok () ∧
        (heldOf L'.slots).Perm (s.occupied.erase o.val)) ∧
      (¬ (o.val ∈ s.occupied ∧ IsDiscarded s o.val) → res = .Err .NotAwaitingRelease ∧ L' = L) := by
  have hnd : s.occupied.Nodup := hl.held.nodup_iff.mp hl.slotsWf
  have hsame : ¬ (o.val ∈ s.occupied ∧ IsDiscarded s o.val) →
      LaneMatches L r (step r s wall rev (.release o.val)) := by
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
  · obtain ⟨sl, h1, hw, hh, hlv, haw, hslive⟩ := ledger_release L.slots hl.slotsWf o ((hl.awaiting _).mpr ha)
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
        · exact Or.inr h)
      liveTickets := fun occ hm => hl.liveTickets occ ((hslive occ).mp hm) }
  · have hx : o.val ∉ awaitingOf L.slots := fun h => ha ((hl.awaiting _).mp h)
    exact ⟨_, L, by simp [ledger_not_awaiting L.slots o _ hx], rfl, rfl, hsame ha,
      fun h => absurd h ha, fun _ => ⟨rfl, rfl⟩⟩

/-- Closing refines `step .close`: a declared closure latches the first one and reports it; an
undeclared one is refused and changes nothing. -/
theorem RouteLane_close_spec (L : routing.RouteLane S R M E) (r : Route)
    (s : State) (hl : LaneMatches L r s) (cl : routing.RouteClosure) (wall : Option Nat)
    (rev : Reverse) :
    ∃ res L', routing.RouteLane.impl.close L cl = ok (res, L') ∧ L'.route = L.route ∧
      L'.next = L.next ∧ LaneMatches L' r (step r s wall rev (.close (absClosure cl))) ∧
      (declared r (absClosure cl) = true → ∃ first, res = .Ok first ∧
        some (absClosure first) = (step r s wall rev (.close (absClosure cl))).gate) ∧
      (declared r (absClosure cl) = false → res = .Err .UndeclaredClosure ∧ L' = L) := by
  have hd := ForwardRoute_declares_spec L.route r hl.route cl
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
