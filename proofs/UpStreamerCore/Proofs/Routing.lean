-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Queue

/-!
# Refinement of `up_streamer_core::routing` route checks against Carrier.lean and Streamer.lean

Route validation, reservation, payload checks, static limits, refusal precedence, admission
with egress placement, declared closures and the reverse reservation agree with `reserves`,
`checkPayload`, `limits`, `refusal`, `transfer`, `declared` and `State.busy`.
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

/-! ## Validation and accessors -/

/-- Deployment bounds checked by `ForwardRoute::new`; the capacity is at most `LIVE_LIMIT`
(8), the number of live occurrences a lane tracks. -/
def RouteBounds (d : config.RouteDescriptor) : Prop :=
  d.retention.val ≤ 4 ∧ d.monitor_count.val ≤ 2 ∧ d.retention.val ≤ d.capacity.val ∧
    d.capacity.val ≤ 8

instance (d : config.RouteDescriptor) : Decidable (RouteBounds d) := by
  unfold RouteBounds; infer_instance

theorem ForwardRoute_new_spec (d : config.RouteDescriptor) :
    routing.ForwardRoute.impl.new d =
      ok (if RouteBounds d then .Ok ⟨d⟩ else .Err .InvalidRoute) := by
  unfold routing.ForwardRoute.impl.new
  have hcast : (UScalar.cast UScalarTy.U32 d.retention).val = d.retention.val :=
    UScalar.cast_val_mod_pow_greater_numBits_eq _ _ (by simp [UScalarTy.numBits])
  by_cases h1 : 4 < d.retention.val
  · have : d.retention > queue.RETENTION_LIMIT := by simp [global_simps, UScalar.lt_equiv]; exact h1
    rw [ite_eq_left this, ite_eq_right (by unfold RouteBounds; omega)]
  · have n1 : ¬ d.retention > queue.RETENTION_LIMIT := by
      simp [global_simps, UScalar.lt_equiv]; omega
    rw [ite_eq_right n1]
    by_cases h2 : 2 < d.monitor_count.val
    · have : d.monitor_count > routing.MONITOR_LIMIT := by
        simp [global_simps, UScalar.lt_equiv]; exact h2
      rw [ite_eq_left this, ite_eq_right (by unfold RouteBounds; omega)]
    · have n2 : ¬ d.monitor_count > routing.MONITOR_LIMIT := by
        simp [global_simps, UScalar.lt_equiv]; omega
      rw [ite_eq_right n2]
      simp only [lift, bind_ok]
      by_cases h3 : d.capacity.val < d.retention.val
      · have : UScalar.cast UScalarTy.U32 d.retention > d.capacity := by
          simp only [gt_iff_lt, UScalar.lt_equiv, hcast]; exact h3
        rw [ite_eq_left this, ite_eq_right (by unfold RouteBounds; omega)]
      · have : ¬ UScalar.cast UScalarTy.U32 d.retention > d.capacity := by
          simp only [gt_iff_lt, UScalar.lt_equiv, hcast]; omega
        rw [ite_eq_right this]
        by_cases h4 : 8 < d.capacity.val
        · have : d.capacity > routing.LIVE_LIMIT := by
            simp [global_simps, UScalar.lt_equiv]; exact h4
          rw [ite_eq_left this, ite_eq_right (by unfold RouteBounds; omega)]
        · have : ¬ d.capacity > routing.LIVE_LIMIT := by
            simp [global_simps, UScalar.lt_equiv]; omega
          rw [ite_eq_right this, ite_eq_left (by unfold RouteBounds; omega)]

theorem ForwardRoute_new_total (d : config.RouteDescriptor) :
    ∃ v, routing.ForwardRoute.impl.new d = ok v := ⟨_, ForwardRoute_new_spec d⟩

theorem ForwardRoute_id_spec (key : Uri → Std.U64) (ρ : routing.ForwardRoute) (r : Route)
    (hr : RouteMatches key ρ r) : ∃ v, routing.ForwardRoute.impl.id ρ = ok v ∧ v.val = r.id :=
  ⟨_, rfl, hr.id⟩

theorem ForwardRoute_id_total (ρ : routing.ForwardRoute) : ∃ v, routing.ForwardRoute.impl.id ρ = ok v :=
  ⟨_, rfl⟩

