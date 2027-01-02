-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Headline

/-!
# Derived `Clone` instances and `RouteAdmission` equality

Every `Copy` type clones to itself, `Clone` structs containing `UUri` clone structurally to
themselves, and `RouteAdmission` equality is structural.
-/

open Aeneas Aeneas.Std Result
open UpStreamerCore

namespace UpStreamerCoreProofs

theorem AuthorityName_clone (x : up_core.uri.AuthorityName) :
    up_core.uri.AuthorityName.Insts.CoreCloneClone.clone x = ok x := by
  unfold up_core.uri.AuthorityName.Insts.CoreCloneClone.clone
  have hcl : core.array.CloneArray.clone core.clone.CloneU8 x.octets = ok x.octets := by
    have hs := core.array.CloneArray.clone_spec core.clone.CloneU8 x.octets (fun _ _ => rfl)
    obtain ⟨a, ha, heq⟩ := spec_value hs
    rw [ha, heq]
  simp [hcl, lift, core.clone.impls.CloneU8.clone]

theorem EntityId_clone (x : up_core.uri.EntityId) :
    up_core.uri.EntityId.Insts.CoreCloneClone.clone x = ok x := rfl

theorem UUri_clone (x : up_core.uri.UUri) :
    up_core.uri.UUri.Insts.CoreCloneClone.clone x = ok x := uuri_clone_eq x

theorem UUID_clone (x : up_core.uuid.UUID) :
    up_core.uuid.UUID.Insts.CoreCloneClone.clone x = ok x := rfl

theorem CarrierLeg_clone (x : carrier.CarrierLeg) : carrier.CarrierLeg.Insts.CoreCloneClone.clone x = ok x := rfl

theorem LoanAccess_clone (x : carrier.LoanAccess) : carrier.LoanAccess.Insts.CoreCloneClone.clone x = ok x := rfl

theorem NativeIdentity_clone (x : carrier.NativeIdentity) :
    carrier.NativeIdentity.Insts.CoreCloneClone.clone x = ok x := rfl

theorem CarrierBody_clone (x : carrier.CarrierBody) : carrier.CarrierBody.Insts.CoreCloneClone.clone x = ok x := rfl

theorem CoverageChange_clone (x : carrier.CoverageChange) : carrier.CoverageChange.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ProtectionClaim_clone (x : carrier.ProtectionClaim) : carrier.ProtectionClaim.Insts.CoreCloneClone.clone x = ok x := rfl

theorem MetadataMode_clone (x : carrier.MetadataMode) : carrier.MetadataMode.Insts.CoreCloneClone.clone x = ok x := rfl

theorem MetadataEvidence_clone (x : carrier.MetadataEvidence) : carrier.MetadataEvidence.Insts.CoreCloneClone.clone x = ok x := rfl

theorem CarrierHeader_clone (x : carrier.CarrierHeader) :
    carrier.CarrierHeader.Insts.CoreCloneClone.clone x = ok x := by
  unfold carrier.CarrierHeader.Insts.CoreCloneClone.clone
  simp [uuri_clone_eq, up_core.uuid.UUID.Insts.CoreCloneClone.clone, lift,
    core.clone.impls.CloneU32.clone, core.clone.impls.CloneBool.clone,
    core.clone.impls.CloneU8.clone]

