-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Carrier

/-!
# Refinement of `up_streamer_core::forwarding` and `RetryCodes` against `Streamer.lean`

Retry sets, the retry and post-failure decisions, eviction causes, attempt plans, counter
buckets and saturating tallies agree with `failed`, `postFailure`, `victimCause`, `attempt`,
`bucket` and `Tally.bump`.
-/

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore

namespace UpStreamerCoreProofs

/-! ## Retry sets -/

theorem code_bit_eq (c : up_core.status.UCode) : config.code_bit c = ok (bitOf c) := by
  cases c <;> rfl

/-- Distinct codes have disjoint, nonzero bits. -/
theorem bitOf_and (a c : up_core.status.UCode) :
    (bitOf a).bv &&& (bitOf c).bv = if a = c then (bitOf c).bv else 0#32 := by
  cases a <;> cases c <;> rfl

theorem bitOf_ne_zero (c : up_core.status.UCode) : (bitOf c).bv ≠ 0#32 := by
  cases c <;> decide

theorem holdsCode_iff (rc : config.RetryCodes) (c : up_core.status.UCode) :
    holdsCode rc c = true ↔ rc.members.bv &&& (bitOf c).bv ≠ 0#32 := by
  unfold holdsCode
  rw [bne_iff_ne, not_iff_not]
  constructor
  · intro h; exact congrArg UScalar.bv h
  · intro h; exact UScalar.eq_of_val_eq (congrArg BitVec.toNat h)

theorem holdsCode_empty (c : up_core.status.UCode) : holdsCode ⟨0#u32⟩ c = false := by
  cases c <;> rfl

theorem holdsCode_including (rc : config.RetryCodes) (a c : up_core.status.UCode) :
    holdsCode ⟨rc.members ||| bitOf a⟩ c = (decide (a = c) || holdsCode rc c) := by
  rw [Bool.eq_iff_iff, holdsCode_iff, Bool.or_eq_true, holdsCode_iff, decide_eq_true_eq]
  show (rc.members.bv ||| (bitOf a).bv) &&& (bitOf c).bv ≠ 0#32 ↔ _
  rw [BitVec.and_or_distrib_right, bitOf_and, ne_eq, BitVec.or_eq_zero_iff]
  by_cases h : a = c
  · simp [h, bitOf_ne_zero]
  · simp [h]

theorem RetryCodes_contains_eq (rc : config.RetryCodes) (c : up_core.status.UCode) :
    config.RetryCodes.impl.contains rc c = ok (holdsCode rc c) := by
  simp [config.RetryCodes.impl.contains, code_bit_eq, lift, holdsCode]

/-- `contains` is membership in the spec code list the set describes. -/
theorem RetryCodes_contains_spec (rc : config.RetryCodes) (l : List UCode) (h : CodesMatch rc l)
    (c : up_core.status.UCode) :
    config.RetryCodes.impl.contains rc c =
      ok (l.any (fun x => decide (UCode.toNat x = (absCode c).toNat))) := by
  rw [RetryCodes_contains_eq, h c]
  congr 2
  funext x
  rw [decide_eq_decide]
  exact ⟨fun e => by rw [e], fun e => by
    generalize absCode c = d at e
    cases x <;> cases d <;> first | rfl | (simp [UCode.toNat] at e)⟩

/-- The empty set describes the empty spec list. -/
theorem RetryCodes_new_spec :
    ∃ rc, config.RetryCodes.impl.new = ok rc ∧ CodesMatch rc ([] : List UCode) :=
  ⟨_, rfl, fun c => holdsCode_empty c⟩

/-- `including` adds exactly its code to the spec list. -/
theorem RetryCodes_including_spec (rc : config.RetryCodes) (l : List UCode) (h : CodesMatch rc l)
    (a : up_core.status.UCode) :
    ∃ rc', config.RetryCodes.impl.including rc a = ok rc' ∧ CodesMatch rc' (absCode a :: l) := by
  refine ⟨_, by simp [config.RetryCodes.impl.including, code_bit_eq, lift]; rfl, fun c => ?_⟩
  rw [holdsCode_including, h c, List.any_cons]
  congr 1
  rw [decide_eq_decide]
  exact ⟨fun e => by rw [e], fun e => absCode_inj e⟩

