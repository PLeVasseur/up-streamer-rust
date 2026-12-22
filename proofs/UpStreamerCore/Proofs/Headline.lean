-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Instances

/-!
# Spec-anchored headline theorems for the kernel and the constructors (A01)

The kernel theorems in `Kernel.lean` are compositional: a kernel operation on a route identity
is the lane operation on that route's lane (`UStreamerKernel_*_spec`, `Dispatches`), and a lane
operation refines the spec state it denotes (`RouteLane_*_spec`, `LaneMatches`). This module
composes the two for the primary route so that each kernel entry point has one theorem that
names the extracted function and a definition of the pinned `UPProtocol.Spec.Execution.Streamer`
module. The constructors `ForwardRoute::new`, `ForwardQueue::new` and the deployment accessors
get the same treatment. `UpStreamerCore.Witness` instantiates every theorem here.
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

/-- `ForwardRoute::new` accepts exactly the descriptors whose spec route keeps at most four
retained reservations, no more than its capacity, at most two monitors, and a capacity of at
most eight (`LIVE_LIMIT`, the live occurrences a lane tracks). -/
theorem ForwardRoute_new_refines (key : Uri → Std.U64) (d : config.RouteDescriptor) (r : Route)
    (hr : RouteMatches key ⟨d⟩ r) :
    routing.ForwardRoute.impl.new d =
      ok (if r.slots ≤ 4 ∧ d.monitor_count.val ≤ 2 ∧ r.slots ≤ r.capacity ∧ r.capacity ≤ 8
        then .Ok ⟨d⟩ else .Err .InvalidRoute) := by
  rw [ForwardRoute_new_spec]
  have hs : d.retention.val = r.slots := hr.slots
  have hc : d.capacity.val = r.capacity := hr.capacity
  have hiff : (r.slots ≤ 4 ∧ d.monitor_count.val ≤ 2 ∧ r.slots ≤ r.capacity ∧ r.capacity ≤ 8) ↔
      RouteBounds d := by
    unfold RouteBounds; rw [hs, hc]
  by_cases h : RouteBounds d
  · have h2 := hiff.mpr h
    rw [ite_eq_left h, ite_eq_left h2]
  · have h2 : ¬ (r.slots ≤ 4 ∧ d.monitor_count.val ≤ 2 ∧ r.slots ≤ r.capacity ∧ r.capacity ≤ 8) :=
      fun h' => h (hiff.mp h')
    rw [ite_eq_right h, ite_eq_right h2]

/-- `ForwardQueue::new` starts with the empty reservation order of the spec state. -/
theorem ForwardQueue_new_refines (n : Std.U8) :
    ∃ v, queue.ForwardQueue.impl.new n = ok v ∧
      (n.val ≤ 4 → ∃ q, v = .Ok q ∧ ownersOf q = ({} : State).owners ∧ q.bound = n) ∧
      (4 < n.val → v = .Err .InvalidRoute) := by
  obtain ⟨v, hv, hle, hgt⟩ := ForwardQueue_new_spec n
  refine ⟨v, hv, fun h => ?_, hgt⟩
  obtain ⟨q, hq, ho, _, hb⟩ := hle h
  exact ⟨q, hq, ho, hb⟩

/-- The deployment's first route is the validated route describing the spec's first route. -/
theorem ValidatedStreamerConfig_primary_refines (key : Uri → Std.U64)
    (cfg : config.ValidatedStreamerConfig) (r : Route) (hr : RouteMatches key cfg.first r) :
    ∃ ρ, config.ValidatedStreamerConfig.impl.primary cfg = ok ρ ∧ RouteMatches key ρ r ∧
      ρ.descriptor.id.val = r.id :=
  ⟨cfg.first, rfl, hr, hr.id⟩

