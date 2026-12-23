-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Headline

/-!
# Derived `Clone` instances, `RouteAdmission` equality and totality corollaries

Every `Copy` type clones to itself. `RouteAdmission` equality is structural. Each equality
specification yields its totality corollary. The last section proves the kernel and setup total.
-/

/- Style linters only; `--wfail` keeps every other warning fatal. -/
set_option linter.unusedSimpArgs false
set_option linter.unusedTactic false
set_option linter.unreachableTactic false
set_option linter.unnecessarySeqFocus false

open Aeneas Aeneas.Std Result
open UpStreamerCore

namespace UpStreamerCoreProofs

theorem CarrierLeg_clone (x : carrier.CarrierLeg) : carrier.CarrierLeg.Insts.CoreCloneClone.clone x = ok x := rfl

theorem LoanAccess_clone (x : carrier.LoanAccess) : carrier.LoanAccess.Insts.CoreCloneClone.clone x = ok x := rfl

theorem CarrierBody_clone (x : carrier.CarrierBody) : carrier.CarrierBody.Insts.CoreCloneClone.clone x = ok x := rfl

theorem EnvelopeCheck_clone (x : carrier.EnvelopeCheck) : carrier.EnvelopeCheck.Insts.CoreCloneClone.clone x = ok x := rfl

theorem MetadataReuse_clone (x : carrier.MetadataReuse) : carrier.MetadataReuse.Insts.CoreCloneClone.clone x = ok x := rfl

theorem EgressDecoding_clone (x : carrier.EgressDecoding) : carrier.EgressDecoding.Insts.CoreCloneClone.clone x = ok x := rfl

theorem CoverageChange_clone (x : carrier.CoverageChange) : carrier.CoverageChange.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ConversionEvidence_clone (x : carrier.ConversionEvidence) : carrier.ConversionEvidence.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ProtectionClaim_clone (x : carrier.ProtectionClaim) : carrier.ProtectionClaim.Insts.CoreCloneClone.clone x = ok x := rfl

theorem MetadataEvidence_clone (x : carrier.MetadataEvidence) : carrier.MetadataEvidence.Insts.CoreCloneClone.clone x = ok x := rfl

theorem CarrierHeader_clone (x : carrier.CarrierHeader) : carrier.CarrierHeader.Insts.CoreCloneClone.clone x = ok x := rfl

theorem OpaqueCarrier_clone (x : carrier.OpaqueCarrier) : carrier.OpaqueCarrier.Insts.CoreCloneClone.clone x = ok x := rfl

theorem MetadataSource_clone (x : carrier.MetadataSource) : carrier.MetadataSource.Insts.CoreCloneClone.clone x = ok x := rfl

theorem CarrierPlacement_clone (x : carrier.CarrierPlacement) : carrier.CarrierPlacement.Insts.CoreCloneClone.clone x = ok x := rfl

theorem OverflowStrategy_clone (x : config.OverflowStrategy) : config.OverflowStrategy.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RetryCodes_clone (x : config.RetryCodes) : config.RetryCodes.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RoutePath_clone (x : config.RoutePath) : config.RoutePath.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteLimits_clone (x : config.RouteLimits) : config.RouteLimits.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RetryPolicy_clone (x : config.RetryPolicy) : config.RetryPolicy.Insts.CoreCloneClone.clone x = ok x := rfl

theorem QueuePolicy_clone (x : config.QueuePolicy) : config.QueuePolicy.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteConfigError_clone (x : config.RouteConfigError) : config.RouteConfigError.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ForwardError_clone (x : forwarding.ForwardError) : forwarding.ForwardError.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ForwardReport_clone (x : forwarding.ForwardReport) : forwarding.ForwardReport.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ForwardDisposition_clone (x : forwarding.ForwardDisposition) : forwarding.ForwardDisposition.Insts.CoreCloneClone.clone x = ok x := rfl

theorem SettlementState_clone (x : forwarding.SettlementState) : forwarding.SettlementState.Insts.CoreCloneClone.clone x = ok x := rfl

theorem AttemptKey_clone (x : forwarding.AttemptKey) : forwarding.AttemptKey.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ForwardAttempt_clone (x : forwarding.ForwardAttempt) : forwarding.ForwardAttempt.Insts.CoreCloneClone.clone x = ok x := rfl

theorem FailedSubmit_clone (x : forwarding.FailedSubmit) : forwarding.FailedSubmit.Insts.CoreCloneClone.clone x = ok x := rfl

theorem LossTally_clone (x : forwarding.LossTally) : forwarding.LossTally.Insts.CoreCloneClone.clone x = ok x := rfl

