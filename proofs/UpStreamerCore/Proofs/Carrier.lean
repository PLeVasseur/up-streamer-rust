-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Loops

/-!
# Refinement of `up_streamer_core::carrier` against `UPProtocol.Execution.Streamer` (Carrier.lean)

Payload size, header width, expiry, metadata reuse and egress placement of a carrier
description agree with `Payload.size`, `headerWidth`, `expiry`, `useRaw`, `metadataOK` and
`transfer` of every frame the description faithfully describes.
-/

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore

namespace UpStreamerCoreProofs

/-! ## Spec facts -/

theorem width_bounds (f : Frame) : 5 ≤ width f ∧ width f ≤ 12 := by
  unfold width
  refine ⟨Nat.le_add_right _ _, ?_⟩
  generalize hl : (List.count true _ : Nat) = n
  have : n ≤ 7 := hl ▸ le_trans List.count_le_length (le_of_eq rfl)
  omega

theorem u32_bne_val (x y : Std.U32) : (x != y) = (x.val != y.val) := by
  by_cases h : x = y
  · subst h; simp
  · have : x.val ≠ y.val := fun hv => h (UScalar.eq_of_val_eq hv)
    rw [bne_iff_ne.mpr h, bne_iff_ne.mpr this]

@[simp] theorem isClaimed_ite (b : Bool) :
    isClaimed (if b then .Claimed else .Unclaimed) = b := by cases b <;> rfl

@[simp] theorem isConverted_ite (b : Bool) :
    isConverted (if b then .Reused else .Converted) = !b := by cases b <;> rfl

/-! ## Models of the extracted functions -/

/-- Whether a sound specified conversion exists. -/
def soundConversion (c : carrier.OpaqueCarrier) : Bool :=
  match c.evidence.conversion with
  | .Absent => false
  | .Present d _ => isExact d

/-- Model of `reuses_metadata`. -/
def reusesModel (c : carrier.OpaqueCarrier) : Bool :=
  isEligible c.evidence.reuse &&
    ((isExact c.evidence.raw_decoding && !isChanged c.evidence.raw_coverage) ||
      (!soundConversion c && isExact c.evidence.raw_decoding))

/-- Model of `check_expiry`. Non-uProtocol UUIDs fail closed as `Expired`. -/
def expiryModel (c : carrier.OpaqueCarrier) (wall : Option Std.U64) :
    core.result.Result Unit forwarding.ForwardError :=
  if c.header.ttl_ms.val = 0 then .Ok ()
  else if !isUProtocolModel c.header.id then .Err .Expired
  else match wall with
    | none => .Err .ClockUnreadable
    | some now =>
      if (msbWord c.header.id).val / 65536 + c.header.ttl_ms.val < now.val then .Err .Expired
      else .Ok ()

/-- Payload presence. -/
def presentModel : carrier.CarrierBody → Bool
  | .Absent => false
  | _ => true

/-! ## Body -/

/-- Model of `CarrierBody::size`. -/
def bodySize : carrier.CarrierBody → Std.U64
  | .Absent => 0#u64
  | .Serialized _ l => l
  | .Loaned _ x _ => x

theorem CarrierBody_size_eq (b : carrier.CarrierBody) :
    carrier.CarrierBody.impl.size b = ok (bodySize b) := by
  cases b <;> rfl

theorem CarrierBody_size_spec (b : carrier.CarrierBody) (p : Payload) (h : BodyMatches b p) :
    ∃ n, carrier.CarrierBody.impl.size b = ok n ∧ n.val = p.size := by
  cases h with
  | absent => exact ⟨0#u64, rfl, rfl⟩
  | serialized e l bs hl => exact ⟨l, rfl, by simp [Payload.size, hl]⟩
  | loaned n x i s => exact ⟨x, rfl, rfl⟩

theorem CarrierBody_is_present_eq (b : carrier.CarrierBody) :
    carrier.CarrierBody.impl.is_present b = ok (presentModel b) := by
  cases b <;> simp [carrier.CarrierBody.impl.is_present, presentModel]

