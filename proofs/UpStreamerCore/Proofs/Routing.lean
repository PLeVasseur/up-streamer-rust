-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Slots

/-!
# Refinement of `up_streamer_core::routing` route checks against Carrier.lean and Streamer.lean

Route validation, reservation, payload checks, static limits, refusal precedence, admission
with egress placement, declared closures and the reverse reservation agree with `reserves`,
`checkNative`, `limitsNative`, `routeRefusal`, `transfer`, `declared` and `State.busy`.
-/

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore

namespace UpStreamerCoreProofs

variable {M E : Std.Usize}

/-! ## Validation and accessors -/

/-- The optional array and a spec monitor list agree even beyond either bound. -/
def MonitorList (a : Array (Option Std.U32) M) : Prop :=
  ∃ xs : List Nat, ∀ i : Nat, xs[i]? = (a.val[i]?.join).map (·.val)

def gapAt (a : Array (Option Std.U32) M) (i : Nat) : Bool :=
  !(a.val[i]?.join).isSome && (a.val[i + 1]?.join).isSome

/-- A missing monitor cannot be followed by a declaration, and this local
condition suffices to construct an index-preserving list. -/
theorem monitorList_iff (a : Array (Option Std.U32) M) :
    MonitorList a ↔ ∀ i < M.val, gapAt a i = false := by
  constructor
  · rintro ⟨xs, h⟩ i _
    have hh (j : Nat) : (a.val[j]?.join).isSome = decide (j < xs.length) := by
      rw [← Option.isSome_map (f := fun x : Std.U32 => x.val), ← h j]
      rw [Bool.eq_iff_iff]; simp
    unfold gapAt
    rw [hh, hh]
    simp; omega
  · intro h
    have step (i : Nat) (hi : (a.val[i]?.join).isSome = false) :
        (a.val[i + 1]?.join).isSome = false := by
      by_cases hb : i < M.val
      · simpa [gapAt, hi] using h i hb
      · rw [List.getElem?_eq_none (show a.val.length ≤ i + 1 by simp; omega)]; rfl
    have bound : ∃ n, (a.val[n]?.join).isSome = false :=
      ⟨M.val, by rw [List.getElem?_eq_none (by simp)]; rfl⟩
    let n := Nat.find bound
    refine ⟨(List.range n).map (fun i => ((a.val[i]?.join).map (·.val)).getD 0), fun i => ?_⟩
    by_cases hi : i < n
    · have hsome : (a.val[i]?.join).isSome = true :=
        Bool.eq_true_of_not_eq_false (Nat.find_min bound hi)
      obtain ⟨v, hv⟩ := Option.isSome_iff_exists.mp hsome
      simp [hi, hv]
    · have hnone : (a.val[i]?.join).isSome = false := by
        have hle := Nat.le_of_not_lt hi
        clear hi
        induction i, hle using Nat.le_induction with
        | base => exact Nat.find_spec bound
        | succ i _ ih => exact step i ih
      rw [List.getElem?_eq_none (by simp; omega)]
      cases he : a.val[i]?.join <;> simp_all only [Option.map_none, Option.isSome_some, Bool.true_eq_false]

theorem monitor_set_eq (E : Std.Usize) (a : Array (Option Std.U32) M) (i : Std.Usize) :
    routing.ForwardRoute.impl.monitor_set E a i = ok (a.val[i.val]?.join).isSome := by
  simp only [routing.ForwardRoute.impl.monitor_set, lift, bind_ok, slice_get]
  rcases a.val[i.val]? with _ | (_ | v) <;> rfl