theorem ForwardRoute_retries_spec (key : Uri → Std.U64) (ρ : routing.ForwardRoute) (r : Route)
    (hr : RouteMatches key ρ r) :
    ∃ v, routing.ForwardRoute.impl.retries ρ = ok v ∧ v.val = r.retries := ⟨_, rfl, hr.retries⟩

theorem ForwardRoute_retries_total (ρ : routing.ForwardRoute) :
    ∃ v, routing.ForwardRoute.impl.retries ρ = ok v := ⟨_, rfl⟩

theorem ForwardRoute_reserves_spec (key : Uri → Std.U64)
    (ρ : routing.ForwardRoute) (r : Route) (hr : RouteMatches key ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c)
    (hk : key f.source = key r.source → f.source = r.source) :
    routing.ForwardRoute.impl.reserves ρ c = ok (reserves r f) := by
  unfold routing.ForwardRoute.impl.reserves reserves
  simp only [carrier.OpaqueCarrier.impl.source, bind_ok, hc.source, hr.source]
  congr 1
  by_cases h : f.source = r.source
  · simp [h]
  · have : key f.source ≠ key r.source := fun e => h (hk e)
    simp [h, this]

theorem ForwardRoute_reserves_eq (ρ : routing.ForwardRoute) (c : carrier.OpaqueCarrier) :
    routing.ForwardRoute.impl.reserves ρ c = ok (decide (c.header.source = ρ.descriptor.source)) := by
  simp [routing.ForwardRoute.impl.reserves, carrier.OpaqueCarrier.impl.source]

theorem ForwardRoute_reserves_total (ρ : routing.ForwardRoute) (c : carrier.OpaqueCarrier) :
    ∃ v, routing.ForwardRoute.impl.reserves ρ c = ok v := ⟨_, ForwardRoute_reserves_eq ρ c⟩

/-! ## Payload check -/

/-- Model of `check_body`. -/
def checkBodyModel (ρ : routing.ForwardRoute) : carrier.CarrierBody → Option forwarding.StreamerError
  | .Absent => none
  | .Serialized e _ =>
    match ρ.descriptor.encoding_filter with
    | none => none
    | some filt =>
      if filt.accepted.val.contains e then none else some (.EncodingDenied filt.filter)
  | .Loaned n x i =>
    if ρ.descriptor.representation = some n ∧ x.val ≤ i.val ∧
        absLeg ρ.descriptor.ingress = .slot ∧ absLeg ρ.descriptor.egress = .slot ∧
        absAccess ρ.descriptor.loan_access ≠ .invalid
    then none else some .LoanRejected

theorem check_body_eq (ρ : routing.ForwardRoute) (b : carrier.CarrierBody) :
    routing.ForwardRoute.impl.check_body ρ b = ok (checkBodyModel ρ b) := by
  unfold routing.ForwardRoute.impl.check_body checkBodyModel
  cases b with
  | Absent => rfl
  | Serialized e l =>
    rcases ρ.descriptor.encoding_filter with _ | filt
    · rfl
    · obtain ⟨a0, a1, hl, h0, h1⟩ := array2_index filt.accepted
      simp only [h0, h1, bind_ok, hl]
      by_cases e0 : a0 = e
      · have : (e == a0) = true := by simp [e0]
        simp [e0, List.contains_cons, this]
      · by_cases e1 : a1 = e
        · have : (e == a1) = true := by simp [e1]
          simp [e0, e1, List.contains_cons, this]
        · have n0 : (e == a0) = false := by simpa using fun h => e0 (UScalar.eq_of_val_eq h.symm)
          have n1 : (e == a1) = false := by simpa using fun h => e1 (UScalar.eq_of_val_eq h.symm)
          simp [e0, e1, List.contains_cons, n0, n1]
  | Loaned n x i =>
    rcases hrep : ρ.descriptor.representation with _ | rep
    · simp
    · by_cases hrn : rep = n
      · subst hrn
        by_cases hi : x.val ≤ i.val
        · have hge : i ≥ x := by simp [UScalar.le_equiv]; exact hi
          cases ρ.descriptor.ingress <;> cases ρ.descriptor.egress <;>
            cases ρ.descriptor.loan_access <;> simp [hge, hi, absLeg, absAccess]
        · have hge : ¬ i ≥ x := by simp [UScalar.le_equiv]; omega
          simp [hge, hi]
      · simp [hrn]

