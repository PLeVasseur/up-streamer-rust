-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Table

/-!
# Refinement of the deployment and the kernel against `Streamer`

`TableMatches` relates the deployed lanes, one by one, to the spec's list of routes with their
states. `ValidatedStreamerConfig::add_route` builds such a table and accepts exactly the routes the
spec's `activateChecked` accepts, within the storage bounds. Every kernel transition carries the
relation to the spec's next `Streamer`: `ingest` to `Streamer.ingest`, and each operation on a
route identity to the same operation on that one route (`onRoute`), for any number of routes `N`.
-/

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore

namespace UpStreamerCoreProofs

variable {N S R M E : Std.Usize}

/-- The deployed lanes denote the spec's routes and states, in order. -/
structure TableMatches (t : routing.LaneTable N S R M E)
    (routes : List (Route × State)) : Prop where
  lanes : List.Forall₂ (fun L x => LaneMatches L x.1 x.2) (lanesOf t) routes
  ids : (routes.map (·.1.id)).Nodup
  sources : (routes.map (·.1.source)).Nodup

/-- The kernel denotes a spec Streamer. -/
structure KernelMatches (k : routing.UStreamerKernel N S R M E) (st : Streamer) : Prop where
  table : TableMatches k.table st.routes
  unreserved : absTally k.unreserved = st.unreservedReport

theorem forall₂_split {α β : Type} {P : α → β → Prop} {pre post : List α} {a : α} {ys : List β}
    (h : List.Forall₂ P (pre ++ a :: post) ys) :
    ∃ ypre y ypost, ys = ypre ++ y :: ypost ∧ List.Forall₂ P pre ypre ∧ P a y ∧
      List.Forall₂ P post ypost := by
  induction pre generalizing ys with
  | nil => cases h with | cons h1 h2 => exact ⟨[], _, _, rfl, .nil, h1, h2⟩
  | cons x pre ih =>
    cases h with
    | cons h1 h2 =>
      obtain ⟨ypre, y, ypost, rfl, h3, h4, h5⟩ := ih h2
      exact ⟨_ :: ypre, y, ypost, rfl, .cons h1 h3, h4, h5⟩

theorem forall₂_join {α β : Type} {P : α → β → Prop} {pre post : List α} {ypre ypost : List β}
    (h1 : List.Forall₂ P pre ypre) (h2 : List.Forall₂ P post ypost) :
    List.Forall₂ P (pre ++ post) (ypre ++ ypost) := by
  induction h1 with
  | nil => exact h2
  | cons h _ ih => exact .cons h ih

theorem forall₂_mem {α β : Type} {P : α → β → Prop} {xs : List α} {ys : List β}
    (h : List.Forall₂ P xs ys) {y : β} (hy : y ∈ ys) : ∃ x ∈ xs, P x y := by
  induction h with
  | nil => cases hy
  | cons h _ ih =>
    rcases List.mem_cons.mp hy with rfl | hy
    · exact ⟨_, List.mem_cons_self, h⟩
    · obtain ⟨x, hx, hp⟩ := ih hy; exact ⟨x, List.mem_cons_of_mem _ hx, hp⟩

/-- Mapping a change over a list changes one element when the selecting field is unique. -/
theorem map_unique {α β : Type} (f : α → β) (p : α → Bool) (g : α → α) (pre post : List α) (y : α)
    (hn : ((pre ++ y :: post).map f).Nodup) (hp : ∀ z, p z = true → f z = f y) (hy : p y = true) :
    (pre ++ y :: post).map (fun z => if p z then g z else z) = pre ++ g y :: post := by
  rw [List.map_append, List.map_cons, List.nodup_append] at hn
  obtain ⟨_, h2, h3⟩ := hn
  rw [List.nodup_cons] at h2
  have hpre : pre.map (fun z => if p z then g z else z) = pre := by
    conv_rhs => rw [← List.map_id pre]
    apply List.map_congr_left
    intro z hz
    have : ¬ p z = true := fun h =>
      h3 _ (List.mem_map_of_mem hz) _ (by rw [hp z h]; exact List.mem_cons_self) rfl
    simp [this]
  have hpost : post.map (fun z => if p z then g z else z) = post := by
    conv_rhs => rw [← List.map_id post]
    apply List.map_congr_left
    intro z hz
    have : ¬ p z = true := fun h => h2.1 (by rw [← hp z h]; exact List.mem_map_of_mem hz)
    simp [this]
  rw [List.map_append, List.map_cons, hpre, hpost, hy]; rfl

