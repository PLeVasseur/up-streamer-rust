-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Instances
import UpStreamerCore.Witness

/-!
# `up-streamer-core`: release root of the refinement proofs

Imports every proof module (`Common`, `Loops`, `Carrier`, `Forwarding`, `Queue`, `Slots`,
`Routing`, `Watchdog`, `Accounting`, `Lane`, `Ingest`, `Table`, `Kernel`, `Headline`,
`Instances`) and `Witness` (concrete non-vacuity witnesses for every public operation).

The specification is `up-spec-lean4` `v0.12.3` (`35ec39babde2c37a5c81e52e1a61c324b522d1b1`).
-/

/-! ## `lake comparator` solution bindings (`proofs/comparator.json`)

Each theorem below discharges the identically named frozen statement in
`proofs/contract/UpStreamerContract.lean` directly from `UpStreamerCoreProofs`, without
importing `UpStreamerContract` or introducing any `sorry` into `UpStreamerCoreAllProofs`. -/
namespace UpStreamerContract

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore UpStreamerCoreProofs

section Carrier

theorem opaque_carrier_from_ingress_refines (r : Route) (f : Frame)
    (attrs : up_core.attributes.header.UAttributesRef) (routeSource : up_core.uri.UUri)
    (hsrc : UriMatches routeSource r.source)
    (payloadLen : Option Std.U32) (nativeRepr : Option Std.U64)
    (lease : up_core.frame.LeaseEvidence) (evidence : carrier.MetadataEvidence)
    (hin : IngressInputsMatch attrs payloadLen nativeRepr lease f)
    (hev : MetadataMatches r f evidence) :
    ∃ res, carrier.OpaqueCarrier.impl.from_ingress attrs routeSource payloadLen nativeRepr lease
        evidence = ok res ∧
      (f.id.valid = false → res = .Err .Malformed) ∧
      (f.id.valid = true → f.source ≠ r.source → res = .Err .Unreserved) ∧
      (f.id.valid = true → f.source = r.source →
        let leaseOk : Prop := leaseValidModel lease = true ∧ payloadLeaseOk payloadLen lease
        (leaseOk → ∃ c, res = .Ok c ∧ CarrierMatches r f c ∧
          (∀ flen, payloadLen = some flen →
            (bodySize c.payload).val = flen.val ∧
            flen.val ≤ lease.initialized_len.val ∧
            lease.initialized_len.val ≤ lease.extent.val)) ∧
        (¬ leaseOk → res = .Err .LoanRejected)) :=
  OpaqueCarrier_from_ingress_spec r f attrs routeSource hsrc payloadLen nativeRepr lease evidence
    hin hev

theorem opaque_carrier_check_expiry_non_uprotocol_refused (c : carrier.OpaqueCarrier)
    (httl : c.header.ttl_ms.val ≠ 0) (hbad : isUProtocolModel c.header.id = false)
    (wall : Option Std.U64) :
    carrier.OpaqueCarrier.impl.check_expiry c wall = ok (.Err .Expired) :=
  OpaqueCarrier_check_expiry_non_uprotocol_refused c httl hbad wall

theorem opaque_carrier_check_expiry_refines (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) (wall : Option Std.U64) :
    ∃ o, carrier.OpaqueCarrier.impl.check_expiry c wall = ok o ∧
      refusalOf o = expiry f (wall.map (·.val)) :=
  OpaqueCarrier_check_expiry_spec r f c hc wall

theorem opaque_carrier_created_ms_refines (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) :
    ∃ v, carrier.OpaqueCarrier.impl.created_ms c = ok v ∧ v.val = f.id.created :=
  OpaqueCarrier_created_ms_spec r f c hc

theorem opaque_carrier_header_width_refines (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) :
    ∃ w, carrier.OpaqueCarrier.impl.header_width c = ok w ∧ w.val = headerWidth f :=
  OpaqueCarrier_header_width_spec r f c hc

end Carrier

section ForwardingRoutes

theorem forward_route_new_refines {M E : Std.Usize} (d : config.RouteDescriptor M E) :
    (routing.ForwardRoute.impl.new d = ok (.Ok ⟨d⟩) ↔
      d.queue.retention.val ≤ d.queue.capacity.val ∧ MonitorList d.monitors ∧
      up_core.uri.UUri.impl.is_valid d.source = ok true ∧
      up_core.uri.UUri.impl.is_concrete d.source = ok true) ∧
    (∀ r, RouteMatches ⟨d⟩ r → routing.ForwardRoute.impl.new d =
      ok (if r.slots ≤ r.capacity then .Ok ⟨d⟩ else .Err .RetentionExceedsCapacity)) :=
  ForwardRoute_new_refines d