theorem ForwardRoute_check_body_spec (key : Uri → Std.U64) (ρ : routing.ForwardRoute) (r : Route)
    (hr : RouteMatches key ρ r) (b : carrier.CarrierBody) (p : Payload) (hb : BodyMatches b p) :
    ∃ o, routing.ForwardRoute.impl.check_body ρ b = ok o ∧ CauseRefines o (checkPayload r p) := by
  refine ⟨_, check_body_eq ρ b, ?_⟩
  unfold CauseRefines checkPayload checkBodyModel
  cases hb with
  | absent => rfl
  | serialized e l bs _ =>
    rw [hr.encoding]
    rcases ρ.descriptor.encoding_filter with _ | filt
    · rfl
    · obtain ⟨a0, a1, hl, _, _⟩ := array2_index filt.accepted
      simp only [Option.map_some, hl, List.map_cons, List.map_nil]
      by_cases e0 : a0 = e
      · simp [e0, List.contains_cons]
      · by_cases e1 : a1 = e
        · simp [e1, List.contains_cons]
        · have n0 : ¬ toU16 e = toU16 a0 := fun h => e0 ((toU16_inj _ _).mp h).symm
          have n1 : ¬ toU16 e = toU16 a1 := fun h => e1 ((toU16_inj _ _).mp h).symm
          have m0 : ¬ e = a0 := fun h => e0 h.symm
          have m1 : ¬ e = a1 := fun h => e1 h.symm
          simp [List.contains_cons, n0, n1, m0, m1, absCause]
  | loaned n x i s =>
    rw [hr.names, ← hr.ingress, ← hr.egress, ← hr.access]
    rcases hrep : ρ.descriptor.representation with _ | rep
    · simp [absCause]
    · by_cases hrn : rep = n
      · subst hrn
        by_cases hi : x.val ≤ i.val <;> simp [hi, absCause] <;>
          cases ρ.descriptor.ingress <;> cases ρ.descriptor.egress <;>
          cases ρ.descriptor.loan_access <;> simp [absLeg, absAccess, absCause] <;> (try omega)
      · have : ¬ rep.val = n.val := fun e => hrn (UScalar.eq_of_val_eq e)
        simp [hrn, this, absCause]

theorem ForwardRoute_check_body_total (ρ : routing.ForwardRoute) (b : carrier.CarrierBody) :
    ∃ o, routing.ForwardRoute.impl.check_body ρ b = ok o := ⟨_, check_body_eq ρ b⟩

/-! ## Static limits and refusal -/

/-- Header width model. -/
def widthModel (c : carrier.OpaqueCarrier) : Std.U8 :=
  match c.payload with
  | .Loaned .. => core.num.U8.saturating_add c.header.fields 1#u8
  | _ => c.header.fields

theorem header_width_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.impl.header_width c = ok (widthModel c) := by
  unfold carrier.OpaqueCarrier.impl.header_width widthModel
  cases c.payload <;> rfl

/-- Model of `limits`. -/
def limitsModel (ρ : routing.ForwardRoute) (c : carrier.OpaqueCarrier) :
    Option forwarding.StreamerError :=
  let reserved := decide (c.header.source = ρ.descriptor.source)
  if reserved ∧ ρ.descriptor.envelope_fields.val < (widthModel c).val then
    some .EnvelopeUnrepresentable
  else if reserved = false then some .Unreserved
  else if isValid c.header.envelope = false ∨ ρ.descriptor.envelope_fields.val < c.header.fields.val
  then some .EnvelopeUnrepresentable
  else if (reusesModel c || soundConversion c) = false then some .MetadataUnsupported
  else match checkBodyModel ρ c.payload with
    | some e => some e
    | none =>
      if ρ.descriptor.max_payload.val < (bodySize c.payload).val
      then some .PayloadTooLarge
      else if ρ.descriptor.max_token.val < c.header.token_length.val then some .TokenTooLong
      else none

