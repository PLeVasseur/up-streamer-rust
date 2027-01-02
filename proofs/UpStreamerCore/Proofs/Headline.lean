-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Kernel

/-!
# Setup, ingest and queries of the kernel (A01)

`add_route` against `activateChecked`, `new` against the empty route states, `ingest` against
`Streamer.ingest`, and every query against the state of the addressed route. With the operations of
`Kernel.lean`, each kernel entry point has one theorem that names the extracted function and a
definition of the pinned spec. `UpStreamerCore.Witness` instantiates the registered A01 refinement theorems.
-/

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore

namespace UpStreamerCoreProofs

variable {N S R M E : Std.Usize}

/-- `ForwardQueue::new` starts with the empty reservation order of the spec state. -/
theorem ForwardQueue_new_refines (R n : Std.Usize) :
    ∃ v, queue.ForwardQueue.impl.new R n = ok v ∧
      (n.val ≤ R.val → ∃ q, v = .Ok q ∧ ownersOf q = ({} : State).owners ∧ q.bound = n) ∧
      (R.val < n.val → v = .Err .RetentionExceedsStorage) := by
  obtain ⟨v, hv, hle, hgt⟩ := ForwardQueue_new_spec R n
  refine ⟨v, hv, fun h => ?_, hgt⟩
  obtain ⟨q, hq, he, _, hb⟩ := hle h
  exact ⟨q, hq, by simp [ownersOf, he], hb⟩

/-- `stage` reads the stage of the open ticket behind a reservation. -/
theorem ForwardQueue_stage_refines {R : Std.Usize} (q : queue.ForwardQueue R) (hw : QueueWf q)
    (s : State) (h : ownersOf q = s.owners) (hs : StagesMatch q s) (i : Std.U64) :
    ∃ o, queue.ForwardQueue.impl.stage q i = ok o ∧
      o.map absStage = if i.val ∈ s.owners then (s.pending i.val).map (·.stage) else none := by
  refine ⟨_, ForwardQueue_stage_spec q hw i, ?_⟩
  rcases heldBy_cases q i with ⟨e, he, rfl, hb⟩ | ⟨hno, hb⟩
  · have hm : e.ordinal.val ∈ s.owners := by rw [← h]; exact List.mem_map_of_mem he
    rw [hb, ite_eq_left hm, hs e he]; rfl
  · rw [h] at hno; rw [hb, ite_eq_right hno]; rfl

/-- `carrier` returns the description of the frame of the open ticket behind a reservation. -/
theorem ForwardQueue_carrier_refines {R : Std.Usize} (r : Route)
    (q : queue.ForwardQueue R) (hw : QueueWf q) (s : State) (h : ownersOf q = s.owners)
    (ht : PendingCarriers r q s) (i : Std.U64) :
    ∃ o, queue.ForwardQueue.impl.carrier q i = ok o ∧
      (i.val ∈ s.owners → ∃ c t, o = some c ∧ s.pending i.val = some t ∧
        CarrierMatches r t.frame c) ∧ (i.val ∉ s.owners → o = none) := by
  refine ⟨_, ForwardQueue_carrier_spec q hw i, ?_⟩
  rcases heldBy_cases q i with ⟨e, he, rfl, hb⟩ | ⟨hno, hb⟩
  · have hm : e.ordinal.val ∈ s.owners := by rw [← h]; exact List.mem_map_of_mem he
    obtain ⟨t, h1, h2⟩ := ht e he
    exact ⟨fun _ => ⟨e.frame, t, by rw [hb]; rfl, h1, h2⟩, fun hx => absurd hm hx⟩
  · rw [h] at hno; exact ⟨fun hx => absurd hx hno, fun _ => by rw [hb]; rfl⟩

/-- For counters bound to the filter of route `r`, `covers` excludes exactly the encoding denials by
another filter. -/
theorem LossCounters_covers_refines (lc : forwarding.LossCounters) (r : Route)
    (h : lc.filter.map (·.val) = r.encoding.map (·.1)) (e : forwarding.ForwardError) :
    ∃ b, forwarding.LossCounters.impl.covers lc e = ok b ∧
      (b = true ↔ ∀ k, absCause e = .encoding k → r.encoding.map (·.1) = some k) := by
  refine ⟨_, LossCounters_covers_spec lc e, ?_⟩
  rw [← h]
  cases e <;> try (simp [cellOf, absCause]; done)
  rename_i f
  unfold cellOf bindsM absCause
  rcases lc.filter with _ | x
  · simp
  · by_cases hx : x = f <;> simp [hx]

/-! ## Setup -/