theorem forward_route_reserves_refines {M E : Std.Usize}
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) :
    routing.ForwardRoute.impl.reserves ρ c = ok (reserves r f) :=
  ForwardRoute_reserves_spec ρ r hr f c hc

theorem encoding_filter_accepts_refines {M E : Std.Usize}
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r)
    (x : config.EncodingFilter E) (hx : ρ.descriptor.payload.encoding_filter = some x)
    (e : Std.U16) :
    ∃ b, config.EncodingFilter.impl.accepts x e = ok b ∧
      ∃ admitted, r.encoding = some (x.filter.val, admitted) ∧ (b = true ↔ toU16 e ∈ admitted) :=
  EncodingFilter_accepts_spec ρ r hr x hx e

theorem forward_route_check_body_refines {M E : Std.Usize}
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r)
    (b : carrier.CarrierBody) (p : Payload) (hb : BodyMatches b p) :
    ∃ o, routing.ForwardRoute.impl.check_body ρ b = ok o ∧
      refusalOf o =
        match r.ingressNative, r.egressNative with
        | some ingressId, some egressId => checkNative r r.declaredNative ingressId egressId p
        | _, _ => checkNative r [] ⟨0, 0, 0⟩ ⟨0, 0, 0⟩ p :=
  ForwardRoute_check_body_spec ρ r hr b p hb

theorem forward_route_check_limits_refines {M E : Std.Usize}
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) :
    ∃ o, routing.ForwardRoute.impl.check_limits ρ c = ok o ∧
      refusalOf o =
        match r.ingressNative, r.egressNative with
        | some ingressId, some egressId => limitsNative r r.declaredNative ingressId egressId f
        | _, _ => limitsNative r [] ⟨0, 0, 0⟩ ⟨0, 0, 0⟩ f :=
  ForwardRoute_check_limits_spec ρ r hr f c hc

theorem forward_route_check_frame_refines {M E : Std.Usize}
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) (gate : routing.RouteGate)
    (wall : Option Std.U64) :
    ∃ o, routing.ForwardRoute.impl.check_frame ρ c gate wall = ok o ∧
      refusalOf o = routeRefusal r (isClosed gate) (wall.map (·.val)) f :=
  ForwardRoute_check_frame_spec ρ r hr f c hc gate wall

theorem forward_route_admit_refines {M E : Std.Usize}
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) (gate : routing.RouteGate)
    (wall : Option Std.U64) :
    ∃ v, routing.ForwardRoute.impl.admit ρ c gate wall = ok v ∧
      match v, routeRefusal r (isClosed gate) (wall.map (·.val)) f with
      | .Ok p, none => PlacementMatches p (transfer r f)
      | .Err e, some why => absCause e = why
      | _, _ => False :=
  ForwardRoute_admit_spec ρ r hr f c hc gate wall

theorem forward_route_declares_refines {M E : Std.Usize}
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r)
    (cl : routing.RouteClosure) :
    routing.ForwardRoute.impl.declares ρ cl = ok (declared r (absClosure cl)) :=
  ForwardRoute_declares_spec ρ r hr cl

theorem retry_disposition_refines {M E : Std.Usize}
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r)
    (x : forwarding.FailedSubmit) :
    ∃ d, forwarding.retry_disposition ρ x = ok d ∧
      absDisposition d = failed r (absStatus x.status) x.has_room x.fuel.val :=
  retry_disposition_spec ρ r hr x

theorem failure_disposition_refines {M E : Std.Usize}
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) (t : Ticket) (ht : t.frame = f)
    (x : forwarding.FailedSubmit) (hfuel : t.fuel = x.fuel.val) (gate : routing.RouteGate)
    (wall : Option Std.U64) :
    ∃ d, forwarding.failure_disposition ρ c gate wall x = ok d ∧
      absDisposition d =
        postFailure r (isClosed gate) t (wall.map (·.val)) (absStatus x.status) x.has_room :=
  failure_disposition_spec ρ r hr f c hc t ht x hfuel gate wall