theorem CarrierBody_is_present_spec (b : carrier.CarrierBody) (p : Payload) (h : BodyMatches b p) :
    carrier.CarrierBody.impl.is_present b = ok (p != .absent) := by
  rw [CarrierBody_is_present_eq]
  cases h <;> rfl

/-! ## Construction and accessors -/

theorem OpaqueCarrier_new_eq (h : carrier.CarrierHeader) (b : carrier.CarrierBody)
    (e : carrier.MetadataEvidence) :
    carrier.OpaqueCarrier.impl.new h b e =
      ok (if 5 ≤ h.fields.val ∧ h.fields.val ≤ 12 ∧ isUProtocolModel h.id = true
          then .Ok ⟨h, b, e⟩ else .Err .Malformed) := by
  unfold carrier.OpaqueCarrier.impl.new
  simp only [global_simps, uuid_is_uprotocol_eq, bind_ok]
  by_cases h1 : h.fields.val < 5
  · have : ¬ (5 ≤ h.fields.val ∧ h.fields.val ≤ 12 ∧ isUProtocolModel h.id = true) := by omega
    simp [UScalar.lt_equiv, h1, this]
  · by_cases h2 : 12 < h.fields.val
    · have : ¬ (5 ≤ h.fields.val ∧ h.fields.val ≤ 12 ∧ isUProtocolModel h.id = true) := by omega
      simp [UScalar.lt_equiv, h1, h2, this]
    · cases hu : isUProtocolModel h.id
      · simp [UScalar.lt_equiv, h1, h2]
      · have : 5 ≤ h.fields.val ∧ h.fields.val ≤ 12 := by omega
        simp [UScalar.lt_equiv, h1, h2, this]

/-- For a frame's field width (always in `5..12`), `OpaqueCarrier::new` accepts the header
iff its UUID satisfies `Id.valid` (version 7, RFC 9562 variant), refusing all others as
`Malformed`. -/
theorem OpaqueCarrier_new_spec (f : Frame)
    (h : carrier.CarrierHeader) (b : carrier.CarrierBody) (e : carrier.MetadataEvidence)
    (hw : h.fields.val = width f)
    (hhi : (msbWord h.id).val = f.id.high.toNat)
    (hlo : (lsbWord h.id).val = f.id.low.toNat) :
    carrier.OpaqueCarrier.impl.new h b e =
      ok (if f.id.valid then .Ok ⟨h, b, e⟩ else .Err .Malformed) := by
  have hb := width_bounds f
  have hid : isUProtocolModel h.id = f.id.valid := by
    unfold isUProtocolModel Id.valid
    rw [hhi, hlo]
  rw [OpaqueCarrier_new_eq, hid]
  cases f.id.valid <;> simp [hw, hb.1, hb.2]

theorem OpaqueCarrier_source_spec (key : Uri → Std.U64) (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c) :
    carrier.OpaqueCarrier.impl.source c = ok (key f.source) := by
  simp [carrier.OpaqueCarrier.impl.source, hc.source]

theorem OpaqueCarrier_body_spec (key : Uri → Std.U64) (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c) :
    ∃ b, carrier.OpaqueCarrier.impl.body c = ok b ∧ BodyMatches b f.payload :=
  ⟨c.payload, rfl, hc.body⟩

theorem created_ms_eq (c : carrier.OpaqueCarrier) :
    ∃ v, carrier.OpaqueCarrier.impl.created_ms c = ok v ∧ v.val = (msbWord c.header.id).val / 65536 :=
  uuid_timestamp_ms_eq c.header.id

theorem OpaqueCarrier_created_ms_spec (key : Uri → Std.U64) (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c) :
    ∃ v, carrier.OpaqueCarrier.impl.created_ms c = ok v ∧ v.val = f.id.created := by
  obtain ⟨v, hv, hval⟩ := created_ms_eq c
  exact ⟨v, hv, by rw [hval, hc.high]; rfl⟩

