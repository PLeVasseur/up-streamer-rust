-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Routing

/-!
# Refinement of `up_streamer_core::config` against `Streamer.activateChecked`

A validated deployment of one or two bounded routes is accepted exactly when the spec's checked
activation accepts the same routes: distinct reserved source addresses and unique identities.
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

theorem activateChecked_one (r : Route) : (activateChecked [r]).isSome = true := by
  simp [activateChecked, activate]

theorem activateChecked_two (r1 r2 : Route) :
    (activateChecked [r1, r2]).isSome = (decide (r1.source ≠ r2.source) && decide (r1.id ≠ r2.id)) := by
  unfold activateChecked activate
  by_cases hs : r1.source = r2.source <;> by_cases hi : r1.id = r2.id <;> simp [hs, hi]

theorem ValidatedStreamerConfig_new_single (d : config.RouteDescriptor) :
    config.ValidatedStreamerConfig.impl.new d none =
      ok (if RouteBounds d then .Ok ⟨⟨d⟩, none⟩ else .Err .InvalidRoute) := by
  unfold config.ValidatedStreamerConfig.impl.new
  rw [ForwardRoute_new_spec]
  by_cases h : RouteBounds d <;> simp [h]

/-- Two bounded routes are accepted exactly when the spec's checked activation accepts them;
the only refusal is `DuplicateRoute`. -/
theorem ValidatedStreamerConfig_new_spec (key : Uri → Std.U64)
    (d1 d2 : config.RouteDescriptor) (r1 r2 : Route)
    (h1 : RouteMatches key ⟨d1⟩ r1) (h2 : RouteMatches key ⟨d2⟩ r2)
    (hk : key r1.source = key r2.source → r1.source = r2.source)
    (b1 : RouteBounds d1) (b2 : RouteBounds d2) :
    config.ValidatedStreamerConfig.impl.new d1 (some d2) =
      ok (if (activateChecked [r1, r2]).isSome then .Ok ⟨⟨d1⟩, some ⟨d2⟩⟩
        else .Err .DuplicateRoute) := by
  unfold config.ValidatedStreamerConfig.impl.new
  simp only [ForwardRoute_new_spec, activateChecked_two]
  simp only [b1, b2, ite_true, bind_ok, routing.ForwardRoute.impl.id, routing.ForwardRoute.impl.source_key]
  have hid : (d1.id = d2.id) ↔ (r1.id = r2.id) := by
    rw [← h1.id, ← h2.id]; exact (uscalar_val_inj _ _).symm
  have hsrc : (d1.source = d2.source) ↔ (r1.source = r2.source) := by
    have e1 := h1.source; have e2 := h2.source
    simp only at e1 e2
    rw [e1, e2]; exact ⟨fun h => hk h, fun h => h ▸ rfl⟩
  by_cases hi : d1.id = d2.id
  · simp [hi, hid.mp hi]
  · by_cases hs : d1.source = d2.source
    · simp [hi, hs, hsrc.mp hs]
    · simp [hi, hs, (not_congr hid).mp hi, (not_congr hsrc).mp hs]

theorem ValidatedStreamerConfig_new_total (d : config.RouteDescriptor)
    (d2 : Option config.RouteDescriptor) :
    ∃ v, config.ValidatedStreamerConfig.impl.new d d2 = ok v := by
  unfold config.ValidatedStreamerConfig.impl.new
  rw [ForwardRoute_new_spec]
  split_ifs
  · rcases d2 with _ | d2
    · simp
    · simp only [ForwardRoute_new_spec, bind_ok]
      split_ifs <;> simp [routing.ForwardRoute.impl.id, routing.ForwardRoute.impl.source_key] <;>
        split_ifs <;> simp
  · simp

theorem ValidatedStreamerConfig_primary_spec (cfg : config.ValidatedStreamerConfig) :
    config.ValidatedStreamerConfig.impl.primary cfg = ok cfg.first := rfl

theorem ValidatedStreamerConfig_primary_total (cfg : config.ValidatedStreamerConfig) :
    ∃ v, config.ValidatedStreamerConfig.impl.primary cfg = ok v := ⟨_, rfl⟩

theorem ValidatedStreamerConfig_secondary_spec (cfg : config.ValidatedStreamerConfig) :
    config.ValidatedStreamerConfig.impl.secondary cfg = ok cfg.second := rfl

theorem ValidatedStreamerConfig_secondary_total (cfg : config.ValidatedStreamerConfig) :
    ∃ v, config.ValidatedStreamerConfig.impl.secondary cfg = ok v := ⟨_, rfl⟩

end UpStreamerCoreProofs