/-- A new lane denotes the spec's empty route state, or names the storage bound it breaks. -/
theorem RouteLane_new_spec (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r) :
    ∃ v, routing.RouteLane.impl.new S R ρ = ok v ∧
      (S.val < r.capacity → v = .Err .CapacityExceedsStorage) ∧
      (r.capacity ≤ S.val → R.val < r.slots → v = .Err .RetentionExceedsStorage) ∧
      (r.capacity ≤ S.val → r.slots ≤ R.val →
        ∃ L, v = .Ok L ∧ LaneMatches L r ({} : State)) := by
  have hc := hr.capacity
  have hs := hr.slots
  unfold routing.RouteLane.impl.new
  by_cases h1 : S.val < r.capacity
  · have : ρ.descriptor.queue.capacity > S := by scalar_tac
    exact ⟨_, by simp only [this, ite_true], fun _ => rfl, fun h => absurd h (by omega),
      fun h => absurd h (by omega)⟩
  · have hn : ¬ ρ.descriptor.queue.capacity > S := by scalar_tac
    simp only [hn, ite_false]
    obtain ⟨v, hv, hle, hgt⟩ := ForwardQueue_new_spec R ρ.descriptor.queue.retention
    by_cases h2 : R.val < r.slots
    · have := hgt (by omega)
      subst this
      exact ⟨.Err .RetentionExceedsStorage, by simp [hv], fun h => absurd h h1, fun _ _ => rfl,
        fun _ h => absurd h (by omega)⟩
    · obtain ⟨q, rfl, he, hw, hb⟩ := hle (by omega)
      obtain ⟨sl, h3, hl, ha, hh, hnolive⟩ := SlotLedger_new_spec (S := S)
      obtain ⟨lc, h4, hf, hz⟩ := LossCounters_new_spec
        (ρ.descriptor.payload.encoding_filter.map (·.filter))
      refine ⟨.Ok ⟨ρ, q, sl, none, lc, 0#u64, false⟩, ?_, fun h => absurd h h1, fun _ h => absurd h h2,
        fun _ _ => ⟨_, rfl, ?_⟩⟩
      · obtain ⟨⟨i, so, pa, ⟨rep, fl⟩, li, re, qu, mo⟩⟩ := ρ
        rcases fl with _ | fl
        · simp only [Option.map_none] at h4; simp [hv, h3, h4]
        · simp only [Option.map_some] at h4; simp [hv, h3, h4]
      · exact {
          route := hr
          storage := by omega
          next := rfl
          held := by rw [hh]
          slotsWf := by unfold SlotsWf; rw [hh]; exact List.nodup_nil
          alive := fun i => by rw [hl]; simp
          awaiting := fun i => by rw [ha]; simp
          opened := fun i h => by simp at h
          known := fun i h => by simp at h
          owners := by simp [ownersOf, he]
          wf := hw
          bound := by rw [hb]; exact hs
          retained := by simp
          tickets := fun e h => by rw [he] at h; cases h
          liveTickets := fun occ h => absurd h (hnolive occ)
          txFresh := fun _ _ => rfl
          parkedOwned := fun _ _ hp => by simp at hp
          faithful := fun _ _ hp => by simp at hp
          gate := rfl
          filter := by
            rw [hf, hr.encoding, Option.map_map, Option.map_map]; rfl
          losses := fun e => by rw [hz e]; split <;> rfl
          noFault := rfl }

/-- A deployment without routes is the spec's empty list of routes. -/
theorem ValidatedStreamerConfig_new_refines (N S R M E : Std.Usize) :
    ∃ c, routing.ValidatedStreamerConfig.impl.new N S R M E = ok c ∧
      TableMatches c.table (([] : List Route).map fun r => (r, ({} : State))) := by
  obtain ⟨t, h, hl⟩ := LaneTable_new_spec (N := N) (S := S) (R := R) (M := M) (E := E)
  exact ⟨⟨t⟩, by simp [routing.ValidatedStreamerConfig.impl.new, h],
    ⟨by rw [hl]; exact .nil, by simp, by simp⟩⟩

theorem activateChecked_cons (r : Route) (rs : List Route) (h1 : (rs.map (·.id)).Nodup)
    (h2 : (rs.map (·.source)).Nodup) (hr : r.source.concrete = true)
    (h3 : rs.all (fun x => x.source.concrete) = true) :
    (activateChecked (r :: rs)).isSome = true ↔
      r.id ∉ rs.map (·.id) ∧ r.source ∉ rs.map (·.source) := by
  unfold activateChecked activate
  by_cases ha : r.id ∈ rs.map (·.id) <;> by_cases hb : r.source ∈ rs.map (·.source) <;>
    simp_all [List.nodup_cons]