theorem OpaqueCarrier_header_width_spec (key : Uri → Std.U64) (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c) :
    ∃ w, carrier.OpaqueCarrier.impl.header_width c = ok w ∧ w.val = headerWidth f := by
  have hb := width_bounds f
  have hf := hc.fields
  unfold carrier.OpaqueCarrier.impl.header_width headerWidth
  have hp := hc.body
  generalize c.payload = b at hp ⊢
  generalize f.payload = p at hp ⊢
  cases hp with
  | absent => exact ⟨_, rfl, by simp [hf]⟩
  | serialized e l bs _ => exact ⟨_, rfl, by simp [hf]⟩
  | loaned n x i s =>
    refine ⟨_, rfl, ?_⟩
    rw [u8_saturating_add_exact _ _ (by simp; omega)]
    simp [hf]

/-! ## Expiry -/

theorem expiry_eq (c : carrier.OpaqueCarrier) (wall : Option Std.U64) :
    carrier.OpaqueCarrier.impl.check_expiry c wall = ok (expiryModel c wall) := by
  obtain ⟨v, hv, hval⟩ := created_ms_eq c
  unfold carrier.OpaqueCarrier.impl.check_expiry expiryModel
  by_cases h0 : c.header.ttl_ms.val = 0
  · have : c.header.ttl_ms = 0#u32 := UScalar.eq_of_val_eq (by simpa using h0)
    simp [this]
  · have hne : c.header.ttl_ms ≠ 0#u32 := fun h => h0 (by simp [h])
    simp only [hne, ite_false, h0, uuid_is_uprotocol_eq, bind_ok]
    cases hu : isUProtocolModel c.header.id
    · simp
    · simp only [ite_true, Bool.not_true, Bool.false_eq_true, ite_false]
      cases wall with
      | none => rfl
      | some now =>
        have hcast : (UScalar.cast UScalarTy.U64 c.header.ttl_ms).val = c.header.ttl_ms.val :=
          UScalar.cast_val_mod_pow_greater_numBits_eq _ _ (by simp [UScalarTy.numBits])
        have hhi := (msbWord c.header.id).hBounds
        have htt := c.header.ttl_ms.hBounds
        have hsum := u64_saturating_add_exact v (UScalar.cast UScalarTy.U64 c.header.ttl_ms)
          (by rw [hval, hcast]; simp only [UScalarTy.numBits] at hhi htt ⊢; omega)
        rw [hval, hcast] at hsum
        simp only [hv, lift, bind_ok, gt_iff_lt, UScalar.lt_equiv, hsum]
        split <;> rfl

/-- Defense-in-depth fail-closed guarantee: any non-uProtocol UUID with positive TTL is
rejected as `Expired` regardless of the wall-clock sample. -/
theorem OpaqueCarrier_check_expiry_non_uprotocol_refused (c : carrier.OpaqueCarrier)
    (httl : c.header.ttl_ms.val ≠ 0) (hbad : isUProtocolModel c.header.id = false)
    (wall : Option Std.U64) :
    carrier.OpaqueCarrier.impl.check_expiry c wall = ok (.Err .Expired) := by
  rw [expiry_eq]
  simp [expiryModel, httl, hbad]

theorem expiry_refines (key : Uri → Std.U64) (r : Route) (f : Frame) (c : carrier.OpaqueCarrier)
    (hc : CarrierMatches key r f c) (wall : Option Std.U64) :
    refusalOf (expiryModel c wall) = expiry f (wall.map (·.val)) := by
  have httl := hc.ttl
  have hhigh := hc.high
  have hvalid : isUProtocolModel c.header.id = true := by
    unfold isUProtocolModel
    rw [hc.high, hc.low]
    exact hc.idValid
  unfold expiryModel expiry
  have hz : (f.ttl == 0) = decide (c.header.ttl_ms.val = 0) := by
    rw [httl]
    have : f.ttl = 0 ↔ f.ttl.toNat = 0 := ⟨fun h => by simp [h], fun h => UInt32.toNat_inj.mp h⟩
    cases h : f.ttl == 0 <;> simp_all
  rw [hz]
  by_cases h0 : c.header.ttl_ms.val = 0
  · simp [h0, refusalOf]
  · cases wall with
    | none => simp [h0, hvalid, refusalOf, absCause]
    | some now =>
      have h1 : f.ttl.toNat ≠ 0 := httl ▸ h0
      simp only [hvalid, Bool.not_true, Bool.false_eq_true, ite_false,
        Option.map_some, Id.created, hhigh, httl, h1]
      by_cases hlt : f.id.high.toNat / 65536 + f.ttl.toNat < now.val <;>
        simp [refusalOf, absCause, hlt]