theorem QueueCapacity_clone (x : queue.QueueCapacity) : queue.QueueCapacity.Insts.CoreCloneClone.clone x = ok x := rfl

theorem QueueError_clone (x : queue.QueueError) : queue.QueueError.Insts.CoreCloneClone.clone x = ok x := rfl

theorem QueueEntry_clone (x : queue.QueueEntry) : queue.QueueEntry.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteGate_clone (x : routing.RouteGate) : routing.RouteGate.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteClosure_clone (x : routing.RouteClosure) : routing.RouteClosure.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteError_clone (x : routing.RouteError) : routing.RouteError.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ReservationError_clone (x : routing.ReservationError) : routing.ReservationError.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteAdmission_clone (x : routing.RouteAdmission) : routing.RouteAdmission.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ForwardSlot_clone (x : slots.ForwardSlot) : slots.ForwardSlot.Insts.CoreCloneClone.clone x = ok x := rfl

theorem LaneKey_clone (x : routing.LaneKey) : routing.LaneKey.Insts.CoreCloneClone.clone x = ok x := rfl

theorem SlotTally_clone (x : slots.SlotTally) : slots.SlotTally.Insts.CoreCloneClone.clone x = ok x := rfl

theorem WatchdogError_clone (x : watchdog.WatchdogError) : watchdog.WatchdogError.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteAdmission_eq_spec (a b : routing.RouteAdmission) :
    ∃ v, routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  cases a <;> cases b
  all_goals first
    | exact ⟨false, rfl, by simp⟩
    | exact ⟨true, rfl, by simp⟩
    | (refine ⟨false, ?_, ?_⟩ <;> simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
        routing.RouteAdmission.impl.eq_retained] <;> done)
    | skip
  case Deferred.Deferred x y =>
    by_cases h : y = x
    · subst h; exact ⟨true, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained], by simp⟩
    · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, h], by simpa [eq_comm] using h⟩
  case Refused.Refused r o c r' o' c' =>
    obtain ⟨v, hv, hiff⟩ := ForwardError_eq_spec c' c
    by_cases h1 : r' = r
    · by_cases h2 : o' = o
      · subst h1; subst h2
        refine ⟨v, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, hv]; cases v <;> simp, ?_⟩
        rw [hiff]; simp [eq_comm]
      · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, h1, h2], (by constructor <;> intro h <;> (try cases h) <;> simp_all)⟩
    · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, h1], (by constructor <;> intro h <;> (try cases h) <;> simp_all)⟩
  case Admitted.Admitted r o p r' o' p' =>
    obtain ⟨v, hv, hiff⟩ := CarrierPlacement_eq_spec p' p
    by_cases h1 : r' = r
    · by_cases h2 : o' = o
      · subst h1; subst h2
        refine ⟨v, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, hv]; cases v <;> simp, ?_⟩
        rw [hiff]; simp [eq_comm]
      · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, h1, h2], (by constructor <;> intro h <;> (try cases h) <;> simp_all)⟩
    · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, h1], (by constructor <;> intro h <;> (try cases h) <;> simp_all)⟩
  case Parked.Parked r o p r' o' p' =>
    obtain ⟨v, hv, hiff⟩ := CarrierPlacement_eq_spec p' p
    by_cases h1 : r' = r
    · by_cases h2 : o' = o
      · subst h1; subst h2
        refine ⟨v, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, hv]; cases v <;> simp, ?_⟩
        rw [hiff]; simp [eq_comm]
      · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, h1, h2], (by constructor <;> intro h <;> (try cases h) <;> simp_all)⟩
    · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, h1], (by constructor <;> intro h <;> (try cases h) <;> simp_all)⟩
  case Evicted.Evicted r o p x c r' o' p' x' c' =>
    obtain ⟨v, hv, hiff⟩ := CarrierPlacement_eq_spec p' p
    obtain ⟨w, hw, hiffw⟩ := ForwardError_eq_spec c' c
    by_cases h1 : r' = r
    · by_cases h2 : o' = o
      · subst h1; subst h2
        by_cases h3 : x' = x
        · subst h3
          refine ⟨v && w, ?_, ?_⟩
          · simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, hv, hw]; cases v <;> cases w <;> simp
          · cases v <;> cases w <;> simp_all [eq_comm]
        · refine ⟨false, ?_, (by constructor <;> intro h <;> (try cases h) <;> simp_all)⟩
          simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, hv, h3]
      · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, h1, h2], (by constructor <;> intro h <;> (try cases h) <;> simp_all)⟩
    · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
      routing.RouteAdmission.impl.eq_retained, h1], (by constructor <;> intro h <;> (try cases h) <;> simp_all)⟩