/-! ## Retry and post-failure decisions -/

variable {M E : Std.Usize}

theorem retry_disposition_eq (ρ : routing.ForwardRoute M E) (x : forwarding.FailedSubmit) :
    forwarding.retry_disposition ρ x =
      ok (if holdsCode ρ.descriptor.retry.transient x.status.refused_code &&
            holdsCode ρ.descriptor.retry.eligible x.status.refused_code && decide (0 < x.fuel.val) then
          if x.has_room then .Retain else .Discard (.RetentionFull x.status)
        else .Discard (.Failed x.status)) := by
  unfold forwarding.retry_disposition
  simp only [routing.ForwardRoute.impl.transient, routing.ForwardRoute.impl.eligible, bind_ok,
    RetryCodes_contains_eq, up_core.status.RefusalCode.impl.code]
  cases holdsCode ρ.descriptor.retry.transient x.status.refused_code <;>
    cases holdsCode ρ.descriptor.retry.eligible x.status.refused_code <;>
    by_cases hf : 0 < x.fuel.val <;> cases x.has_room <;>
    simp [hf, UScalar.lt_equiv]

theorem retry_disposition_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) (x : forwarding.FailedSubmit) :
    ∃ d, forwarding.retry_disposition ρ x = ok d ∧
      absDisposition d = failed r (absStatus x.status) x.has_room x.fuel.val := by
  refine ⟨_, retry_disposition_eq ρ x, ?_⟩
  unfold failed
  rw [hr.transient, hr.eligible]
  unfold absStatus
  generalize r.transient.any (fun y => decide (y = absCode x.status.refused_code)) = t
  generalize r.eligible.any (fun y => decide (y = absCode x.status.refused_code)) = e
  by_cases hf : 0 < x.fuel.val <;> cases t <;> cases e <;> cases x.has_room <;>
    simp [hf, absDisposition, absCause, absStatus]

theorem retry_disposition_flag_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) (x : forwarding.FailedSubmit) (fuel : Nat)
    (hfuel : decide (0 < fuel) = decide (0 < x.fuel.val)) :
    ∃ d, forwarding.retry_disposition ρ x = ok d ∧
      absDisposition d = failed r (absStatus x.status) x.has_room fuel := by
  obtain ⟨d, hd, had⟩ := retry_disposition_spec ρ r hr x
  refine ⟨d, hd, ?_⟩
  rw [had]
  unfold failed
  simp only [gt_iff_lt, hfuel]

theorem failure_disposition_flag_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) (f : Frame) (c : carrier.OpaqueCarrier)
    (hc : CarrierMatches r f c) (t : Ticket) (ht : t.frame = f)
    (x : forwarding.FailedSubmit) (hfuel : decide (0 < t.fuel) = decide (0 < x.fuel.val))
    (gate : routing.RouteGate) (wall : Option Std.U64) :
    ∃ d, forwarding.failure_disposition ρ c gate wall x = ok d ∧
      absDisposition d =
        postFailure r (isClosed gate) t (wall.map (·.val)) (absStatus x.status) x.has_room := by
  have hx := expiry_refines r f c hc wall
  unfold postFailure forwarding.failure_disposition
  rw [ht, ← hx, expiry_eq]
  rcases expiryModel c wall with _ | e
  · cases gate with
    | Closed => exact ⟨.Discard (.GatedFailed x.status), by simp, rfl⟩
    | Open =>
      obtain ⟨d, hd, had⟩ := retry_disposition_flag_spec ρ r hr x t.fuel hfuel
      exact ⟨d, by simp [hd], by simp [refusalOf, isClosed, had]⟩
  · exact ⟨.Discard e, by simp, rfl⟩