theorem victim_cause_refines (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) (s : State) (x : Nat)
    (vt : Ticket) (hp : s.pending x = some vt) (hf : vt.frame = f) (gate : routing.RouteGate)
    (hg : s.gate.isSome = isClosed gate) (wall : Option Std.U64) :
    ∃ e, forwarding.victim_cause c gate wall = ok e ∧
      absCause e = victimCause s x (wall.map (·.val)) :=
  victim_cause_spec r f c hc s x vt hp hf gate hg wall

theorem forward_attempt_plan_refines {M E : Std.Usize}
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r)
    (b : carrier.CarrierBody) (f : Frame) (hb : BodyMatches b f.payload)
    (ordinal : Std.U64) (n : Std.U32) :
    ∃ a, forwarding.ForwardAttempt.impl.plan ρ ordinal n b = ok a ∧
      a.loan.map (fun k => (k.route.val, k.ordinal.val, k.attempt.val)) =
        (attempt r ordinal.val f n.val).slot ∧
      a.copies.val = (attempt r ordinal.val f n.val).copies :=
  ForwardAttempt_plan_spec ρ r hr b f hb ordinal n

theorem forward_report_failure_status_refines (rep : forwarding.ForwardReport) (ret : Return)
    (h : absReport rep = ret) :
    ∃ o, forwarding.ForwardReport.impl.failure_status rep = ok o ∧
      o.map absStatus = ret.failureStatus :=
  ForwardReport_failure_status_spec rep ret h

theorem loss_counters_covers_refines (lc : forwarding.LossCounters) (r : Route)
    (h : lc.filter.map (·.val) = r.encoding.map (·.1)) (e : forwarding.ForwardError) :
    ∃ b, forwarding.LossCounters.impl.covers lc e = ok b ∧
      (b = true ↔ ∀ k, absCause e = .encoding k → r.encoding.map (·.1) = some k) :=
  LossCounters_covers_refines lc r h e