/-- `add_route` on a deployment that denotes the routes `rs`. It names the first rule the route
breaks and then changes nothing. It accepts the route exactly when the route's own bounds hold,
the storage suffices, a position is free and `activateChecked` accepts the longer deployment, whose
new route starts from the empty state. -/
theorem ValidatedStreamerConfig_add_route_refines
    (c : routing.ValidatedStreamerConfig N S R M E) (rs : List Route)
    (hm : TableMatches c.table (rs.map fun r => (r, ({} : State))))
    (d : config.RouteDescriptor M E) (r : Route) (hr : RouteMatches ⟨d⟩ r) :
    ∃ res c', routing.ValidatedStreamerConfig.impl.add_route c d = ok (res, c') ∧
      (∀ e, res = .Err e → c' = c ∧ match e with
        | .RetentionExceedsCapacity => r.capacity < r.slots
        | .SparseMonitors => False
        | .InvalidSource => False
        | .DuplicateId => (activateChecked (r :: rs)).isSome = false ∧ r.id ∈ rs.map (·.id)
        | .DuplicateSource =>
          (activateChecked (r :: rs)).isSome = false ∧ r.source ∈ rs.map (·.source)
        | .CapacityExceedsStorage => S.val < r.capacity
        | .RetentionExceedsStorage => R.val < r.slots
        | .DeploymentFull => rs.length = N.val) ∧
      (res = .Ok () → r.slots ≤ r.capacity ∧ r.capacity ≤ S.val ∧
        (activateChecked (r :: rs)).isSome = true ∧ ∃ pre post, rs = pre ++ post ∧
          TableMatches c'.table ((pre ++ r :: post).map fun r => (r, ({} : State)))) := by
  have hids : (rs.map (·.id)).Nodup := by simpa [List.map_map, Function.comp_def] using hm.ids
  have hsrc : (rs.map (·.source)).Nodup := by
    simpa [List.map_map, Function.comp_def] using hm.sources
  have hlaneOf : ∀ x ∈ rs, ∃ L ∈ lanesOf c.table, LaneMatches L x ({} : State) := fun x hx =>
    forall₂_mem hm.lanes (y := (x, {})) (List.mem_map_of_mem hx)
  have hconc : rs.all (fun x => x.source.concrete) = true := by
    rw [List.all_eq_true]
    intro x hx
    obtain ⟨L, _, hLx⟩ := hlaneOf x hx
    exact hLx.route.concrete
  have hact := activateChecked_cons r rs hids hsrc hr.concrete hconc
  have hmem : ∀ L ∈ lanesOf c.table, ∃ x ∈ rs, LaneMatches L x ({} : State) := by
    have : ∀ (ls : List (routing.RouteLane S R M E)) (xs : List Route),
        List.Forall₂ (fun L (x : Route × State) => LaneMatches L x.1 x.2) ls
          (xs.map fun r => (r, ({} : State))) →
        ∀ L ∈ ls, ∃ x ∈ xs, LaneMatches L x ({} : State) := by
      intro ls
      induction ls with
      | nil => intro xs _ L h; cases h
      | cons a ls ih =>
        intro xs h L hL
        cases xs with
        | nil => cases h
        | cons x xs =>
          cases h with
          | cons h1 h2 =>
            rcases List.mem_cons.mp hL with rfl | hL
            · exact ⟨x, List.mem_cons_self, h1⟩
            · obtain ⟨y, hy, hp⟩ := ih xs h2 L hL
              exact ⟨y, List.mem_cons_of_mem _ hy, hp⟩
    exact this _ _ hm.lanes
  have hlanes : ∀ L, L ∈ lanesOf c.table ↔ some L ∈ c.table.lanes.val := fun L => by
    simp [lanesOf, List.mem_filterMap]
  have hfind : ∀ (k : routing.LaneKey) (P : Prop), k ≠ .Free →
      ((∃ L ∈ lanesOf c.table, matchesKey (some L) k = true) ↔ P) →
      ∃ o, routing.LaneTable.impl.find c.table k = ok o ∧ (core.option.Option.is_some o = true ↔ P) := by
    intro k P hkf hiff
    rcases table_find_spec c.table k with ⟨i, hi, hp, h⟩ | ⟨hno, h⟩
    · refine ⟨_, h, ⟨fun _ => hiff.mp ?_, fun _ => rfl⟩⟩
      rcases hL : c.table.lanes.val[i.val] with _ | L
      · rw [hL] at hp; cases k <;> simp [matchesKey] at hp hkf
      · exact ⟨L, (hlanes L).mpr (hL ▸ List.getElem_mem hi), by rw [hL] at hp; exact hp⟩
    · refine ⟨_, h, ⟨fun h' => (by simp at h'), fun hP => ?_⟩⟩
      obtain ⟨L, hL, hp⟩ := hiff.mpr hP
      rw [hno _ ((hlanes L).mp hL)] at hp; cases hp
  obtain ⟨o1, hf1, hb1⟩ := hfind (.Id d.id) (r.id ∈ rs.map (·.id)) (by simp) (by
    constructor
    · rintro ⟨L, hL, hp⟩
      obtain ⟨x, hx, hLx⟩ := hmem L hL
      simp only [matchesKey, Option.any_some, decide_eq_true_eq] at hp
      exact List.mem_map.mpr ⟨x, hx, by rw [← hLx.route.id, hp]; exact hr.id⟩
    · intro h
      obtain ⟨x, hx, he⟩ := List.mem_map.mp h
      obtain ⟨L, hL, hLx⟩ := hlaneOf x hx
      refine ⟨L, hL, by
        simp only [matchesKey, Option.any_some, decide_eq_true_eq]
        exact UScalar.eq_of_val_eq (by rw [hLx.route.id, he]; exact hr.id.symm)⟩)
  obtain ⟨o2, hf2, hb2⟩ := hfind (.Source d.source) (r.source ∈ rs.map (·.source)) (by simp) (by
    constructor
    · rintro ⟨L, hL, hp⟩
      obtain ⟨x, hx, hLx⟩ := hmem L hL
      simp only [matchesKey, Option.any_some] at hp
      rw [uuriEqModel_matches hLx.route.source hr.source, decide_eq_true_eq] at hp
      exact List.mem_map.mpr ⟨x, hx, hp⟩
    · intro h
      obtain ⟨x, hx, he⟩ := List.mem_map.mp h
      obtain ⟨L, hL, hLx⟩ := hlaneOf x hx
      refine ⟨L, hL, ?_⟩
      simp only [matchesKey, Option.any_some, uuriEqModel_matches hLx.route.source hr.source,
        decide_eq_true_eq]
      exact he)
  unfold routing.ValidatedStreamerConfig.impl.add_route
  rw [(ForwardRoute_new_refines d).2 r hr]
  by_cases h0 : r.slots ≤ r.capacity
  swap
  · refine ⟨.Err .RetentionExceedsCapacity, c, by simp [h0], fun e he => ?_, fun h => (by cases h)⟩
    cases he; exact ⟨rfl, by show r.capacity < r.slots; omega⟩
  simp only [h0, ite_true, bind_ok, hf1]
  by_cases hd1 : r.id ∈ rs.map (·.id)
  · refine ⟨.Err .DuplicateId, c, by rw [ite_eq_left (hb1.mpr hd1)], fun e he => ?_,
      fun h => (by cases h)⟩
    cases he
    exact ⟨rfl, by rw [← Bool.not_eq_true, hact]; exact fun h => h.1 hd1, hd1⟩
  rw [ite_eq_right (fun h => hd1 (hb1.mp h))]
  simp only [hf2, bind_ok]
  by_cases hd2 : r.source ∈ rs.map (·.source)
  · refine ⟨.Err .DuplicateSource, c, by rw [ite_eq_left (hb2.mpr hd2)], fun e he => ?_,
      fun h => (by cases h)⟩
    cases he
    exact ⟨rfl, by rw [← Bool.not_eq_true, hact]; exact fun h => h.2 hd2, hd2⟩
  rw [ite_eq_right (fun h => hd2 (hb2.mp h))]
  obtain ⟨v, hv, hv1, hv2, hv3⟩ := RouteLane_new_spec (S := S) (R := R) ⟨d⟩ r hr
  simp only [hv, bind_ok]
  by_cases h3 : S.val < r.capacity
  · rw [hv1 h3]
    refine ⟨.Err .CapacityExceedsStorage, c, rfl, fun e he => ?_, fun h => (by cases h)⟩
    cases he; exact ⟨rfl, h3⟩
  by_cases h4 : R.val < r.slots
  · rw [hv2 (by omega) h4]
    refine ⟨.Err .RetentionExceedsStorage, c, rfl, fun e he => ?_, fun h => (by cases h)⟩
    cases he; exact ⟨rfl, h4⟩
  obtain ⟨L, rfl, hL⟩ := hv3 (by omega) (by omega)
  have hlen : (lanesOf c.table).length = rs.length := by simpa using hm.lanes.length_eq
  rcases table_find_spec c.table .Free with ⟨i, hi, hp, h⟩ | ⟨hno, h⟩
  · obtain ⟨back, hg, hbk⟩ := slice_get_mut c.table.lanes i hi
    have hnone : c.table.lanes.val[i.val] = none := by simpa [matchesKey] using hp
    obtain ⟨pre, post, hs1, hs2⟩ := lanes_split c.table.lanes.val i.val hi
    rw [hnone] at hs1 hg
    have hs1 : lanesOf c.table = pre ++ post := by simpa [lanesOf] using hs1
    refine ⟨.Ok (), ⟨⟨aset c.table.lanes i.val (some L)⟩⟩,
      by simp [h, lift, Array.to_slice_mut, hg, hbk], fun e he => (by cases he),
      fun _ => ⟨trivial, by omega, hact.mpr ⟨hd1, hd2⟩, rs.take pre.length, rs.drop pre.length,
        (List.take_append_drop _ _).symm, ?_⟩⟩
    have hF := hm.lanes
    rw [hs1] at hF
    have hF1 := List.forall₂_take pre.length hF
    have hF2 := List.forall₂_drop pre.length hF
    simp only [List.take_left', List.drop_left'] at hF1 hF2
    have hperm : (rs.take pre.length ++ r :: rs.drop pre.length).Perm (r :: rs) := by
      refine List.perm_middle.trans (List.Perm.cons _ ?_)
      rw [List.take_append_drop]
    refine ⟨?_, ?_, ?_⟩
    · show List.Forall₂ _ ((aset c.table.lanes i.val (some L)).val.filterMap id) _
      rw [aset_val, hs2 L, List.map_append, List.map_cons]
      refine forall₂_join ?_ (.cons hL ?_)
      · simpa [List.map_take] using hF1
      · simpa [List.map_drop] using hF2
    · rw [List.map_map]
      exact ((hperm.map (·.id)).nodup_iff).mpr (List.nodup_cons.mpr ⟨hd1, hids⟩)
    · rw [List.map_map]
      exact ((hperm.map (·.source)).nodup_iff).mpr (List.nodup_cons.mpr ⟨hd2, hsrc⟩)
  · refine ⟨.Err .DeploymentFull, c, by simp [h], fun e he => ?_, fun h => (by cases h)⟩
    cases he
    refine ⟨rfl, ?_⟩
    rw [← hlen]
    have : ∀ l : List (Option (routing.RouteLane S R M E)),
        (∀ x ∈ l, matchesKey x .Free = false) → (l.filterMap id).length = l.length := by
      intro l
      induction l with
      | nil => intro _; rfl
      | cons x l ih =>
        intro hx
        have h1 := hx x List.mem_cons_self
        have h2 := ih (fun y hy => hx y (List.mem_cons_of_mem _ hy))
        cases x with
        | none => simp [matchesKey] at h1
        | some x => simpa using h2
    show ((c.table.lanes.val).filterMap id).length = N.val
    rw [this _ hno]; simp