/-- The deployment's second route, if any, describes the spec's second route. -/
theorem ValidatedStreamerConfig_secondary_refines (key : Uri → Std.U64)
    (cfg : config.ValidatedStreamerConfig) (ρ : routing.ForwardRoute) (hs : cfg.second = some ρ)
    (r : Route) (hr : RouteMatches key ρ r) :
    ∃ o, config.ValidatedStreamerConfig.impl.secondary cfg = ok o ∧
      o.map (fun x => x.descriptor.id.val) = some r.id :=
  ⟨cfg.second, rfl, by rw [hs]; simp [hr.id]⟩

/-- A new kernel's primary lane denotes the spec's empty route state. -/
theorem UStreamerKernel_new_refines (key : Uri → Std.U64) (cfg : config.ValidatedStreamerConfig)
    (r : Route) (hr : RouteMatches key cfg.first r) (hb : cfg.first.descriptor.retention.val ≤ 4) :
    ∃ k, routing.UStreamerKernel.impl.new cfg = ok k ∧ LaneMatches key k.primary r ({} : State) ∧
      k.secondary.map (·.route) = cfg.second ∧ k.unreserved_total = 0#u32 := by
  obtain ⟨L, hL, hr', ho, hw, hb', hc, hn, hoc, _, hlive, _⟩ := RouteLane_new_spec cfg.first
  have hent : live L.reservations.entries.val = [] := by
    unfold ownersOf at ho; exact List.map_eq_nil_iff.mp ho
  have hm : LaneMatches key L r ({} : State) :=
    { route := hr' ▸ hr
      next := by rw [hn]; rfl
      occupied := by rw [hoc]; rfl
      owners := ho
      wf := hw
      bound := by rw [hb', Nat.min_eq_left hb]; exact hr.slots
      gate := by rw [hc]; rfl
      fresh := fun _ h => by cases h
      alive := fun i => by rw [hlive]; simp
      pendingOpen := fun i h => by simp at h
      retained := by simp
      tickets := fun e he => by rw [hent] at he; cases he }
  unfold routing.UStreamerKernel.impl.new
  simp only [config.ValidatedStreamerConfig.impl.primary, config.ValidatedStreamerConfig.impl.secondary,
    hL, bind_ok]
  rcases hs : cfg.second with _ | ρ
  · exact ⟨⟨L, none, 0#u32⟩, rfl, hm, rfl, rfl⟩
  · obtain ⟨L2, hL2, hr2, _⟩ := RouteLane_new_spec ρ
    exact ⟨⟨L, some L2, 0#u32⟩, by simp [hL2], hm, by simp [hr2], rfl⟩

/-- `route_for` on a one-route kernel is the spec's `reserves`. -/
theorem UStreamerKernel_route_for_refines (key : Uri → Std.U64) (k : routing.UStreamerKernel)
    (r : Route) (hr : RouteMatches key k.primary.route r) (hsec : k.secondary = none) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c)
    (hk : key f.source = key r.source → f.source = r.source) :
    routing.UStreamerKernel.impl.route_for k c =
      ok (if reserves r f then some k.primary.route.descriptor.id else none) := by
  have h1 := ForwardRoute_reserves_spec key k.primary.route r hr f c hc hk
  rw [ForwardRoute_reserves_eq] at h1
  have h2 : decide (c.header.source = k.primary.route.descriptor.source) = reserves r f := by
    simpa using h1
  rw [UStreamerKernel_route_for_spec, hsec, ← h2]
  by_cases h : c.header.source = k.primary.route.descriptor.source <;> simp [h]

/-! ## The spec side of eviction -/

/-- `hasRoom` reads only the reservation order. -/
theorem hasRoom_owners (r : Route) (s u : State) (i : Nat) (h : u.owners = s.owners) :
    hasRoom r u i = hasRoom r s i := by
  unfold hasRoom; rw [h]