theorem OpaqueCarrier_clone (x : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.Insts.CoreCloneClone.clone x = ok x := OpaqueCarrier_clone_eq x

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

theorem QueueEntry_clone (x : queue.QueueEntry) :
    queue.QueueEntry.Insts.CoreCloneClone.clone x = ok x := by
  unfold queue.QueueEntry.Insts.CoreCloneClone.clone
  simp [lift, core.clone.impls.CloneU64.clone,
    forwarding.SettlementState.Insts.CoreCloneClone.clone, OpaqueCarrier_clone_eq]

theorem RouteGate_clone (x : routing.RouteGate) : routing.RouteGate.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteClosure_clone (x : routing.RouteClosure) : routing.RouteClosure.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteError_clone (x : routing.RouteError) : routing.RouteError.Insts.CoreCloneClone.clone x = ok x := rfl

theorem SubmitStart_clone (x : routing.SubmitStart) : routing.SubmitStart.Insts.CoreCloneClone.clone x = ok x := rfl

theorem SubmitFinish_clone (x : routing.SubmitFinish) : routing.SubmitFinish.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ReservationError_clone (x : routing.ReservationError) : routing.ReservationError.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteAdmission_clone (x : routing.RouteAdmission) : routing.RouteAdmission.Insts.CoreCloneClone.clone x = ok x := rfl

theorem ForwardSlot_clone (x : slots.ForwardSlot) : slots.ForwardSlot.Insts.CoreCloneClone.clone x = ok x := rfl

theorem LiveOccurrence_clone (x : slots.LiveOccurrence) : slots.LiveOccurrence.Insts.CoreCloneClone.clone x = ok x := rfl

theorem SlotKey_clone (x : slots.SlotKey) : slots.SlotKey.Insts.CoreCloneClone.clone x = ok x := rfl

theorem LaneKey_clone (x : routing.LaneKey) : routing.LaneKey.Insts.CoreCloneClone.clone x = ok x := rfl

theorem SlotTally_clone (x : slots.SlotTally) : slots.SlotTally.Insts.CoreCloneClone.clone x = ok x := rfl

theorem WatchdogError_clone (x : watchdog.WatchdogError) : watchdog.WatchdogError.Insts.CoreCloneClone.clone x = ok x := rfl

theorem RouteAdmission_eq_spec (a b : routing.RouteAdmission) :
    ∃ v, routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  cases a <;> cases b
  all_goals try first
    | exact ⟨false, rfl, by simp⟩
    | exact ⟨true, rfl, by simp⟩
    | (refine ⟨false, ?_, ?_⟩ <;> simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
        routing.RouteAdmission.impl.eq_retained] <;> done)
  case Deferred.Deferred x y =>
    by_cases h : y = x
    · subst h; exact ⟨true, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq], by simp⟩
    · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, h], by simpa [eq_comm] using h⟩
  case Refused.Refused r o c r' o' c' =>
    obtain ⟨v, hv, hiff⟩ := ForwardError_eq_spec c' c
    by_cases h1 : r' = r
    · by_cases h2 : o' = o
      · subst h1; subst h2
        refine ⟨v, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
          routing.RouteAdmission.impl.eq_retained, hv]; cases v <;> simp, ?_⟩
        rw [hiff]; simp [eq_comm]
      · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
          routing.RouteAdmission.impl.eq_retained, h1, h2],
          by simp only [Bool.false_eq_true, false_iff]; intro h; cases h; exact h2 rfl⟩
    · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
        routing.RouteAdmission.impl.eq_retained, h1],
        by simp only [Bool.false_eq_true, false_iff]; intro h; cases h; exact h1 rfl⟩
  case Admitted.Admitted r o p r' o' p' =>
    obtain ⟨v, hv, hiff⟩ := CarrierPlacement_eq_spec p' p
    by_cases h1 : r' = r
    · by_cases h2 : o' = o
      · subst h1; subst h2
        refine ⟨v, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
          routing.RouteAdmission.impl.eq_retained, hv]; cases v <;> simp, ?_⟩
        rw [hiff]; simp [eq_comm]
      · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
          routing.RouteAdmission.impl.eq_retained, h1, h2],
          by simp only [Bool.false_eq_true, false_iff]; intro h; cases h; exact h2 rfl⟩
    · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
        routing.RouteAdmission.impl.eq_retained, h1],
        by simp only [Bool.false_eq_true, false_iff]; intro h; cases h; exact h1 rfl⟩
  case Parked.Parked r o p r' o' p' =>
    obtain ⟨v, hv, hiff⟩ := CarrierPlacement_eq_spec p' p
    by_cases h1 : r' = r
    · by_cases h2 : o' = o
      · subst h1; subst h2
        refine ⟨v, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
          routing.RouteAdmission.impl.eq_retained, hv]; cases v <;> simp, ?_⟩
        rw [hiff]; simp [eq_comm]
      · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
          routing.RouteAdmission.impl.eq_retained, h1, h2],
          by simp only [Bool.false_eq_true, false_iff]; intro h; cases h; exact h2 rfl⟩
    · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
        routing.RouteAdmission.impl.eq_retained, h1],
        by simp only [Bool.false_eq_true, false_iff]; intro h; cases h; exact h1 rfl⟩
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
        · refine ⟨false, ?_, by simp only [Bool.false_eq_true, false_iff]; intro h; cases h; exact h3 rfl⟩
          simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
            routing.RouteAdmission.impl.eq_retained, hv, h3]
      · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
          routing.RouteAdmission.impl.eq_retained, h1, h2],
          by simp only [Bool.false_eq_true, false_iff]; intro h; cases h; exact h2 rfl⟩
    · exact ⟨false, by simp [routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.eq, routing.RouteAdmission.impl.eq_taken,
        routing.RouteAdmission.impl.eq_retained, h1],
        by simp only [Bool.false_eq_true, false_iff]; intro h; cases h; exact h1 rfl⟩

