-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Carrier

/-!
# Refinement of `up_streamer_core::forwarding` and `RetryCodes` against `Streamer.lean`

Retry sets, the retry and post-failure decisions, eviction causes, attempt plans, counter
buckets and saturating tallies agree with `failed`, `postFailure`, `victimCause`, `attempt`,
`bucket` and `Tally.bump`.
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

/-! ## Status codes and retry sets -/

theorem UCode_toNat_inj {a b : UCode} (h : a.toNat = b.toNat) : a = b := by
  have ha := (ofNat?_eq_some a.toNat a).mpr rfl
  have hb := (ofNat?_eq_some b.toNat b).mpr rfl
  rw [h] at ha
  rw [ha] at hb
  exact Option.some.inj hb

theorem any_codes (l : List Std.U8) (c : UCode) :
    (l.filterMap fun s => UCode.ofNat? s.val).any (fun x => decide (x = c)) =
      l.any (fun s => decide (s.val = c.toNat)) := by
  induction l with
  | nil => rfl
  | cons x xs ih =>
    simp only [List.filterMap_cons, List.any_cons]
    cases h : UCode.ofNat? x.val with
    | none =>
      have : x.val ≠ c.toNat := by
        intro he; rw [he, (ofNat?_eq_some _ c).mpr rfl] at h; cases h
      simp [ih, this]
    | some d =>
      have hx := (ofNat?_eq_some _ _).mp h
      have : (d = c) ↔ (x.val = c.toNat) :=
        ⟨fun e => by rw [hx, e], fun e => UCode_toNat_inj (by rw [← hx, e])⟩
      simp [ih, this]

theorem absStatus_bound (s : Std.U8) (c : UCode) (h : absStatus s = some c) :
    s.val = c.toNat ∧ s.val ≤ 16 := by
  have hs := (ofNat?_eq_some _ _).mp h
  refine ⟨hs, ?_⟩
  rw [hs]; cases c <;> decide

theorem RetryCodes_contains_eq (rc : config.RetryCodes) (s : Std.U8) :
    config.RetryCodes.impl.contains rc s =
      ok (decide (s.val ≤ 16) && rc.codes.val.any (fun x => decide (x.val = s.val))) := by
  obtain ⟨a, b, c, d, hl, h0, h1, h2, h3⟩ := array4_index rc.codes
  unfold config.RetryCodes.impl.contains
  simp only [h0, h1, h2, h3, bind_ok, hl, global_simps, UScalar.le_equiv]
  by_cases hs : s.val ≤ 16
  · have e : ∀ x : Std.U8, (x = s) ↔ (x.val = s.val) :=
      fun x => ⟨fun h => by rw [h], fun h => UScalar.eq_of_val_eq h⟩
    by_cases ha : a = s <;> by_cases hb : b = s <;> by_cases hc : c = s <;>
      simp_all [List.any_cons]
  · simp [hs]

theorem ofNat?_isSome : ∀ n, n < 17 → (UCode.ofNat? n).isSome = true := by decide

theorem RetryCodes_contains_spec (rc : config.RetryCodes) (s : Std.U8) :
    config.RetryCodes.impl.contains rc s =
      ok (match absStatus s with
        | none => false
        | some c => (codesOf rc).any (fun x => decide (x = c))) := by
  rw [RetryCodes_contains_eq]
  cases h : absStatus s with
  | none =>
    have : ¬ s.val ≤ 16 := by
      intro hle
      have hsome := ofNat?_isSome s.val (by omega)
      unfold absStatus at h
      rw [h] at hsome; cases hsome
    simp [this]
  | some c =>
    obtain ⟨hs, hle⟩ := absStatus_bound s c h
    have hc16 : c.toNat ≤ 16 := hs ▸ hle
    simp only [codesOf, any_codes, hle, decide_true, Bool.true_and, hs, hc16]

theorem RetryCodes_contains_total (rc : config.RetryCodes) (s : Std.U8) :
    ∃ v, config.RetryCodes.impl.contains rc s = ok v := ⟨_, RetryCodes_contains_eq rc s⟩