/-- Spec `park` on a full route under `oldest` overflow with a runnable reservation: the oldest
runnable reservation `x` (the head of `State.parked`) is dropped with its own `victimCause`, and
the incoming occurrence is retained at the tail of the order. -/
theorem park_evicts_oldest (r : Route) (s : State) (i : Nat) (t : Ticket) (wall : Option Nat)
    (rev : Reverse) (x : Nat) (rest : List Nat) (hroom : hasRoom r s i = false)
    (hov : r.overflow = .oldest) (hpk : s.parked = x :: rest) (hret : s.owners.length ≤ r.slots)
    (hi : i ∉ s.owners) (hj : s.journal x = none) :
    (park r s i t wall rev).owners = s.owners.erase x ++ [i] ∧
      (park r s i t wall rev).pending x = none ∧
      (park r s i t wall rev).pending i = some { t with stage := .parked } ∧
      ∃ l, (park r s i t wall rev).journal x = some (.discarded l) ∧
        l.cause = victimCause s x wall := by
  have hxp : x ∈ s.parked := by rw [hpk]; exact List.mem_cons_self
  have hxo : x ∈ s.owners := (List.mem_filter.mp hxp).1
  obtain ⟨vt, hvt⟩ : ∃ vt, s.pending x = some vt := by
    have := (List.mem_filter.mp hxp).2
    cases h : s.pending x with
    | none => rw [h] at this; simp at this
    | some vt => exact ⟨vt, rfl⟩
  have hix : i ≠ x := fun h => hi (h ▸ hxo)
  obtain ⟨d1, d2, d3, d4, d5, d6, l, hl, hlc⟩ :=
    drop_open r s x (victimCause s x wall) rev none vt hvt hj
  have hroom2 : hasRoom r (drop r s x (victimCause s x wall) rev none) i = true := by
    unfold hasRoom at hroom ⊢
    rw [d4]
    have hlen := List.length_erase_of_mem hxo
    have hpos := List.length_pos_of_mem hxo
    simp only [Bool.or_eq_false_iff, decide_eq_false_iff_not, not_lt] at hroom
    simp only [Bool.or_eq_true, decide_eq_true_eq]
    right; omega
  have hpark : park r s i t wall rev =
      enqueue (drop r s x (victimCause s x wall) rev none) i t := by
    unfold park
    simp only [hroom, Bool.false_eq_true, ite_false, hov, hpk]
    simp [hroom2]
  rw [hpark]
  refine ⟨?_, ?_, ?_, l, ?_, hlc⟩
  · simp only [enqueue, hold, d4]
    rw [List.erase_of_not_mem (fun h => hi (List.mem_of_mem_erase h))]
  · simp [enqueue, hold, d5, hix.symm]
  · simp [enqueue, hold]
  · simp [enqueue, hold, hl]

/-- Spec `park` on a full route under `oldest` overflow with no runnable reservation: the
incoming occurrence is accounted `full` and nothing is retained for it. -/
theorem park_refuses_full (r : Route) (s : State) (i : Nat) (t : Ticket) (wall : Option Nat)
    (rev : Reverse) (hroom : hasRoom r s i = false) (hov : r.overflow = .oldest)
    (hpk : s.parked = []) (hj : s.journal i = none) :
    ∃ l, (park r s i t wall rev).journal i = some (.discarded l) ∧ l.cause = .full := by
  unfold park
  simp only [hroom, Bool.false_eq_true, ite_false, hov, hpk]
  exact ⟨_, by simp [account, settle, hj]; exact rfl, rfl⟩

