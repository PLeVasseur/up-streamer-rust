-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Kernel

/-!
# Derived `Clone` instances, `RouteAdmission` equality and totality corollaries

Every `Copy` type clones to itself. `RouteAdmission` equality is structural. Each equality
specification yields its totality corollary.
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

theorem EncodingFilter_clone (x : config.EncodingFilter) : config.EncodingFilter.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RetryCodes_clone (x : config.RetryCodes) : config.RetryCodes.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteDescriptor_clone (x : config.RouteDescriptor) : config.RouteDescriptor.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ValidatedStreamerConfig_clone (x : config.ValidatedStreamerConfig) : config.ValidatedStreamerConfig.Insts.CoreCloneClone.clone x = ok x := rfl

theorem StreamerError_clone (x : forwarding.StreamerError) : forwarding.StreamerError.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ForwardReport_clone (x : forwarding.ForwardReport) : forwarding.ForwardReport.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ForwardDisposition_clone (x : forwarding.ForwardDisposition) : forwarding.ForwardDisposition.Insts.CoreCloneClone.clone x = ok x := rfl

theorem SettlementState_clone (x : forwarding.SettlementState) : forwarding.SettlementState.Insts.CoreCloneClone.clone x = ok x := rfl

theorem AttemptKey_clone (x : forwarding.AttemptKey) : forwarding.AttemptKey.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ForwardAttempt_clone (x : forwarding.ForwardAttempt) : forwarding.ForwardAttempt.Insts.CoreCloneClone.clone x = ok x := rfl

theorem LossTally_clone (x : forwarding.LossTally) : forwarding.LossTally.Insts.CoreCloneClone.clone x = ok x := rfl

theorem LossCounters_clone (x : forwarding.LossCounters) : forwarding.LossCounters.Insts.CoreCloneClone.clone x = ok x := rfl

theorem QueueCapacity_clone (x : queue.QueueCapacity) : queue.QueueCapacity.Insts.CoreCloneClone.clone x = ok x := rfl

theorem QueueEntry_clone (x : queue.QueueEntry) : queue.QueueEntry.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteGate_clone (x : routing.RouteGate) : routing.RouteGate.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteClosure_clone (x : routing.RouteClosure) : routing.RouteClosure.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ForwardRoute_clone (x : routing.ForwardRoute) : routing.ForwardRoute.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteAdmission_clone (x : routing.RouteAdmission) : routing.RouteAdmission.Insts.CoreCloneClone.clone x = ok x := rfl

theorem WorkerLane_clone (x : watchdog.WorkerLane) : watchdog.WorkerLane.Insts.CoreCloneClone.clone x = ok x := rfl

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
    obtain ⟨v, hv, hiff⟩ := StreamerError_eq_spec c' c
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
    obtain ⟨w, hw, hiffw⟩ := StreamerError_eq_spec c' c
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

theorem StreamerError_eq_total (a b : forwarding.StreamerError) :
    ∃ v, forwarding.StreamerError.Insts.CoreCmpPartialEqStreamerError.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := StreamerError_eq_spec a b; exact ⟨v, h⟩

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

theorem WorkerLane_eq_total (a b : watchdog.WorkerLane) :
    ∃ v, watchdog.WorkerLane.Insts.CoreCmpPartialEqWorkerLane.eq a b = ok v := by
  obtain ⟨v, h, _⟩ := WorkerLane_eq_spec a b; exact ⟨v, h⟩

end UpStreamerCoreProofs