open Classical in
theorem monitor_gap_eq (E : Std.Usize) (a : Array (Option Std.U32) M) :
    routing.ForwardRoute.impl.has_monitor_gap E a = ok (decide (¬ MonitorList a)) := by
  have hgo (i : Std.Usize) (hi : i.val < M.val) :
      routing.ForwardRoute.impl.has_monitor_gap_loop E a i =
        if gapAt a i.val then ok true else
          routing.ForwardRoute.impl.has_monitor_gap_loop E a (core.num.Usize.saturating_add i 1#usize) := by
    have hi' : i < M := by scalar_tac
    unfold routing.ForwardRoute.impl.has_monitor_gap_loop
    conv_lhs => rw [loop.eq_1]
    simp only [routing.ForwardRoute.impl.has_monitor_gap_loop.body, hi', ite_true, lift, bind_ok,
      monitor_set_eq, saturating_succ hi, gapAt]
    cases (a.val[i.val]?.join).isSome <;> cases (a.val[i.val + 1]?.join).isSome <;> simp
  rcases search_loop (n := M) (routing.ForwardRoute.impl.has_monitor_gap_loop E a)
      (gapAt a) (fun _ => true) false
      (fun i hi hp => by rw [hgo i hi]; simp [hp])
      (fun i hi hp => by rw [hgo i hi, ite_eq_left hp])
      (fun i hi => by
        have hi' : ¬ i < M := by scalar_tac
        unfold routing.ForwardRoute.impl.has_monitor_gap_loop
        rw [loop.eq_1]
        simp [routing.ForwardRoute.impl.has_monitor_gap_loop.body, hi']) with
      ⟨i, hi, hp, _, he⟩ | ⟨hn, he⟩
  · have h : ¬ MonitorList a := fun h => by
      rw [(monitorList_iff a).mp h _ hi] at hp; cases hp
    simpa [h] using he
  · simpa [(monitorList_iff a).mpr hn] using he

theorem uri_valid_of_concrete {u : Uri} (h : u.concrete = true) : u.valid = true := by
  unfold Uri.concrete at h
  simp only [Bool.and_eq_true] at h
  exact h.1.1.1.1.1

open Classical in
theorem ForwardRoute_new_eq (d : config.RouteDescriptor M E) :
    (d.queue.retention.val > d.queue.capacity.val →
      routing.ForwardRoute.impl.new d = ok (.Err .RetentionExceedsCapacity)) ∧
    (d.queue.retention.val ≤ d.queue.capacity.val → ¬ MonitorList d.monitors →
      routing.ForwardRoute.impl.new d = ok (.Err .SparseMonitors)) ∧
    (d.queue.retention.val ≤ d.queue.capacity.val → MonitorList d.monitors →
      ∀ bv bc, up_core.uri.UUri.impl.is_valid d.source = ok bv →
        (bv = true → up_core.uri.UUri.impl.is_concrete d.source = ok bc) →
        routing.ForwardRoute.impl.new d =
          ok (if bv && bc then .Ok ⟨d⟩ else .Err .InvalidSource)) := by
  refine ⟨fun hgt => ?_, fun hle hno => ?_, fun hle hm bv bc hv hc => ?_⟩
  · have : d.queue.retention > d.queue.capacity := by scalar_tac
    unfold routing.ForwardRoute.impl.new
    rw [ite_eq_left this]
  · have : ¬ d.queue.retention > d.queue.capacity := by scalar_tac
    unfold routing.ForwardRoute.impl.new
    rw [ite_eq_right this, monitor_gap_eq]
    simp [hno]
  · have : ¬ d.queue.retention > d.queue.capacity := by scalar_tac
    unfold routing.ForwardRoute.impl.new
    rw [ite_eq_right this, monitor_gap_eq]
    simp only [hm, not_true_eq_false, decide_false, Bool.false_eq_true, ite_false, bind_ok, hv]
    cases bv
    · simp
    · simp only [ite_true, hc rfl, bind_ok, Bool.true_and]
      cases bc <;> simp

/-- A gap is rejected before any table operation, even without a matching route. -/
theorem add_route_sparse {N S R : Std.Usize} (c : routing.ValidatedStreamerConfig N S R M E)
    (d : config.RouteDescriptor M E) (h : d.queue.retention.val ≤ d.queue.capacity.val)
    (hm : ¬ MonitorList d.monitors) :
    routing.ValidatedStreamerConfig.impl.add_route c d = ok (.Err .SparseMonitors, c) := by
  simp [routing.ValidatedStreamerConfig.impl.add_route, (ForwardRoute_new_eq d).2.1 h hm]

/-- An invalid or wildcard source is rejected before any table operation. -/
theorem add_route_invalid_source {N S R : Std.Usize} (c : routing.ValidatedStreamerConfig N S R M E)
    (d : config.RouteDescriptor M E) (h : d.queue.retention.val ≤ d.queue.capacity.val)
    (hm : MonitorList d.monitors) (bv bc : Bool)
    (hv : up_core.uri.UUri.impl.is_valid d.source = ok bv)
    (hc : bv = true → up_core.uri.UUri.impl.is_concrete d.source = ok bc)
    (hbad : (bv && bc) = false) :
    routing.ValidatedStreamerConfig.impl.add_route c d = ok (.Err .InvalidSource, c) := by
  simp [routing.ValidatedStreamerConfig.impl.add_route,
    (ForwardRoute_new_eq d).2.2 h hm bv bc hv hc, hbad]

/-- `ForwardRoute::new` accepts exactly the descriptors whose spec route retains no more
reservations than it has forward slots. -/
theorem ForwardRoute_new_matched (d : config.RouteDescriptor M E) (r : Route)
    (hr : RouteMatches ⟨d⟩ r) :
    routing.ForwardRoute.impl.new d =
      ok (if r.slots ≤ r.capacity then .Ok ⟨d⟩ else .Err .RetentionExceedsCapacity) := by
  have hm : MonitorList d.monitors := ⟨r.monitors, hr.monitors⟩
  have hval : r.source.valid = true := uri_valid_of_concrete hr.concrete
  have hrv : up_core.uri.UUri.impl.is_valid d.source = ok true := by
    rw [hr.source.valid, hval]
  have hrc : up_core.uri.UUri.impl.is_concrete d.source = ok true := by
    rw [uuri_is_concrete_matches hr.source hval, hr.concrete]
  by_cases hle : r.slots ≤ r.capacity
  · rw [ite_eq_left hle]
    have hle' : d.queue.retention.val ≤ d.queue.capacity.val := by rw [hr.slots, hr.capacity]; exact hle
    simpa using (ForwardRoute_new_eq d).2.2 hle' hm true true hrv (fun _ => hrc)
  · rw [ite_eq_right hle]
    have hgt' : d.queue.retention.val > d.queue.capacity.val := by rw [hr.slots, hr.capacity]; omega
    exact (ForwardRoute_new_eq d).1 hgt'

/-- For every raw descriptor, successful validation is equivalent to the retention bound,
contiguous monitor list, and valid concrete `UUri` source. For matched descriptors the same
constructor compares the spec route's own bounds. -/
theorem ForwardRoute_new_refines (d : config.RouteDescriptor M E) :
    (routing.ForwardRoute.impl.new d = ok (.Ok ⟨d⟩) ↔
      d.queue.retention.val ≤ d.queue.capacity.val ∧ MonitorList d.monitors ∧
      up_core.uri.UUri.impl.is_valid d.source = ok true ∧
      up_core.uri.UUri.impl.is_concrete d.source = ok true) ∧
    (∀ r, RouteMatches ⟨d⟩ r → routing.ForwardRoute.impl.new d =
      ok (if r.slots ≤ r.capacity then .Ok ⟨d⟩ else .Err .RetentionExceedsCapacity)) := by
  refine ⟨?_, fun r hr => ForwardRoute_new_matched d r hr⟩
  constructor
  · intro h
    have bind_ok_ex : ∀ {α β : Type} {m : Result α} {f : α → Result β} {y : β},
        (m >>= f) = ok y → ∃ x, m = ok x ∧ f x = ok y := by
      intro α β m f y
      refine Result.cases (motive := fun m => (m >>= f) = ok y → ∃ x, m = ok x ∧ f x = ok y) m
        (fun x hx => ⟨x, rfl, by simpa using hx⟩)
        (fun i k h => by
          have hw : WP.spec (vis i k >>= f) (· = y) := by rw [h]; simp
          simp at hw)
        (fun h => by
          have hw : WP.spec (div >>= f) (· = y) := by rw [h]; simp
          simp at hw)
    by_cases hle : d.queue.retention.val ≤ d.queue.capacity.val
    · by_cases hm : MonitorList d.monitors
      · have hngt : ¬ d.queue.retention > d.queue.capacity := by scalar_tac
        unfold routing.ForwardRoute.impl.new at h
        rw [ite_eq_right hngt, monitor_gap_eq] at h
        simp only [hm, not_true_eq_false, decide_false, Bool.false_eq_true, ite_false, bind_ok] at h
        obtain ⟨bv, hv, h1⟩ := bind_ok_ex h
        cases bv with
        | false => simp at h1
        | true =>
          simp only [ite_true] at h1
          obtain ⟨bc, hc, h2⟩ := bind_ok_ex h1
          cases bc with
          | false => simp at h2
          | true => exact ⟨hle, hm, hv, hc⟩
      · rw [(ForwardRoute_new_eq d).2.1 hle hm] at h; simp at h
    · rw [(ForwardRoute_new_eq d).1 (by omega)] at h; simp at h
  · rintro ⟨hle, hm, hv, hc⟩
    simpa using (ForwardRoute_new_eq d).2.2 hle hm true true hv (fun _ => hc)

theorem ForwardRoute_id_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) : ∃ v, routing.ForwardRoute.impl.id ρ = ok v ∧ v.val = r.id :=
  ⟨_, rfl, hr.id⟩

theorem ForwardRoute_source_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) :
    ∃ u, routing.ForwardRoute.impl.source ρ = ok u ∧ UriMatches u r.source :=
  ⟨_, rfl, hr.source⟩

theorem ForwardRoute_loan_access_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) :
    ∃ a, routing.ForwardRoute.impl.loan_access ρ = ok a ∧ absAccess a = r.nativePath :=
  ⟨_, rfl, hr.access⟩

