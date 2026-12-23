-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Lane

/-!
# Lane ingest refines `receiveCore`

`RouteLane_ingest_spec` carries `LaneMatches` from `s` to `receiveCore r s (.message f) …` for every
capacity sample, and names the outcome: deferral, the refusal cause of `refusal`, the placement of
`transfer`, retention through `park`, and `park`'s eviction of the oldest runnable reservation.
The lane defers in one case the spec has no word for: once its 64-bit ordinals are exhausted.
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

variable {S R M E : Std.Usize}

/-! ## The spec side -/

/-- `hasRoom` reads only the reservation order. -/
theorem hasRoom_owners (r : Route) (s u : State) (i : Nat) (h : u.owners = s.owners) :
    hasRoom r u i = hasRoom r s i := by
  unfold hasRoom; rw [h]

/-- The ticket of a frame taken for preparation. -/
def freshTicket (r : Route) (f : Frame) : Ticket := ⟨f, r.retries, .preparing, transfer r f⟩

/-- `receiveCore` past the capacity test and with nothing to refuse. -/
theorem receiveCore_admits (r : Route) (s : State) (f : Frame) (cap : Capacity) (wall : Option Nat)
    (who : CounterOwner) (rev : Reverse) (hl : cap ≠ .leave) (hcap : s.occupied.length < r.capacity)
    (href : refusal r s.gate.isSome wall f = none) :
    receiveCore r s (.message f) cap wall who rev =
      if cap = .full then park r (hold (takeSlot s (some f)) s.next (freshTicket r f)) s.next
        { freshTicket r f with fuel := r.retries + 1 } wall rev
      else hold (takeSlot s (some f)) s.next (freshTicket r f) := by
  have h1 : (cap == Capacity.leave) = false := by simpa using hl
  have h2 : ¬ s.occupied.length ≥ r.capacity := by omega
  unfold receiveCore
  simp only [h1, h2, href, Bool.false_or, decide_false, Bool.false_eq_true, ite_false, freshTicket]
  cases cap <;> simp

/-- `receiveCore` past the capacity test with a refusal cause. -/
theorem receiveCore_refuses (r : Route) (s : State) (f : Frame) (cap : Capacity) (wall : Option Nat)
    (who : CounterOwner) (rev : Reverse) (hl : cap ≠ .leave) (hcap : s.occupied.length < r.capacity)
    (why : Cause) (href : refusal r s.gate.isSome wall f = some why) :
    receiveCore r s (.message f) cap wall who rev =
      account r (takeSlot s (some f)) s.next (some f) why who rev := by
  have h1 : (cap == Capacity.leave) = false := by simpa using hl
  have h2 : ¬ s.occupied.length ≥ r.capacity := by omega
  unfold receiveCore
  simp only [h1, h2, href, Bool.false_or, decide_false, Bool.false_eq_true, ite_false]

/-- `receiveCore` defers on a `leave` sample or a full route. -/
theorem receiveCore_defers (r : Route) (s : State) (f : Frame) (cap : Capacity) (wall : Option Nat)
    (who : CounterOwner) (rev : Reverse) (h : cap = .leave ∨ r.capacity ≤ s.occupied.length) :
    receiveCore r s (.message f) cap wall who rev = s := by
  unfold receiveCore
  rcases h with h | h <;> simp [h]

/-- The state between taking a slot and parking, projected. -/
theorem taken_parked (s : State) (f : Frame) (t : Ticket) (hn : s.next ∉ s.owners) :
    (hold (takeSlot s (some f)) s.next t).parked = s.parked := by
  unfold State.parked
  apply List.filter_congr
  intro n hm
  have : n ≠ s.next := fun h => hn (h ▸ hm)
  simp [hold, takeSlot, this]

/-- Spec `park` on a full route under `oldest` overflow with a runnable reservation: the oldest
runnable reservation `x` (the head of `State.parked`) is dropped with its own `victimCause`, and
the incoming occurrence is retained at the tail of the order. -/
theorem park_evicts_oldest (r : Route) (s : State) (i : Nat) (t : Ticket) (wall : Option Nat)
    (rev : Reverse) (x : Nat) (rest : List Nat) (vt : Ticket) (hroom : hasRoom r s i = false)
    (hov : r.overflow = .oldest) (hpk : s.parked = x :: rest) (hret : s.owners.length ≤ r.slots)
    (hp : s.pending x = some vt) (hj : s.journal x = none) :
    park r s i t wall rev = enqueue (drop r s x (victimCause s x wall) rev none) i t := by
  have hxp : x ∈ s.parked := by rw [hpk]; exact List.mem_cons_self
  have hxo : x ∈ s.owners := (List.mem_filter.mp hxp).1
  have hpos := List.length_pos_of_mem hxo
  have hlt : (drop r s x (victimCause s x wall) rev none).owners.length < r.slots := by
    rw [drop_eq_account r s x _ rev none vt hp, (account_open r s x _ _ _ _ _ hj).2.2.2.1,
      List.length_erase_of_mem hxo]
    omega
  have : hasRoom r (drop r s x (victimCause s x wall) rev none) i = true := by simp [hasRoom, hlt]
  unfold park
  simp only [hroom, Bool.false_eq_true, ite_false, hov, hpk]
  simp [this]