theorem failure_disposition_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) (f : Frame) (c : carrier.OpaqueCarrier)
    (hc : CarrierMatches r f c) (t : Ticket) (ht : t.frame = f)
    (x : forwarding.FailedSubmit) (hfuel : t.fuel = x.fuel.val) (gate : routing.RouteGate)
    (wall : Option Std.U64) :
    ∃ d, forwarding.failure_disposition ρ c gate wall x = ok d ∧
      absDisposition d =
        postFailure r (isClosed gate) t (wall.map (·.val)) (absStatus x.status) x.has_room :=
  failure_disposition_flag_spec ρ r hr f c hc t ht x (by rw [hfuel]) gate wall

theorem victim_cause_spec (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) (s : State) (x : Nat)
    (vt : Ticket) (hp : s.pending x = some vt) (hf : vt.frame = f) (gate : routing.RouteGate)
    (hg : s.gate.isSome = isClosed gate) (wall : Option Std.U64) :
    ∃ e, forwarding.victim_cause c gate wall = ok e ∧
      absCause e = victimCause s x (wall.map (·.val)) := by
  have hx := expiry_refines r f c hc wall
  unfold victimCause forwarding.victim_cause
  simp only [hp, hf, hg]
  rw [← hx, expiry_eq]
  rcases expiryModel c wall with _ | e
  · cases gate
    · exact ⟨.Full, by simp, rfl⟩
    · exact ⟨.Gated, by simp, rfl⟩
  · exact ⟨e, by simp, rfl⟩

/-! ## Attempt plans and transport reports -/

theorem ForwardAttempt_plan_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) (b : carrier.CarrierBody) (f : Frame)
    (hb : BodyMatches b f.payload) (ordinal : Std.U64) (n : Std.U32) :
    ∃ a, forwarding.ForwardAttempt.impl.plan ρ ordinal n b = ok a ∧
      a.loan.map (fun k => (k.route.val, k.ordinal.val, k.attempt.val)) =
        (attempt r ordinal.val f n.val).slot ∧
      a.copies.val = (attempt r ordinal.val f n.val).copies := by
  unfold forwarding.ForwardAttempt.impl.plan attempt
  simp only [routing.ForwardRoute.impl.egress, routing.ForwardRoute.impl.id, bind_ok,
    CarrierBody_is_present_spec b f.payload hb, ← hr.egress, ← hr.id]
  generalize f.payload = p at hb ⊢
  cases ρ.descriptor.path.egress <;> cases hb <;> simp [absLeg]

/-- Rust transport report to spec return. -/
def absReport : forwarding.ForwardReport → Return
  | .Success => .success
  | .Failure s => .failure (absStatus s)
  | .AckLost => .ackLost

/-- `RefusalCode::from_code` refuses exactly the success code. -/
theorem from_code_eq (c : up_core.status.UCode) :
    up_core.status.RefusalCode.impl.from_code c =
      ok (match c with | .Ok => none | _ => some ⟨c⟩) := by
  cases c <;> simp [up_core.status.RefusalCode.impl.from_code, up_core.status.UCode.impl.is_ok]

theorem ForwardReport_failure_status_spec (rep : forwarding.ForwardReport) (ret : Return)
    (h : absReport rep = ret) :
    ∃ o, forwarding.ForwardReport.impl.failure_status rep = ok o ∧
      o.map absStatus = ret.failureStatus := by
  subst h
  cases rep <;> exact ⟨_, by simp [forwarding.ForwardReport.impl.failure_status, from_code_eq]; rfl, rfl⟩

/-! ## Counter buckets -/

theorem ForwardError_bucket_spec (e : forwarding.ForwardError) :
    ∃ e', forwarding.ForwardError.impl.bucket e = ok e' ∧ absCause e' = bucket (absCause e) := by
  cases e <;> exact ⟨_, by simp [forwarding.ForwardError.impl.bucket, from_code_eq]; rfl, rfl⟩

/-! ## Saturating tallies and loss counters -/

/-- Spec tally denoted by a Rust tally. -/
def absTally (t : forwarding.LossTally) : Tally :=
  ⟨t.total.val != 0 || t.saturated, UInt32.ofNat t.total.val, t.saturated⟩