/-- A new kernel denotes the activated deployment: every route in the empty state. -/
theorem UStreamerKernel_new_refines (c : routing.ValidatedStreamerConfig N S R M E) (rs : List Route)
    (hm : TableMatches c.table (rs.map fun r => (r, ({} : State)))) :
    ∃ k st, routing.UStreamerKernel.impl.new c = ok k ∧ activateChecked rs = some st ∧
      KernelMatches k st := by
  have h1 : (rs.map (·.id)).Nodup := by simpa [List.map_map, Function.comp_def] using hm.ids
  have h2 : (rs.map (·.source)).Nodup := by simpa [List.map_map, Function.comp_def] using hm.sources
  have h3 : rs.all (fun r => r.source.concrete) = true := by
    rw [List.all_eq_true]
    intro r hr
    obtain ⟨L, _, hL⟩ := forall₂_mem hm.lanes (y := (r, {})) (List.mem_map_of_mem hr)
    exact hL.route.concrete
  exact ⟨⟨c.table, forwarding.ZERO_TALLY⟩, { routes := rs.map (·, {}) }, rfl,
    by unfold activateChecked activate; rw [ite_eq_left h2, ite_eq_left h3, ite_eq_left h1],
    ⟨hm, by simp [absTally, forwarding.ZERO_TALLY, Streamer.unreservedReport, Tally.ofOrdinal]⟩⟩

/-! ## Ingest -/