theorem OpaqueCarrier_check_expiry_spec (key : Uri → Std.U64) (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c) (wall : Option Std.U64) :
    ∃ o, carrier.OpaqueCarrier.impl.check_expiry c wall = ok o ∧ refusalOf o = expiry f (wall.map (·.val)) :=
  ⟨_, expiry_eq c wall, expiry_refines key r f c hc wall⟩

/-! ## Header accessors used by admission -/

theorem token_length_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.impl.token_length c = ok c.header.token_length := rfl

theorem has_valid_envelope_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.impl.has_valid_envelope c = ok (isValid c.header.envelope) := by
  unfold carrier.OpaqueCarrier.impl.has_valid_envelope; cases c.header.envelope <;> rfl

theorem fields_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.impl.fields c = ok c.header.fields := rfl

/-! ## Metadata decision -/

theorem has_sound_conversion_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.impl.has_sound_conversion c = ok (soundConversion c) := by
  unfold carrier.OpaqueCarrier.impl.has_sound_conversion soundConversion
  rcases c.evidence.conversion with _ | ⟨d, _⟩
  · rfl
  · cases d <;> rfl

theorem reuses_metadata_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.impl.reuses_metadata c = ok (reusesModel c) := by
  obtain ⟨h, b, ⟨reuse, raw, cov, conv, decl, claim, lay⟩⟩ := c
  unfold carrier.OpaqueCarrier.impl.reuses_metadata reusesModel
  cases reuse <;> cases raw <;> cases cov <;>
    simp [has_sound_conversion_eq, soundConversion, isEligible, isExact, isChanged]

theorem metadata_supported_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.impl.metadata_supported c = ok (reusesModel c || soundConversion c) := by
  unfold carrier.OpaqueCarrier.impl.metadata_supported
  rw [reuses_metadata_eq]
  cases hr : reusesModel c <;> simp [has_sound_conversion_eq]

theorem soundConversion_refines (r : Route) (f : Frame) (c : carrier.OpaqueCarrier)
    (h : ConversionMatches r f c.evidence.conversion f.metadata.conversion) :
    soundConversion c = f.metadata.conversion.any (conversionSound r.semantics r f) := by
  unfold soundConversion
  generalize c.evidence.conversion = ev at h ⊢
  generalize f.metadata.conversion = out at h ⊢
  cases h with
  | absent => rfl
  | present d cov o hd _ => simpa using hd

theorem reusesModel_refines (key : Uri → Std.U64) (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c) :
    reusesModel c = useRaw r.semantics r f := by
  unfold reusesModel useRaw reuseSound
  rw [hc.reuse, soundConversion_refines r f c hc.conversion, hc.rawChanged]
  have hx := hc.rawExact
  unfold conversionSound at hx ⊢
  rw [hx]

theorem metadata_supported_refines (key : Uri → Std.U64) (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c) :
    (reusesModel c || soundConversion c) = metadataOK r.semantics r f := by
  unfold metadataOK
  rw [reusesModel_refines key r f c hc, soundConversion_refines r f c hc.conversion]

/-! ## Egress placement -/