/-! ## Operations addressed to a route identity -/

/-- The Streamer after changing the state of the one route with identity `id`. -/
def onRoute (st : Streamer) (id : Nat) (g : Route → State → State) : Streamer :=
  { st with routes := st.routes.map fun x => if x.1.id = id then (x.1, g x.1 x.2) else x }

/-- A lane operation that refines `g` lifts to the kernel: the addressed route alone changes, and an
unknown identity is refused without a change. `Post` is what the lane theorem says of the outcome. -/
theorem dispatch_spec {Res : Type} (op : routing.RouteLane S R M E → Result (Res × routing.RouteLane S R M E))
    (miss : Res) (g : Route → State → State)
    (Post : Res → routing.RouteLane S R M E → routing.RouteLane S R M E → Route → State → Prop)
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
    (id : Std.U32)
    (hop : ∀ L r s, (r, s) ∈ st.routes → r.id = id.val → LaneMatches L r s →
      ∃ res L', op L = ok (res, L') ∧ LaneMatches L' r (g r s) ∧ Post res L L' r s)
    (kop : Result (Res × routing.UStreamerKernel N S R M E))
    (hk : kop = (do
      let (o, back) ← routing.LaneTable.impl.lane_mut k.table (routing.LaneKey.Id id)
      match o with
      | none => ok (miss, { k with table := back none })
      | some lane => do
        let (r, lane1) ← op lane
        ok (r, { k with table := back (some lane1) }))) :
    ∃ res k', kop = ok (res, k') ∧ KernelMatches k' (onRoute st id.val g) ∧
      ((∃ L L' x, x ∈ st.routes ∧ x.1.id = id.val ∧
          L ∈ lanesOf k.table ∧ L' ∈ lanesOf k'.table ∧
          LaneMatches L x.1 x.2 ∧ LaneMatches L' x.1 (g x.1 x.2) ∧ Post res L L' x.1 x.2) ∨
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = miss ∧ k' = k)) := by
  subst hk
  rcases lane_mut_spec k.table (.Id id) (by simp) with ⟨pre, L, post, back, h1, h2, _, h3, h4⟩ | ⟨h1, _, back, h2, h3⟩
  · have hl := hm.table.lanes
    rw [h1] at hl
    obtain ⟨ypre, y, ypost, hy, hp, hL, hq⟩ := forall₂_split hl
    have hymem : y ∈ st.routes := by rw [hy]; simp
    have hid : y.1.id = id.val := by
      rw [← hL.route.id]; simp only [matchesKey, Option.any_some, decide_eq_true_eq] at h2; rw [h2]
    obtain ⟨res, L', ho, hL', hpost⟩ := hop L y.1 y.2 hymem hid hL
    have hroutes : (onRoute st id.val g).routes = ypre ++ (y.1, g y.1 y.2) :: ypost := by
      show st.routes.map _ = _
      rw [hy]
      have := map_unique (fun x : Route × State => x.1.id) (fun x => decide (x.1.id = id.val))
        (fun x => (x.1, g x.1 x.2)) ypre ypost y (by rw [← hy]; exact hm.table.ids)
        (fun z hz => by rw [hid]; exact of_decide_eq_true hz) (by simp [hid])
      simpa using this
    refine ⟨res, { k with table := back (some L') }, by simp [h3, ho], ⟨⟨?_, ?_, ?_⟩, hm.unreserved⟩,
      Or.inl ⟨L, L', y, hymem, hid, by rw [h1]; simp,
        by rw [h4]; simp, hL, hL', hpost⟩⟩
    · rw [h4, hroutes]; exact forall₂_join hp (.cons hL' hq)
    · have := hm.table.ids; rw [hy] at this; rw [hroutes]; simpa using this
    · have := hm.table.sources; rw [hy] at this; rw [hroutes]; simpa using this
  · have hno : ∀ x ∈ st.routes, x.1.id ≠ id.val := by
      intro x hx he
      obtain ⟨L, hL, hLx⟩ := forall₂_mem hm.table.lanes hx
      have := h1 L hL
      simp only [matchesKey, Option.any_some, decide_eq_false_iff_not] at this
      exact this (UScalar.eq_of_val_eq (by rw [hLx.route.id, he]))
    have hsame : onRoute st id.val g = st := by
      have : st.routes.map (fun x => if x.1.id = id.val then (x.1, g x.1 x.2) else x) = st.routes := by
        conv_rhs => rw [← List.map_id st.routes]
        apply List.map_congr_left
        intro x hx; simp [hno x hx]
      unfold onRoute; rw [this]
    exact ⟨miss, k, by simp [h2, h3], by rw [hsame]; exact hm, Or.inr ⟨hno, rfl, rfl⟩⟩

/-- `start_submit` refines `Streamer.submit` on the addressed route, preserving in-flight custody
so `Oldest` overflow cannot evict an invoked occurrence. -/
theorem UStreamerKernel_start_submit_refines (k : routing.UStreamerKernel N S R M E) (st : Streamer)
    (hm : KernelMatches k st) (id : Std.U32) (o : Std.U64) (frame : carrier.OpaqueCarrier)
    (hframe : ∀ x ∈ st.routes, x.1.id = id.val → ∀ t, x.2.pending o.val = some t →
      o.val ∉ x.2.owners → CarrierMatches x.1 t.frame frame)
    (hatt : ∀ x ∈ st.routes, x.1.id = id.val → (x.2.tx o.val).length < 2 ^ 32 - 1)
    (wall : Option Std.U64) (rev : Reverse) :
    ∃ res k', routing.UStreamerKernel.impl.start_submit k id o frame wall = ok (res, k') ∧
      KernelMatches k' (onRoute st id.val fun r s =>
        (s.pending o.val).elim s fun t => submit r s o.val t (wall.map (·.val)) rev) ∧
      ((∃ L L' x, x ∈ st.routes ∧ x.1.id = id.val ∧
          L ∈ lanesOf k.table ∧ L' ∈ lanesOf k'.table ∧
          LaneMatches L x.1 x.2 ∧
          LaneMatches L' x.1 ((x.2.pending o.val).elim x.2 fun t =>
            submit x.1 x.2 o.val t (wall.map (·.val)) rev) ∧
          (x.2.pending o.val = none → res = .Err .NotLive) ∧
          (∀ t, x.2.pending o.val = some t →
            (t.stage = .invoked → res = .Err .AlreadyInvoked) ∧
            (t.stage ≠ .invoked →
              (∀ why, routeRefusal x.1 x.2.gate.isSome (wall.map (·.val)) t.frame = some why →
                ∃ cause, res = .Ok (.Discarded cause) ∧ absCause cause = why ∧
                  forwarding.LossCounters.impl.record L.losses cause = ok (true, L'.losses)) ∧
              (routeRefusal x.1 x.2.gate.isSome (wall.map (·.val)) t.frame = none →
                ∃ attempts plan, res = .Ok (.Invoked attempts plan) ∧
                  attempts.val = (x.2.tx o.val).length ∧
                  plan.loan.map (fun k => (k.route.val, k.ordinal.val, k.attempt.val)) =
                    (attempt x.1 o.val t.frame (x.2.tx o.val).length).slot ∧
                  plan.copies.val = (attempt x.1 o.val t.frame (x.2.tx o.val).length).copies)))) ∨
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = .Err .UnknownRoute ∧ k' = k)) := by
  exact dispatch_spec
    (fun L => routing.RouteLane.impl.start_submit L o frame wall) (.Err .UnknownRoute)
    (fun r s => (s.pending o.val).elim s fun t => submit r s o.val t (wall.map (·.val)) rev)
    (fun res L L' r s =>
      (s.pending o.val = none → res = .Err .NotLive) ∧
      (∀ t, s.pending o.val = some t →
        (t.stage = .invoked → res = .Err .AlreadyInvoked) ∧
        (t.stage ≠ .invoked →
          (∀ why, routeRefusal r s.gate.isSome (wall.map (·.val)) t.frame = some why →
            ∃ cause, res = .Ok (.Discarded cause) ∧ absCause cause = why ∧
              forwarding.LossCounters.impl.record L.losses cause = ok (true, L'.losses)) ∧
          (routeRefusal r s.gate.isSome (wall.map (·.val)) t.frame = none →
            ∃ attempts plan, res = .Ok (.Invoked attempts plan) ∧
              attempts.val = (s.tx o.val).length ∧
              plan.loan.map (fun k => (k.route.val, k.ordinal.val, k.attempt.val)) =
                (attempt r o.val t.frame (s.tx o.val).length).slot ∧
              plan.copies.val = (attempt r o.val t.frame (s.tx o.val).length).copies))))
    k st hm id
    (fun L r s hmem hid hl => by
      obtain ⟨res, L', h1, _, _, hml, hnone, hsome⟩ :=
        RouteLane_start_submit_spec L r s hl o frame (hframe (r, s) hmem hid) (hatt (r, s) hmem hid) wall rev
      exact ⟨res, L', h1, hml, fun hn => (hnone hn).1, fun t ht =>
        ⟨fun hi => ((hsome t ht).1 hi).1, (hsome t ht).2⟩⟩)
    _ rfl

/-- `finish_submit` refines `Streamer.returned` on the addressed route: `.Success` settles as
forwarded, while `.Failure` and `.AckLost` retain or discard according to `postFailure`. -/
theorem UStreamerKernel_finish_submit_refines (k : routing.UStreamerKernel N S R M E) (st : Streamer)
    (hm : KernelMatches k st) (id : Std.U32) (o : Std.U64) (frame : carrier.OpaqueCarrier)
    (hframe : ∀ x ∈ st.routes, x.1.id = id.val → ∀ t, x.2.pending o.val = some t →
      o.val ∉ x.2.owners → CarrierMatches x.1 t.frame frame)
    (report : forwarding.ForwardReport) (wall : Option Std.U64) (rev : Reverse) :
    ∃ res k', routing.UStreamerKernel.impl.finish_submit k id o frame report wall = ok (res, k') ∧
      KernelMatches k' (onRoute st id.val fun r s =>
        (s.pending o.val).elim s fun t =>
          returned r s o.val t (wall.map (·.val)) (absReport report) rev) ∧
      ((∃ L L' x, x ∈ st.routes ∧ x.1.id = id.val ∧
          L ∈ lanesOf k.table ∧ L' ∈ lanesOf k'.table ∧
          LaneMatches L x.1 x.2 ∧
          LaneMatches L' x.1 ((x.2.pending o.val).elim x.2 fun t =>
            returned x.1 x.2 o.val t (wall.map (·.val)) (absReport report) rev) ∧
          (x.2.pending o.val = none → res = .Err .NotLive) ∧
          (∀ t, x.2.pending o.val = some t →
            (t.stage ≠ .invoked → res = .Err .NotInvoked) ∧
            (t.stage = .invoked →
              (report = .Success → res = .Ok .Forwarded) ∧
              (∀ st0, (absReport report).failureStatus = some st0 →
                (postFailure x.1 x.2.gate.isSome t (wall.map (·.val)) st0 (hasRoom x.1 x.2 o.val) = .retain →
                  res = .Ok .Retained) ∧
                (∀ why, postFailure x.1 x.2.gate.isSome t (wall.map (·.val)) st0 (hasRoom x.1 x.2 o.val) =
                    .refuse why →
                  ∃ cause, res = .Ok (.Discarded cause) ∧ absCause cause = why ∧
                    forwarding.LossCounters.impl.record L.losses cause = ok (true, L'.losses)))))) ∨
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = .Err .UnknownRoute ∧ k' = k)) := by
  exact dispatch_spec
    (fun L => routing.RouteLane.impl.finish_submit L o frame report wall) (.Err .UnknownRoute)
    (fun r s => (s.pending o.val).elim s fun t =>
      returned r s o.val t (wall.map (·.val)) (absReport report) rev)
    (fun res L L' r s =>
      (s.pending o.val = none → res = .Err .NotLive) ∧
      (∀ t, s.pending o.val = some t →
        (t.stage ≠ .invoked → res = .Err .NotInvoked) ∧
        (t.stage = .invoked →
          (report = .Success → res = .Ok .Forwarded) ∧
          (∀ st0, (absReport report).failureStatus = some st0 →
            (postFailure r s.gate.isSome t (wall.map (·.val)) st0 (hasRoom r s o.val) = .retain →
              res = .Ok .Retained) ∧
            (∀ why, postFailure r s.gate.isSome t (wall.map (·.val)) st0 (hasRoom r s o.val) =
                .refuse why →
              ∃ cause, res = .Ok (.Discarded cause) ∧ absCause cause = why ∧
                forwarding.LossCounters.impl.record L.losses cause = ok (true, L'.losses))))))
    k st hm id
    (fun L r s hmem hid hl => by
      obtain ⟨res, L', h1, _, _, hml, hnone, hsome⟩ :=
        RouteLane_finish_submit_spec L r s hl o frame (hframe (r, s) hmem hid) report wall rev
      exact ⟨res, L', h1, hml, fun hn => (hnone hn).1, fun t ht =>
        ⟨fun hi => ((hsome t ht).1 hi).1, (hsome t ht).2⟩⟩)
    _ rfl

/-- `forwarded` settles exactly the open obligation it names, with its own transfer. -/
theorem UStreamerKernel_forwarded_refines (k : routing.UStreamerKernel N S R M E) (st : Streamer)
    (hm : KernelMatches k st) (id : Std.U32) (o : Std.U64) :
    ∃ res k', routing.UStreamerKernel.impl.forwarded k id o = ok (res, k') ∧
      KernelMatches k' (onRoute st id.val fun _ s =>
        (s.pending o.val).elim s fun t => settle s o.val (.forwarded t.carrier)) ∧
      ((∃ x ∈ st.routes, x.1.id = id.val ∧
          ((x.2.pending o.val).isSome → res = .Ok ()) ∧
          (x.2.pending o.val = none → res = .Err .NotLive)) ∨
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = .Err .UnknownRoute ∧ k' = k)) := by
  obtain ⟨res, k', h1, h2, h3⟩ := dispatch_spec
    (fun L => routing.RouteLane.impl.forwarded L o) (.Err .UnknownRoute)
    (fun _ s => (s.pending o.val).elim s fun t => settle s o.val (.forwarded t.carrier))
    (fun res _ _ _ s => ((s.pending o.val).isSome → res = .Ok ()) ∧
      (s.pending o.val = none → res = .Err .NotLive))
    k st hm id
    (fun L r s _ _ hl => by
      obtain ⟨res, L', h, ha, hb⟩ := RouteLane_forwarded_spec L r s hl o
      refine ⟨res, L', h, ?_, fun x => (ha x).1, fun x => (hb x).1⟩
      rcases hp : s.pending o.val with _ | t
      · obtain ⟨_, rfl⟩ := hb hp; exact hl
      · exact (ha (by simp [hp])).2.2.2 _)
    _ rfl
  refine ⟨res, k', h1, h2, h3.imp_left ?_⟩
  rintro ⟨_, _, x, hx, hid, _, _, _, _, hp⟩; exact ⟨x, hx, hid, hp⟩

/-- `discard` drops exactly the open obligation it names, for a cause in the route's domain. -/
theorem UStreamerKernel_discard_refines (k : routing.UStreamerKernel N S R M E) (st : Streamer)
    (hm : KernelMatches k st) (id : Std.U32) (o : Std.U64) (e : forwarding.ForwardError)
    (rev : Reverse) :
    ∃ res k', routing.UStreamerKernel.impl.discard k id o e = ok (res, k') ∧
      KernelMatches k' (onRoute st id.val fun r s =>
        if inDomain r (absCause e) then drop r s o.val (absCause e) rev else s) ∧
      ((∃ L L' x, x ∈ st.routes ∧ x.1.id = id.val ∧
          L ∈ lanesOf k.table ∧ L' ∈ lanesOf k'.table ∧
          LaneMatches L x.1 x.2 ∧ LaneMatches L' x.1
            (if inDomain x.1 (absCause e) then drop x.1 x.2 o.val (absCause e) rev else x.2) ∧
          (inDomain x.1 (absCause e) = false → res = .Err .ForeignCause) ∧
          (inDomain x.1 (absCause e) = true → x.2.pending o.val = none → res = .Err .NotLive) ∧
          (inDomain x.1 (absCause e) = true → (x.2.pending o.val).isSome → res = .Ok () ∧
            forwarding.LossCounters.impl.record L.losses e = ok (true, L'.losses))) ∨
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = .Err .UnknownRoute ∧ k' = k)) := by
  exact dispatch_spec
    (fun L => routing.RouteLane.impl.discard L o e) (.Err .UnknownRoute)
    (fun r s => if inDomain r (absCause e) then drop r s o.val (absCause e) rev else s)
    (fun res L L' r s => (inDomain r (absCause e) = false → res = .Err .ForeignCause) ∧
      (inDomain r (absCause e) = true → s.pending o.val = none → res = .Err .NotLive) ∧
      (inDomain r (absCause e) = true → (s.pending o.val).isSome → res = .Ok () ∧
        forwarding.LossCounters.impl.record L.losses e = ok (true, L'.losses)))
    k st hm id
    (fun L r s _ _ hl => by
      obtain ⟨res, L', h, ha, hb, hc⟩ := RouteLane_discard_spec L r s hl o e
      refine ⟨res, L', h, ?_, fun x => (ha x).1, fun x y => (hb x y).1, fun x y => ⟨(hc x y).1, (hc x y).2.2.2.1⟩⟩
      cases hd : inDomain r (absCause e)
      · obtain ⟨_, rfl⟩ := ha hd; simpa using hl
      · rcases hp : s.pending o.val with _ | t
        · obtain ⟨_, rfl⟩ := hb hd hp; simpa [drop, hp] using hl
        · simpa using (hc hd (by simp [hp])).2.2.2.2 rev none)
    _ rfl

/-- `release` refines `step .release` of the ordinal it names. It succeeds exactly when that ordinal
is occupied and discarded on the addressed route. -/
theorem UStreamerKernel_release_refines (k : routing.UStreamerKernel N S R M E) (st : Streamer)
    (hm : KernelMatches k st) (id : Std.U32) (o : Std.U64) (wall : Option Nat) (rev : Reverse) :
    ∃ res k', routing.UStreamerKernel.impl.release k id o = ok (res, k') ∧
      KernelMatches k' (onRoute st id.val fun r s => step r s wall rev (.release o.val)) ∧
      ((∃ x ∈ st.routes, x.1.id = id.val ∧
          (o.val ∈ x.2.occupied ∧ IsDiscarded x.2 o.val → res = .Ok ()) ∧
          (¬ (o.val ∈ x.2.occupied ∧ IsDiscarded x.2 o.val) → res = .Err .NotAwaitingRelease)) ∨
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = .Err .UnknownRoute ∧ k' = k)) := by
  obtain ⟨res, k', h1, h2, h3⟩ := dispatch_spec
    (fun L => routing.RouteLane.impl.release L o) (.Err .UnknownRoute)
    (fun r s => step r s wall rev (.release o.val))
    (fun res _ _ _ s => (o.val ∈ s.occupied ∧ IsDiscarded s o.val → res = .Ok ()) ∧
      (¬ (o.val ∈ s.occupied ∧ IsDiscarded s o.val) → res = .Err .NotAwaitingRelease))
    k st hm id
    (fun L r s _ _ hl => by
      obtain ⟨res, L', h, _, _, hr, ha, hb⟩ := RouteLane_release_spec L r s hl o wall rev
      exact ⟨res, L', h, hr, fun x => (ha x).1, fun x => (hb x).1⟩)
    _ rfl
  refine ⟨res, k', h1, h2, h3.imp_left ?_⟩
  rintro ⟨_, _, x, hx, hid, _, _, _, _, hp⟩; exact ⟨x, hx, hid, hp⟩

/-- `close` refines `step .close` and reports the closure latched first. -/
theorem UStreamerKernel_close_refines (k : routing.UStreamerKernel N S R M E) (st : Streamer)
    (hm : KernelMatches k st) (id : Std.U32) (cl : routing.RouteClosure) (wall : Option Nat)
    (rev : Reverse) :
    ∃ res k', routing.UStreamerKernel.impl.close k id cl = ok (res, k') ∧
      KernelMatches k' (onRoute st id.val fun r s => step r s wall rev (.close (absClosure cl))) ∧
      ((∃ x ∈ st.routes, x.1.id = id.val ∧
          (declared x.1 (absClosure cl) = true → ∃ first, res = .Ok first ∧
            some (absClosure first) = (step x.1 x.2 wall rev (.close (absClosure cl))).gate) ∧
          (declared x.1 (absClosure cl) = false → res = .Err .UndeclaredClosure)) ∨
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = .Err .UnknownRoute ∧ k' = k)) := by
  obtain ⟨res, k', h1, h2, h3⟩ := dispatch_spec
    (fun L => routing.RouteLane.impl.close L cl) (.Err .UnknownRoute)
    (fun r s => step r s wall rev (.close (absClosure cl)))
    (fun res _ _ r s => (declared r (absClosure cl) = true → ∃ first, res = .Ok first ∧
        some (absClosure first) = (step r s wall rev (.close (absClosure cl))).gate) ∧
      (declared r (absClosure cl) = false → res = .Err .UndeclaredClosure))
    k st hm id
    (fun L r s _ _ hl => by
      obtain ⟨res, L', h, _, _, hr, ha, hb⟩ := RouteLane_close_spec L r s hl cl wall rev
      exact ⟨res, L', h, hr, ha, fun x => (hb x).1⟩)
    _ rfl
  refine ⟨res, k', h1, h2, h3.imp_left ?_⟩
  rintro ⟨_, _, x, hx, hid, _, _, _, _, hp⟩; exact ⟨x, hx, hid, hp⟩

end UpStreamerCoreProofs