theorem CarrierLeg_eq_total (a b : carrier.CarrierLeg) :
    ∃ v, carrier.CarrierLeg.Insts.CoreCmpPartialEqCarrierLeg.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := CarrierLeg_eq_spec a b; exact ⟨v, h⟩

theorem LoanAccess_eq_total (a b : carrier.LoanAccess) :
    ∃ v, carrier.LoanAccess.Insts.CoreCmpPartialEqLoanAccess.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := LoanAccess_eq_spec a b; exact ⟨v, h⟩

theorem CarrierBody_eq_total (a b : carrier.CarrierBody) :
    ∃ v, carrier.CarrierBody.Insts.CoreCmpPartialEqCarrierBody.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := CarrierBody_eq_spec a b; exact ⟨v, h⟩

theorem ProtectionClaim_eq_total (a b : carrier.ProtectionClaim) :
    ∃ v, carrier.ProtectionClaim.Insts.CoreCmpPartialEqProtectionClaim.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := ProtectionClaim_eq_spec a b; exact ⟨v, h⟩

theorem MetadataSource_eq_total (a b : carrier.MetadataSource) :
    ∃ v, carrier.MetadataSource.Insts.CoreCmpPartialEqMetadataSource.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := MetadataSource_eq_spec a b; exact ⟨v, h⟩

theorem CarrierPlacement_eq_total (a b : carrier.CarrierPlacement) :
    ∃ v, carrier.CarrierPlacement.Insts.CoreCmpPartialEqCarrierPlacement.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := CarrierPlacement_eq_spec a b; exact ⟨v, h⟩

theorem ForwardError_eq_total (a b : forwarding.ForwardError) :
    ∃ v, forwarding.ForwardError.Insts.CoreCmpPartialEqForwardError.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := ForwardError_eq_spec a b; exact ⟨v, h⟩

theorem ForwardDisposition_eq_total (a b : forwarding.ForwardDisposition) :
    ∃ v, forwarding.ForwardDisposition.Insts.CoreCmpPartialEqForwardDisposition.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := ForwardDisposition_eq_spec a b; exact ⟨v, h⟩

theorem SettlementState_eq_total (a b : forwarding.SettlementState) :
    ∃ v, forwarding.SettlementState.Insts.CoreCmpPartialEqSettlementState.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := SettlementState_eq_spec a b; exact ⟨v, h⟩

theorem QueueCapacity_eq_total (a b : queue.QueueCapacity) :
    ∃ v, queue.QueueCapacity.Insts.CoreCmpPartialEqQueueCapacity.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := QueueCapacity_eq_spec a b; exact ⟨v, h⟩

theorem RouteGate_eq_total (a b : routing.RouteGate) :
    ∃ v, routing.RouteGate.Insts.CoreCmpPartialEqRouteGate.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := RouteGate_eq_spec a b; exact ⟨v, h⟩

theorem RouteClosure_eq_total (a b : routing.RouteClosure) :
    ∃ v, routing.RouteClosure.Insts.CoreCmpPartialEqRouteClosure.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := RouteClosure_eq_spec a b; exact ⟨v, h⟩

theorem RouteAdmission_eq_total (a b : routing.RouteAdmission) :
    ∃ v, routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := RouteAdmission_eq_spec a b; exact ⟨v, h⟩

/-! ## Totality of the kernel and setup, for arbitrary values

These hold without any relation to a spec state, so no input, however malformed, can make a public
function fail or diverge. -/

variable {N S R M E : Std.Usize}