/-- What one ingest reports, in the spec's terms, for the reserving route `r` in state `s`. -/
def IngestOutcome (L L' : routing.RouteLane S R M E) (r : Route) (s : State) (f : Frame)
    (cap : queue.QueueCapacity) (wall : Option Nat) (res : routing.RouteAdmission) : Prop :=
  (deferred L r s cap → res = .Deferred L.route.descriptor.id) ∧
  (¬ deferred L r s cap →
    (∀ why, routeRefusal r s.gate.isSome wall f = some why →
      ∃ e, res = .Refused L.route.descriptor.id L.next e ∧ absCause e = why ∧
        ∃ b, forwarding.LossCounters.impl.record L.losses e = ok (b, L'.losses)) ∧
    (routeRefusal r s.gate.isSome wall f = none →
      ∃ p, PlacementMatches p (transfer r f) ∧
        (cap = .Available → res = .Admitted L.route.descriptor.id L.next p) ∧
        (cap = .Full → hasRoom r s s.next = true → res = .Parked L.route.descriptor.id L.next p) ∧
        (cap = .Full → hasRoom r s s.next = false → r.overflow ≠ .oldest ∨ s.parked = [] →
          res = .Refused L.route.descriptor.id L.next .Full) ∧
        (cap = .Full → hasRoom r s s.next = false → r.overflow = .oldest →
          ∀ x rest, s.parked = x :: rest → ∃ vi e, vi.val = x ∧
            res = .Evicted L.route.descriptor.id L.next p vi e ∧
            absCause e = victimCause s x wall ∧
            ∃ b, forwarding.LossCounters.impl.record L.losses e = ok (b, L'.losses))))

/-- Kernel ingest refines `Streamer.ingest` for any number of routes: the reserving route alone
takes the frame, with the outcome of `receiveCore`; an unreserved frame changes no route and counts
once. The one premise beyond the spec is that no route has used up its 64-bit ordinals. -/
theorem UStreamerKernel_ingest_refines (k : routing.UStreamerKernel N S R M E) (st : Streamer)
    (hm : KernelMatches k st) (f : Frame) (c : carrier.OpaqueCarrier)
    (hsrc : UriMatches c.header.source f.source)
    (hc : ∀ x ∈ st.routes, reserves x.1 f = true → CarrierMatches x.1 f c)
    (hmax : ∀ L ∈ lanesOf k.table, L.next.val ≠ 2 ^ 64 - 1)
    (cap : queue.QueueCapacity) (wall : Option Std.U64) (who : CounterOwner) (rev : Reverse) :
    ∃ res k', routing.UStreamerKernel.impl.ingest k c cap wall = ok (res, k') ∧
      KernelMatches k'
        (Streamer.ingest st f (absCapacity cap) (wall.map (·.val)) who rev) ∧
      ((∃ L ∈ lanesOf k.table, ∃ x ∈ st.routes, reserves x.1 f = true ∧
          LaneMatches L x.1 x.2 ∧ ∃ L' ∈ lanesOf k'.table,
          LaneMatches L' x.1 (receiveCore x.1 x.2 (.message f) (absCapacity cap)
            (wall.map (·.val)) who rev) ∧ IngestOutcome L L' x.1 x.2 f cap (wall.map (·.val)) res) ∨
        ((∀ x ∈ st.routes, reserves x.1 f = false) ∧ res = .Unreserved)) := by
  unfold routing.UStreamerKernel.impl.ingest
  simp only [carrier.OpaqueCarrier.impl.source, bind_ok]
  rcases lane_mut_spec k.table (.Source c.header.source) (by simp) with
    ⟨pre, L, post, back, h1, h2, _, h3, h4⟩ | ⟨h1, _, back, h2, h3⟩
  · have hl := hm.table.lanes
    rw [h1] at hl
    obtain ⟨ypre, y, ypost, hy, hp, hL, hq⟩ := forall₂_split hl
    have hyr : y ∈ st.routes := by rw [hy]; simp
    simp only [matchesKey, Option.any_some] at h2
    rw [uuriEqModel_matches hL.route.source hsrc, decide_eq_true_eq] at h2
    have hfs : f.source = y.1.source := h2.symm
    have hres : reserves y.1 f = true := by simp [reserves, hfs]
    obtain ⟨res, L', ho, _, hL', hd, hnd⟩ := RouteLane_ingest_spec hL f c (hc y hyr hres)
      cap wall rev
    have hLm : L ∈ lanesOf k.table := by rw [h1]; simp
    refine ⟨res, { k with table := back (some L') }, by simp [h3, ho], ?_,
      Or.inl ⟨L, hLm, y, hyr, hres, hL, L', by rw [h4]; simp,
        hL' (hmax L hLm) who, fun h => (hd h).1, hnd⟩⟩
    · have hany : st.routes.any (fun x => reserves x.1 f) = true :=
        List.any_eq_true.mpr ⟨y, hyr, hres⟩
      have hids : (routeIds st).Nodup := hm.table.ids
      have hroutes : (Streamer.ingest st f (absCapacity cap) (wall.map (·.val)) who rev).routes =
          ypre ++ (y.1, receiveCore y.1 y.2 (.message f) (absCapacity cap) (wall.map (·.val)) who rev)
            :: ypost := by
        unfold Streamer.ingest
        rw [ite_eq_left hany, ite_eq_left hids]
        show st.routes.map _ = _
        rw [hy, map_unique (fun x : Route × State => x.1.source) (fun x => reserves x.1 f)
          (fun x => (x.1, receiveFrame x.1 x.2 (.message f) (absCapacity cap) (wall.map (·.val)) who rev))
          ypre ypost y (by rw [← hy]; exact hm.table.sources)
          (fun z hz => by
            have hz' : f.source = z.1.source := by simpa [reserves] using hz
            rw [← hz', hfs]) hres]
        simp [receiveFrame, foreign, hres]
      have hun : (Streamer.ingest st f (absCapacity cap) (wall.map (·.val)) who rev).unreservedOrdinal =
          st.unreservedOrdinal := by
        unfold Streamer.ingest; rw [ite_eq_left hany, ite_eq_left hids]
      refine ⟨⟨?_, ?_, ?_⟩, by unfold Streamer.unreservedReport; rw [hun]; exact hm.unreserved⟩
      · rw [h4, hroutes]; exact forall₂_join hp (.cons (hL' (hmax L hLm) who) hq)
      · have := hm.table.ids; rw [hy] at this; rw [hroutes]; simpa using this
      · have := hm.table.sources; rw [hy] at this; rw [hroutes]; simpa using this
  · have hno : ∀ x ∈ st.routes, reserves x.1 f = false := by
      intro x hx
      obtain ⟨L, hL, hLx⟩ := forall₂_mem hm.table.lanes hx
      have := h1 L hL
      simp only [matchesKey, Option.any_some, uuriEqModel_matches hLx.route.source hsrc,
        decide_eq_false_iff_not] at this
      by_contra hr
      have he : f.source = x.1.source := by simpa [reserves] using hr
      exact this he.symm
    have hany : ¬ st.routes.any (fun x => reserves x.1 f) = true := by
      rw [List.any_eq_true]; rintro ⟨x, hx, hr⟩; rw [hno x hx] at hr; cases hr
    refine ⟨.Unreserved, { k with unreserved := bumpModel k.unreserved },
      by simp [h2, h3, bumped_eq], ?_, Or.inr ⟨hno, rfl⟩⟩
    unfold Streamer.ingest
    rw [ite_eq_right hany]
    refine ⟨hm.table, ?_⟩
    show absTally (bumpModel k.unreserved) = Tally.ofOrdinal (st.unreservedOrdinal + 1)
    rw [LossTally_bump_refines, hm.unreserved, Streamer.unreservedReport, ordinal_bump]

/-! ## Queries -/

/-- The lane of an identity, or its absence. -/
theorem lane_query (k : routing.UStreamerKernel N S R M E) (st : Streamer)
    (hm : KernelMatches k st) (id : Std.U32) :
    (∃ L, ∃ x ∈ st.routes, x.1.id = id.val ∧ LaneMatches L x.1 x.2 ∧
        routing.LaneTable.impl.lane k.table (.Id id) = ok (some L)) ∨
      ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧
        routing.LaneTable.impl.lane k.table (.Id id) = ok none) := by
  rcases lane_mut_spec k.table (.Id id) (by simp) with ⟨pre, L, post, _, h1, h2, h3, _⟩ | ⟨h1, h3, _⟩
  · have hl := hm.table.lanes
    rw [h1] at hl
    obtain ⟨ypre, y, ypost, hy, _, hL, _⟩ := forall₂_split hl
    refine Or.inl ⟨L, y, by rw [hy]; simp, ?_, hL, h3⟩
    simp only [matchesKey, Option.any_some, decide_eq_true_eq] at h2
    rw [← hL.route.id, h2]
  · refine Or.inr ⟨fun x hx he => ?_, h3⟩
    obtain ⟨L, hL, hLx⟩ := forall₂_mem hm.table.lanes hx
    have := h1 L hL
    simp only [matchesKey, Option.any_some, decide_eq_false_iff_not] at this
    exact this (UScalar.eq_of_val_eq (by rw [hLx.route.id, he]))

/-- A query answers from the state of the addressed route, or reports an unknown identity. -/
def Answers {α : Type} (st : Streamer) (id : Std.U32) (P : α → Route → State → Prop)
    (q : Result (core.result.Result α routing.RouteError)) : Prop :=
  (∃ v, ∃ x ∈ st.routes, x.1.id = id.val ∧ q = ok (.Ok v) ∧ P v x.1 x.2) ∨
    ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ q = ok (.Err .UnknownRoute))

/-- `route` finds the deployed route with an identity, which describes the spec route with it. -/
theorem ValidatedStreamerConfig_route_refines (c : routing.ValidatedStreamerConfig N S R M E)
    (rs : List Route) (hm : TableMatches c.table (rs.map fun r => (r, ({} : State))))
    (id : Std.U32) :
    ∃ o, routing.ValidatedStreamerConfig.impl.route c id = ok o ∧
      ((∃ ρ, ∃ r ∈ rs, o = some ρ ∧ r.id = id.val ∧ RouteMatches ρ r) ∨
        (o = none ∧ ∀ r ∈ rs, r.id ≠ id.val)) := by
  have hk : KernelMatches (⟨c.table, forwarding.ZERO_TALLY⟩ : routing.UStreamerKernel N S R M E)
      { routes := rs.map fun r => (r, ({} : State)) } :=
    ⟨hm, by simp [absTally, forwarding.ZERO_TALLY, Streamer.unreservedReport, Tally.ofOrdinal]⟩
  unfold routing.ValidatedStreamerConfig.impl.route
  rcases lane_query _ _ hk id with ⟨L, x, hx, hid, hL, h⟩ | ⟨hno, h⟩
  · obtain ⟨r, hr, rfl⟩ := List.mem_map.mp hx
    exact ⟨some L.route, by simp only [h, bind_ok], Or.inl ⟨_, r, hr, rfl, hid, hL.route⟩⟩
  · exact ⟨none, by simp only [h, bind_ok], Or.inr ⟨rfl, fun r hr => hno _ (List.mem_map_of_mem hr)⟩⟩

variable (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
  (id : Std.U32)
include hm

/-- `UStreamerKernel::route` returns the validated route descriptor for `id`, or `none`. -/
theorem UStreamerKernel_route_refines :
    ∃ o, routing.UStreamerKernel.impl.route k id = ok o ∧
      ((∃ ρ, ∃ x ∈ st.routes, o = some ρ ∧ x.1.id = id.val ∧ RouteMatches ρ x.1) ∨
        (o = none ∧ ∀ x ∈ st.routes, x.1.id ≠ id.val)) := by
  unfold routing.UStreamerKernel.impl.route
  rcases lane_query k st hm id with ⟨L, x, hx, hid, hL, h⟩ | ⟨hno, h⟩
  · exact ⟨some L.route, by simp only [h, bind_ok], Or.inl ⟨_, x, hx, rfl, hid, hL.route⟩⟩
  · exact ⟨none, by simp only [h, bind_ok], Or.inr ⟨rfl, hno⟩⟩

/-- `oldest_parked` returns the head of `State.parked` on the addressed route. -/
theorem UStreamerKernel_oldest_parked_refines :
    Answers st id (fun o _ s => o.map (·.val) = s.parked.head?)
      (routing.UStreamerKernel.impl.oldest_parked k id) := by
  unfold routing.UStreamerKernel.impl.oldest_parked
  rcases lane_query k st hm id with ⟨L, x, hx, hid, hL, h⟩ | ⟨hno, h⟩
  · have hst : StagesMatch L.reservations x.2 := fun e he => by
      obtain ⟨t, ht, hs, _⟩ := hL.tickets e he; simp [ht, hs]
    obtain ⟨o, ho, hval⟩ := ForwardQueue_oldest_parked_spec L.reservations hL.wf x.2 hL.owners hst
    exact Or.inl ⟨o, x, hx, hid, by simp [h, ho], hval⟩
  · exact Or.inr ⟨hno, by simp [h]⟩

/-- `parked_carrier` returns the retained carrier description for an ordinal in `s.owners`, or
`none` if not retained. -/
theorem UStreamerKernel_parked_carrier_refines (ord : Std.U64) :
    Answers st id (fun o r s =>
        (ord.val ∈ s.owners → ∃ c t, o = some c ∧ s.pending ord.val = some t ∧
          CarrierMatches r t.frame c) ∧ (ord.val ∉ s.owners → o = none))
      (routing.UStreamerKernel.impl.parked_carrier k id ord) := by
  unfold routing.UStreamerKernel.impl.parked_carrier
  rcases lane_query k st hm id with ⟨L, x, hx, hid, hL, h⟩ | ⟨hno, h⟩
  · have hpc : PendingCarriers x.1 L.reservations x.2 := fun e he =>
      let ⟨t, ht, _, hc⟩ := hL.tickets e he; ⟨t, ht, hc⟩
    obtain ⟨o, ho, hspec⟩ := ForwardQueue_carrier_refines x.1 L.reservations hL.wf x.2 hL.owners hpc ord
    exact Or.inl ⟨o, x, hx, hid, by simp [h, ho], hspec⟩
  · exact Or.inr ⟨hno, by simp [h]⟩

theorem UStreamerKernel_occupied_refines :
    Answers st id (fun n _ s => n.val = s.occupied.length)
      (routing.UStreamerKernel.impl.occupied k id) := by
  unfold routing.UStreamerKernel.impl.occupied
  rcases lane_query k st hm id with ⟨L, x, hx, hid, hL, h⟩ | ⟨hno, h⟩
  · obtain ⟨n, hn, hv⟩ := occupied_count hL
    exact Or.inl ⟨n, x, hx, hid, by simp [h, hn], hv⟩
  · exact Or.inr ⟨hno, by simp [h]⟩

theorem UStreamerKernel_awaiting_release_refines :
    Answers st id (fun n _ s => n.val = (s.occupied.filter fun i => match s.journal i with
        | some (.discarded _) => true
        | _ => false).length) (routing.UStreamerKernel.impl.awaiting_release k id) := by
  unfold routing.UStreamerKernel.impl.awaiting_release
  rcases lane_query k st hm id with ⟨L, x, hx, hid, hL, h⟩ | ⟨hno, h⟩
  · obtain ⟨n, hn, hv⟩ := awaiting_count hL
    exact Or.inl ⟨n, x, hx, hid, by simp [h, hn], hv⟩
  · exact Or.inr ⟨hno, by simp [h]⟩

theorem UStreamerKernel_gate_refines :
    Answers st id (fun g _ s => isClosed g = s.gate.isSome)
      (routing.UStreamerKernel.impl.gate k id) := by
  unfold routing.UStreamerKernel.impl.gate
  rcases lane_query k st hm id with ⟨L, x, hx, hid, hL, h⟩ | ⟨hno, h⟩
  · exact Or.inl ⟨_, x, hx, hid, by simp [h, lane_gate_eq], lane_gate_spec L x.1 x.2 hL⟩
  · exact Or.inr ⟨hno, by simp [h]⟩

theorem UStreamerKernel_closure_refines :
    Answers st id (fun c _ s => c.map absClosure = s.gate)
      (routing.UStreamerKernel.impl.closure k id) := by
  unfold routing.UStreamerKernel.impl.closure
  rcases lane_query k st hm id with ⟨L, x, hx, hid, hL, h⟩ | ⟨hno, h⟩
  · exact Or.inl ⟨_, x, hx, hid, by simp [h], hL.gate⟩
  · exact Or.inr ⟨hno, by simp [h]⟩

theorem UStreamerKernel_retained_refines :
    Answers st id (fun n _ s => n.val = s.owners.length)
      (routing.UStreamerKernel.impl.retained k id) := by
  unfold routing.UStreamerKernel.impl.retained
  rcases lane_query k st hm id with ⟨L, x, hx, hid, hL, h⟩ | ⟨hno, h⟩
  · obtain ⟨n, hn, hv⟩ := ForwardQueue_len_spec L.reservations hL.wf x.2 hL.owners
    exact Or.inl ⟨n, x, hx, hid, by simp [h, hn], hv⟩
  · exact Or.inr ⟨hno, by simp [h]⟩

/-- Each getter reads the named journal bucket, even after release. Overflow
means the number of discarded rows strictly exceeds the 32-bit maximum. -/
theorem UStreamerKernel_losses_refines :
    Answers st id (fun (l : forwarding.LossCounters) r s =>
      l.filter.map (·.val) = r.encoding.map (·.1) ∧ LossesMatch l r s ∧
      ∀ e, ∃ n b, forwarding.LossCounters.impl.count l e = ok n ∧
        forwarding.LossCounters.impl.has_overflowed l e = ok b ∧
        UInt32.ofNat n.val = (if inDomain r (absCause e) then counter s (absCause e) else 0) ∧
        b = (if inDomain r (absCause e) then decide (0xffffffff < lossCount s (absCause e))
             else false)) (routing.UStreamerKernel.impl.losses k id) := by
  unfold routing.UStreamerKernel.impl.losses
  rcases lane_query k st hm id with ⟨L, x, hx, hid, hL, h⟩ | ⟨hno, h⟩
  · refine Or.inl ⟨L.losses, x, hx, hid, by simp [h], hL.filter, hL.losses, fun e => ?_⟩
    obtain ⟨n, hn, hnv⟩ := LossCounters_count_spec L.losses e
    obtain ⟨b, hb, hbv⟩ := LossCounters_has_overflowed_spec L.losses e
    refine ⟨n, b, hn, hb, ?_⟩
    rw [hnv, hbv, hL.losses e]
    cases inDomain x.1 (absCause e)
    · exact ⟨rfl, rfl⟩
    · exact ⟨journal_count _ _, rfl⟩
  · exact Or.inr ⟨hno, by simp [h]⟩

omit id in
/-- `route_for` finds the one route whose reservation is the frame's source. -/
theorem UStreamerKernel_route_for_refines (f : Frame) (c : carrier.OpaqueCarrier)
    (hsrc : UriMatches c.header.source f.source) :
    ∃ o, routing.UStreamerKernel.impl.route_for k c = ok o ∧
      o.map (·.val) = (st.routes.find? fun x => reserves x.1 f).map (·.1.id) := by
  unfold routing.UStreamerKernel.impl.route_for
  simp only [carrier.OpaqueCarrier.impl.source, bind_ok]
  have hiff : ∀ (L : routing.RouteLane S R M E) x, x ∈ st.routes → LaneMatches L x.1 x.2 →
      matchesKey (some L) (.Source c.header.source) = reserves x.1 f := by
    intro L x _ hL
    simp only [matchesKey, Option.any_some, uuriEqModel_matches hL.route.source hsrc, reserves]
    rw [Bool.eq_iff_iff, decide_eq_true_eq, beq_iff_eq]
    exact eq_comm
  rcases lane_mut_spec k.table (.Source c.header.source) (by simp) with
    ⟨pre, L, post, _, h1, h2, h3, _⟩ | ⟨h1, h3, _⟩
  · have hl := hm.table.lanes
    rw [h1] at hl
    obtain ⟨ypre, y, ypost, hy, _, hL, _⟩ := forall₂_split hl
    have hyr : y ∈ st.routes := by rw [hy]; simp
    have hr : reserves y.1 f = true := by rw [← hiff L y hyr hL]; exact h2
    refine ⟨some L.route.descriptor.id, by simp [h3, routing.ForwardRoute.impl.id], ?_⟩
    obtain ⟨z, hz⟩ := Option.isSome_iff_exists.mp
      (List.find?_isSome.mpr ⟨y, hyr, hr⟩ : (st.routes.find? fun x => reserves x.1 f).isSome)
    have hzr := List.find?_some hz
    have hzy : z = y := by
      have hzs : z.1.source = y.1.source := by
        have a : f.source = z.1.source := by simpa [reserves] using hzr
        have b : f.source = y.1.source := by simpa [reserves] using hr
        rw [← a, b]
      exact List.inj_on_of_nodup_map hm.table.sources (List.mem_of_find?_eq_some hz) hyr hzs
    rw [hz, hzy]; simp [hL.route.id]
  · refine ⟨none, by simp [h3], ?_⟩
    have : st.routes.find? (fun x => reserves x.1 f) = none := by
      rw [List.find?_eq_none]
      intro x hx hr
      obtain ⟨L, hL, hLx⟩ := forall₂_mem hm.table.lanes hx
      rw [← hiff L x hx hLx, h1 L hL] at hr; cases hr
    rw [this]; rfl

omit id in
/-- The Streamer-wide unreserved report: a saturated count of the exact ordinal. -/
theorem UStreamerKernel_unreserved_refines :
    ∃ n, routing.UStreamerKernel.impl.unreserved k = ok n ∧ UInt32.ofNat n.val = st.unreserved :=
  ⟨k.unreserved.total, rfl, congrArg Tally.count hm.unreserved⟩

omit id in
/-- The Streamer-wide unreserved overflow latch matches `Streamer.unreservedReport.overflow`. -/
theorem UStreamerKernel_unreserved_has_overflowed_refines :
    ∃ b, routing.UStreamerKernel.impl.unreserved_has_overflowed k = ok b ∧
      b = st.unreservedReport.overflow :=
  ⟨k.unreserved.saturated, rfl, congrArg Tally.overflow hm.unreserved⟩

/-- On any matched kernel state, no internal slot, reservation, or loss-accounting invariant
fault is ever latched on any deployed route. -/
theorem UStreamerKernel_has_internal_fault_refines :
    Answers st id (fun b _ _ => b = false)
      (routing.UStreamerKernel.impl.has_internal_fault k id) := by
  unfold routing.UStreamerKernel.impl.has_internal_fault
  rcases lane_query k st hm id with ⟨L, x, hx, hid, hL, h⟩ | ⟨hno, h⟩
  · exact Or.inl ⟨L.internal_fault, x, hx, hid, by simp [h], hL.noFault⟩
  · exact Or.inr ⟨hno, by simp [h]⟩

end UpStreamerCoreProofs