theorem limits_eq (ρ : routing.ForwardRoute) (c : carrier.OpaqueCarrier) :
    routing.ForwardRoute.impl.limits ρ c = ok (limitsModel ρ c) := by
  unfold routing.ForwardRoute.impl.limits limitsModel
  simp only [ForwardRoute_reserves_eq, header_width_eq, has_valid_envelope_eq, fields_eq,
    metadata_supported_eq, carrier.OpaqueCarrier.impl.body, check_body_eq, CarrierBody_size_eq,
    token_length_eq, bind_ok, gt_iff_lt, UScalar.lt_equiv]
  generalize checkBodyModel ρ c.payload = cb
  by_cases hs : c.header.source = ρ.descriptor.source
  · simp only [hs, decide_true, ite_true, true_and, Bool.true_eq_false, ite_false]
    by_cases h1 : ρ.descriptor.envelope_fields.val < (widthModel c).val
    · simp only [h1, ite_true]
    · simp only [h1, ite_false]
      cases hv : isValid c.header.envelope
      · simp
      · simp only [ite_true, Bool.true_eq_false, false_or]
        by_cases h2 : ρ.descriptor.envelope_fields.val < c.header.fields.val
        · simp only [h2, ite_true]
        · simp only [h2, ite_false]
          cases hm : (reusesModel c || soundConversion c)
          · simp
          · simp only [ite_true, Bool.true_eq_false, ite_false]
            cases cb <;> dsimp only <;> split_ifs <;> first | rfl | contradiction | simp_all
  · simp [hs]