/-! ## `PartialEq::ne` (trait dictionaries) -/

theorem CarrierLeg_ne_spec (a b : carrier.CarrierLeg) :
    ∃ v, carrier.CarrierLeg.Insts.CoreCmpPartialEqCarrierLeg.ne a b = ok v ∧ (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := CarrierLeg_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem LoanAccess_ne_spec (a b : carrier.LoanAccess) :
    ∃ v, carrier.LoanAccess.Insts.CoreCmpPartialEqLoanAccess.ne a b = ok v ∧ (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := LoanAccess_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem NativeIdentity_ne_spec (a b : carrier.NativeIdentity) :
    ∃ v, carrier.NativeIdentity.Insts.CoreCmpPartialEqNativeIdentity.ne a b = ok v ∧
      (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := NativeIdentity_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem CarrierBody_ne_spec (a b : carrier.CarrierBody) :
    ∃ v, carrier.CarrierBody.Insts.CoreCmpPartialEqCarrierBody.ne a b = ok v ∧ (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := CarrierBody_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem ProtectionClaim_ne_spec (a b : carrier.ProtectionClaim) :
    ∃ v, carrier.ProtectionClaim.Insts.CoreCmpPartialEqProtectionClaim.ne a b = ok v ∧
      (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := ProtectionClaim_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem MetadataSource_ne_spec (a b : carrier.MetadataSource) :
    ∃ v, carrier.MetadataSource.Insts.CoreCmpPartialEqMetadataSource.ne a b = ok v ∧
      (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := MetadataSource_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem CarrierPlacement_ne_spec (a b : carrier.CarrierPlacement) :
    ∃ v, carrier.CarrierPlacement.Insts.CoreCmpPartialEqCarrierPlacement.ne a b = ok v ∧
      (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := CarrierPlacement_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem ForwardError_ne_spec (a b : forwarding.ForwardError) :
    ∃ v, forwarding.ForwardError.Insts.CoreCmpPartialEqForwardError.ne a b = ok v ∧
      (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := ForwardError_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem ForwardDisposition_ne_spec (a b : forwarding.ForwardDisposition) :
    ∃ v, forwarding.ForwardDisposition.Insts.CoreCmpPartialEqForwardDisposition.ne a b = ok v ∧
      (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := ForwardDisposition_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem SettlementState_ne_spec (a b : forwarding.SettlementState) :
    ∃ v, forwarding.SettlementState.Insts.CoreCmpPartialEqSettlementState.ne a b = ok v ∧
      (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := SettlementState_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem QueueCapacity_ne_spec (a b : queue.QueueCapacity) :
    ∃ v, queue.QueueCapacity.Insts.CoreCmpPartialEqQueueCapacity.ne a b = ok v ∧
      (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := QueueCapacity_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem RouteGate_ne_spec (a b : routing.RouteGate) :
    ∃ v, routing.RouteGate.Insts.CoreCmpPartialEqRouteGate.ne a b = ok v ∧ (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := RouteGate_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem RouteClosure_ne_spec (a b : routing.RouteClosure) :
    ∃ v, routing.RouteClosure.Insts.CoreCmpPartialEqRouteClosure.ne a b = ok v ∧
      (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := RouteClosure_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

theorem RouteAdmission_ne_spec (a b : routing.RouteAdmission) :
    ∃ v, routing.RouteAdmission.Insts.CoreCmpPartialEqRouteAdmission.ne a b = ok v ∧
      (v = true ↔ a ≠ b) := by
  obtain ⟨v, hv, hiff⟩ := RouteAdmission_eq_spec a b
  refine ⟨!v, by simp [hv], ?_⟩
  cases v <;> simp_all

end UpStreamerCoreProofs