theorem lane_op_total {Res : Type}
    (op : routing.RouteLane S R M E → Result (Res × routing.RouteLane S R M E))
    (hop : ∀ L, ∃ v, op L = ok v) (k : routing.UStreamerKernel N S R M E) (key : routing.LaneKey)
    (hk : key ≠ .Free) (miss : (routing.LaneTable N S R M E) → Res × routing.UStreamerKernel N S R M E)
    (hit : Res → routing.LaneTable N S R M E → Res × routing.UStreamerKernel N S R M E) :
    ∃ v, (do
      let (o, back) ← routing.LaneTable.impl.lane_mut k.table key
      match o with
      | none => ok (miss (back none))
      | some lane => do
        let (r, lane1) ← op lane
        ok (hit r (back (some lane1)))) = ok v := by
  rcases lane_mut_spec k.table key hk with ⟨_, L, _, back, _, _, _, h, _⟩ | ⟨_, _, back, h, _⟩
  · obtain ⟨⟨r, L'⟩, ho⟩ := hop L
    exact ⟨hit r (back (some L')), by simp [h, ho]⟩
  · exact ⟨miss (back none), by simp [h]⟩

theorem UStreamerKernel_ingest_total (k : routing.UStreamerKernel N S R M E)
    (c : carrier.OpaqueCarrier) (cap : queue.QueueCapacity) (wall : Option Std.U64) :
    ∃ v, routing.UStreamerKernel.impl.ingest k c cap wall = ok v := by
  unfold routing.UStreamerKernel.impl.ingest
  simp only [carrier.OpaqueCarrier.impl.source, bind_ok, lift]
  exact lane_op_total _ (fun L => lane_ingest_total L c cap wall) k (.Source c.header.source) (by simp)
    (fun t => (.Unreserved, ⟨t, core.num.U32.saturating_add k.unreserved_total 1#u32⟩))
    (fun r t => (r, { k with table := t }))

theorem UStreamerKernel_close_total (k : routing.UStreamerKernel N S R M E) (id : Std.U32)
    (cl : routing.RouteClosure) : ∃ v, routing.UStreamerKernel.impl.close k id cl = ok v :=
  lane_op_total _ (fun L => lane_close_total L cl) k (.Id id) (by simp)
    (fun t => (.Err .UnknownRoute, { k with table := t })) (fun r t => (r, { k with table := t }))

theorem UStreamerKernel_forwarded_total (k : routing.UStreamerKernel N S R M E) (id : Std.U32)
    (o : Std.U64) : ∃ v, routing.UStreamerKernel.impl.forwarded k id o = ok v :=
  lane_op_total _ (fun L => lane_forwarded_total L o) k (.Id id) (by simp)
    (fun t => (.Err .UnknownRoute, { k with table := t })) (fun r t => (r, { k with table := t }))

theorem UStreamerKernel_discard_total (k : routing.UStreamerKernel N S R M E) (id : Std.U32)
    (o : Std.U64) (e : forwarding.ForwardError) :
    ∃ v, routing.UStreamerKernel.impl.discard k id o e = ok v :=
  lane_op_total _ (fun L => lane_discard_total L o e) k (.Id id) (by simp)
    (fun t => (.Err .UnknownRoute, { k with table := t })) (fun r t => (r, { k with table := t }))

theorem UStreamerKernel_release_total (k : routing.UStreamerKernel N S R M E) (id : Std.U32)
    (o : Std.U64) : ∃ v, routing.UStreamerKernel.impl.release k id o = ok v :=
  lane_op_total _ (fun L => lane_release_total L o) k (.Id id) (by simp)
    (fun t => (.Err .UnknownRoute, { k with table := t })) (fun r t => (r, { k with table := t }))

theorem UStreamerKernel_occupied_total (k : routing.UStreamerKernel N S R M E) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.occupied k id = ok v := by
  obtain ⟨o, h⟩ := lane_total k.table (.Id id) (by simp)
  unfold routing.UStreamerKernel.impl.occupied
  rcases o with _ | L
  · simp [h]
  · obtain ⟨n, hn, _⟩ := count_held_spec L.slots; simp [h, hn]

theorem UStreamerKernel_awaiting_release_total (k : routing.UStreamerKernel N S R M E) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.awaiting_release k id = ok v := by
  obtain ⟨o, h⟩ := lane_total k.table (.Id id) (by simp)
  unfold routing.UStreamerKernel.impl.awaiting_release
  rcases o with _ | L
  · simp [h]
  · obtain ⟨n, hn, _⟩ := count_discarded_spec L.slots; simp [h, hn]

theorem UStreamerKernel_gate_total (k : routing.UStreamerKernel N S R M E) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.gate k id = ok v := by
  obtain ⟨o, h⟩ := lane_total k.table (.Id id) (by simp)
  unfold routing.UStreamerKernel.impl.gate
  rcases o with _ | L
  · simp [h]
  · simp [h, lane_gate_eq]

theorem UStreamerKernel_closure_total (k : routing.UStreamerKernel N S R M E) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.closure k id = ok v := by
  obtain ⟨o, h⟩ := lane_total k.table (.Id id) (by simp)
  unfold routing.UStreamerKernel.impl.closure
  rcases o with _ | L
  · simp [h]
  · simp [h]

theorem UStreamerKernel_losses_total (k : routing.UStreamerKernel N S R M E) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.losses k id = ok v := by
  obtain ⟨o, h⟩ := lane_total k.table (.Id id) (by simp)
  unfold routing.UStreamerKernel.impl.losses
  rcases o with _ | L
  · simp [h]
  · simp [h]

theorem UStreamerKernel_retained_total (k : routing.UStreamerKernel N S R M E) (id : Std.U32) :
    ∃ v, routing.UStreamerKernel.impl.retained k id = ok v := by
  obtain ⟨o, h⟩ := lane_total k.table (.Id id) (by simp)
  unfold routing.UStreamerKernel.impl.retained
  rcases o with _ | L
  · simp [h]
  · simp [h, queue.ForwardQueue.impl.len]

theorem UStreamerKernel_route_for_total (k : routing.UStreamerKernel N S R M E)
    (c : carrier.OpaqueCarrier) : ∃ v, routing.UStreamerKernel.impl.route_for k c = ok v := by
  obtain ⟨o, h⟩ := lane_total k.table (.Source c.header.source) (by simp)
  unfold routing.UStreamerKernel.impl.route_for
  cases o <;> simp [carrier.OpaqueCarrier.impl.source, h, routing.ForwardRoute.impl.id]

theorem UStreamerKernel_new_total (c : routing.ValidatedStreamerConfig N S R M E) :
    ∃ v, routing.UStreamerKernel.impl.new c = ok v := ⟨_, rfl⟩

theorem UStreamerKernel_unreserved_total (k : routing.UStreamerKernel N S R M E) :
    ∃ v, routing.UStreamerKernel.impl.unreserved k = ok v := ⟨_, rfl⟩

theorem ValidatedStreamerConfig_new_total (N S R M E : Std.Usize) :
    ∃ v, routing.ValidatedStreamerConfig.impl.new N S R M E = ok v := by
  obtain ⟨t, h, _⟩ := LaneTable_new_spec (N := N) (S := S) (R := R) (M := M) (E := E)
  simp [routing.ValidatedStreamerConfig.impl.new, h]

theorem ValidatedStreamerConfig_route_total (c : routing.ValidatedStreamerConfig N S R M E)
    (id : Std.U32) : ∃ v, routing.ValidatedStreamerConfig.impl.route c id = ok v := by
  obtain ⟨o, h⟩ := lane_total c.table (.Id id) (by simp)
  unfold routing.ValidatedStreamerConfig.impl.route
  cases o <;> simp [h]

theorem RouteLane_new_total (ρ : routing.ForwardRoute M E) :
    ∃ v, routing.RouteLane.impl.new S R ρ = ok v := by
  unfold routing.RouteLane.impl.new
  obtain ⟨v, hv⟩ := ForwardQueue_new_total R ρ.descriptor.queue.retention
  obtain ⟨sl, h3, _⟩ := SlotLedger_new_spec (S := S)
  split
  · exact ⟨_, rfl⟩
  · simp only [hv, bind_ok]
    rcases v with q | e
    · rcases ρ.descriptor.payload.encoding_filter with _ | fl
      · obtain ⟨lc, h4⟩ := LossCounters_new_total none; simp [h3, h4]
      · obtain ⟨lc, h4⟩ := LossCounters_new_total (some fl.filter); simp [h3, h4]
    · exact ⟨_, rfl⟩

theorem ValidatedStreamerConfig_add_route_total (c : routing.ValidatedStreamerConfig N S R M E)
    (d : config.RouteDescriptor M E) :
    ∃ v, routing.ValidatedStreamerConfig.impl.add_route c d = ok v := by
  unfold routing.ValidatedStreamerConfig.impl.add_route
  rw [ForwardRoute_new_eq]
  simp only [bind_ok]
  split
  · obtain ⟨o1, h1⟩ := table_find_total c.table (.Id d.id)
    obtain ⟨o2, h2⟩ := table_find_total c.table (.Source d.source)
    obtain ⟨v, h3⟩ := RouteLane_new_total (S := S) (R := R) ⟨d⟩
    rename_i route heq
    have hd : route = ⟨d⟩ := by
      split_ifs at heq <;> cases heq <;> rfl
    subst hd
    simp only [h1, h2, h3, bind_ok]
    split
    · exact ⟨_, rfl⟩
    · split
      · exact ⟨_, rfl⟩
      · rcases v with L | e
        · rcases table_find_spec c.table .Free with ⟨i, hi, _, h⟩ | ⟨_, h⟩
          · obtain ⟨back, hg, _⟩ := slice_get_mut c.table.lanes i hi
            simp [h, lift, Array.to_slice_mut, hg]
          · simp [h]
        · exact ⟨_, rfl⟩
  · exact ⟨_, rfl⟩

end UpStreamerCoreProofs