/-- Model of `placement`. -/
def placementModel (c : carrier.OpaqueCarrier) (egress : carrier.CarrierLeg)
    (access : carrier.LoanAccess) (layout : Std.U32) : carrier.CarrierPlacement :=
  let reuse := reusesModel c
  let covered : carrier.CoverageChange :=
    if reuse then c.evidence.raw_coverage
    else match c.evidence.conversion with
      | .Absent => .Changed
      | .Present _ cov => cov
  let claimed := isClaimed c.evidence.claim && (reuse || !isChanged c.evidence.declared_change) &&
    !isChanged covered
  { layout := layout
    metadata := if reuse then .Reused else .Converted
    rebuilt := c.evidence.layout != layout
    claim := if claimed then .Claimed else .Unclaimed
    read_access := match c.payload with | .Loaned .. => some access | _ => none
    destination := egress
    copies := if (match egress with | .Slot => true | .Bytes => false) && presentModel c.payload
      then 1#u8 else 0#u8 }

theorem placement_eq (c : carrier.OpaqueCarrier) (egress : carrier.CarrierLeg)
    (access : carrier.LoanAccess) (layout : Std.U32) :
    carrier.OpaqueCarrier.impl.placement c egress access layout =
      ok (placementModel c egress access layout) := by
  unfold carrier.OpaqueCarrier.impl.placement placementModel
  rw [reuses_metadata_eq]
  obtain ⟨h, b, ⟨reuse, raw, cov, conv, decl, claim, lay⟩⟩ := c
  simp only []
  generalize reusesModel _ = ru
  cases ru <;> cases cov <;> cases decl <;> cases claim <;>
    (rcases conv with _ | ⟨d, cc⟩ <;> try cases cc) <;> cases b <;> cases egress <;>
    simp [CarrierBody_is_present_eq, presentModel, isClaimed, isChanged]

theorem placement_refines (key : Uri → Std.U64) (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches key r f c) (egress : carrier.CarrierLeg)
    (access : carrier.LoanAccess) (layout : Std.U32)
    (hegress : absLeg egress = r.egress) (haccess : absAccess access = r.nativePath)
    (hlayout : layout.val = r.outputLayout) (hok : metadataOK r.semantics r f = true) :
    PlacementMatches (placementModel c egress access layout) (transfer r f) := by
  have hru := reusesModel_refines key r f c hc
  have hsc := soundConversion_refines r f c hc.conversion
  have hok' := hok
  rw [← metadata_supported_refines key r f c hc] at hok'
  unfold transfer transferUnder placementModel
  constructor
  · simp [hlayout]
  · simp only [hru, isConverted_ite]
  · simp only [← hc.layout, ← hlayout, u32_bne_val]
  · simp only [isClaimed_ite, hru, hc.claim]
    cases hu : useRaw r.semantics r f
    · rw [hu] at hru
      simp only [hru, Bool.false_or] at hok'
      have hconv := hc.conversion
      generalize hev : c.evidence.conversion = ev at hconv hok'
      generalize hout : f.metadata.conversion = out at hconv
      cases hconv with
      | absent => simp [soundConversion, hev] at hok'
      | present d cov o _ hcov =>
        simp [hcov, hc.declared, Option.getD]
    · simp [hc.rawChanged]
  · have hp := hc.body
    generalize c.payload = b at hp ⊢
    generalize f.payload = p at hp ⊢
    cases hp <;> simp [haccess]
  · exact hegress
  · have hp := hc.body
    generalize c.payload = b at hp ⊢
    generalize f.payload = p at hp ⊢
    rw [← hegress]
    cases hp <;> cases egress <;> simp [absLeg, presentModel]
  · rfl

/-! ## Equality and cloning -/

theorem CarrierLeg_eq_spec (a b : carrier.CarrierLeg) :
    ∃ v, carrier.CarrierLeg.Insts.CoreCmpPartialEqCarrierLeg.eq a b = ok v ∧ (v = true ↔ a = b) := by
  cases a <;> cases b <;> simp [carrier.CarrierLeg.Insts.CoreCmpPartialEqCarrierLeg.eq]

theorem LoanAccess_eq_spec (a b : carrier.LoanAccess) :
    ∃ v, carrier.LoanAccess.Insts.CoreCmpPartialEqLoanAccess.eq a b = ok v ∧ (v = true ↔ a = b) := by
  cases a <;> cases b <;> simp [carrier.LoanAccess.Insts.CoreCmpPartialEqLoanAccess.eq]

theorem NativeIdentity_eq_spec (a b : carrier.NativeIdentity) :
    ∃ v, carrier.NativeIdentity.Insts.CoreCmpPartialEqNativeIdentity.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  obtain ⟨an, ae, aa⟩ := a
  obtain ⟨bn, be, ba⟩ := b
  unfold carrier.NativeIdentity.Insts.CoreCmpPartialEqNativeIdentity.eq
  by_cases hn : an = bn
  · by_cases he : ae = be
    · by_cases ha : aa = ba
      · subst hn; subst he; subst ha
        exact ⟨true, by simp, by simp⟩
      · exact ⟨false, by simp [hn, he, ha], by simp [ha]⟩
    · exact ⟨false, by simp [hn, he], by simp [he]⟩
  · exact ⟨false, by simp [hn], by simp [hn]⟩

theorem CarrierBody_eq_spec (a b : carrier.CarrierBody) :
    ∃ v, carrier.CarrierBody.Insts.CoreCmpPartialEqCarrierBody.eq a b = ok v ∧ (v = true ↔ a = b) := by
  cases a <;> cases b <;> simp only [carrier.CarrierBody.Insts.CoreCmpPartialEqCarrierBody.eq] <;>
    first
    | exact ⟨_, rfl, by simp⟩
    | (split <;> rename_i h <;> try split) <;> simp_all

theorem ProtectionClaim_eq_spec (a b : carrier.ProtectionClaim) :
    ∃ v, carrier.ProtectionClaim.Insts.CoreCmpPartialEqProtectionClaim.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  cases a <;> cases b <;> simp [carrier.ProtectionClaim.Insts.CoreCmpPartialEqProtectionClaim.eq]

theorem MetadataSource_eq_spec (a b : carrier.MetadataSource) :
    ∃ v, carrier.MetadataSource.Insts.CoreCmpPartialEqMetadataSource.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  cases a <;> cases b <;> simp [carrier.MetadataSource.Insts.CoreCmpPartialEqMetadataSource.eq]

theorem same_access_eq (a b : Option carrier.LoanAccess) :
    ∃ v, carrier.same_access a b = ok v ∧ (v = true ↔ a = b) := by
  rcases a with _ | a <;> rcases b with _ | b
  · exact ⟨true, rfl, by simp⟩
  · exact ⟨false, rfl, by simp⟩
  · exact ⟨false, rfl, by simp⟩
  · obtain ⟨v, hv, hiff⟩ := LoanAccess_eq_spec a b
    exact ⟨v, by simp [carrier.same_access, hv], by rw [hiff]; simp⟩

theorem CarrierPlacement_eq_spec (a b : carrier.CarrierPlacement) :
    ∃ v, carrier.CarrierPlacement.Insts.CoreCmpPartialEqCarrierPlacement.eq a b = ok v ∧
      (v = true ↔ a = b) := by
  obtain ⟨l, m, rb, cl, ra, d, cp⟩ := a
  obtain ⟨l', m', rb', cl', ra', d', cp'⟩ := b
  obtain ⟨vm, hm, im⟩ := MetadataSource_eq_spec m m'
  obtain ⟨vc, hcl, icl⟩ := ProtectionClaim_eq_spec cl cl'
  obtain ⟨va, ha, ia⟩ := same_access_eq ra ra'
  obtain ⟨vd, hd, id⟩ := CarrierLeg_eq_spec d d'
  unfold carrier.CarrierPlacement.Insts.CoreCmpPartialEqCarrierPlacement.eq
  simp only [hm, hcl, ha, hd, bind_ok]
  by_cases h1 : l = l'
  · by_cases h2 : rb = rb'
    · cases vm <;> cases vc <;> cases va <;> cases vd <;> simp_all
    · cases vm <;> cases vc <;> cases va <;> cases vd <;> simp_all
  · simp [h1]

end UpStreamerCoreProofs