theorem loss_counters_record_refines (lc : forwarding.LossCounters) (e : forwarding.ForwardError) :
    ∃ b lc', forwarding.LossCounters.impl.record lc e = ok (b, lc') ∧
      b = (cellOf lc e).isSome ∧ lc'.filter = lc.filter ∧
      (∀ e', tallyModel lc' e' =
        if (cellOf lc e).isSome ∧ cellOf lc e' = cellOf lc e then bumpModel (tallyModel lc e')
        else tallyModel lc e') ∧
      ∀ e', absTally (tallyModel lc' e') =
        if (cellOf lc e).isSome ∧ cellOf lc e' = cellOf lc e then (absTally (tallyModel lc e')).bump
        else absTally (tallyModel lc e') :=
  LossCounters_record_spec lc e

end ForwardingRoutes

section Queue

theorem forward_queue_new_refines (R n : Std.Usize) :
    ∃ v, queue.ForwardQueue.impl.new R n = ok v ∧
      (n.val ≤ R.val → ∃ q, v = .Ok q ∧ ownersOf q = ({} : State).owners ∧ q.bound = n) ∧
      (R.val < n.val → v = .Err .RetentionExceedsStorage) :=
  ForwardQueue_new_refines R n

theorem forward_queue_has_room_refines {R : Std.Usize} (q : queue.ForwardQueue R) (hw : QueueWf q)
    (r : Route) (s : State) (h : ownersOf q = s.owners) (hb : q.bound.val = r.slots)
    (i : Std.U64) :
    queue.ForwardQueue.impl.has_room q i = ok (hasRoom r s i.val) :=
  ForwardQueue_has_room_spec q hw r s h hb i

theorem forward_queue_oldest_parked_refines {R : Std.Usize} (q : queue.ForwardQueue R)
    (hw : QueueWf q) (s : State) (h : ownersOf q = s.owners) (hs : StagesMatch q s) :
    ∃ o, queue.ForwardQueue.impl.oldest_parked q = ok o ∧ o.map (·.val) = s.parked.head? :=
  ForwardQueue_oldest_parked_spec q hw s h hs

theorem forward_queue_park_refines {R : Std.Usize} (r : Route)
    (q : queue.ForwardQueue R) (hw : QueueWf q) (s : State) (h : ownersOf q = s.owners)
    (hb : q.bound.val = r.slots) (hret : s.owners.length ≤ r.slots)
    (ht : PendingCarriers r q s) (i : Std.U64) (c : carrier.OpaqueCarrier) (t : Ticket)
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
      (hasRoom r s i.val = false → res = .Err .Full ∧ q' = q) :=
  ForwardQueue_park_refines r q hw s h hb hret ht i c t hretry hfresh

theorem forward_queue_remove_refines {R : Std.Usize} (q : queue.ForwardQueue R) (hw : QueueWf q)
    (s : State) (h : ownersOf q = s.owners) (i : Std.U64) :
    ∃ res q', queue.ForwardQueue.impl.remove q i = ok (res, q') ∧
      (s.owners.contains i.val = true → res = .Ok ()) ∧
      (s.owners.contains i.val = false → res = .Err .NotRetained ∧ q' = q) ∧
      ownersOf q' = s.owners.erase i.val ∧ QueueWf q' ∧ q'.bound = q.bound ∧
      entriesOf q' = (entriesOf q).filter fun e => e.ordinal != i :=
  ForwardQueue_remove_spec q hw s h i

theorem forward_queue_mark_invoked_refines {R : Std.Usize} (q : queue.ForwardQueue R)
    (hw : QueueWf q) (s : State) (h : ownersOf q = s.owners) (i : Std.U64) :
    ∃ res q', queue.ForwardQueue.impl.mark_invoked q i = ok (res, q') ∧
      (s.owners.contains i.val = true →
        res = .Ok () ∧ ownersOf q' = s.owners ∧ QueueWf q' ∧ q'.bound = q.bound ∧
          (heldBy q' i).map (·.stage) = some .Invoked) ∧
      (s.owners.contains i.val = false → res = .Err .NotRetained ∧ q' = q) :=
  ForwardQueue_mark_invoked_spec q hw s h i

theorem forward_queue_stage_refines {R : Std.Usize} (q : queue.ForwardQueue R) (hw : QueueWf q)
    (s : State) (h : ownersOf q = s.owners) (hs : StagesMatch q s) (i : Std.U64) :
    ∃ o, queue.ForwardQueue.impl.stage q i = ok o ∧
      o.map absStage = if i.val ∈ s.owners then (s.pending i.val).map (·.stage) else none :=
  ForwardQueue_stage_refines q hw s h hs i

theorem forward_queue_carrier_refines {R : Std.Usize} (r : Route)
    (q : queue.ForwardQueue R) (hw : QueueWf q) (s : State) (h : ownersOf q = s.owners)
    (ht : PendingCarriers r q s) (i : Std.U64) :
    ∃ o, queue.ForwardQueue.impl.carrier q i = ok o ∧
      (i.val ∈ s.owners → ∃ c t, o = some c ∧ s.pending i.val = some t ∧
        CarrierMatches r t.frame c) ∧ (i.val ∉ s.owners → o = none) :=
  ForwardQueue_carrier_refines r q hw s h ht i

end Queue

section RoutingKernel

theorem reverse_reservation_vacant_refines :
    ∃ v, routing.ReverseReservation.impl.vacant = ok v ∧
      v.holder.map (·.val) = ({} : State).busy :=
  ReverseReservation_vacant_spec

theorem reverse_reservation_claim_refines (v : routing.ReverseReservation) (s : State)
    (h : v.holder.map (·.val) = s.busy) (i : Std.U64) :
    ∃ res v', routing.ReverseReservation.impl.claim v i = ok (res, v') ∧
      (s.busy.isNone = true → res = .Ok () ∧ v'.holder.map (·.val) = some i.val) ∧
      (s.busy.isNone = false → res = .Err .Occupied ∧ v'.holder.map (·.val) = s.busy) :=
  ReverseReservation_claim_spec v s h i

theorem reverse_reservation_release_refines (v : routing.ReverseReservation) (s : State)
    (h : v.holder.map (·.val) = s.busy) (i : Std.U64) :
    ∃ res v', routing.ReverseReservation.impl.release v i = ok (res, v') ∧
      v'.holder.map (·.val) = (if s.busy == some i.val then none else s.busy) ∧
      (res = .Ok () ↔ s.busy == some i.val) :=
  ReverseReservation_release_spec v s h i

theorem validated_streamer_config_new_refines (N S R M E : Std.Usize) :
    ∃ c, routing.ValidatedStreamerConfig.impl.new N S R M E = ok c ∧
      TableMatches c.table (([] : List Route).map fun r => (r, ({} : State))) :=
  ValidatedStreamerConfig_new_refines N S R M E

theorem validated_streamer_config_add_route_refines {N S R M E : Std.Usize}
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
          TableMatches c'.table ((pre ++ r :: post).map fun r => (r, ({} : State)))) :=
  ValidatedStreamerConfig_add_route_refines c rs hm d r hr

theorem validated_streamer_config_route_refines {N S R M E : Std.Usize}
    (c : routing.ValidatedStreamerConfig N S R M E)
    (rs : List Route) (hm : TableMatches c.table (rs.map fun r => (r, ({} : State))))
    (id : Std.U32) :
    ∃ o, routing.ValidatedStreamerConfig.impl.route c id = ok o ∧
      ((∃ ρ, ∃ r ∈ rs, o = some ρ ∧ r.id = id.val ∧ RouteMatches ρ r) ∨
        (o = none ∧ ∀ r ∈ rs, r.id ≠ id.val)) :=
  ValidatedStreamerConfig_route_refines c rs hm id

theorem ustreamer_kernel_new_refines {N S R M E : Std.Usize}
    (c : routing.ValidatedStreamerConfig N S R M E) (rs : List Route)
    (hm : TableMatches c.table (rs.map fun r => (r, ({} : State)))) :
    ∃ k st, routing.UStreamerKernel.impl.new c = ok k ∧ activateChecked rs = some st ∧
      KernelMatches k st :=
  UStreamerKernel_new_refines c rs hm

theorem ustreamer_kernel_route_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
    (id : Std.U32) :
    ∃ o, routing.UStreamerKernel.impl.route k id = ok o ∧
      ((∃ ρ, ∃ x ∈ st.routes, o = some ρ ∧ x.1.id = id.val ∧ RouteMatches ρ x.1) ∨
        (o = none ∧ ∀ x ∈ st.routes, x.1.id ≠ id.val)) :=
  UStreamerKernel_route_refines k st hm id

theorem ustreamer_kernel_route_for_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
    (f : Frame) (c : carrier.OpaqueCarrier)
    (hsrc : UriMatches c.header.source f.source) :
    ∃ o, routing.UStreamerKernel.impl.route_for k c = ok o ∧
      o.map (·.val) = (st.routes.find? fun x => reserves x.1 f).map (·.1.id) :=
  UStreamerKernel_route_for_refines k st hm f c hsrc

theorem ustreamer_kernel_oldest_parked_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
    (id : Std.U32) :
    Answers st id (fun o _ s => o.map (·.val) = s.parked.head?)
      (routing.UStreamerKernel.impl.oldest_parked k id) :=
  UStreamerKernel_oldest_parked_refines k st hm id

theorem ustreamer_kernel_parked_carrier_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
    (id : Std.U32) (ord : Std.U64) :
    Answers st id (fun o r s =>
        (ord.val ∈ s.owners → ∃ c t, o = some c ∧ s.pending ord.val = some t ∧
          CarrierMatches r t.frame c) ∧ (ord.val ∉ s.owners → o = none))
      (routing.UStreamerKernel.impl.parked_carrier k id ord) :=
  UStreamerKernel_parked_carrier_refines k st hm id ord

theorem ustreamer_kernel_ingest_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer)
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
        ((∀ x ∈ st.routes, reserves x.1 f = false) ∧ res = .Unreserved)) :=
  UStreamerKernel_ingest_refines k st hm f c hsrc hc hmax cap wall who rev

theorem ustreamer_kernel_start_submit_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer)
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
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = .Err .UnknownRoute ∧ k' = k)) :=
  UStreamerKernel_start_submit_refines k st hm id o frame hframe hatt wall rev

theorem ustreamer_kernel_finish_submit_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer)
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
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = .Err .UnknownRoute ∧ k' = k)) :=
  UStreamerKernel_finish_submit_refines k st hm id o frame hframe report wall rev