theorem ForwardRoute_limits_spec (key : Uri → Std.U64)
    (ρ : routing.ForwardRoute) (r : Route) (hr : RouteMatches key ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c)
    (hk : key f.source = key r.source → f.source = r.source) :
    ∃ o, routing.ForwardRoute.impl.limits ρ c = ok o ∧ CauseRefines o (limits r f) := by
  refine ⟨_, limits_eq ρ c, ?_⟩
  obtain ⟨w, hw, hwv⟩ := OpaqueCarrier_header_width_spec key r f c hc
  rw [header_width_eq] at hw
  simp only [Result.ok.injEq] at hw
  subst hw
  obtain ⟨cb, hcb, hcbr⟩ := ForwardRoute_check_body_spec key ρ r hr c.payload f.payload hc.body
  rw [check_body_eq] at hcb
  simp only [Result.ok.injEq] at hcb
  subst hcb
  obtain ⟨sz, hsz, hszv⟩ := CarrierBody_size_spec c.payload f.payload hc.body
  rw [CarrierBody_size_eq] at hsz
  simp only [Result.ok.injEq] at hsz
  subst hsz
  have hres := ForwardRoute_reserves_spec key ρ r hr f c hc hk
  rw [ForwardRoute_reserves_eq] at hres
  simp only [Result.ok.injEq] at hres
  have hmeta := metadata_supported_refines key r f c hc
  unfold CauseRefines limitsModel limits limitsUnder
  unfold CauseRefines at hcbr
  unfold reserves at hres
  simp only [hres, hmeta, hc.envelope, hc.fields, hc.token, hr.envelopeSlots, hr.maxPayload,
    hr.maxToken, hwv, hszv]
  cases hsrc : (f.source == r.source)
  · have hb' : (f.source != r.source) = true := by simp [bne, hsrc]
    simp [hb', absCause]
  · have hb' : (f.source != r.source) = false := by simp [bne, hsrc]
    simp only [hb', true_and, Bool.true_and, Bool.true_eq_false, ite_false, decide_eq_true_eq, gt_iff_lt]
    by_cases h1 : r.envelopeSlots < headerWidth f
    · simp [h1, absCause]
    · simp only [h1, ite_false]
      cases he : envelope f
      · simp [absCause]
      · by_cases h2 : r.envelopeSlots < width f
        · simp [h2, absCause]
        · cases hm : metadataOK r.semantics r f
          · simp [h2, absCause]
          · simp only [h2, ite_false, Bool.not_true, Bool.false_or, Bool.true_eq_false, false_or, decide_false, Bool.false_eq_true]
            cases hck : checkPayload r f.payload <;> cases hcb : checkBodyModel ρ c.payload <;>
              rw [hck, hcb] at hcbr <;> (try simp at hcbr)
            · by_cases h3 : r.maxPayload < f.payload.size <;>
                by_cases h4 : r.maxToken < (f.token.getD []).length <;>
                simp [h3, h4, absCause]
            · simp [hcbr]

theorem ForwardRoute_limits_total (ρ : routing.ForwardRoute) (c : carrier.OpaqueCarrier) :
    ∃ o, routing.ForwardRoute.impl.limits ρ c = ok o := ⟨_, limits_eq ρ c⟩

theorem limits_none_metadata (r : Route) (f : Frame) (h : limits r f = none) :
    metadataOK r.semantics r f = true := by
  unfold limits limitsUnder at h
  split_ifs at h <;> simp_all

theorem ForwardRoute_refusal_spec (key : Uri → Std.U64)
    (ρ : routing.ForwardRoute) (r : Route) (hr : RouteMatches key ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c)
    (hk : key f.source = key r.source → f.source = r.source) (gate : routing.RouteGate)
    (wall : Option Std.U64) :
    ∃ o, routing.ForwardRoute.impl.refusal ρ c gate wall = ok o ∧
      CauseRefines o (refusal r (isClosed gate) (wall.map (·.val)) f) := by
  have hx := expiry_refines key r f c hc wall
  obtain ⟨lo, hlo, hlor⟩ := ForwardRoute_limits_spec key ρ r hr f c hc hk
  unfold refusal
  unfold CauseRefines at hx
  rcases he : expiryModel c wall with _ | e <;> rw [he] at hx <;>
    rcases hs' : expiry f (wall.map (·.val)) with _ | why <;> rw [hs'] at hx <;>
    simp only [Option.map_none, Option.map_some, Option.some.injEq, reduceCtorEq] at hx
  · cases gate with
    | Closed =>
      exact ⟨some .Gated, by simp [routing.ForwardRoute.impl.refusal, expiry_eq, he],
        by simp [CauseRefines, isClosed, absCause, hs']⟩
    | Open =>
      exact ⟨lo, by simp [routing.ForwardRoute.impl.refusal, expiry_eq, he, hlo],
        by simpa [isClosed, hs'] using hlor⟩
  · exact ⟨some e, by simp [routing.ForwardRoute.impl.refusal, expiry_eq, he],
      by simp [CauseRefines, hx, hs']⟩

theorem ForwardRoute_refusal_total (ρ : routing.ForwardRoute) (c : carrier.OpaqueCarrier)
    (gate : routing.RouteGate) (wall : Option Std.U64) :
    ∃ o, routing.ForwardRoute.impl.refusal ρ c gate wall = ok o := by
  unfold routing.ForwardRoute.impl.refusal
  rw [expiry_eq]
  cases expiryModel c wall <;> cases gate <;> simp [limits_eq]

/-- Admission returns the checked placement exactly when the spec refuses nothing, and the
placement is the spec transfer plan; otherwise it returns the spec refusal cause. -/
theorem ForwardRoute_admit_spec (key : Uri → Std.U64)
    (ρ : routing.ForwardRoute) (r : Route) (hr : RouteMatches key ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c)
    (hk : key f.source = key r.source → f.source = r.source) (gate : routing.RouteGate)
    (wall : Option Std.U64) :
    ∃ v, routing.ForwardRoute.impl.admit ρ c gate wall = ok v ∧
      match v, refusal r (isClosed gate) (wall.map (·.val)) f with
      | .Ok p, none => PlacementMatches p (transfer r f)
      | .Err e, some why => absCause e = some why
      | _, _ => False := by
  obtain ⟨o, ho, hor⟩ := ForwardRoute_refusal_spec key ρ r hr f c hc hk gate wall
  unfold CauseRefines at hor
  rcases o with _ | e
  · rcases hs : refusal r (isClosed gate) (wall.map (·.val)) f with _ | why
    · refine ⟨.Ok (placementModel c ρ.descriptor.egress ρ.descriptor.loan_access
        ρ.descriptor.output_layout), by simp [routing.ForwardRoute.impl.admit, ho, placement_eq], ?_⟩
      simp only [hs]
      apply placement_refines key r f c hc _ _ _ hr.egress hr.access hr.outputLayout
      apply limits_none_metadata
      unfold refusal at hs
      split at hs
      · cases hs
      · split at hs
        · cases hs
        · exact hs
    · rw [hs] at hor; cases hor
  · rcases hs : refusal r (isClosed gate) (wall.map (·.val)) f with _ | why
    · rw [hs] at hor; cases hor
    · rw [hs] at hor
      simp only [Option.map_some, Option.some.injEq] at hor
      exact ⟨.Err e, by simp [routing.ForwardRoute.impl.admit, ho], by simp only [hs]; exact hor⟩

theorem ForwardRoute_admit_total (ρ : routing.ForwardRoute) (c : carrier.OpaqueCarrier)
    (gate : routing.RouteGate) (wall : Option Std.U64) :
    ∃ v, routing.ForwardRoute.impl.admit ρ c gate wall = ok v := by
  obtain ⟨o, ho⟩ := ForwardRoute_refusal_total ρ c gate wall
  unfold routing.ForwardRoute.impl.admit
  rw [ho]
  cases o <;> simp [placement_eq]

/-! ## Declared closures -/

theorem ForwardRoute_declares_spec (key : Uri → Std.U64) (ρ : routing.ForwardRoute) (r : Route)
    (hr : RouteMatches key ρ r) (cl : routing.RouteClosure) :
    routing.ForwardRoute.impl.declares ρ cl = ok (declared r (absClosure cl)) := by
  cases cl with
  | Disabled => rfl
  | Tripped m cond =>
    obtain ⟨m0, m1, hl, h0, h1⟩ := array2_index ρ.descriptor.monitors
    unfold routing.ForwardRoute.impl.declares declared
    simp only [h0, h1, bind_ok, absClosure, hr.monitors, monitorsOf, hl]
    have hm := m.hBounds
    by_cases hlt : m.val < ρ.descriptor.monitor_count.val
    · have : m < ρ.descriptor.monitor_count := by simp [UScalar.lt_equiv]; exact hlt
      simp only [this, ite_true]
      by_cases z : m.val = 0
      · have hz : m = 0#u8 := UScalar.eq_of_val_eq (by simpa using z)
        have hc : 0 < ρ.descriptor.monitor_count.val := by omega
        rcases hcnt : ρ.descriptor.monitor_count.val with _ | n
        · omega
        · by_cases hcm : m0 = cond <;> simp [hz, z, hcm, List.take_succ_cons]
      · by_cases o : m.val = 1
        · have ho : m = 1#u8 := UScalar.eq_of_val_eq (by simpa using o)
          have hz : m ≠ 0#u8 := by intro e; rw [e] at o; simp at o
          rcases hcnt : ρ.descriptor.monitor_count.val with _ | _ | n
          · omega
          · omega
          · by_cases hcm : m1 = cond <;> simp [hz, ho, o, hcm, List.take_succ_cons]
        · have hz : m ≠ 0#u8 := fun e => z (by rw [e]; rfl)
          have ho : m ≠ 1#u8 := fun e => o (by rw [e]; rfl)
          simp only [hz, ho, ite_false]
          have hge : 2 ≤ m.val := by omega
          have : ([m0.val, m1.val] : List Nat)[m.val]? = none := List.getElem?_eq_none (by simp; omega)
          simp [List.getElem?_take, this]
    · have : ¬ m < ρ.descriptor.monitor_count := by simp [UScalar.lt_equiv]; omega
      simp only [this, ite_false]
      simp [List.getElem?_take, hlt]

theorem ForwardRoute_declares_total (ρ : routing.ForwardRoute) (cl : routing.RouteClosure) :
    ∃ v, routing.ForwardRoute.impl.declares ρ cl = ok v := by
  cases cl with
  | Disabled => exact ⟨_, rfl⟩
  | Tripped m cond =>
    obtain ⟨m0, m1, _, h0, h1⟩ := array2_index ρ.descriptor.monitors
    unfold routing.ForwardRoute.impl.declares
    simp only [h0, h1, bind_ok]
    repeat' split
    all_goals exact ⟨_, rfl⟩

/-! ## Reverse reservation -/

theorem ReverseReservation_vacant_spec :
    ∃ v, routing.ReverseReservation.impl.vacant = ok v ∧ v.holder.map (·.val) = ({} : State).busy :=
  ⟨_, rfl, rfl⟩

theorem ReverseReservation_vacant_total : ∃ v, routing.ReverseReservation.impl.vacant = ok v :=
  ⟨_, rfl⟩

theorem ReverseReservation_owner_spec (v : routing.ReverseReservation) (s : State)
    (h : v.holder.map (·.val) = s.busy) :
    ∃ o, routing.ReverseReservation.impl.owner v = ok o ∧ o.map (·.val) = s.busy := ⟨_, rfl, h⟩

theorem ReverseReservation_owner_total (v : routing.ReverseReservation) :
    ∃ o, routing.ReverseReservation.impl.owner v = ok o := ⟨_, rfl⟩

/-- A claim succeeds exactly when the spec reservation is free (`attempts` requires
`busy.isNone`), and then records the occurrence as the reserved owner. -/
theorem ReverseReservation_claim_spec (v : routing.ReverseReservation) (s : State)
    (h : v.holder.map (·.val) = s.busy) (i : Std.U64) :
    ∃ res v', routing.ReverseReservation.impl.claim v i = ok (res, v') ∧
      (s.busy.isNone = true → res = .Ok () ∧ v'.holder.map (·.val) = some i.val) ∧
      (s.busy.isNone = false → res = .Err .Full ∧ v'.holder.map (·.val) = s.busy) := by
  unfold routing.ReverseReservation.impl.claim
  rcases hv : v.holder with _ | o
  · rw [hv] at h
    exact ⟨.Ok (), ⟨some i⟩, rfl, fun _ => ⟨rfl, rfl⟩, by simp [← h]⟩
  · rw [hv] at h
    exact ⟨.Err .Full, v, rfl, by simp [← h], fun _ => ⟨rfl, by simp [hv, h]⟩⟩

theorem ReverseReservation_claim_total (v : routing.ReverseReservation) (i : Std.U64) :
    ∃ x, routing.ReverseReservation.impl.claim v i = ok x := by
  unfold routing.ReverseReservation.impl.claim; cases v.holder <;> simp

/-- Release refines `Event.reverseDone`. -/
theorem ReverseReservation_release_spec (v : routing.ReverseReservation) (s : State)
    (h : v.holder.map (·.val) = s.busy) (i : Std.U64) :
    ∃ res v', routing.ReverseReservation.impl.release v i = ok (res, v') ∧
      v'.holder.map (·.val) = (if s.busy == some i.val then none else s.busy) ∧
      (res = .Ok () ↔ s.busy == some i.val) := by
  unfold routing.ReverseReservation.impl.release
  rcases hv : v.holder with _ | o
  · rw [hv] at h
    exact ⟨.Err .NothingPending, ⟨none⟩, rfl, by simp [← h], by simp [← h]⟩
  · rw [hv] at h
    by_cases ho : o = i
    · subst ho
      exact ⟨.Ok (), ⟨none⟩, by simp, by simp [← h], by simp [← h]⟩
    · have : ¬ o.val = i.val := fun e => ho (UScalar.eq_of_val_eq e)
      exact ⟨.Err .NothingPending, v, by simp [ho], by simp [hv, ← h, this],
        by simp [← h, this]⟩

theorem ReverseReservation_release_total (v : routing.ReverseReservation) (i : Std.U64) :
    ∃ x, routing.ReverseReservation.impl.release v i = ok x := by
  unfold routing.ReverseReservation.impl.release
  rcases v.holder with _ | o
  · simp
  · by_cases ho : o = i <;> simp [ho]

/-! ## Equality -/

theorem RouteGate_eq_spec (a b : routing.RouteGate) :
    ∃ v, routing.RouteGate.Insts.CoreCmpPartialEqRouteGate.eq a b = ok v ∧ (v = true ↔ a = b) := by
  cases a <;> cases b <;> simp [routing.RouteGate.Insts.CoreCmpPartialEqRouteGate.eq]

theorem RouteClosure_eq_spec (a b : routing.RouteClosure) :
    ∃ v, routing.RouteClosure.Insts.CoreCmpPartialEqRouteClosure.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  cases a with
  | Disabled => cases b <;> simp [routing.RouteClosure.Insts.CoreCmpPartialEqRouteClosure.eq]
  | Tripped m c =>
    cases b with
    | Disabled => simp [routing.RouteClosure.Insts.CoreCmpPartialEqRouteClosure.eq]
    | Tripped m' c' =>
      by_cases hm : m' = m <;> by_cases hc : c' = c <;>
        simp [routing.RouteClosure.Insts.CoreCmpPartialEqRouteClosure.eq, hm, hc, eq_comm]
      all_goals first
        | (exact fun e => hc (UScalar.eq_of_val_eq e).symm)
        | (exact fun e => hm (UScalar.eq_of_val_eq e).symm)
        | (exact fun _ e => hc (UScalar.eq_of_val_eq e).symm)

end UpStreamerCoreProofs