theorem ForwardRoute_declared_native_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) :
    ∃ d, routing.ForwardRoute.impl.declared_native ρ = ok d ∧
      (d.map absNativeIdentity).toList = r.declaredNative :=
  ⟨_, rfl, hr.declaredNative.symm⟩

theorem ForwardRoute_retries_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) :
    ∃ v, routing.ForwardRoute.impl.retries ρ = ok v ∧ v.val = r.retries := ⟨_, rfl, hr.retries⟩

theorem ForwardRoute_reserves_spec
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) :
    routing.ForwardRoute.impl.reserves ρ c = ok (reserves r f) := by
  unfold routing.ForwardRoute.impl.reserves reserves
  simp only [carrier.OpaqueCarrier.impl.source, bind_ok, uuri_eq_spec hc.source hr.source]
  rfl

theorem ForwardRoute_reserves_eq (ρ : routing.ForwardRoute M E) (c : carrier.OpaqueCarrier) :
    routing.ForwardRoute.impl.reserves ρ c = ok (uuriEqModel c.header.source ρ.descriptor.source) := by
  simp [routing.ForwardRoute.impl.reserves, carrier.OpaqueCarrier.impl.source, uuri_eq_eq]

/-! ## Encoding filter -/

/-- `accepts` is membership in the filter's list, for every capacity `E`. -/
theorem EncodingFilter_accepts_eq (x : config.EncodingFilter E) (e : Std.U16) :
    config.EncodingFilter.impl.accepts x e = ok (decide (e ∈ acceptedOf x)) := by
  have hlen : x.accepted.val.length = E.val := by simp
  have hgo : ∀ i : Std.Usize, i.val < E.val → config.EncodingFilter.impl.accepts_loop x e i =
      if x.accepted.val[i.val]? = some (some e) then ok true
      else config.EncodingFilter.impl.accepts_loop x e (core.num.Usize.saturating_add i 1#usize) := by
    intro i hi
    have hi' : i < E := by scalar_tac
    unfold config.EncodingFilter.impl.accepts_loop
    conv_lhs => rw [loop.eq_1]
    simp only [config.EncodingFilter.impl.accepts_loop.body, hi', ite_true, lift, bind_ok, slice_get]
    rcases x.accepted.val[i.val]? with _ | _ | a
    · simp
    · simp
    · by_cases h : a = e <;> simp [h]
  have hm : e ∈ acceptedOf x ↔ some e ∈ x.accepted.val := by
    simp [acceptedOf, List.mem_filterMap]
  rcases search_loop (n := E) (config.EncodingFilter.impl.accepts_loop x e)
      (fun i => decide (x.accepted.val[i]? = some (some e))) (fun _ => true) false
      (fun i hi hp => by rw [hgo i hi, ite_eq_right (of_decide_eq_false hp)])
      (fun i hi hp => by rw [hgo i hi, ite_eq_left (of_decide_eq_true hp)])
      (fun i hi => by
        have hi' : ¬ i < E := by scalar_tac
        unfold config.EncodingFilter.impl.accepts_loop
        rw [loop.eq_1]
        simp [config.EncodingFilter.impl.accepts_loop.body, hi']) with ⟨i, _, hp, _, h⟩ | ⟨hno, h⟩
  · have : e ∈ acceptedOf x := hm.mpr (List.mem_of_getElem? (of_decide_eq_true hp))
    show config.EncodingFilter.impl.accepts_loop x e 0#usize = _
    rw [h, decide_eq_true this]
  · have : e ∉ acceptedOf x := fun hx => by
      obtain ⟨j, hj, he⟩ := List.getElem_of_mem (hm.mp hx)
      exact of_decide_eq_false (hno j (by omega)) (by rw [List.getElem?_eq_getElem hj, he])
    show config.EncodingFilter.impl.accepts_loop x e 0#usize = _
    rw [h, decide_eq_false this]

theorem mem_map_toU16 (l : List Std.U16) (e : Std.U16) : toU16 e ∈ l.map toU16 ↔ e ∈ l := by
  rw [List.mem_map]
  exact ⟨fun ⟨a, ha, h⟩ => (toU16_inj a e).mp h ▸ ha, fun h => ⟨e, h, rfl⟩⟩

/-- `accepts` decides the encodings the spec route admits (`Route.encoding`). -/
theorem EncodingFilter_accepts_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) (x : config.EncodingFilter E)
    (hx : ρ.descriptor.payload.encoding_filter = some x) (e : Std.U16) :
    ∃ b, config.EncodingFilter.impl.accepts x e = ok b ∧
      ∃ admitted, r.encoding = some (x.filter.val, admitted) ∧ (b = true ↔ toU16 e ∈ admitted) := by
  refine ⟨_, EncodingFilter_accepts_eq x e, _, by rw [hr.encoding, hx]; rfl, ?_⟩
  rw [mem_map_toU16, decide_eq_true_eq]

/-! ## Payload check -/

/-- Model of `check_body`. -/
def checkBodyModel (ρ : routing.ForwardRoute M E) :
    carrier.CarrierBody → core.result.Result Unit forwarding.ForwardError
  | .Absent => .Ok ()
  | .Serialized e _ =>
    match ρ.descriptor.payload.encoding_filter with
    | none => .Ok ()
    | some filt => if e ∈ acceptedOf filt then .Ok () else .Err (.EncodingDenied filt.filter)
  | .Loaned n x i =>
    let idOk : Bool :=
      match ρ.descriptor.payload.declared_native, ρ.descriptor.path.ingress_native,
          ρ.descriptor.path.egress_native with
      | some d, some ing, some eg =>
        decide (d.name = n ∧ ing.name = n ∧ ing = eg ∧ d = ing ∧ 0 < ing.alignment.val)
      | _, _, _ => false
    if idOk = true ∧ x.val ≤ i.val ∧
        absLeg ρ.descriptor.path.ingress = .slot ∧ absLeg ρ.descriptor.path.egress = .slot ∧
        absAccess ρ.descriptor.path.loan_access ≠ .invalid
    then .Ok () else .Err .LoanRejected

theorem check_body_eq (ρ : routing.ForwardRoute M E) (b : carrier.CarrierBody) :
    routing.ForwardRoute.impl.check_body ρ b = ok (checkBodyModel ρ b) := by
  unfold routing.ForwardRoute.impl.check_body checkBodyModel
  cases b with
  | Absent => rfl
  | Serialized e l =>
    rcases ρ.descriptor.payload.encoding_filter with _ | filt
    · rfl
    · simp only [EncodingFilter_accepts_eq, bind_ok, decide_eq_true_eq]
      split <;> rfl
  | Loaned n x i =>
    rcases hd : ρ.descriptor.payload.declared_native with _ | d
    · simp
    · rcases hing : ρ.descriptor.path.ingress_native with _ | ing
      · simp
      · rcases heg : ρ.descriptor.path.egress_native with _ | eg
        · simp
        · by_cases hdn : d.name = n
          · by_cases hin : ing.name = n
            · obtain ⟨v1, hv1, iv1⟩ := NativeIdentity_eq_spec ing eg
              obtain ⟨v2, hv2, iv2⟩ := NativeIdentity_eq_spec d ing
              by_cases hie : ing = eg
              · have hv1t : v1 = true := iv1.mpr hie
                subst hv1t
                by_cases hdi : d = ing
                · have hv2t : v2 = true := iv2.mpr hdi
                  subst hv2t
                  by_cases hal : 0 < ing.alignment.val
                  · have hal' : ing.alignment > 0#u32 := by
                      simp [gt_iff_lt, UScalar.lt_equiv]; exact hal
                    by_cases hi : x.val ≤ i.val
                    · have hge : i ≥ x := by simp [UScalar.le_equiv]; exact hi
                      subst hdi; subst hie
                      cases hpi : ρ.descriptor.path.ingress <;>
                        cases hpe : ρ.descriptor.path.egress <;>
                        cases hpa : ρ.descriptor.path.loan_access <;>
                        simp [hdn, hv1, hal', hal, hge, hi, hpi, hpe, hpa, absLeg, absAccess]
                    · have hge : ¬ i ≥ x := by simp [UScalar.le_equiv]; omega
                      simp [hdn, hin, hv1, hv2, hal', hge, hi]
                  · have hal' : ¬ ing.alignment > 0#u32 := by
                      simp [gt_iff_lt, UScalar.lt_equiv]; omega
                    simp [hdn, hin, hv1, hv2, hal', hal]
                · have hv2f : v2 = false := by cases v2 <;> simp_all
                  subst hv2f
                  simp [hdn, hin, hv1, hv2, hdi]
              · have hv1f : v1 = false := by cases v1 <;> simp_all
                subst hv1f
                simp [hdn, hin, hv1, hie]
            · simp [hdn, hin]
          · simp [hdn]

theorem ForwardRoute_check_body_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) (b : carrier.CarrierBody) (p : Payload) (hb : BodyMatches b p) :
    ∃ o, routing.ForwardRoute.impl.check_body ρ b = ok o ∧
      refusalOf o =
        match r.ingressNative, r.egressNative with
        | some ingressId, some egressId => checkNative r r.declaredNative ingressId egressId p
        | _, _ => checkNative r [] ⟨0, 0, 0⟩ ⟨0, 0, 0⟩ p := by
  refine ⟨_, check_body_eq ρ b, ?_⟩
  have or_native : ∀ (cond : Bool),
      ((if cond = true then (none : Option Cause) else some .native) <|> some .native) =
        some .native := by
    intro cond; cases cond <;> rfl
  unfold checkNative checkPayload checkBodyModel
  cases hb with
  | absent =>
    cases r.ingressNative <;> cases r.egressNative <;> rfl
  | serialized e l bs _ =>
    rw [hr.encoding]
    cases r.ingressNative <;> cases r.egressNative
    all_goals
      rcases ρ.descriptor.payload.encoding_filter with _ | filt
      · rfl
      · simp only [Option.map_some]
        have := mem_map_toU16 (acceptedOf filt) e
        by_cases h : e ∈ acceptedOf filt
        · have h' := this.mpr h; simp [h, h', refusalOf]
        · have h' : ¬ toU16 e ∈ (acceptedOf filt).map toU16 := fun x => h (this.mp x)
          simp only [h, ite_false, refusalOf, absCause]
          rw [ite_eq_right (by simpa using h')]
  | loaned n x i s =>
    unfold Route.legs
    rw [hr.names, hr.declaredNative, hr.ingressNative, hr.egressNative,
      ← hr.ingress, ← hr.egress, ← hr.access]
    rcases hd : ρ.descriptor.payload.declared_native with _ | d
    · rcases hing : ρ.descriptor.path.ingress_native with _ | ing <;>
        rcases heg : ρ.descriptor.path.egress_native with _ | eg <;>
        simp [refusalOf, absCause]
    · rcases hing : ρ.descriptor.path.ingress_native with _ | ing
      · simp only [Option.map_none, Option.map_some, Option.toList_some, refusalOf, absCause,
          Bool.false_eq_true, false_and, ite_false, List.contains_nil, Bool.and_false,
          Nat.lt_irrefl, decide_false]
        exact (or_native _).symm
      · rcases heg : ρ.descriptor.path.egress_native with _ | eg
        · simp only [Option.map_none, Option.map_some, Option.toList_some, refusalOf, absCause,
            Bool.false_eq_true, false_and, ite_false, List.contains_nil, Bool.and_false,
            Nat.lt_irrefl, decide_false]
          exact (or_native _).symm
        · simp only [Option.map_some, Option.toList_some, List.contains_cons, List.contains_nil,
            Bool.or_false]
          by_cases hdn : d.name = n
          · by_cases hin : ing.name = n
            · by_cases hie : ing = eg
              · by_cases hdi : d = ing
                · by_cases hal : 0 < ing.alignment.val
                  · by_cases hi : x.val ≤ i.val
                    · subst hdn; subst hie; subst hdi
                      cases ρ.descriptor.path.ingress <;> cases ρ.descriptor.path.egress <;>
                        cases ρ.descriptor.path.loan_access <;>
                        simp [hi, hal, absLeg, absAccess, absNativeIdentity, Binding.storage,
                          refusalOf, absCause]
                    · simp [hi, refusalOf, absCause]
                  · simp only [hal, and_false, decide_false, Bool.false_eq_true, false_and,
                      ite_false, refusalOf, absCause, absNativeIdentity, Bool.and_false]
                    exact (or_native _).symm
                · have hne : (absNativeIdentity ing == absNativeIdentity d) = false :=
                    beq_eq_false_iff_ne.mpr (fun h => hdi ((absNativeIdentity_inj ing d).mp h).symm)
                  simp only [hdi, false_and, and_false, decide_false, Bool.false_eq_true,
                    ite_false, refusalOf, absCause, hne, Bool.and_false, Bool.false_and]
                  exact (or_native _).symm
              · have hne : (absNativeIdentity ing == absNativeIdentity eg) = false :=
                  beq_eq_false_iff_ne.mpr (fun h => hie ((absNativeIdentity_inj ing eg).mp h))
                simp only [hie, false_and, and_false, decide_false, Bool.false_eq_true, ite_false,
                  refusalOf, absCause, hne, Bool.and_false, Bool.false_and]
                exact (or_native _).symm
            · have hne : (ing.name.val == n.val) = false :=
                beq_eq_false_iff_ne.mpr (fun h => hin (UScalar.eq_of_val_eq h))
              simp only [hin, false_and, and_false, decide_false, Bool.false_eq_true, ite_false,
                refusalOf, absCause, absNativeIdentity, hne, Bool.false_and]
              exact (or_native _).symm
          · have hne : n.val ≠ d.name.val := fun h => hdn (UScalar.eq_of_val_eq h).symm
            simp [hdn, hne, refusalOf, absCause]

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

/-- Model of `check_limits`. -/
def limitsModel (ρ : routing.ForwardRoute M E) (c : carrier.OpaqueCarrier) :
    core.result.Result Unit forwarding.ForwardError :=
  let reserved := uuriEqModel c.header.source ρ.descriptor.source
  if reserved ∧ ρ.descriptor.limits.envelope_fields.val < (widthModel c).val then
    .Err .EnvelopeUnrepresentable
  else if reserved = false then .Err .Unreserved
  else if c.header.envelope_valid = false ∨
      ρ.descriptor.limits.envelope_fields.val < c.header.fields.val
  then .Err .EnvelopeUnrepresentable
  else if supportedModel c = false then .Err .MetadataUnsupported
  else match checkBodyModel ρ c.payload with
    | .Err e => .Err e
    | .Ok _ =>
      if ρ.descriptor.limits.max_payload.val < (bodySize c.payload).val
      then .Err .PayloadTooLarge
      else if ρ.descriptor.limits.max_token.val < c.header.token_length.val then .Err .TokenTooLong
      else .Ok ()

theorem limits_eq (ρ : routing.ForwardRoute M E) (c : carrier.OpaqueCarrier) :
    routing.ForwardRoute.impl.check_limits ρ c = ok (limitsModel ρ c) := by
  unfold routing.ForwardRoute.impl.check_limits limitsModel
  simp only [ForwardRoute_reserves_eq, header_width_eq, has_valid_envelope_eq, fields_eq,
    metadata_supported_eq, carrier.OpaqueCarrier.impl.body, check_body_eq, CarrierBody_size_eq,
    token_length_eq, bind_ok, gt_iff_lt, UScalar.lt_equiv]
  generalize checkBodyModel ρ c.payload = cb
  cases hs : uuriEqModel c.header.source ρ.descriptor.source
  · simp
  · simp only [ite_true, true_and, Bool.true_eq_false, ite_false]
    by_cases h1 : ρ.descriptor.limits.envelope_fields.val < (widthModel c).val
    · simp only [h1, ite_true]
    · simp only [h1, ite_false]
      cases hv : c.header.envelope_valid
      · simp
      · simp only [ite_true, Bool.true_eq_false, false_or]
        by_cases h2 : ρ.descriptor.limits.envelope_fields.val < c.header.fields.val
        · simp only [h2, ite_true]
        · simp only [h2, ite_false]
          cases hm : supportedModel c
          · simp
          · simp only [ite_true, Bool.true_eq_false, ite_false]
            cases cb with
            | Ok _ => dsimp only; split_ifs <;> rfl
            | Err _ => rfl

theorem ForwardRoute_check_limits_spec
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) :
    ∃ o, routing.ForwardRoute.impl.check_limits ρ c = ok o ∧
      refusalOf o =
        match r.ingressNative, r.egressNative with
        | some ingressId, some egressId => limitsNative r r.declaredNative ingressId egressId f
        | _, _ => limitsNative r [] ⟨0, 0, 0⟩ ⟨0, 0, 0⟩ f := by
  refine ⟨_, limits_eq ρ c, ?_⟩
  obtain ⟨w, hw, hwv⟩ := OpaqueCarrier_header_width_spec r f c hc
  rw [header_width_eq] at hw
  simp only [Result.ok.injEq] at hw
  subst hw
  obtain ⟨cb, hcb, hcbr⟩ := ForwardRoute_check_body_spec ρ r hr c.payload f.payload hc.body
  rw [check_body_eq] at hcb
  simp only [Result.ok.injEq] at hcb
  subst hcb
  obtain ⟨sz, hsz, hszv⟩ := CarrierBody_size_spec c.payload f.payload hc.body
  rw [CarrierBody_size_eq] at hsz
  simp only [Result.ok.injEq] at hsz
  subst hsz
  have hres := ForwardRoute_reserves_spec ρ r hr f c hc
  rw [ForwardRoute_reserves_eq] at hres
  simp only [Result.ok.injEq] at hres
  have hmeta := metadata_supported_refines r f c hc
  have hstep : ∀ declared (ing eg : NativeIdentity),
      refusalOf (checkBodyModel ρ c.payload) = checkNative r declared ing eg f.payload →
      refusalOf (limitsModel ρ c) = limitsNative r declared ing eg f := by
    intro declared ing eg hcn
    unfold limitsModel limitsNative limitsNativeUnder
    unfold reserves at hres
    simp only [hres, hmeta, hc.envelope, hc.fields, hc.token, hr.envelopeSlots, hr.maxPayload,
      hr.maxToken, hwv, hszv]
    cases hsrc : (f.source == r.source)
    · have hb' : (f.source != r.source) = true := by simp [bne, hsrc]
      simp [hb', refusalOf, absCause]
    · have hb' : (f.source != r.source) = false := by simp [bne, hsrc]
      simp only [hb', true_and, Bool.true_and, Bool.true_eq_false, ite_false, decide_eq_true_eq, gt_iff_lt]
      by_cases h1 : r.envelopeSlots < headerWidth f
      · simp [h1, refusalOf, absCause]
      · simp only [h1, ite_false]
        cases he : envelope f
        · simp [refusalOf, absCause]
        · by_cases h2 : r.envelopeSlots < width f
          · simp [h2, refusalOf, absCause]
          · cases hm : metadataOK r.semantics r f
            · simp [h2, refusalOf, absCause]
            · simp only [h2, ite_false, Bool.not_true, Bool.false_or, Bool.true_eq_false, false_or, decide_false, Bool.false_eq_true]
              rw [← hcn]
              rcases checkBodyModel ρ c.payload with u | e
              · by_cases h3 : r.maxPayload < f.payload.size <;>
                  by_cases h4 : r.maxToken < (f.token.getD []).length <;>
                  simp [h3, h4, refusalOf, absCause]
              · simp [refusalOf]
  cases hi : r.ingressNative <;> cases he : r.egressNative <;>
    simp only [hi, he] at hcbr ⊢ <;>
    exact hstep _ _ _ hcbr

theorem limitsNative_none_metadata (r : Route) (declared : List NativeIdentity)
    (ing eg : NativeIdentity) (f : Frame) (h : limitsNative r declared ing eg f = none) :
    metadataOK r.semantics r f = true := by
  unfold limitsNative limitsNativeUnder at h
  split_ifs at h <;> simp_all

theorem routeRefusal_none_metadata (r : Route) (closed : Bool) (wall : Option Nat) (f : Frame)
    (h : routeRefusal r closed wall f = none) : metadataOK r.semantics r f = true := by
  have hmeta : ∀ declared (ing eg : NativeIdentity),
      refusalNative r declared ing eg closed wall f = none →
      metadataOK r.semantics r f = true := by
    intro declared ing eg href
    unfold refusalNative at href
    split at href
    · cases href
    · split at href
      · cases href
      · exact limitsNative_none_metadata r declared ing eg f href
  unfold routeRefusal at h
  cases hi : r.ingressNative <;> cases he : r.egressNative <;>
    simp only [hi, he] at h
  all_goals exact hmeta _ _ _ h

theorem ForwardRoute_check_frame_spec
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) (gate : routing.RouteGate)
    (wall : Option Std.U64) :
    ∃ o, routing.ForwardRoute.impl.check_frame ρ c gate wall = ok o ∧
      refusalOf o = routeRefusal r (isClosed gate) (wall.map (·.val)) f := by
  have hx := expiry_refines r f c hc wall
  obtain ⟨lo, hlo, hlor⟩ := ForwardRoute_check_limits_spec ρ r hr f c hc
  unfold routeRefusal refusalNative routing.ForwardRoute.impl.check_frame
  rw [← hx, expiry_eq]
  rcases expiryModel c wall with _ | e
  · cases gate with
    | Closed =>
      refine ⟨.Err .Gated, by simp, ?_⟩
      cases r.ingressNative <;> cases r.egressNative <;> rfl
    | Open =>
      refine ⟨lo, by simp [hlo], ?_⟩
      cases hi : r.ingressNative <;> cases he : r.egressNative <;>
        simpa [refusalOf, isClosed, hi, he] using hlor
  · refine ⟨.Err e, by simp, ?_⟩
    cases r.ingressNative <;> cases r.egressNative <;> rfl

/-- Admission returns the checked placement exactly when the spec refuses nothing, and the
placement is the spec transfer plan; otherwise it returns the spec refusal cause. -/
theorem ForwardRoute_admit_spec
    (ρ : routing.ForwardRoute M E) (r : Route) (hr : RouteMatches ρ r) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) (gate : routing.RouteGate)
    (wall : Option Std.U64) :
    ∃ v, routing.ForwardRoute.impl.admit ρ c gate wall = ok v ∧
      match v, routeRefusal r (isClosed gate) (wall.map (·.val)) f with
      | .Ok p, none => PlacementMatches p (transfer r f)
      | .Err e, some why => absCause e = why
      | _, _ => False := by
  obtain ⟨o, ho, hor⟩ := ForwardRoute_check_frame_spec ρ r hr f c hc gate wall
  unfold routing.ForwardRoute.impl.admit
  rw [ho, ← hor]
  rcases o with u | e
  · refine ⟨.Ok (placementModel c ρ.descriptor.path.egress ρ.descriptor.path.loan_access
      ρ.descriptor.path.output_layout), by simp [placement_eq], ?_⟩
    simp only [refusalOf] at hor ⊢
    exact placement_refines r f c hc _ _ _ hr.egress hr.access hr.outputLayout
      (routeRefusal_none_metadata r (isClosed gate) (wall.map (·.val)) f hor.symm)
  · exact ⟨.Err e, by simp, rfl⟩

/-! ## Declared closures -/

/-- Whether `cl` is declared, read off the descriptor. A setup index without a monitor declares
nothing, wherever it lies. -/
def declaresModel (ρ : routing.ForwardRoute M E) : routing.RouteClosure → Bool
  | .Disabled => true
  | .Tripped m c => decide (ρ.descriptor.monitors.val[m.val]?.join = some c)

theorem declares_eq (ρ : routing.ForwardRoute M E) (cl : routing.RouteClosure) :
    routing.ForwardRoute.impl.declares ρ cl = ok (declaresModel ρ cl) := by
  cases cl with
  | Disabled => rfl
  | Tripped m c =>
    unfold routing.ForwardRoute.impl.declares declaresModel
    simp only [lift, bind_ok, slice_get]
    rcases ρ.descriptor.monitors.val[m.val]? with _ | _ | d
    · simp
    · simp
    · by_cases h : d = c <;> simp [h]

theorem ForwardRoute_declares_spec (ρ : routing.ForwardRoute M E) (r : Route)
    (hr : RouteMatches ρ r) (cl : routing.RouteClosure) :
    routing.ForwardRoute.impl.declares ρ cl = ok (declared r (absClosure cl)) := by
  rw [declares_eq]
  cases cl with
  | Disabled => rfl
  | Tripped m c =>
    simp only [declaresModel, absClosure, declared, hr.monitors]
    rcases ρ.descriptor.monitors.val[m.val]?.join with _ | d
    · simp
    · by_cases h : d = c
      · simp [h]
      · have : d.val ≠ c.val := fun e => h (UScalar.eq_of_val_eq e)
        simp [h, this]

/-! ## Reverse reservation -/

theorem ReverseReservation_vacant_spec :
    ∃ v, routing.ReverseReservation.impl.vacant = ok v ∧ v.holder.map (·.val) = ({} : State).busy :=
  ⟨_, rfl, rfl⟩

theorem ReverseReservation_owner_spec (v : routing.ReverseReservation) (s : State)
    (h : v.holder.map (·.val) = s.busy) :
    ∃ o, routing.ReverseReservation.impl.owner v = ok o ∧ o.map (·.val) = s.busy := ⟨_, rfl, h⟩

/-- A claim succeeds exactly when the spec reservation is free (`attempts` requires
`busy.isNone`), and then records the occurrence as the reserved owner. -/
theorem ReverseReservation_claim_spec (v : routing.ReverseReservation) (s : State)
    (h : v.holder.map (·.val) = s.busy) (i : Std.U64) :
    ∃ res v', routing.ReverseReservation.impl.claim v i = ok (res, v') ∧
      (s.busy.isNone = true → res = .Ok () ∧ v'.holder.map (·.val) = some i.val) ∧
      (s.busy.isNone = false → res = .Err .Occupied ∧ v'.holder.map (·.val) = s.busy) := by
  unfold routing.ReverseReservation.impl.claim
  rcases hv : v.holder with _ | o
  · rw [hv] at h
    exact ⟨.Ok (), ⟨some i⟩, rfl, fun _ => ⟨rfl, rfl⟩, by simp [← h]⟩
  · rw [hv] at h
    exact ⟨.Err .Occupied, v, rfl, by simp [← h], fun _ => ⟨rfl, by simp [hv, h]⟩⟩

/-- Release refines `Event.reverseDone`. -/
theorem ReverseReservation_release_spec (v : routing.ReverseReservation) (s : State)
    (h : v.holder.map (·.val) = s.busy) (i : Std.U64) :
    ∃ res v', routing.ReverseReservation.impl.release v i = ok (res, v') ∧
      v'.holder.map (·.val) = (if s.busy == some i.val then none else s.busy) ∧
      (res = .Ok () ↔ s.busy == some i.val) := by
  unfold routing.ReverseReservation.impl.release
  rcases hv : v.holder with _ | o
  · rw [hv] at h
    exact ⟨.Err .NotOwner, ⟨none⟩, rfl, by simp [← h], by simp [← h]⟩
  · rw [hv] at h
    by_cases ho : o = i
    · subst ho
      exact ⟨.Ok (), ⟨none⟩, by simp, by simp [← h], by simp [← h]⟩
    · have : ¬ o.val = i.val := fun e => ho (UScalar.eq_of_val_eq e)
      exact ⟨.Err .NotOwner, v, by simp [ho], by simp [hv, ← h, this],
        by simp [← h, this]⟩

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