theorem ustreamer_kernel_forwarded_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer)
    (hm : KernelMatches k st) (id : Std.U32) (o : Std.U64) :
    ∃ res k', routing.UStreamerKernel.impl.forwarded k id o = ok (res, k') ∧
      KernelMatches k' (onRoute st id.val fun _ s =>
        (s.pending o.val).elim s fun t => settle s o.val (.forwarded t.carrier)) ∧
      ((∃ x ∈ st.routes, x.1.id = id.val ∧
          ((x.2.pending o.val).isSome → res = .Ok ()) ∧
          (x.2.pending o.val = none → res = .Err .NotLive)) ∨
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = .Err .UnknownRoute ∧ k' = k)) :=
  UStreamerKernel_forwarded_refines k st hm id o

theorem ustreamer_kernel_discard_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer)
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
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = .Err .UnknownRoute ∧ k' = k)) :=
  UStreamerKernel_discard_refines k st hm id o e rev

theorem ustreamer_kernel_release_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer)
    (hm : KernelMatches k st) (id : Std.U32) (o : Std.U64) (wall : Option Nat) (rev : Reverse) :
    ∃ res k', routing.UStreamerKernel.impl.release k id o = ok (res, k') ∧
      KernelMatches k' (onRoute st id.val fun r s => step r s wall rev (.release o.val)) ∧
      ((∃ x ∈ st.routes, x.1.id = id.val ∧
          (o.val ∈ x.2.occupied ∧ IsDiscarded x.2 o.val → res = .Ok ()) ∧
          (¬ (o.val ∈ x.2.occupied ∧ IsDiscarded x.2 o.val) → res = .Err .NotAwaitingRelease)) ∨
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = .Err .UnknownRoute ∧ k' = k)) :=
  UStreamerKernel_release_refines k st hm id o wall rev

theorem ustreamer_kernel_close_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer)
    (hm : KernelMatches k st) (id : Std.U32) (cl : routing.RouteClosure) (wall : Option Nat)
    (rev : Reverse) :
    ∃ res k', routing.UStreamerKernel.impl.close k id cl = ok (res, k') ∧
      KernelMatches k' (onRoute st id.val fun r s => step r s wall rev (.close (absClosure cl))) ∧
      ((∃ x ∈ st.routes, x.1.id = id.val ∧
          (declared x.1 (absClosure cl) = true → ∃ first, res = .Ok first ∧
            some (absClosure first) = (step x.1 x.2 wall rev (.close (absClosure cl))).gate) ∧
          (declared x.1 (absClosure cl) = false → res = .Err .UndeclaredClosure)) ∨
        ((∀ x ∈ st.routes, x.1.id ≠ id.val) ∧ res = .Err .UnknownRoute ∧ k' = k)) :=
  UStreamerKernel_close_refines k st hm id cl wall rev

theorem ustreamer_kernel_occupied_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
    (id : Std.U32) :
    Answers st id (fun n _ s => n.val = s.occupied.length)
      (routing.UStreamerKernel.impl.occupied k id) :=
  UStreamerKernel_occupied_refines k st hm id

theorem ustreamer_kernel_awaiting_release_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
    (id : Std.U32) :
    Answers st id (fun n _ s => n.val = (s.occupied.filter fun i => match s.journal i with
        | some (.discarded _) => true
        | _ => false).length) (routing.UStreamerKernel.impl.awaiting_release k id) :=
  UStreamerKernel_awaiting_release_refines k st hm id

theorem ustreamer_kernel_gate_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
    (id : Std.U32) :
    Answers st id (fun g _ s => isClosed g = s.gate.isSome)
      (routing.UStreamerKernel.impl.gate k id) :=
  UStreamerKernel_gate_refines k st hm id

theorem ustreamer_kernel_closure_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
    (id : Std.U32) :
    Answers st id (fun c _ s => c.map absClosure = s.gate)
      (routing.UStreamerKernel.impl.closure k id) :=
  UStreamerKernel_closure_refines k st hm id

theorem ustreamer_kernel_retained_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
    (id : Std.U32) :
    Answers st id (fun n _ s => n.val = s.owners.length)
      (routing.UStreamerKernel.impl.retained k id) :=
  UStreamerKernel_retained_refines k st hm id

theorem ustreamer_kernel_losses_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
    (id : Std.U32) :
    Answers st id (fun (l : forwarding.LossCounters) r s =>
      l.filter.map (·.val) = r.encoding.map (·.1) ∧ LossesMatch l r s ∧
      ∀ e, ∃ n b, forwarding.LossCounters.impl.count l e = ok n ∧
        forwarding.LossCounters.impl.has_overflowed l e = ok b ∧
        UInt32.ofNat n.val = (if inDomain r (absCause e) then counter s (absCause e) else 0) ∧
        b = (if inDomain r (absCause e) then decide (0xffffffff < lossCount s (absCause e))
             else false)) (routing.UStreamerKernel.impl.losses k id) :=
  UStreamerKernel_losses_refines k st hm id

theorem ustreamer_kernel_unreserved_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st) :
    ∃ n, routing.UStreamerKernel.impl.unreserved k = ok n ∧ UInt32.ofNat n.val = st.unreserved :=
  UStreamerKernel_unreserved_refines k st hm

theorem ustreamer_kernel_unreserved_has_overflowed_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer)
    (hm : KernelMatches k st) :
    ∃ b, routing.UStreamerKernel.impl.unreserved_has_overflowed k = ok b ∧
      b = st.unreservedReport.overflow :=
  UStreamerKernel_unreserved_has_overflowed_refines k st hm