theorem RetryCodes_new_spec (codes : Array Std.U8 4#usize) :
    ∃ rc, config.RetryCodes.impl.new codes = ok rc ∧
      codesOf rc = codes.val.filterMap (fun s => UCode.ofNat? s.val) := ⟨_, rfl, rfl⟩

theorem RetryCodes_new_total (codes : Array Std.U8 4#usize) :
    ∃ rc, config.RetryCodes.impl.new codes = ok rc := ⟨_, rfl⟩

/-! ## Retry and post-failure decisions -/

theorem retry_disposition_spec (key : Uri → Std.U64) (ρ : routing.ForwardRoute) (r : Route)
    (hr : RouteMatches key ρ r) (s : Std.U8) (c : UCode) (hs : absStatus s = some c)
    (room : Bool) (fuel : Std.U8) :
    ∃ d, forwarding.retry_disposition ρ s room fuel = ok d ∧
      absDisposition d = some (failed r c room fuel.val) := by
  unfold forwarding.retry_disposition failed
  simp only [routing.ForwardRoute.impl.transient, routing.ForwardRoute.impl.eligible, bind_ok,
    RetryCodes_contains_spec, hs, ← hr.transient, ← hr.eligible]
  cases ht : r.transient.any (fun x => decide (x = c)) <;>
    cases he : r.eligible.any (fun x => decide (x = c)) <;>
    by_cases hf : fuel.val > 0 <;> cases room <;>
    simp [ht, he, hf, UScalar.lt_equiv, absDisposition, absCause, hs] <;> omega

theorem retry_disposition_total (ρ : routing.ForwardRoute) (s : Std.U8) (room : Bool)
    (fuel : Std.U8) : ∃ d, forwarding.retry_disposition ρ s room fuel = ok d := by
  unfold forwarding.retry_disposition
  simp only [routing.ForwardRoute.impl.transient, routing.ForwardRoute.impl.eligible, bind_ok,
    RetryCodes_contains_eq]
  split <;> (try split) <;> (try split) <;> (try split) <;> exact ⟨_, rfl⟩

theorem failure_disposition_spec (key : Uri → Std.U64) (ρ : routing.ForwardRoute) (r : Route)
    (hr : RouteMatches key ρ r) (f : Frame) (c : carrier.OpaqueCarrier)
    (hc : CarrierMatches key r f c) (t : Ticket) (ht : t.frame = f)
    (fuel : Std.U8) (hfuel : t.fuel = fuel.val) (gate : routing.RouteGate)
    (wall : Option Std.U64) (s : Std.U8) (code : UCode) (hs : absStatus s = some code)
    (room : Bool) :
    ∃ d, forwarding.failure_disposition ρ c gate wall s room fuel = ok d ∧
      absDisposition d = some (postFailure r (isClosed gate) t (wall.map (·.val)) code room) := by
  have hx := expiry_refines key r f c hc wall
  unfold CauseRefines at hx
  unfold postFailure
  rw [ht]
  rcases he : expiryModel c wall with _ | e <;> rw [he] at hx <;>
    rcases hs' : expiry f (wall.map (·.val)) with _ | why <;> rw [hs'] at hx <;>
    simp only [Option.map_none, Option.map_some, Option.some.injEq, reduceCtorEq] at hx
  · cases gate with
    | Closed =>
      exact ⟨.Discard (.GatedFailed s),
        by simp [forwarding.failure_disposition, expiry_eq, he],
        by simp [isClosed, absDisposition, absCause, hs, hs']⟩
    | Open =>
      obtain ⟨d, hd, had⟩ := retry_disposition_spec key ρ r hr s code hs room fuel
      exact ⟨d, by simp [forwarding.failure_disposition, expiry_eq, he, hd],
        by simp [isClosed, had, hfuel, hs']⟩
  · exact ⟨.Discard e, by simp [forwarding.failure_disposition, expiry_eq, he],
      by simp [absDisposition, hx, hs']⟩

theorem failure_disposition_total (ρ : routing.ForwardRoute) (c : carrier.OpaqueCarrier)
    (gate : routing.RouteGate) (wall : Option Std.U64) (s : Std.U8) (room : Bool)
    (fuel : Std.U8) : ∃ d, forwarding.failure_disposition ρ c gate wall s room fuel = ok d := by
  unfold forwarding.failure_disposition
  rw [expiry_eq]
  obtain ⟨d, hd⟩ := retry_disposition_total ρ s room fuel
  cases expiryModel c wall <;> cases gate <;> simp [hd]

theorem victim_cause_spec (key : Uri → Std.U64) (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c) (s : State) (x : Nat)
    (vt : Ticket) (hp : s.pending x = some vt) (hf : vt.frame = f) (gate : routing.RouteGate)
    (hg : s.gate.isSome = isClosed gate) (wall : Option Std.U64) :
    ∃ e, forwarding.victim_cause c gate wall = ok e ∧
      absCause e = some (victimCause s x (wall.map (·.val))) := by
  have hx := expiry_refines key r f c hc wall
  unfold CauseRefines at hx
  unfold victimCause
  simp only [hp, hf]
  rcases he : expiryModel c wall with _ | e <;> rw [he] at hx <;>
    rcases hs' : expiry f (wall.map (·.val)) with _ | why <;> rw [hs'] at hx <;>
    simp only [Option.map_none, Option.map_some, Option.some.injEq, reduceCtorEq] at hx
  · cases gate with
    | Closed =>
      exact ⟨.Gated, by simp [forwarding.victim_cause, expiry_eq, he],
        by simp [hg, isClosed, absCause, hs']⟩
    | Open =>
      exact ⟨.Full, by simp [forwarding.victim_cause, expiry_eq, he],
        by simp [hg, isClosed, absCause, hs']⟩
  · exact ⟨e, by simp [forwarding.victim_cause, expiry_eq, he], by simp [hx, hs']⟩

theorem victim_cause_total (c : carrier.OpaqueCarrier) (gate : routing.RouteGate)
    (wall : Option Std.U64) : ∃ e, forwarding.victim_cause c gate wall = ok e := by
  unfold forwarding.victim_cause
  rw [expiry_eq]
  cases expiryModel c wall <;> cases gate <;> simp

/-! ## Attempt plans and transport reports -/

theorem ForwardAttempt_plan_spec (key : Uri → Std.U64) (ρ : routing.ForwardRoute) (r : Route)
    (hr : RouteMatches key ρ r) (b : carrier.CarrierBody) (f : Frame)
    (hb : BodyMatches b f.payload) (ordinal : Std.U64) (n : Std.U32) :
    ∃ a, forwarding.ForwardAttempt.impl.plan ρ ordinal n b = ok a ∧
      a.loan.map (fun k => (k.route.val, k.ordinal.val, k.attempt.val)) =
        (attempt r ordinal.val f n.val).slot ∧
      a.copies.val = (attempt r ordinal.val f n.val).copies := by
  unfold forwarding.ForwardAttempt.impl.plan attempt
  simp only [routing.ForwardRoute.impl.egress, routing.ForwardRoute.impl.id, bind_ok,
    CarrierBody_is_present_spec b f.payload hb, ← hr.egress, ← hr.id]
  generalize f.payload = p at hb ⊢
  cases ρ.descriptor.egress <;> cases hb <;> simp [absLeg]

theorem ForwardAttempt_plan_total (ρ : routing.ForwardRoute) (ordinal : Std.U64) (n : Std.U32)
    (b : carrier.CarrierBody) : ∃ a, forwarding.ForwardAttempt.impl.plan ρ ordinal n b = ok a := by
  unfold forwarding.ForwardAttempt.impl.plan
  simp only [routing.ForwardRoute.impl.egress, routing.ForwardRoute.impl.id, bind_ok,
    CarrierBody_is_present_eq]
  cases ρ.descriptor.egress <;> simp <;> split <;> simp

/-- The status deciding a returned submit in `returned`: none for success, the failure code,
or `unavailable` for a lost acknowledgment. -/
def decidingStatus : Return → Option UCode
  | .success => none
  | .failure c => some c
  | .ackLost => some .unavailable

/-- Rust transport report to spec return, for recognized statuses. -/
def absReport : forwarding.ForwardReport → Option Return
  | .Success => some .success
  | .Failure s => (absStatus s).map .failure
  | .AckLost => some .ackLost

theorem ForwardReport_failure_status_spec (rep : forwarding.ForwardReport) (ret : Return)
    (h : absReport rep = some ret) :
    ∃ o, forwarding.ForwardReport.impl.failure_status rep = ok o ∧
      o.bind absStatus = decidingStatus ret ∧ o.isSome = (decidingStatus ret).isSome := by
  cases rep with
  | Success => cases h; exact ⟨none, rfl, rfl, rfl⟩
  | Failure s =>
    simp only [absReport] at h
    cases hs : absStatus s with
    | none => rw [hs] at h; cases h
    | some c => rw [hs] at h; cases h; exact ⟨some s, rfl, by simp [hs, decidingStatus], rfl⟩
  | AckLost =>
    cases h; exact ⟨_, rfl, by simp [absStatus, global_simps, decidingStatus]; rfl, rfl⟩

theorem ForwardReport_failure_status_total (rep : forwarding.ForwardReport) :
    ∃ o, forwarding.ForwardReport.impl.failure_status rep = ok o := by
  cases rep <;> exact ⟨_, rfl⟩

/-! ## Counter buckets -/

theorem StreamerError_bucket_spec (e : forwarding.StreamerError) (c : Cause)
    (h : absCause e = some c) :
    ∃ e', forwarding.StreamerError.impl.bucket e = ok e' ∧ absCause e' = some (bucket c) := by
  cases e <;> simp only [absCause, Option.some.injEq, Option.map_eq_some_iff, reduceCtorEq] at h
  all_goals first
    | (subst h; exact ⟨_, rfl, rfl⟩)
    | (obtain ⟨d, _, rfl⟩ := h
       exact ⟨_, rfl, by simp [absCause, absStatus, global_simps, bucket]; rfl⟩)

theorem StreamerError_bucket_total (e : forwarding.StreamerError) :
    ∃ e', forwarding.StreamerError.impl.bucket e = ok e' := by
  cases e <;> exact ⟨_, rfl⟩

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
  · have hc : (UInt32.ofNat t.total.val == 0xffffffff) = true := by rw [h]; rfl
    simp only [h, ite_true, hc]
    simp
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
def bucketKey : forwarding.StreamerError → Nat
  | .Malformed => 0 | .Expired => 1 | .ClockUnreadable => 2 | .Gated => 3
  | .Unreserved => 4 | .LoanRejected => 5 | .MetadataUnsupported => 6
  | .EncodingDenied _ => 7 | .PayloadTooLarge => 8 | .TokenTooLong => 9
  | .EnvelopeUnrepresentable => 10 | .RouteUnauthorized => 11 | .Full => 12
  | .Failed _ => 13 | .RetentionFull _ => 13 | .GatedFailed _ => 13
  | .InvalidRoute => 14 | .DuplicateRoute => 15 | .NothingPending => 16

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

/-- Counter cell of a cause: the bucket of a loss in the counters' domain, `none` for a
configuration error or a denial by a filter the counters are not bound to. -/
def cellOf (lc : forwarding.LossCounters) : forwarding.StreamerError → Option Nat
  | .EncodingDenied f => if bindsM lc f then some 7 else none
  | .InvalidRoute => none | .DuplicateRoute => none | .NothingPending => none
  | e => some (bucketKey e)

/-- Model of `tally`: a cause outside the domain reads as the zero tally. -/
def tallyModel (lc : forwarding.LossCounters) : forwarding.StreamerError → forwarding.LossTally
  | .Malformed => lc.malformed | .Expired => lc.expired | .ClockUnreadable => lc.clock
  | .Gated => lc.gated | .Unreserved => lc.unreserved | .LoanRejected => lc.loan
  | .MetadataUnsupported => lc.metadata
  | .EncodingDenied f => if bindsM lc f then lc.encoding else ⟨0#u32, false⟩
  | .PayloadTooLarge => lc.payload | .TokenTooLong => lc.token
  | .EnvelopeUnrepresentable => lc.envelope | .RouteUnauthorized => lc.unauthorized
  | .Full => lc.full | .Failed _ => lc.failed | .RetentionFull _ => lc.failed
  | .GatedFailed _ => lc.failed
  | .InvalidRoute => ⟨0#u32, false⟩ | .DuplicateRoute => ⟨0#u32, false⟩
  | .NothingPending => ⟨0#u32, false⟩

theorem tally_eq (lc : forwarding.LossCounters) (e : forwarding.StreamerError) :
    forwarding.LossCounters.impl.tally lc e = ok (tallyModel lc e) := by
  cases e <;> simp [forwarding.LossCounters.impl.tally, forwarding.LossCounters.impl.tally_ingress,
    forwarding.LossCounters.impl.tally_admission, forwarding.LossCounters.impl.tally_content,
    forwarding.LossCounters.impl.tally_envelope, forwarding.LossCounters.impl.tally_send,
    tallyModel, binds_eq, global_simps] <;> try rfl
  all_goals split <;> simp

/-- A cause outside the counters' domain reads as zero, without overflow. -/
theorem tallyModel_outside (lc : forwarding.LossCounters) (e : forwarding.StreamerError)
    (h : cellOf lc e = none) : tallyModel lc e = ⟨0#u32, false⟩ := by
  cases e <;> simp_all [cellOf, tallyModel]

/-- `record` bumps exactly the cell of `cause` when it lies in the domain and reports it;
otherwise it changes nothing and reports `false`. The bound filter never changes. -/
theorem LossCounters_record_model (lc : forwarding.LossCounters) (e : forwarding.StreamerError) :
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
      bumped_eq, bind_ok, ite_true, ite_false, Bool.false_eq_true]
    refine ⟨_, _, rfl, rfl, rfl, ?_⟩
    intro e'
    rcases hf : lc.filter with _ | x <;> cases e' <;>
      simp [tallyModel, cellOf, bucketKey, bindsM, hf]
    all_goals (try split_ifs)
    all_goals simp_all

/-- `record` refines the spec's `Tally.bump` on exactly the cell of `cause` (when in the domain,
which it reports); every other cell, and every cause outside the domain, is unchanged. -/
theorem LossCounters_record_spec (lc : forwarding.LossCounters) (e : forwarding.StreamerError) :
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

theorem LossCounters_record_total (lc : forwarding.LossCounters) (e : forwarding.StreamerError) :
    ∃ v, forwarding.LossCounters.impl.record lc e = ok v := by
  obtain ⟨b, lc', h, _⟩ := LossCounters_record_model lc e; exact ⟨_, h⟩

/-- Counter slot of each spec cause. -/
def causeKey : Cause → Nat
  | .malformed => 0 | .expired => 1 | .clock => 2 | .gated => 3 | .unreserved => 4
  | .native => 5 | .metadata => 6 | .encoding _ => 7 | .payload => 8 | .token => 9
  | .envelope => 10 | .routeUnauthorized => 11 | .full => 12 | .failed _ => 13
  | .retentionFull _ => 13 | .gatedFailed _ => 13

theorem bucketKey_eq (e : forwarding.StreamerError) (c : Cause) (h : absCause e = some c) :
    bucketKey e = causeKey c := by
  cases e <;> simp only [absCause, Option.some.injEq, Option.map_eq_some_iff, reduceCtorEq] at h
  all_goals first
    | (subst h; rfl)
    | (obtain ⟨_, _, rfl⟩ := h; rfl)

theorem causeKey_bucket (c c' : Cause)
    (hfilter : ∀ a b, c = .encoding a → c' = .encoding b → a = b) :
    causeKey c = causeKey c' ↔ bucket c = bucket c' := by
  cases c <;> cases c' <;> simp [causeKey, bucket]
  all_goals exact hfilter _ _ rfl rfl

/-- In the domain the cell is the bucket slot. -/
theorem cellOf_some (lc : forwarding.LossCounters) (e : forwarding.StreamerError)
    (h : (cellOf lc e).isSome) : cellOf lc e = some (bucketKey e) := by
  cases e <;> simp_all [cellOf, bucketKey] <;> split at h <;> simp_all

/-- Two causes in the counters' domain share a cell exactly when the spec counts them in one
bucket. The encoding cell belongs to one filter identity, so a denial by a different filter is
never in the same cell: no filter-identity premise is needed. -/
theorem cellOf_refines (lc : forwarding.LossCounters) (e e' : forwarding.StreamerError)
    (c c' : Cause) (h : absCause e = some c) (h' : absCause e' = some c')
    (hd : (cellOf lc e).isSome) (hd' : (cellOf lc e').isSome) :
    cellOf lc e = cellOf lc e' ↔ bucket c = bucket c' := by
  rw [cellOf_some lc e hd, cellOf_some lc e' hd', Option.some.injEq, bucketKey_eq e c h,
    bucketKey_eq e' c' h']
  apply causeKey_bucket
  intro a b ha hb
  subst ha hb
  cases e <;> simp [absCause] at h
  cases e' <;> simp [absCause] at h'
  rename_i f g
  simp only [cellOf, bindsM] at hd hd'
  rcases hf : lc.filter with _ | x <;> simp [hf] at hd hd'
  rw [← h, ← h', ← hd, ← hd']

/-- Bucket refinement for the causes of one route, whose encoding filter has a single
identity (kept for the spec-side statement). -/
theorem bucketKey_refines (e e' : forwarding.StreamerError) (c c' : Cause)
    (h : absCause e = some c) (h' : absCause e' = some c')
    (hfilter : ∀ a b, c = .encoding a → c' = .encoding b → a = b) :
    (bucketKey e = bucketKey e') ↔ bucket c = bucket c' := by
  rw [bucketKey_eq e c h, bucketKey_eq e' c' h']
  exact causeKey_bucket c c' hfilter

theorem LossCounters_new_spec (f : Option Std.U32) :
    ∃ lc, forwarding.LossCounters.impl.new f = ok lc ∧ lc.filter = f ∧
      ∀ e, absTally (tallyModel lc e) = {} := by
  refine ⟨_, rfl, rfl, ?_⟩
  intro e; cases e <;> simp [tallyModel, absTally, global_simps] <;> try rfl
  all_goals (split <;> rfl)

theorem LossCounters_new_total (f : Option Std.U32) :
    ∃ lc, forwarding.LossCounters.impl.new f = ok lc := ⟨_, rfl⟩

theorem LossCounters_default_spec :
    ∃ lc, forwarding.LossCounters.Insts.CoreDefaultDefault.default = ok lc ∧
      lc.filter = none ∧ ∀ e, absTally (tallyModel lc e) = {} := by
  obtain ⟨lc, h, hf, hz⟩ := LossCounters_new_spec none
  exact ⟨lc, by simpa [forwarding.LossCounters.Insts.CoreDefaultDefault.default] using h, hf, hz⟩

theorem LossCounters_default_total :
    ∃ lc, forwarding.LossCounters.Insts.CoreDefaultDefault.default = ok lc := by
  obtain ⟨lc, h, _⟩ := LossCounters_default_spec; exact ⟨lc, h⟩

theorem LossCounters_count_spec (lc : forwarding.LossCounters) (e : forwarding.StreamerError) :
    ∃ n, forwarding.LossCounters.impl.count lc e = ok n ∧
      UInt32.ofNat n.val = (absTally (tallyModel lc e)).count := by
  exact ⟨_, by simp [forwarding.LossCounters.impl.count, tally_eq], rfl⟩

theorem LossCounters_count_total (lc : forwarding.LossCounters) (e : forwarding.StreamerError) :
    ∃ n, forwarding.LossCounters.impl.count lc e = ok n := by
  obtain ⟨n, h, _⟩ := LossCounters_count_spec lc e; exact ⟨n, h⟩

theorem LossCounters_has_overflowed_spec (lc : forwarding.LossCounters)
    (e : forwarding.StreamerError) :
    ∃ b, forwarding.LossCounters.impl.has_overflowed lc e = ok b ∧
      b = (absTally (tallyModel lc e)).overflow := by
  exact ⟨(tallyModel lc e).saturated, by simp [forwarding.LossCounters.impl.has_overflowed, tally_eq], rfl⟩

theorem LossCounters_has_overflowed_total (lc : forwarding.LossCounters)
    (e : forwarding.StreamerError) :
    ∃ b, forwarding.LossCounters.impl.has_overflowed lc e = ok b := by
  obtain ⟨b, h, _⟩ := LossCounters_has_overflowed_spec lc e; exact ⟨b, h⟩

/-- A denial by a filter the counters are not bound to reads zero and has not overflowed, before
and after recording any cause: another identity never inherits the encoding count or its
overflow bit. -/
theorem LossCounters_foreign_filter (lc : forwarding.LossCounters) (g : Std.U32)
    (h : bindsM lc g = false) (e : forwarding.StreamerError) :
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
def codeOf : forwarding.StreamerError → Nat
  | .Malformed => 0 | .Expired => 1 | .ClockUnreadable => 2 | .Gated => 3
  | .Unreserved => 4 | .LoanRejected => 5 | .MetadataUnsupported => 6
  | .EncodingDenied _ => 7 | .PayloadTooLarge => 8 | .TokenTooLong => 9
  | .EnvelopeUnrepresentable => 10 | .RouteUnauthorized => 11 | .Full => 12
  | .Failed _ => 13 | .RetentionFull _ => 14 | .GatedFailed _ => 15
  | .InvalidRoute => 16 | .DuplicateRoute => 17 | .NothingPending => 18

/-- Field carried by a cause. -/
def detailOf : forwarding.StreamerError → Nat
  | .EncodingDenied f => f.val | .Failed s => s.val | .RetentionFull s => s.val
  | .GatedFailed s => s.val | _ => 0

theorem variant_code_spec (e : forwarding.StreamerError) :
    ∃ c, forwarding.StreamerError.impl.variant_code e = ok c ∧ c.val = codeOf e := by
  cases e <;> exact ⟨_, rfl, rfl⟩

theorem detail_spec (e : forwarding.StreamerError) :
    ∃ d, forwarding.StreamerError.impl.detail e = ok d ∧ d.val = detailOf e := by
  cases e <;> refine ⟨_, rfl, ?_⟩ <;>
    simp [detailOf, UScalar.cast_val_eq] <;>
    rename_i s <;> have := s.hBounds <;> simp only [UScalarTy.numBits] at this <;> omega

theorem StreamerError_ext (a b : forwarding.StreamerError) :
    a = b ↔ codeOf a = codeOf b ∧ detailOf a = detailOf b := by
  cases a <;> cases b <;> simp [codeOf, detailOf]

theorem StreamerError_eq_spec (a b : forwarding.StreamerError) :
    ∃ v, forwarding.StreamerError.Insts.CoreCmpPartialEqStreamerError.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  obtain ⟨ca, hca, vca⟩ := variant_code_spec a
  obtain ⟨cb, hcb, vcb⟩ := variant_code_spec b
  obtain ⟨da, hda, vda⟩ := detail_spec a
  obtain ⟨db, hdb, vdb⟩ := detail_spec b
  rw [StreamerError_ext]
  unfold forwarding.StreamerError.Insts.CoreCmpPartialEqStreamerError.eq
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
      obtain ⟨v, hv, hiff⟩ := StreamerError_eq_spec y x
      refine ⟨v, ?_, ?_⟩
      · simp [forwarding.ForwardDisposition.Insts.CoreCmpPartialEqForwardDisposition.eq, hv]
        cases v <;> rfl
      · rw [hiff]; constructor <;> intro h <;> simp_all

theorem SettlementState_eq_spec (a b : forwarding.SettlementState) :
    ∃ v, forwarding.SettlementState.Insts.CoreCmpPartialEqSettlementState.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  cases a <;> cases b <;> simp [forwarding.SettlementState.Insts.CoreCmpPartialEqSettlementState.eq]

end UpStreamerCoreProofs