/-- The spec side of a `full` sample on a full route under `oldest` overflow: `receiveCore`
takes the next ordinal, then `park` evicts the oldest runnable reservation `x` with its own
`victimCause` (in the pre-ingest state) and retains the newcomer at the tail. -/
theorem receiveCore_evicts_oldest (r : Route) (s : State) (f : Frame) (wall : Option Nat)
    (who : CounterOwner) (rev : Reverse) (hcap : s.occupied.length < r.capacity)
    (href : refusal r s.gate.isSome wall f = none) (hroom : hasRoom r s s.next = false)
    (hov : r.overflow = .oldest) (hret : s.owners.length ≤ r.slots)
    (hfresh : ∀ o ∈ s.owners, o < s.next)
    (hopen : ∀ i, (s.pending i).isSome → s.journal i = none) (x : Nat) (rest : List Nat)
    (hpk : s.parked = x :: rest) :
    (receiveCore r s (.message f) .full wall who rev).owners = s.owners.erase x ++ [s.next] ∧
      (receiveCore r s (.message f) .full wall who rev).pending x = none ∧
      ((receiveCore r s (.message f) .full wall who rev).pending s.next).isSome ∧
      ∃ l, (receiveCore r s (.message f) .full wall who rev).journal x = some (.discarded l) ∧
        l.cause = victimCause s x wall := by
  have hxp : x ∈ s.parked := by rw [hpk]; exact List.mem_cons_self
  have hxo : x ∈ s.owners := (List.mem_filter.mp hxp).1
  have hxn : x ≠ s.next := fun h => absurd (hfresh x hxo) (by rw [h]; exact lt_irrefl _)
  have hns : s.next ∉ s.owners := fun h => absurd (hfresh _ h) (lt_irrefl _)
  set t : Ticket := ⟨f, r.retries, .preparing, transfer r f⟩ with ht
  set u := hold (takeSlot s (some f)) s.next t with hu
  have hrc : receiveCore r s (.message f) .full wall who rev =
      park r u s.next { t with fuel := r.retries + 1 } wall rev := by
    have : ¬ r.capacity ≤ s.occupied.length := by omega
    simp [receiveCore, this, href, hu, ht]
  have huo : u.owners = s.owners := rfl
  have hup : ∀ n, n ≠ s.next → u.pending n = s.pending n := by
    intro n hn; simp [hu, hold, takeSlot, hn]
  have hparked : u.parked = s.parked := by
    unfold State.parked
    rw [huo]
    apply List.filter_congr
    intro n hn
    rw [hup n (fun h => hns (h ▸ hn))]
  have hvc : victimCause u x wall = victimCause s x wall := by
    unfold victimCause
    rw [hup x hxn]
    rfl
  have hj : u.journal x = none := by
    have : (s.pending x).isSome := by
      have := (List.mem_filter.mp hxp).2
      cases h : s.pending x <;> simp_all
    simpa [hu, hold, takeSlot] using hopen x this
  obtain ⟨h1, h2, h3, l, h4, h5⟩ := park_evicts_oldest r u s.next { t with fuel := r.retries + 1 }
    wall rev x rest (by rw [hasRoom_owners r s u _ huo]; exact hroom) hov (by rw [hparked]; exact hpk)
    (by rw [huo]; exact hret) (by rw [huo]; exact hns) hj
  rw [hrc]
  refine ⟨by rw [h1, huo], h2, by rw [h3]; rfl, l, h4, by rw [h5, hvc]⟩