theorem ustreamer_kernel_has_internal_fault_refines {N S R M E : Std.Usize}
    (k : routing.UStreamerKernel N S R M E) (st : Streamer) (hm : KernelMatches k st)
    (id : Std.U32) :
    Answers st id (fun b _ _ => b = false)
      (routing.UStreamerKernel.impl.has_internal_fault k id) :=
  UStreamerKernel_has_internal_fault_refines k st hm id

end RoutingKernel

section Watchdog

theorem worker_watchdog_new_refines {N : Std.Usize} (budgets : Array Std.U32 N) :
    ∃ w, watchdog.WorkerWatchdog.impl.new budgets = ok w ∧ w.budgets = budgets ∧ WatchWf w ∧
      ∀ i j, WatchMatches w i j {} :=
  WorkerWatchdog_new_spec budgets

theorem worker_watchdog_is_exhausted_refines {N : Std.Usize} (rl rr : Route)
    (w : watchdog.WorkerWatchdog N) (hw : WatchWf w) (i j : Std.Usize) (hi : i.val < N.val)
    (hj : j.val < N.val) (p : Pool) (h : WatchMatches w i.val j.val p) :
    ∃ b, watchdog.WorkerWatchdog.impl.is_exhausted w = ok b ∧
      (b = true → ∀ a, dispatch rl rr (budgetAt w i.val) (budgetAt w j.val) p a = p) ∧
      ((∀ k < N.val, k = i.val ∨ k = j.val) → (b = true ↔
        p.spentLeft + p.spentRight ≥ budgetAt w i.val + budgetAt w j.val)) :=
  WorkerWatchdog_is_exhausted_spec rl rr w hw i j hi hj p h