/-- Model of `bumped`. -/
def bumpModel (t : forwarding.LossTally) : forwarding.LossTally :=
  if t.total.val = 4294967295 then { t with saturated := true }
  else { t with total := core.num.U32.saturating_add t.total 1#u32 }

theorem bumped_eq (t : forwarding.LossTally) :
    forwarding.LossTally.impl.bumped t = ok (bumpModel t) := by
  unfold forwarding.LossTally.impl.bumped bumpModel
  have hm : forwarding.TALLY_MAX.val = 4294967295 := by unfold forwarding.TALLY_MAX; rfl
  by_cases h : t.total.val = 4294967295
  · have : t.total = forwarding.TALLY_MAX := UScalar.eq_of_val_eq (by rw [h, hm])
    rw [ite_eq_left this, ite_eq_left h]
  · have hne : t.total ≠ forwarding.TALLY_MAX := fun e => h (by rw [e, hm])
    rw [ite_eq_right hne, ite_eq_right h]
    simp only [lift, bind_ok]

theorem uint32_ofNat_succ (n : Nat) (h : n < 4294967295) :
    UInt32.ofNat (n + 1) = UInt32.ofNat n + 1 := by
  have hs : UInt32.size = 4294967296 := rfl
  apply UInt32.toNat_inj.mp
  rw [UInt32.toNat_ofNat_of_lt' (by rw [hs]; omega), UInt32.toNat_add,
    UInt32.toNat_ofNat_of_lt' (by rw [hs]; omega)]
  simp only [UInt32.toNat_one]
  omega

theorem LossTally_bump_refines (t : forwarding.LossTally) :
    absTally (bumpModel t) = (absTally t).bump := by
  unfold absTally bumpModel Tally.bump
  have hb := t.total.hBounds
  simp only [UScalarTy.numBits] at hb
  by_cases h : t.total.val = 4294967295
  · simp [h]
  · have hlt : t.total.val < 4294967295 := by omega
    have hc : (UInt32.ofNat t.total.val == 0xffffffff) = false := by
      simp only [beq_eq_false_iff_ne, ne_eq]
      intro e
      have := congrArg UInt32.toNat e
      rw [UInt32.toNat_ofNat_of_lt' (by omega)] at this
      exact h this
    have h1 : (1#u32 : Std.U32).val = 1 := rfl
    have hs := u32_saturating_add_exact t.total 1#u32 (by rw [h1]; omega)
    rw [h1] at hs
    have hcount := uint32_ofNat_succ t.total.val hlt
    simp only [h, ite_false, hc, Bool.false_eq_true, hs, hcount]
    simp

/-- Counter slot of each cause: one per refusal bucket, all send failures shared. -/
def bucketKey : forwarding.ForwardError → Nat
  | .Malformed => 0 | .Expired => 1 | .ClockUnreadable => 2 | .Gated => 3
  | .Unreserved => 4 | .LoanRejected => 5 | .MetadataUnsupported => 6
  | .EncodingDenied _ => 7 | .PayloadTooLarge => 8 | .TokenTooLong => 9
  | .EnvelopeUnrepresentable => 10 | .RouteUnauthorized => 11 | .Full => 12
  | .Failed _ => 13 | .RetentionFull _ => 13 | .GatedFailed _ => 13

/-- Whether the counters bind their encoding-denial cell to filter `f` (model of `binds`). -/
def bindsM (lc : forwarding.LossCounters) (f : Std.U32) : Bool :=
  match lc.filter with
  | some b => decide (b = f)
  | none => false

theorem binds_eq (lc : forwarding.LossCounters) (f : Std.U32) :
    forwarding.LossCounters.impl.binds lc f = ok (bindsM lc f) := by
  unfold forwarding.LossCounters.impl.binds bindsM
  rcases lc.filter with _ | b
  · rfl
  · by_cases h : b = f <;> simp [h]

/-- Counter cell of a cause: the bucket of a loss in the counters' domain, `none` for a denial by
a filter the counters are not bound to. -/
def cellOf (lc : forwarding.LossCounters) : forwarding.ForwardError → Option Nat
  | .EncodingDenied f => if bindsM lc f then some 7 else none
  | e => some (bucketKey e)

/-- `covers` reports the counters' domain. -/
theorem LossCounters_covers_spec (lc : forwarding.LossCounters) (e : forwarding.ForwardError) :
    forwarding.LossCounters.impl.covers lc e = ok (cellOf lc e).isSome := by
  cases e <;> try rfl
  rename_i f
  simp only [forwarding.LossCounters.impl.covers, binds_eq, cellOf]
  cases bindsM lc f <;> rfl

/-- Model of `tally`: a cause outside the domain reads as the zero tally. -/
def tallyModel (lc : forwarding.LossCounters) : forwarding.ForwardError → forwarding.LossTally
  | .Malformed => lc.malformed | .Expired => lc.expired | .ClockUnreadable => lc.clock
  | .Gated => lc.gated | .Unreserved => lc.unreserved | .LoanRejected => lc.loan
  | .MetadataUnsupported => lc.metadata
  | .EncodingDenied f => if bindsM lc f then lc.encoding else ⟨0#u32, false⟩
  | .PayloadTooLarge => lc.payload | .TokenTooLong => lc.token
  | .EnvelopeUnrepresentable => lc.envelope | .RouteUnauthorized => lc.unauthorized
  | .Full => lc.full | .Failed _ => lc.failed | .RetentionFull _ => lc.failed
  | .GatedFailed _ => lc.failed

theorem tally_eq (lc : forwarding.LossCounters) (e : forwarding.ForwardError) :
    forwarding.LossCounters.impl.tally lc e = ok (tallyModel lc e) := by
  cases e <;> simp [forwarding.LossCounters.impl.tally, forwarding.LossCounters.impl.tally_ingress,
    forwarding.LossCounters.impl.tally_admission, forwarding.LossCounters.impl.tally_content,
    forwarding.LossCounters.impl.tally_envelope, forwarding.LossCounters.impl.tally_send,
    tallyModel, binds_eq, global_simps]
  split <;> simp

/-- A cause outside the counters' domain reads as zero, without overflow. -/
theorem tallyModel_outside (lc : forwarding.LossCounters) (e : forwarding.ForwardError)
    (h : cellOf lc e = none) : tallyModel lc e = ⟨0#u32, false⟩ := by
  cases e <;> simp_all [cellOf, tallyModel]

/-- `record` bumps exactly the cell of `cause` when it lies in the domain and reports it;
otherwise it changes nothing and reports `false`. The bound filter never changes. -/
theorem LossCounters_record_model (lc : forwarding.LossCounters) (e : forwarding.ForwardError) :
    ∃ b lc', forwarding.LossCounters.impl.record lc e = ok (b, lc') ∧
      b = (cellOf lc e).isSome ∧ lc'.filter = lc.filter ∧
      ∀ e', tallyModel lc' e' =
        if (cellOf lc e).isSome ∧ cellOf lc e' = cellOf lc e then bumpModel (tallyModel lc e')
        else tallyModel lc e' := by
  cases e
  case EncodingDenied f =>
    cases hb : bindsM lc f
    · refine ⟨false, lc, ?_, by simp [cellOf, hb], rfl, ?_⟩
      · simp [forwarding.LossCounters.impl.record, forwarding.LossCounters.impl.record_ingress,
          forwarding.LossCounters.impl.record_admission, forwarding.LossCounters.impl.record_content,
          forwarding.LossCounters.impl.record_envelope, forwarding.LossCounters.impl.record_send,
          binds_eq, hb]
      intro e'; simp [cellOf, hb]
    · refine ⟨true, { lc with encoding := bumpModel lc.encoding }, ?_, by simp [cellOf, hb], rfl, ?_⟩
      · simp [forwarding.LossCounters.impl.record, forwarding.LossCounters.impl.record_ingress,
          forwarding.LossCounters.impl.record_admission, forwarding.LossCounters.impl.record_content,
          forwarding.LossCounters.impl.record_envelope, forwarding.LossCounters.impl.record_send,
          binds_eq, bumped_eq, hb]
      intro e'
      have hb' := hb
      unfold bindsM at hb'
      rcases hf : lc.filter with _ | x <;> rw [hf] at hb' <;> simp at hb'
      subst hb'
      cases e' <;> simp [tallyModel, cellOf, bucketKey, bindsM, hf]
      rename_i g
      by_cases hg : x = g <;> simp [hg]
  all_goals
    simp only [forwarding.LossCounters.impl.record, forwarding.LossCounters.impl.record_ingress,
      forwarding.LossCounters.impl.record_admission, forwarding.LossCounters.impl.record_content,
      forwarding.LossCounters.impl.record_envelope, forwarding.LossCounters.impl.record_send,
      bumped_eq, bind_ok]
    refine ⟨_, _, rfl, rfl, rfl, ?_⟩
    intro e'
    rcases hf : lc.filter with _ | x <;> cases e' <;>
      simp [tallyModel, cellOf, bucketKey, bindsM, hf]

/-- `record` refines the spec's `Tally.bump` on exactly the cell of `cause` (when in the domain,
which it reports); every other cell, and every cause outside the domain, is unchanged. -/
theorem LossCounters_record_spec (lc : forwarding.LossCounters) (e : forwarding.ForwardError) :
    ∃ b lc', forwarding.LossCounters.impl.record lc e = ok (b, lc') ∧
      b = (cellOf lc e).isSome ∧ lc'.filter = lc.filter ∧
      (∀ e', tallyModel lc' e' =
        if (cellOf lc e).isSome ∧ cellOf lc e' = cellOf lc e then bumpModel (tallyModel lc e')
        else tallyModel lc e') ∧
      ∀ e', absTally (tallyModel lc' e') =
        if (cellOf lc e).isSome ∧ cellOf lc e' = cellOf lc e then (absTally (tallyModel lc e')).bump
        else absTally (tallyModel lc e') := by
  obtain ⟨b, lc', h, hb, hf, ht⟩ := LossCounters_record_model lc e
  refine ⟨b, lc', h, hb, hf, ht, fun e' => ?_⟩
  rw [ht e']
  split
  · exact LossTally_bump_refines _
  · rfl

/-- Counter slot of each spec cause. -/
def causeKey : Cause → Nat
  | .malformed => 0 | .expired => 1 | .clock => 2 | .gated => 3 | .unreserved => 4
  | .native => 5 | .metadata => 6 | .encoding _ => 7 | .payload => 8 | .token => 9
  | .envelope => 10 | .routeUnauthorized => 11 | .full => 12 | .failed _ => 13
  | .retentionFull _ => 13 | .gatedFailed _ => 13

theorem bucketKey_eq (e : forwarding.ForwardError) : bucketKey e = causeKey (absCause e) := by
  cases e <;> rfl

theorem causeKey_bucket (c c' : Cause)
    (hfilter : ∀ a b, c = .encoding a → c' = .encoding b → a = b) :
    causeKey c = causeKey c' ↔ bucket c = bucket c' := by
  cases c <;> cases c' <;> simp [causeKey, bucket]
  exact hfilter _ _ rfl rfl

/-- In the domain the cell is the bucket slot. -/
theorem cellOf_some (lc : forwarding.LossCounters) (e : forwarding.ForwardError)
    (h : (cellOf lc e).isSome) : cellOf lc e = some (bucketKey e) := by
  cases e <;> simp_all [cellOf, bucketKey]

/-- Two causes in the counters' domain share a cell exactly when the spec counts them in one
bucket. The encoding cell belongs to one filter identity, so a denial by a different filter is
never in the same cell: no filter-identity premise is needed. -/
theorem cellOf_refines (lc : forwarding.LossCounters) (e e' : forwarding.ForwardError)
    (hd : (cellOf lc e).isSome) (hd' : (cellOf lc e').isSome) :
    cellOf lc e = cellOf lc e' ↔ bucket (absCause e) = bucket (absCause e') := by
  rw [cellOf_some lc e hd, cellOf_some lc e' hd', Option.some.injEq, bucketKey_eq e,
    bucketKey_eq e']
  apply causeKey_bucket
  intro a b ha hb
  cases e <;> simp [absCause] at ha
  cases e' <;> simp [absCause] at hb
  rename_i f g
  simp only [cellOf, bindsM] at hd hd'
  rcases hf : lc.filter with _ | x <;> simp [hf] at hd hd'
  rw [← ha, ← hb, ← hd, ← hd']

theorem LossCounters_new_spec (f : Option Std.U32) :
    ∃ lc, forwarding.LossCounters.impl.new f = ok lc ∧ lc.filter = f ∧
      ∀ e, absTally (tallyModel lc e) = {} := by
  refine ⟨_, rfl, rfl, ?_⟩
  intro e; cases e <;> simp [tallyModel, absTally, global_simps]

theorem LossCounters_default_spec :
    ∃ lc, forwarding.LossCounters.Insts.CoreDefaultDefault.default = ok lc ∧
      lc.filter = none ∧ ∀ e, absTally (tallyModel lc e) = {} := by
  obtain ⟨lc, h, hf, hz⟩ := LossCounters_new_spec none
  exact ⟨lc, by simpa [forwarding.LossCounters.Insts.CoreDefaultDefault.default] using h, hf, hz⟩

theorem LossCounters_count_spec (lc : forwarding.LossCounters) (e : forwarding.ForwardError) :
    ∃ n, forwarding.LossCounters.impl.count lc e = ok n ∧
      UInt32.ofNat n.val = (absTally (tallyModel lc e)).count := by
  exact ⟨_, by simp [forwarding.LossCounters.impl.count, tally_eq], rfl⟩

theorem LossCounters_has_overflowed_spec (lc : forwarding.LossCounters)
    (e : forwarding.ForwardError) :
    ∃ b, forwarding.LossCounters.impl.has_overflowed lc e = ok b ∧
      b = (absTally (tallyModel lc e)).overflow := by
  exact ⟨(tallyModel lc e).saturated, by simp [forwarding.LossCounters.impl.has_overflowed, tally_eq], rfl⟩

/-- A denial by a filter the counters are not bound to reads zero and has not overflowed, before
and after recording any cause: another identity never inherits the encoding count or its
overflow bit. -/
theorem LossCounters_foreign_filter (lc : forwarding.LossCounters) (g : Std.U32)
    (h : bindsM lc g = false) (e : forwarding.ForwardError) :
    ∃ b lc', forwarding.LossCounters.impl.record lc e = ok (b, lc') ∧
      forwarding.LossCounters.impl.count lc' (.EncodingDenied g) = ok 0#u32 ∧
      forwarding.LossCounters.impl.has_overflowed lc' (.EncodingDenied g) = ok false := by
  obtain ⟨b, lc', hr, _, hf, _⟩ := LossCounters_record_spec lc e
  have hb : bindsM lc' g = false := by unfold bindsM at h ⊢; rw [hf]; exact h
  refine ⟨b, lc', hr, ?_, ?_⟩
  · simp [forwarding.LossCounters.impl.count, tally_eq, tallyModel, hb]
  · simp [forwarding.LossCounters.impl.has_overflowed, tally_eq, tallyModel, hb]

/-! ## Equality -/

/-- Declaration position of a cause. -/
def codeOf : forwarding.ForwardError → Nat
  | .Malformed => 0 | .Expired => 1 | .ClockUnreadable => 2 | .Gated => 3
  | .Unreserved => 4 | .LoanRejected => 5 | .MetadataUnsupported => 6
  | .EncodingDenied _ => 7 | .PayloadTooLarge => 8 | .TokenTooLong => 9
  | .EnvelopeUnrepresentable => 10 | .RouteUnauthorized => 11 | .Full => 12
  | .Failed _ => 13 | .RetentionFull _ => 14 | .GatedFailed _ => 15

/-- Field carried by a cause. -/
def detailOf : forwarding.ForwardError → Nat
  | .EncodingDenied f => f.val | .Failed s => (bitOf s.refused_code).val
  | .RetentionFull s => (bitOf s.refused_code).val
  | .GatedFailed s => (bitOf s.refused_code).val | _ => 0

theorem variant_code_spec (e : forwarding.ForwardError) :
    ∃ c, forwarding.ForwardError.impl.variant_code e = ok c ∧ c.val = codeOf e := by
  cases e <;> exact ⟨_, rfl, rfl⟩

theorem detail_spec (e : forwarding.ForwardError) :
    ∃ d, forwarding.ForwardError.impl.detail e = ok d ∧ d.val = detailOf e := by
  cases e <;> simp [forwarding.ForwardError.impl.detail,
    forwarding.ForwardError.impl.status_detail, up_core.status.RefusalCode.impl.code,
    code_bit_eq, detailOf]

theorem bitOf_inj {a b : up_core.status.RefusalCode}
    (h : (bitOf a.refused_code).val = (bitOf b.refused_code).val) : a = b := by
  obtain ⟨a⟩ := a; obtain ⟨b⟩ := b
  cases a <;> cases b <;> first | rfl | (simp [bitOf] at h)

theorem ForwardError_ext (a b : forwarding.ForwardError) :
    a = b ↔ codeOf a = codeOf b ∧ detailOf a = detailOf b := by
  constructor
  · rintro rfl; exact ⟨rfl, rfl⟩
  · rintro ⟨hc, hd⟩
    cases a <;> cases b <;> first
      | rfl
      | (simp [codeOf] at hc; done)
      | (simp only [detailOf] at hd; rw [UScalar.eq_of_val_eq hd])
      | (simp only [detailOf] at hd; rw [bitOf_inj hd])

theorem ForwardError_eq_spec (a b : forwarding.ForwardError) :
    ∃ v, forwarding.ForwardError.Insts.CoreCmpPartialEqForwardError.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  obtain ⟨ca, hca, vca⟩ := variant_code_spec a
  obtain ⟨cb, hcb, vcb⟩ := variant_code_spec b
  obtain ⟨da, hda, vda⟩ := detail_spec a
  obtain ⟨db, hdb, vdb⟩ := detail_spec b
  rw [ForwardError_ext]
  unfold forwarding.ForwardError.Insts.CoreCmpPartialEqForwardError.eq
  simp only [hca, hcb, hda, hdb, bind_ok]
  by_cases hc : ca = cb
  · refine ⟨decide (da = db), by simp [hc], ?_⟩
    have := congrArg UScalar.val hc
    simp [← vca, ← vcb, ← vda, ← vdb, this]
  · refine ⟨false, by simp [hc], ?_⟩
    have : ca.val ≠ cb.val := fun e => hc (UScalar.eq_of_val_eq e)
    simp only [Bool.false_eq_true, false_iff, not_and]
    intro e; exact absurd (by rw [vca, vcb, e]) this

theorem ForwardDisposition_eq_spec (a b : forwarding.ForwardDisposition) :
    ∃ v, forwarding.ForwardDisposition.Insts.CoreCmpPartialEqForwardDisposition.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  cases a with
  | Retain => cases b <;> simp [forwarding.ForwardDisposition.Insts.CoreCmpPartialEqForwardDisposition.eq]
  | Discard x =>
    cases b with
    | Retain => simp [forwarding.ForwardDisposition.Insts.CoreCmpPartialEqForwardDisposition.eq]
    | Discard y =>
      obtain ⟨v, hv, hiff⟩ := ForwardError_eq_spec y x
      refine ⟨v, ?_, ?_⟩
      · simp [forwarding.ForwardDisposition.Insts.CoreCmpPartialEqForwardDisposition.eq, hv]
        cases v <;> rfl
      · rw [hiff]; constructor <;> intro h <;> simp_all

theorem SettlementState_eq_spec (a b : forwarding.SettlementState) :
    ∃ v, forwarding.SettlementState.Insts.CoreCmpPartialEqSettlementState.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  cases a <;> cases b <;> simp [forwarding.SettlementState.Insts.CoreCmpPartialEqSettlementState.eq]

end UpStreamerCoreProofs