/-- Kernel ingest of a frame reserved by the primary route refines the spec's `receiveCore`
on that route (deferral, ordinal, occupancy, `refusal`, `transfer`, `hasRoom`, and `park`'s
eviction); the other route and the unreserved count are untouched. On a full route under
`oldest` overflow the evicted occurrence, its cause and the resulting reservation order are
exactly those of `receiveCore`. -/
theorem UStreamerKernel_ingest_refines (key : Uri → Std.U64) (k : routing.UStreamerKernel)
    (r : Route) (s : State) (hl : LaneMatches key k.primary r s) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c)
    (hk : key f.source = key r.source → f.source = r.source) (hres : reserves r f = true)
    (cap : queue.QueueCapacity) (wall : Option Std.U64) :
    ∃ res k', routing.UStreamerKernel.impl.ingest k c cap wall = ok (res, k') ∧
      k'.secondary = k.secondary ∧ k'.unreserved_total = k.unreserved_total ∧
      (deferred k.primary r s cap → res = .Deferred k.primary.route.descriptor.id ∧
        k'.primary = k.primary) ∧
      (¬ deferred k.primary r s cap →
        k'.primary.next.val = s.next + 1 ∧ k'.primary.occupied.val = s.occupied.length + 1 ∧
        (∀ why, refusal r s.gate.isSome (wall.map (·.val)) f = some why →
          ∃ e, res = .Refused k.primary.route.descriptor.id k.primary.next e ∧
            absCause e = some why ∧ k'.primary.reservations = k.primary.reservations) ∧
        (refusal r s.gate.isSome (wall.map (·.val)) f = none →
          ∃ p, PlacementMatches p (transfer r f) ∧
            (cap = .Available → res = .Admitted k.primary.route.descriptor.id k.primary.next p ∧
              k'.primary.reservations = k.primary.reservations) ∧
            (cap = .Full → hasRoom r s s.next = true →
              res = .Parked k.primary.route.descriptor.id k.primary.next p ∧
              ownersOf k'.primary.reservations = s.owners ++ [s.next]) ∧
            (cap = .Full → hasRoom r s s.next = false →
              absOverflow k.primary.route.descriptor.overflow ≠ .oldest →
              res = .Refused k.primary.route.descriptor.id k.primary.next .Full) ∧
            (cap = .Full → hasRoom r s s.next = false →
              absOverflow k.primary.route.descriptor.overflow = .oldest →
              (s.parked = [] → res = .Refused k.primary.route.descriptor.id k.primary.next .Full) ∧
              ∀ x rest, s.parked = x :: rest → ∀ who rev, ∃ vi e, vi.val = x ∧
                res = .Evicted k.primary.route.descriptor.id k.primary.next p vi e ∧
                ownersOf k'.primary.reservations =
                  (receiveCore r s (.message f) .full (wall.map (·.val)) who rev).owners ∧
                ∃ l, (receiveCore r s (.message f) .full (wall.map (·.val)) who rev).journal x =
                  some (.discarded l) ∧ absCause e = some l.cause))) := by
  have hs : c.header.source = k.primary.route.descriptor.source := by
    have e : f.source = r.source := by simpa [reserves] using hres
    rw [hc.source, hl.route.source, e]
  obtain ⟨res, k', hok, hp, -, -⟩ := UStreamerKernel_ingest_spec k c cap wall
  obtain ⟨hlane, hsec, hun⟩ := hp hs
  obtain ⟨res', L', hL, hdef, hspec⟩ := RouteLane_ingest_spec key k.primary r s hl f c hc hk cap wall
  rw [hlane] at hL
  simp only [ok.injEq, Prod.mk.injEq] at hL
  obtain ⟨rfl, rfl⟩ := hL
  refine ⟨res, k', hok, hsec, hun, hdef, fun hnd => ?_⟩
  obtain ⟨hn, ho, _, _, hrefused, hadmit⟩ := hspec hnd
  refine ⟨hn, ho, fun why h => let ⟨e, a, b, c, _⟩ := hrefused why h; ⟨e, a, b, c⟩, fun hr => ?_⟩
  obtain ⟨p, hpm, hav, hpk, hnot, hold⟩ := hadmit hr
  refine ⟨p, hpm, fun h => let ⟨a, b, _⟩ := hav h; ⟨a, b⟩, fun h1 h2 => let ⟨a, b, _⟩ := hpk h1 h2; ⟨a, b⟩,
    fun h1 h2 h3 => (hnot h1 h2 h3).1, fun h1 h2 h3 => ⟨fun h4 => ((hold h1 h2 h3).1 h4).1, ?_⟩⟩
  intro x rest hx who rev
  obtain ⟨vi, e, hvx, hres', hcause, howners, _⟩ := (hold h1 h2 h3).2 x rest hx
  have hcap : s.occupied.length < r.capacity := by
    unfold deferred at hnd; omega
  have hov : r.overflow = .oldest := by rw [← hl.route.overflow]; exact h3
  obtain ⟨o1, _, _, l, hj, hlc⟩ := receiveCore_evicts_oldest r s f (wall.map (·.val)) who rev hcap hr
    h2 hov hl.retained hl.fresh (fun i hi => (hl.pendingOpen i hi).1) x rest hx
  exact ⟨vi, e, hvx, hres', by rw [howners, o1], l, hj, by rw [hcause, hlc]⟩

/-- Closing the primary route latches the first declared closure into the spec gate. -/
theorem UStreamerKernel_close_refines (key : Uri → Std.U64) (k : routing.UStreamerKernel)
    (r : Route) (s : State) (hl : LaneMatches key k.primary r s) (cl : routing.RouteClosure) :
    ∃ res k', routing.UStreamerKernel.impl.close k k.primary.route.descriptor.id cl = ok (res, k') ∧
      k'.secondary = k.secondary ∧
      (declared r (absClosure cl) = true → res = .Ok .Closed ∧
        k'.primary.closure.map absClosure = (s.gate <|> some (absClosure cl))) ∧
      (declared r (absClosure cl) = false → res = .Err .InvalidRoute ∧ k'.primary = k.primary) := by
  obtain ⟨res, k', hok, -, -, hp, -⟩ := UStreamerKernel_close_spec k k.primary.route.descriptor.id cl
  obtain ⟨hlane, hsec⟩ := hp rfl
  have hlane : routing.RouteLane.impl.close k.primary cl = ok (res, k'.primary) := hlane
  obtain ⟨res', L', hL, -, -, -, -, -, -, -, ht, hf⟩ := RouteLane_close_spec key k.primary r s hl cl
  rw [hlane] at hL
  simp only [ok.injEq, Prod.mk.injEq] at hL
  obtain ⟨rfl, rfl⟩ := hL
  exact ⟨res, k', hok, hsec, ht, hf⟩

/-- A successful transfer on the primary route settles exactly an open obligation (`settle`
with `Final.forwarded`); any other ordinal is refused and changes nothing. -/
theorem UStreamerKernel_forwarded_refines (key : Uri → Std.U64) (k : routing.UStreamerKernel)
    (r : Route) (s : State) (hl : LaneMatches key k.primary r s) (o : Std.U64) :
    ∃ res k', routing.UStreamerKernel.impl.forwarded k k.primary.route.descriptor.id o = ok (res, k') ∧
      k'.secondary = k.secondary ∧
      ((s.pending o.val).isSome → res = .Ok () ∧
        k'.primary.occupied.val = k.primary.occupied.val - 1 ∧
        ∀ x, LaneMatches key k'.primary r (settle s o.val (.forwarded x))) ∧
      (s.pending o.val = none → res = .Err .NothingPending ∧ k'.primary = k.primary) := by
  obtain ⟨res, k', hok, -, -, hp, -⟩ := UStreamerKernel_forwarded_spec k k.primary.route.descriptor.id o
  obtain ⟨hlane, hsec⟩ := hp rfl
  have hlane : routing.RouteLane.impl.forwarded k.primary o = ok (res, k'.primary) := hlane
  obtain ⟨res', L', hL, ht, hf⟩ := RouteLane_forwarded_spec key k.primary r s hl o
  rw [hlane] at hL
  simp only [ok.injEq, Prod.mk.injEq] at hL
  obtain ⟨rfl, rfl⟩ := hL
  exact ⟨res, k', hok, hsec, fun h => let ⟨a, _, _, b, c⟩ := ht h; ⟨a, b, c⟩, hf⟩

/-- Discarding on the primary route refines `drop`: a cause outside the route's loss domain is
refused with `InvalidRoute`, a non-open ordinal with `NothingPending`, both without change;
otherwise the cause is counted once in its cell, the forward slot stays held until release and
the lane denotes the spec state after `drop`. -/
theorem UStreamerKernel_discard_refines (key : Uri → Std.U64) (k : routing.UStreamerKernel)
    (r : Route) (s : State) (hl : LaneMatches key k.primary r s) (o : Std.U64)
    (e : forwarding.StreamerError) :
    ∃ res k', routing.UStreamerKernel.impl.discard k k.primary.route.descriptor.id o e = ok (res, k') ∧
      k'.secondary = k.secondary ∧
      (cellOf k.primary.losses e = none → res = .Err .InvalidRoute ∧ k'.primary = k.primary) ∧
      ((cellOf k.primary.losses e).isSome → s.pending o.val = none →
        res = .Err .NothingPending ∧ k'.primary = k.primary) ∧
      ((cellOf k.primary.losses e).isSome → (s.pending o.val).isSome → res = .Ok () ∧
        k'.primary.occupied = k.primary.occupied ∧
        (∃ b, forwarding.LossCounters.impl.record k.primary.losses e = ok (b, k'.primary.losses)) ∧
        ∀ why rev failure, LaneMatches key k'.primary r (drop r s o.val why rev failure)) := by
  obtain ⟨res, k', hok, -, -, hp, -⟩ := UStreamerKernel_discard_spec k k.primary.route.descriptor.id o e
  obtain ⟨hlane, hsec⟩ := hp rfl
  have hlane : routing.RouteLane.impl.discard_live k.primary o e = ok (res, k'.primary) := hlane
  obtain ⟨res', L', hL, h1, h2, h3⟩ := RouteLane_discard_live_spec key k.primary r s hl o e
  rw [hlane] at hL
  simp only [ok.injEq, Prod.mk.injEq] at hL
  obtain ⟨rfl, rfl⟩ := hL
  exact ⟨res, k', hok, hsec, h1, h2, fun ha hb => let ⟨a, b, _, c, d⟩ := h3 ha hb; ⟨a, b, c, d⟩⟩

theorem laneOf_primary (k : routing.UStreamerKernel) :
    laneOf k k.primary.route.descriptor.id = some k.primary := by
  simp [laneOf]

/-- The primary route's gate is the spec gate. -/
theorem UStreamerKernel_gate_refines (key : Uri → Std.U64) (k : routing.UStreamerKernel)
    (r : Route) (s : State) (hl : LaneMatches key k.primary r s) :
    ∃ g, routing.UStreamerKernel.impl.gate k k.primary.route.descriptor.id = ok (some g) ∧
      isClosed g = s.gate.isSome := by
  exact ⟨if k.primary.closure.isSome then .Closed else .Open,
    by simp [UStreamerKernel_gate_spec, laneOf_primary], lane_gate_spec key k.primary r s hl⟩

/-- The primary route's latched closure is the spec gate. -/
theorem UStreamerKernel_closure_refines (key : Uri → Std.U64) (k : routing.UStreamerKernel)
    (r : Route) (s : State) (hl : LaneMatches key k.primary r s) :
    ∃ o, routing.UStreamerKernel.impl.closure k k.primary.route.descriptor.id = ok o ∧
      o.map absClosure = s.gate := by
  exact ⟨k.primary.closure, by simp [UStreamerKernel_closure_spec, laneOf_primary], hl.gate⟩

/-- The primary route's occupancy is the spec's held forward resources. -/
theorem UStreamerKernel_occupied_refines (key : Uri → Std.U64) (k : routing.UStreamerKernel)
    (r : Route) (s : State) (hl : LaneMatches key k.primary r s) :
    ∃ n, routing.UStreamerKernel.impl.occupied k k.primary.route.descriptor.id = ok (some n) ∧
      n.val = s.occupied.length := by
  exact ⟨k.primary.occupied, by simp [UStreamerKernel_occupied_spec, laneOf_primary], hl.occupied⟩

/-- The primary route's retained count is the length of the spec reservation order. -/
theorem UStreamerKernel_retained_refines (key : Uri → Std.U64) (k : routing.UStreamerKernel)
    (r : Route) (s : State) (hl : LaneMatches key k.primary r s) :
    ∃ v, routing.UStreamerKernel.impl.retained k k.primary.route.descriptor.id = ok v ∧
      v.map (·.val) = some s.owners.length := by
  obtain ⟨v, hv, hm⟩ := UStreamerKernel_retained_spec k k.primary.route.descriptor.id
  refine ⟨v, hv, ?_⟩
  rw [hm, laneOf_primary, ← hl.owners, ownersOf, List.length_map]
  rfl

end UpStreamerCoreProofs