theorem worker_watchdog_charge_refines {N : Std.Usize} (rl rr : Route)
    (w : watchdog.WorkerWatchdog N) (hw : WatchWf w) (i j : Std.Usize) (hi : i.val < N.val)
    (hj : j.val < N.val) (hij : i.val ≠ j.val) (p : Pool) (h : WatchMatches w i.val j.val p)
    (first : Bool) (a : Input) :
    ∃ res w', watchdog.WorkerWatchdog.impl.charge w (if first then i else j) = ok (res, w') ∧
      w'.budgets = w.budgets ∧ WatchWf w' ∧
      WatchMatches w' i.val j.val
        (dispatch rl rr (budgetAt w i.val) (budgetAt w j.val) p (first, a)) ∧
      (res = .Ok () ↔
        (dispatch rl rr (budgetAt w i.val) (budgetAt w j.val) p (first, a)).spentLeft +
          (dispatch rl rr (budgetAt w i.val) (budgetAt w j.val) p (first, a)).spentRight =
        p.spentLeft + p.spentRight + 1) :=
  WorkerWatchdog_charge_spec rl rr w hw i j hi hj hij p h first a

theorem worker_watchdog_spent_refines {N : Std.Usize} (w : watchdog.WorkerWatchdog N)
    (i j : Std.Usize) (hi : i.val < N.val) (p : Pool) (h : WatchMatches w i.val j.val p) :
    ∃ n, watchdog.WorkerWatchdog.impl.spent w i = ok (some n) ∧ n.val = p.spentLeft :=
  WorkerWatchdog_spent_spec w i j hi p h

theorem worker_watchdog_rearm_refines {N : Std.Usize} (w : watchdog.WorkerWatchdog N)
    (a b : State) :
    ∃ w', watchdog.WorkerWatchdog.impl.rearm w = ok w' ∧ w'.budgets = w.budgets ∧ WatchWf w' ∧
      ∀ i j, WatchMatches w' i j { left := a, right := b } :=
  WorkerWatchdog_rearm_spec w a b

end Watchdog

end UpStreamerContract