/-- Spec `park` with nothing to evict accounts the incoming occurrence as `full`. -/
theorem park_refuses_full (r : Route) (s : State) (i : Nat) (t : Ticket) (wall : Option Nat)
    (rev : Reverse) (hroom : hasRoom r s i = false) (h : r.overflow ≠ .oldest ∨ s.parked = []) :
    park r s i t wall rev = account r s i (some t.frame) .full .worker rev := by
  unfold park
  simp only [hroom, Bool.false_eq_true, ite_false]
  rcases h with h | h
  · cases ho : r.overflow <;> simp_all
  · rw [h]; cases r.overflow <;> rfl

/-! ## Taking and refusing -/

section
variable {key : Uri → Std.U64} {L : routing.RouteLane S R M E} {r : Route} {s : State}

theorem room_for_next (hl : LaneMatches key L r s) (hcap : s.occupied.length < r.capacity) :
    (heldOf L.slots).length < S.val ∧ L.next.val ∉ heldOf L.slots := by
  have := hl.storage
  rw [hl.held.length_eq]
  exact ⟨by omega, fun h => (next_fresh hl).1 (by rw [← hl.next]; exact hl.held.mem_iff.mp h)⟩

/-- `refuse` counts the cause, keeps the slot as discarded and denotes the accounted state. `u` is the
spec state after the slot was taken. -/
theorem refuse_spec (hl : LaneMatches key L r s) (hcap : s.occupied.length < r.capacity)
    (n1 : Std.U64) (hn1 : n1.val = s.next + 1) (e : forwarding.ForwardError) (u : State)
    (h1 : u.next = s.next + 1) (h2 : u.occupied = s.next :: s.occupied) (h3 : u.gate = s.gate)
    (h4 : u.owners = s.owners) (h5 : ∀ n, n ≠ s.next → u.pending n = s.pending n)
    (h6 : u.journal = s.journal) (input : Option Frame) (who : CounterOwner) (rev : Reverse) :
    ∃ L', routing.RouteLane.impl.refuse { L with next := n1 } L.next e =
        ok (.Refused L.route.descriptor.id L.next e, L') ∧
      L'.route = L.route ∧ L'.next = n1 ∧
      (∃ b, forwarding.LossCounters.impl.record L.losses e = ok (b, L'.losses)) ∧
      LaneMatches key L' r (account r u s.next input (absCause e) who rev) := by
  obtain ⟨hv, hf⟩ := room_for_next hl hcap
  obtain ⟨f1, f2, f3, f4⟩ := next_fresh hl
  obtain ⟨sl, h7, hw, hh, hlv, haw⟩ := ledger_take_discarded L.slots hl.slotsWf hv L.next hf
  obtain ⟨b, lc, h8, _, hflt, _⟩ := LossCounters_record_spec L.losses e
  obtain ⟨d1, d2, d3, d4, d5, d6, l, d7, dc⟩ := account_open r u s.next input (absCause e) who rev none
    (by rw [h6]; exact f3)
  refine ⟨{ L with next := n1, slots := sl, losses := lc },
    by simp [routing.RouteLane.impl.refuse, h7, h8, routing.ForwardRoute.impl.id], rfl, rfl, ⟨b, h8⟩, ?_⟩
  rw [hl.next] at hh haw
  refine lane_refused (L' := { L with next := n1, slots := sl, losses := lc }) hl rfl rfl rfl hflt hn1
    hw hh hlv haw (by rw [d1, h1]) (by rw [d2, h2]) (by rw [d3, h3])
    (by rw [d4, h4, List.erase_of_not_mem f4]) (fun n => ?_) (fun n hn => by rw [d6 n hn, h6])
    ⟨l, d7⟩ (hl.losses.record hl.filter h8 (Or.inl ⟨rfl, d1.trans h1⟩) f3 d7
      (fun n hn => by rw [d6 n hn, h6]) dc)
  rw [d5]
  by_cases h : n = s.next
  · rw [ite_eq_left h, h, f2]
  · rw [ite_eq_right h, h5 n h]

/-- `go_live` records the taken ordinal as live. -/
theorem go_live_spec (hl : LaneMatches key L r s) (hcap : s.occupied.length < r.capacity)
    (L1 : routing.RouteLane S R M E) (h : L1.slots = L.slots) :
    ∃ sl, routing.RouteLane.impl.go_live L1 L.next = ok { L1 with slots := sl } ∧ SlotsWf sl ∧
      (heldOf sl).Perm (s.next :: heldOf L.slots) ∧
      (∀ n, n ∈ liveOf sl ↔ n = s.next ∨ n ∈ liveOf L.slots) ∧
      ∀ n, n ∈ awaitingOf sl ↔ n ∈ awaitingOf L.slots := by
  obtain ⟨hv, hf⟩ := room_for_next hl hcap
  obtain ⟨sl, h7, hw, hh, hlv, haw⟩ := ledger_take_live L.slots hl.slotsWf hv L.next hf
  rw [hl.next] at hh hlv
  exact ⟨sl, by simp [routing.RouteLane.impl.go_live, h, h7], hw, hh, hlv, haw⟩

/-! ## Eviction -/

/-- On a full route under `oldest` overflow, `evict` refines `park`. With no runnable reservation
the newcomer is refused for `Full`. Otherwise the victim is the head `x` of `State.parked`: its
reservation goes to the newcomer, its slot stays held until ordinal `x` is released, and it is
counted with its own `victimCause`. -/
theorem evict_spec (hl : LaneMatches key L r s) (hcap : s.occupied.length < r.capacity)
    (n1 : Std.U64) (hn1 : n1.val = s.next + 1) (f : Frame) (c : carrier.OpaqueCarrier)
    (hc : CarrierMatches key r f c) (hroom : hasRoom r s s.next = false)
    (hov : r.overflow = .oldest) (p : carrier.CarrierPlacement) (wall : Option Std.U64)
    (rev : Reverse) (t0 t : Ticket) (ht : t.frame = f) :
    ∃ res L', routing.RouteLane.impl.evict { L with next := n1 } c L.next p wall = ok (res, L') ∧
      L'.route = L.route ∧ L'.next = n1 ∧
      LaneMatches key L' r (park r (hold (takeSlot s (some f)) s.next t0) s.next t
        (wall.map (·.val)) rev) ∧
      (s.parked = [] → res = .Refused L.route.descriptor.id L.next .Full ∧
        ∃ b, forwarding.LossCounters.impl.record L.losses .Full = ok (b, L'.losses)) ∧
      ∀ x rest, s.parked = x :: rest → ∃ vi e, vi.val = x ∧
        res = .Evicted L.route.descriptor.id L.next p vi e ∧
        absCause e = victimCause s x (wall.map (·.val)) ∧
        ∃ b, forwarding.LossCounters.impl.record L.losses e = ok (b, L'.losses) := by
  obtain ⟨f1, f2, f3, f4⟩ := next_fresh hl
  set u := hold (takeSlot s (some f)) s.next t0 with hu
  have hup : ∀ n, n ≠ s.next → u.pending n = s.pending n := fun n hn => by
    simp [hu, hold, takeSlot, hn]
  have hupk : u.parked = s.parked := taken_parked s f t0 f4
  have huroom : hasRoom r u s.next = false := by rw [hasRoom_owners r s u _ rfl]; exact hroom
  have hst : StagesMatch L.reservations s := fun e he => by
    obtain ⟨t', h, hs, _⟩ := hl.tickets e he; simp [h, hs]
  obtain ⟨vo, hvo, hvm⟩ := ForwardQueue_oldest_parked_spec L.reservations hl.wf s hl.owners hst
  unfold routing.RouteLane.impl.evict
  rw [lane_gate_eq]
  simp only [bind_ok, hvo]
  rcases hpk : s.parked with _ | ⟨x, rest⟩
  · have : vo = none := by rw [hpk] at hvm; cases vo <;> simp_all
    subst this
    obtain ⟨L', h, hr, hn, hrecord, hm⟩ := refuse_spec hl hcap n1 hn1 .Full u rfl rfl rfl rfl hup rfl
      (some t.frame) .worker rev
    refine ⟨_, L', h, hr, hn, ?_, fun _ => ⟨rfl, hrecord⟩, fun _ _ hx => (by cases hx)⟩
    rw [park_refuses_full r u s.next t _ rev huroom (Or.inr (by rw [hupk, hpk]))]
    exact hm
  · obtain ⟨vi, rfl, hvx⟩ : ∃ vi, vo = some vi ∧ vi.val = x := by
      rw [hpk] at hvm; cases vo <;> simp_all
    have hxo : x ∈ s.owners := by
      have : x ∈ s.parked := by rw [hpk]; exact List.mem_cons_self
      exact (List.mem_filter.mp this).1
    have hxn : x ≠ s.next := fun h => f4 (h ▸ hxo)
    have hxp : (s.pending x).isSome := owner_open hl hxo
    have hxj : s.journal x = none := hl.opened x hxp
    -- the retained description of the victim is the one of its open ticket
    obtain ⟨e1, he1, he1o⟩ : ∃ e1, heldBy L.reservations vi = some e1 ∧ e1.ordinal = vi := by
      rw [← hl.owners] at hxo
      obtain ⟨e0, h0, h0x⟩ := List.mem_map.mp hxo
      have h0v : e0.ordinal = vi := UScalar.eq_of_val_eq (by rw [hvx]; exact h0x)
      obtain ⟨e1, he1⟩ := Option.isSome_iff_exists.mp
        (List.find?_isSome.mpr ⟨e0, h0, by simpa using h0v⟩ :
          ((entriesOf L.reservations).find? (fun y => decide (y.ordinal = vi))).isSome)
      exact ⟨e1, he1, by simpa using List.find?_some he1⟩
    obtain ⟨vt, hvt, _, hcm⟩ := hl.tickets e1 (List.mem_of_find?_eq_some he1)
    rw [he1o, hvx] at hvt
    obtain ⟨e, hve, hcause⟩ := victim_cause_spec key r vt.frame e1.frame hcm s x vt hvt rfl
      (if L.closure.isSome then .Closed else .Open) (lane_gate_spec key L r s hl).symm wall
    -- drop the victim
    obtain ⟨_, q1, hrm, _, _, ho1, hw1, hb1, hent1⟩ :=
      ForwardQueue_remove_spec L.reservations hl.wf s hl.owners vi
    obtain ⟨sl1, h1, hsw1, hsh1, hsl1, hsa1⟩ := ledger_discard L.slots hl.slotsWf vi
      ((hl.alive _).mpr (by rw [hvx]; exact hxp))
    obtain ⟨b, lc, hrec, _, hflt, _⟩ := LossCounters_record_spec L.losses e
    -- the spec's final state
    have hvc : victimCause u x (wall.map (·.val)) = victimCause s x (wall.map (·.val)) := by
      unfold victimCause; rw [hup x hxn]; rfl
    have huj : u.journal x = none := hxj
    have hupx : u.pending x = some vt := by rw [hup x hxn]; exact hvt
    have hpark := park_evicts_oldest r u s.next t (wall.map (·.val)) rev x rest vt huroom hov
      (by rw [hupk]; exact hpk) hl.retained hupx huj
    rw [drop_eq_account r u x _ rev none vt hupx, hvc] at hpark
    obtain ⟨d1, d2, d3, d4, d5, d6, l, d7, dc⟩ := account_open r u x (some vt.frame)
      (victimCause s x (wall.map (·.val))) .worker rev none huj
    set d := account r u x (some vt.frame) (victimCause s x (wall.map (·.val))) .worker rev none with hd
    -- the state between dropping the victim and retaining the newcomer
    let s1 : State := { enqueue d s.next t with
      next := s.next, occupied := s.occupied, owners := s.owners.erase x
      pending := fun n => if n = x then none else s.pending n }
    let L1 : routing.RouteLane S R M E := { L with reservations := q1, slots := sl1, losses := lc }
    have hl1 : LaneMatches key L1 r s1 := by
      refine lane_closed (L' := L1) (s' := s1) hl vi (by rw [hvx]; exact hxp) false rfl rfl rfl hflt
        hsw1 hsh1 hsl1 (fun n => by show n ∈ awaitingOf sl1 ↔ _; simp [hsa1 n]) ho1 hw1 hb1 hent1 rfl rfl ?_ (by rw [hvx])
        (fun n => by rw [hvx]) (fun n hn => ?_) (fun _ => ?_) ?_
      · show d.gate = s.gate; rw [d3]; rfl
      · show d.journal n = _; rw [hvx] at hn; rw [d6 n hn]; rfl
      · rw [hvx]; exact ⟨l, d7⟩
      · exact hl.losses.record (u := s1) hl.filter hrec
          (Or.inr ⟨hl.known x (Or.inr (Or.inl hxp)), rfl⟩)
          hxj d7 (fun n hn => d6 n hn) (dc.trans hcause.symm)
    have hpos := List.length_pos_of_mem hxo
    have hlen := List.length_erase_of_mem hxo
    have hroom1 : hasRoom r s1 L.next.val = true := by
      have : s1.owners.length < r.slots := by
        show (s.owners.erase x).length < _
        have := hl.retained; omega
      simp [hasRoom, this]
    have hnx1 : s.next ∉ s.owners.erase x := fun h => f4 (List.mem_of_mem_erase h)
    obtain ⟨res2, q2, hpk2, hok2, _⟩ := ForwardQueue_park_spec q1 hw1 r s1 (by rw [ho1, hvx])
      (by rw [hb1]; exact hl.bound) hl1.retained L.next c
    obtain ⟨rfl, ho2, hw2, hb2, hent2⟩ := hok2 hroom1
    rw [parkFrame_fresh q1 L.next c (by rw [ho1, hvx, hl.next]; exact hnx1)] at hent2
    obtain ⟨sl2, h2, hsw2, hsh2, hsl2, hsa2⟩ := go_live_spec hl1 hcap
      { L with reservations := q2, slots := sl1, losses := lc, next := n1 } rfl
    have hown2 : ownersOf q2 = s.owners.erase x ++ [s.next] := by
      rw [ho2, hl.next]
      show (s.owners.erase x).erase s.next ++ _ = _
      rw [List.erase_of_not_mem hnx1]
    refine ⟨.Evicted L.route.descriptor.id L.next p vi e,
      { L with reservations := q2, slots := sl2, losses := lc, next := n1 }, ?_, rfl, rfl, ?_,
      fun hx => (by cases hx), fun x' rest' hx => ?_⟩
    · have hcar := ForwardQueue_carrier_spec L.reservations hl.wf vi
      rw [he1] at hcar
      have h2' : routing.RouteLane.impl.go_live
          { L with reservations := q2, slots := sl1, losses := lc, next := n1 } L.next =
        ok { L with reservations := q2, slots := sl2, losses := lc, next := n1 } := h2
      simp [hcar, hve, hrm, h1, hrec, hpk2, h2', routing.ForwardRoute.impl.id]
    · rw [hpark]
      refine lane_taken (L' := { L with reservations := q2, slots := sl2, losses := lc, next := n1 })
        hl1 { t with stage := .parked } rfl rfl rfl hn1 hsw2 hsh2 hsl2 hsa2 ?_ hw2 hb2 ?_ ?_ ?_ ?_ rfl
        ?_ (fun n => rfl)
      · rw [hown2]
        show _ = d.owners.erase s.next ++ [s.next]
        rw [d4, show u.owners = s.owners from rfl, List.erase_of_not_mem hnx1]
      · show (d.owners.erase s.next ++ [s.next]).length ≤ _
        rw [d4, show u.owners = s.owners from rfl, List.erase_of_not_mem hnx1, List.length_append,
          List.length_singleton, hlen]
        have := hl.retained; omega
      · intro e' he'
        rw [show entriesOf ({ L with reservations := q2, slots := sl2, losses := lc, next := n1 } :
          routing.RouteLane S R M E).reservations = entriesOf q2 from rfl, hent2, List.mem_append,
          List.mem_singleton] at he'
        rcases he' with h | h
        · exact Or.inl (List.mem_filter.mp h).1
        · right; subst h; exact ⟨hl.next, rfl, by show CarrierMatches key r t.frame c; rw [ht]; exact hc⟩
      · show d.next = s.next + 1; rw [d1]; rfl
      · show d.occupied = s.next :: s.occupied; rw [d2]; rfl
      · intro n
        show (if n == s.next then some { t with stage := .parked } else d.pending n) =
          if n = s.next then _ else if n = x then none else s.pending n
        by_cases h : n = s.next
        · simp [h]
        · have h' : (n == s.next) = false := by simpa using h
          rw [h', ite_eq_right h, d5]
          by_cases hx : n = x
          · simp [hx]
          · simp only [Bool.false_eq_true, ite_false, hx]; exact hup n h
    · simp only [List.cons.injEq] at hx
      obtain ⟨rfl, _⟩ := hx
      exact ⟨vi, e, hvx, rfl, hcause, b, hrec⟩

/-! ## Ingest -/

/-- The two conditions under which the spec leaves the route untouched, and the exhausted ordinals. -/
def deferred (L : routing.RouteLane S R M E) (r : Route) (s : State) (cap : queue.QueueCapacity) :
    Prop :=
  absCapacity cap = .leave ∨ r.capacity ≤ s.occupied.length ∨ L.next.val = 2 ^ 64 - 1

/-- Lane ingest refines `receiveCore`. Unless the ordinals are exhausted, the lane denotes the
spec's next state. The outcome names the taken ordinal, the spec's refusal cause or transfer
plan, and on a full route under `oldest` overflow the evicted head of `State.parked` with its
`victimCause`. -/
theorem RouteLane_ingest_spec (hl : LaneMatches key L r s) (f : Frame) (c : carrier.OpaqueCarrier)
    (hc : CarrierMatches key r f c) (hk : key f.source = key r.source → f.source = r.source)
    (cap : queue.QueueCapacity) (wall : Option Std.U64) (rev : Reverse) :
    ∃ res L', routing.RouteLane.impl.ingest L c cap wall = ok (res, L') ∧ L'.route = L.route ∧
      (L.next.val ≠ 2 ^ 64 - 1 → ∀ who, LaneMatches key L' r
        (receiveCore r s (.message f) (absCapacity cap) (wall.map (·.val)) who rev)) ∧
      (deferred L r s cap → res = .Deferred L.route.descriptor.id ∧ L' = L) ∧
      (¬ deferred L r s cap →
        (∀ why, refusal r s.gate.isSome (wall.map (·.val)) f = some why →
          ∃ e, res = .Refused L.route.descriptor.id L.next e ∧ absCause e = why ∧
            ∃ b, forwarding.LossCounters.impl.record L.losses e = ok (b, L'.losses)) ∧
        (refusal r s.gate.isSome (wall.map (·.val)) f = none →
          ∃ p, PlacementMatches p (transfer r f) ∧
            (cap = .Available → res = .Admitted L.route.descriptor.id L.next p) ∧
            (cap = .Full → hasRoom r s s.next = true →
              res = .Parked L.route.descriptor.id L.next p) ∧
            (cap = .Full → hasRoom r s s.next = false → r.overflow ≠ .oldest ∨ s.parked = [] →
              res = .Refused L.route.descriptor.id L.next .Full) ∧
            (cap = .Full → hasRoom r s s.next = false → r.overflow = .oldest →
              ∀ x rest, s.parked = x :: rest → ∃ vi e, vi.val = x ∧
                res = .Evicted L.route.descriptor.id L.next p vi e ∧
                absCause e = victimCause s x (wall.map (·.val)) ∧
                ∃ b, forwarding.LossCounters.impl.record L.losses e = ok (b, L'.losses)))) := by
  obtain ⟨f1, f2, f3, f4⟩ := next_fresh hl
  obtain ⟨occ, hocc, hoccv⟩ := occupied_count hl
  have hcapv : L.route.descriptor.queue.capacity.val = r.capacity := hl.route.capacity
  have hmaxv : routing.ORDINAL_MAX.val = 2 ^ 64 - 1 := by unfold routing.ORDINAL_MAX; rfl
  unfold routing.RouteLane.impl.ingest
  simp only [routing.ForwardRoute.impl.id, bind_ok]
  by_cases hleave : cap = .Leave
  · subst hleave
    refine ⟨.Deferred L.route.descriptor.id, L, by simp, rfl, fun _ who => ?_, fun _ => ⟨rfl, rfl⟩,
      fun h => absurd (Or.inl rfl) h⟩
    rw [receiveCore_defers r s f (absCapacity .Leave) _ who rev (Or.inl rfl)]; exact hl
  by_cases hmax : L.next.val = 2 ^ 64 - 1
  · have : L.next = routing.ORDINAL_MAX := UScalar.eq_of_val_eq (by rw [hmax, hmaxv])
    refine ⟨.Deferred L.route.descriptor.id, L, ?_, rfl, fun h => absurd hmax h, fun _ => ⟨rfl, rfl⟩,
      fun h => absurd (Or.inr (Or.inr hmax)) h⟩
    cases cap <;> simp [this]
  have hnm : L.next ≠ routing.ORDINAL_MAX := fun e => hmax (by rw [e, hmaxv])
  by_cases hfull : r.capacity ≤ s.occupied.length
  · have hge : occ ≥ L.route.descriptor.queue.capacity := by
      simp only [ge_iff_le, UScalar.le_equiv]; omega
    refine ⟨.Deferred L.route.descriptor.id, L, ?_, rfl, fun _ who => ?_, fun _ => ⟨rfl, rfl⟩,
      fun h => absurd (Or.inr (Or.inl hfull)) h⟩
    · have hge' : L.route.descriptor.queue.capacity.val ≤ occ.val := by omega
      cases cap <;> simp [hnm, hocc, hge']
    · rw [receiveCore_defers r s f _ _ who rev (Or.inr hfull)]; exact hl
  have hcap : s.occupied.length < r.capacity := by omega
  have hnge : ¬ L.route.descriptor.queue.capacity.val ≤ occ.val := by omega
  have hnd : ¬ deferred L r s cap := by
    rintro (h | h | h)
    · cases cap <;> simp [absCapacity] at h; exact hleave rfl
    · exact hfull h
    · exact hmax h
  have hleave' : absCapacity cap ≠ .leave := fun h => hnd (Or.inl h)
  set n1 := core.num.U64.saturating_add L.next 1#u64 with hn1d
  have hn1 : n1.val = s.next + 1 := by
    have hb := L.next.hBounds
    simp only [UScalarTy.numBits] at hb
    rw [hn1d, u64_saturating_add_exact L.next 1#u64 (by simp; omega), hl.next]; rfl
  obtain ⟨adm, hadm, hadmr⟩ := ForwardRoute_admit_spec key L.route r hl.route f c hc hk
    (if L.closure.isSome then .Closed else .Open) wall
  rw [lane_gate_spec key L r s hl] at hadmr
  have hgate : routing.RouteLane.impl.gate { L with next := n1 } =
      ok (if L.closure.isSome then .Closed else .Open) := lane_gate_eq _
  rcases adm with p | e
  · rcases hrs : refusal r s.gate.isSome (wall.map (·.val)) f with _ | why
    swap
    · rw [hrs] at hadmr; exact hadmr.elim
    rw [hrs] at hadmr
    have hadmr : PlacementMatches p (transfer r f) := hadmr
    have hspec : ∀ who, receiveCore r s (.message f) (absCapacity cap) (wall.map (·.val)) who rev =
        if absCapacity cap = .full then park r (hold (takeSlot s (some f)) s.next (freshTicket r f))
          s.next { freshTicket r f with fuel := r.retries + 1 } (wall.map (·.val)) rev
        else hold (takeSlot s (some f)) s.next (freshTicket r f) :=
      fun who => receiveCore_admits r s f _ _ who rev hleave' hcap hrs
    cases cap with
    | Leave => exact absurd rfl hleave
    | Available =>
      obtain ⟨sl, h2, hsw, hsh, hsl, hsa⟩ := go_live_spec hl hcap { L with next := n1 } rfl
      refine ⟨.Admitted L.route.descriptor.id L.next p, { L with next := n1, slots := sl }, ?_, rfl,
        fun _ who => ?_, fun h => absurd h hnd, fun _ => ⟨fun why h => (by rw [hrs] at h; cases h),
          fun _ => ⟨p, hadmr, fun _ => rfl, fun h => (by cases h), fun h => (by cases h),
            fun h => (by cases h)⟩⟩⟩
      · simp [hnm, hocc, hnge, lift, ← hn1d, hgate, hadm, h2]
      · rw [hspec who, ite_eq_right (by simp [absCapacity])]
        exact lane_taken (L' := { L with next := n1, slots := sl }) hl (freshTicket r f) rfl rfl rfl
          hn1 hsw hsh hsl hsa hl.owners hl.wf rfl hl.retained (fun e he => Or.inl he) rfl rfl rfl
          (fun n => by simp [hold, takeSlot]) (fun n => rfl)
    | Full =>
      obtain ⟨res1, q1, hpark, hok, herr⟩ :=
        ForwardQueue_park_spec L.reservations hl.wf r s hl.owners hl.bound hl.retained L.next c
      rw [hl.next] at hok herr
      cases hroom : hasRoom r s s.next
      · obtain ⟨rfl, rfl⟩ := herr hroom
        by_cases hov : r.overflow = .oldest
        · have hovr : L.route.descriptor.queue.overflow = .Oldest := by
            have := hl.route.overflow; rw [hov] at this
            cases h : L.route.descriptor.queue.overflow <;> simp [h, absOverflow] at this ⊢
          obtain ⟨res, L', hev, hr, hn, hm, hnone, hsome⟩ := evict_spec hl hcap n1 hn1 f c hc hroom
            hov p wall rev (freshTicket r f) { freshTicket r f with fuel := r.retries + 1 } rfl
          refine ⟨res, L', ?_, hr, fun _ who => ?_, fun h => absurd h hnd, fun _ =>
            ⟨fun why h => (by rw [hrs] at h; cases h), fun _ => ⟨p, hadmr, fun h => (by cases h),
              fun _ h => (by cases h), fun _ _ h => ?_, fun _ _ _ => hsome⟩⟩⟩
          · simpa [hnm, hocc, hnge, lift, ← hn1d, hgate, hadm, hpark, hovr] using hev
          · rw [hspec who, ite_eq_left (show absCapacity .Full = .full from rfl)]; exact hm
          · rcases h with h | h
            · exact absurd hov h
            · exact (hnone h).1
        · obtain ⟨L', href, hr, hn, _, hm⟩ := refuse_spec hl hcap n1 hn1 .Full
            (hold (takeSlot s (some f)) s.next (freshTicket r f)) rfl rfl rfl rfl
            (fun n hn => by simp [hold, takeSlot, hn]) rfl (some f) .worker rev
          refine ⟨_, L', ?_, hr, fun _ who => ?_, fun h => absurd h hnd, fun _ =>
            ⟨fun why h => (by rw [hrs] at h; cases h), fun _ => ⟨p, hadmr, fun h => (by cases h),
              fun _ h => (by cases h), fun _ _ _ => rfl, fun _ _ h => absurd h hov⟩⟩⟩
          · have := hl.route.overflow
            cases h : L.route.descriptor.queue.overflow with
            | Oldest => rw [h] at this; exact absurd this.symm hov
            | Newest => simpa [hnm, hocc, hnge, lift, ← hn1d, hgate, hadm, hpark, h] using href
            | Atomic => simpa [hnm, hocc, hnge, lift, ← hn1d, hgate, hadm, hpark, h] using href
          · rw [hspec who, ite_eq_left (show absCapacity .Full = .full from rfl), park_refuses_full r _ s.next _ _ rev
              ((hasRoom_owners r s (hold (takeSlot s (some f)) s.next (freshTicket r f)) s.next rfl).trans hroom)
              (Or.inl hov)]
            exact hm
      · obtain ⟨rfl, howners, hwf1, hb1, hent1⟩ := hok hroom
        rw [parkFrame_fresh L.reservations L.next c (by rw [hl.owners, hl.next]; exact f4)] at hent1
        obtain ⟨sl, h2, hsw, hsh, hsl, hsa⟩ := go_live_spec hl hcap
          { L with reservations := q1, next := n1 } rfl
        rw [List.erase_of_not_mem f4] at howners
        have hslots : s.owners.length < r.slots := by simpa [hasRoom, f4] using hroom
        refine ⟨.Parked L.route.descriptor.id L.next p,
          { L with reservations := q1, next := n1, slots := sl }, ?_, rfl, fun _ who => ?_,
          fun h => absurd h hnd, fun _ => ⟨fun why h => (by rw [hrs] at h; cases h), fun _ => ⟨p, hadmr,
            fun h => (by cases h), fun _ _ => rfl, fun _ h => (by cases h),
            fun _ h => (by cases h)⟩⟩⟩
        · simp [hnm, hocc, hnge, lift, ← hn1d, hgate, hadm, hpark, h2]
        · have hur : hasRoom r (hold (takeSlot s (some f)) s.next (freshTicket r f)) s.next = true :=
            (hasRoom_owners r s (hold (takeSlot s (some f)) s.next (freshTicket r f)) s.next rfl).trans hroom
          have herase : s.owners.erase s.next = s.owners := List.erase_of_not_mem f4
          rw [hspec who, ite_eq_left (show absCapacity .Full = .full from rfl), park, ite_eq_left hur]
          refine lane_taken (L' := { L with reservations := q1, next := n1, slots := sl }) hl
            { freshTicket r f with fuel := r.retries + 1, stage := .parked } rfl rfl rfl
            hn1 hsw hsh hsl hsa ?_ hwf1 hb1 ?_ ?_ rfl rfl rfl
            (fun n => by by_cases h : n = s.next <;> simp [enqueue, hold, takeSlot, h]) (fun n => rfl)
          · rw [howners]; show _ = s.owners.erase s.next ++ [s.next]; rw [herase]
          · show (s.owners.erase s.next ++ [s.next]).length ≤ _
            rw [herase, List.length_append, List.length_singleton]; omega
          · intro e' he'
            rw [show entriesOf ({ L with reservations := q1, next := n1, slots := sl } :
              routing.RouteLane S R M E).reservations = entriesOf q1 from rfl, hent1, List.mem_append,
              List.mem_singleton] at he'
            rcases he' with h | h
            · exact Or.inl (List.mem_filter.mp h).1
            · right; subst h; exact ⟨hl.next, rfl, hc⟩
  · rcases hrs : refusal r s.gate.isSome (wall.map (·.val)) f with _ | why
    · rw [hrs] at hadmr; exact hadmr.elim
    rw [hrs] at hadmr
    have hadmr : absCause e = why := hadmr
    obtain ⟨L', href, hr, hn, hrec, hm⟩ : ∃ L', routing.RouteLane.impl.refuse { L with next := n1 } L.next e =
        ok (.Refused L.route.descriptor.id L.next e, L') ∧ L'.route = L.route ∧ L'.next = n1 ∧
        (∃ b, forwarding.LossCounters.impl.record L.losses e = ok (b, L'.losses)) ∧
        ∀ who, LaneMatches key L' r (account r (takeSlot s (some f)) s.next (some f) (absCause e) who rev) := by
      have hh := fun who => refuse_spec hl hcap n1 hn1 e (takeSlot s (some f)) rfl rfl rfl rfl
        (fun n _ => rfl) rfl (some f) who rev
      obtain ⟨L', h1, h2, h3, h4, _⟩ := hh .worker
      refine ⟨L', h1, h2, h3, h4, fun who => ?_⟩
      obtain ⟨L'', h1', _, _, _, h5⟩ := hh who
      rw [h1] at h1'
      simp only [ok.injEq, Prod.mk.injEq, true_and] at h1'
      rw [h1']; exact h5
    refine ⟨_, L', ?_, hr, fun _ who => ?_, fun h => absurd h hnd, fun _ => ⟨fun why' h =>
      ⟨e, rfl, by rw [hrs] at h; cases h; exact hadmr, hrec⟩, fun h => (by rw [hrs] at h; cases h)⟩⟩
    · cases cap with
      | Leave => exact absurd rfl hleave
      | Available => simpa [hnm, hocc, hnge, lift, ← hn1d, hgate, hadm] using href
      | Full => simpa [hnm, hocc, hnge, lift, ← hn1d, hgate, hadm] using href
    · rw [receiveCore_refuses r s f _ _ who rev hleave' hcap why hrs, ← hadmr]
      exact hm who

end

/-! ## Totality, for any lane -/

theorem evict_total (L : routing.RouteLane S R M E) (c : carrier.OpaqueCarrier) (o : Std.U64)
    (p : carrier.CarrierPlacement) (wall : Option Std.U64) :
    ∃ v, routing.RouteLane.impl.evict L c o p wall = ok v := by
  unfold routing.RouteLane.impl.evict
  obtain ⟨vo, h1⟩ := ForwardQueue_oldest_parked_total L.reservations
  rw [lane_gate_eq]
  simp only [bind_ok, h1]
  rcases vo with _ | vi
  · exact refuse_total _ _ _
  · obtain ⟨co, h2⟩ := ForwardQueue_carrier_total L.reservations vi
    simp only [h2, bind_ok]
    rcases co with _ | held
    · exact refuse_total _ _ _
    · obtain ⟨e, h3⟩ := victim_cause_total held (if L.closure.isSome then .Closed else .Open) wall
      obtain ⟨⟨_, q1⟩, h4⟩ := ForwardQueue_remove_total L.reservations vi
      obtain ⟨⟨_, sl⟩, h5⟩ := replace_total L.slots (.Live vi) (.Discarded vi)
      obtain ⟨⟨_, lc⟩, h6⟩ := LossCounters_record_total L.losses e
      obtain ⟨⟨res, q2⟩, h7⟩ := ForwardQueue_park_total q1 o c
      simp only [h3, h4, h5, h6, h7, bind_ok]
      rcases res with _ | _
      · obtain ⟨L', h8⟩ := go_live_total { L with reservations := q2, slots := sl, losses := lc } o
        simp [h7, h8, routing.ForwardRoute.impl.id]
      · obtain ⟨v, h8⟩ := refuse_total { L with reservations := q2, slots := sl, losses := lc } o .Full
        exact ⟨v, by simpa [h7] using h8⟩

theorem lane_ingest_total (L : routing.RouteLane S R M E) (c : carrier.OpaqueCarrier)
    (cap : queue.QueueCapacity) (wall : Option Std.U64) :
    ∃ v, routing.RouteLane.impl.ingest L c cap wall = ok v := by
  unfold routing.RouteLane.impl.ingest
  obtain ⟨n, hn, _⟩ := count_held_spec L.slots
  obtain ⟨adm, hadm⟩ := ForwardRoute_admit_total L.route c
    (if L.closure.isSome then .Closed else .Open) wall
  simp only [routing.ForwardRoute.impl.id, lane_gate_eq, hadm, lift, bind_ok, hn]
  have hgo : ∀ L1 : routing.RouteLane S R M E, ∃ v, routing.RouteLane.impl.go_live L1 L.next = ok v :=
    fun L1 => go_live_total L1 _
  obtain ⟨⟨res, q⟩, hp⟩ := ForwardQueue_park_total L.reservations L.next c
  cases cap <;> simp only [bind_ok, ite_true, Bool.false_eq_true, ite_false]
  · exact ⟨_, rfl⟩
  · split_ifs
    all_goals try exact ⟨_, rfl⟩
    rcases adm with p | e
    · simp only [hp, bind_ok]
      rcases res with _ | _
      · obtain ⟨L', h⟩ := hgo { L with reservations := q, next := core.num.U64.saturating_add L.next 1#u64 }
        simp [h]
      · cases L.route.descriptor.queue.overflow <;> simp only
        · exact refuse_total _ _ _
        · exact evict_total _ _ _ _ _
        · exact refuse_total _ _ _
    · exact refuse_total _ _ _
  · split_ifs
    all_goals try exact ⟨_, rfl⟩
    rcases adm with p | e
    · obtain ⟨L', h⟩ := hgo { L with next := core.num.U64.saturating_add L.next 1#u64 }
      simp [h]
    · exact refuse_total _ _ _

theorem lane_forwarded_total (L : routing.RouteLane S R M E) (o : Std.U64) :
    ∃ v, routing.RouteLane.impl.forwarded L o = ok v := by
  obtain ⟨⟨b, sl⟩, h1⟩ := replace_total L.slots (.Live o) .Vacant
  obtain ⟨⟨_, q⟩, h2⟩ := ForwardQueue_remove_total L.reservations o
  unfold routing.RouteLane.impl.forwarded
  cases b <;> simp [h1, h2]

theorem lane_discard_total (L : routing.RouteLane S R M E) (o : Std.U64)
    (e : forwarding.ForwardError) : ∃ v, routing.RouteLane.impl.discard L o e = ok v := by
  obtain ⟨b, h0⟩ := LossCounters_covers_total L.losses e
  obtain ⟨⟨b1, sl⟩, h1⟩ := replace_total L.slots (.Live o) (.Discarded o)
  obtain ⟨⟨_, q⟩, h2⟩ := ForwardQueue_remove_total L.reservations o
  obtain ⟨⟨_, lc⟩, h3⟩ := LossCounters_record_total L.losses e
  unfold routing.RouteLane.impl.discard
  cases b <;> cases b1 <;> simp [h0, h1, h2, h3]

theorem lane_release_total (L : routing.RouteLane S R M E) (o : Std.U64) :
    ∃ v, routing.RouteLane.impl.release L o = ok v := by
  obtain ⟨⟨b, sl⟩, h1⟩ := replace_total L.slots (.Discarded o) .Vacant
  unfold routing.RouteLane.impl.release
  cases b <;> simp [h1]

theorem lane_close_total (L : routing.RouteLane S R M E) (cl : routing.RouteClosure) :
    ∃ v, routing.RouteLane.impl.close L cl = ok v := by
  unfold routing.RouteLane.impl.close
  rw [declares_eq]
  cases declaresModel L.route cl <;> cases L.closure <;> simp

end UpStreamerCoreProofs
