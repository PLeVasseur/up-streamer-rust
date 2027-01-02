-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Loops

/-!
# Refinement of `up_streamer_core::carrier` against `UPProtocol.Execution.Streamer` (Carrier.lean)

Full `UUri` equality and concreteness, checked ingress carrier derivation (`OpaqueCarrier::from_ingress`),
payload size, header width, expiry, metadata reuse and egress placement agree with `Payload.size`,
`headerWidth`, `expiry`, `useRaw`, `metadataOK`, `transfer`, and `faithfulUnder` for every frame
the description faithfully describes, with zero lossy address-key or injectivity assumptions.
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

/-! ## Full `UUri` equality, cloning, and concreteness -/

/-- Exact byte-prefix equality model of `AuthorityName::eq`. -/
def authorityEqModel (a b : up_core.uri.AuthorityName) : Bool :=
  a.byte_len == b.byte_len &&
  (List.range a.byte_len.val).all fun i =>
    (a.octets.val[i]?.getD 0#u8) == (b.octets.val[i]?.getD 0#u8)

/-- Full structural equality model of `UUri::eq`. -/
def uuriEqModel (a b : up_core.uri.UUri) : Bool :=
  a.entity_field.packed == b.entity_field.packed &&
  a.major_field == b.major_field &&
  a.resource_field == b.resource_field &&
  authorityEqModel a.authority_field b.authority_field

theorem array_byte_or_eq {N : Std.Usize} (buf : Array Std.U8 N) (index : Std.Usize)
    (fallback : Std.U8) :
    up_core.uri.array_byte_or buf index fallback = ok (buf.val[index.val]?.getD fallback) := by
  unfold up_core.uri.array_byte_or
  simp only [lift, bind_ok, slice_get]
  cases buf.val[index.val]? <;> rfl

theorem usize_wrapping_add_one {i n : Std.Usize} (h : i.val < n.val) :
    (core.num.Usize.wrapping_add i 1#usize).val = i.val + 1 := by
  have hn : n.val ≤ Usize.max := by scalar_tac
  have hm : Usize.max < 2 ^ UScalarTy.Usize.numBits := by scalar_tac
  simp only [core.num.Usize.wrapping_add, UScalar.wrapping_add]
  show (BitVec.ofNat _ (i.val + 1)).toNat = i.val + 1
  rw [BitVec.toNat_ofNat, Nat.mod_eq_of_lt (by omega)]

theorem authority_eq_loop_spec (a b : Array Std.U8 128#usize) (len : Std.Usize) :
    ∀ k (idx : Std.Usize), len.val - idx.val = k →
      up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq_loop a b len idx =
        ok ((List.range k).all fun d =>
          (a.val[idx.val + d]?.getD 0#u8) == (b.val[idx.val + d]?.getD 0#u8)) := by
  intro k
  induction k with
  | zero =>
    intro idx hk
    have hge : ¬ idx < len := by scalar_tac
    unfold up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq_loop
    rw [loop.eq_1]
    simp [up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq_loop.body, hge]
  | succ k ih =>
    intro idx hk
    have hlt : idx.val < len.val := by omega
    have hlt' : idx < len := by scalar_tac
    have hrange : List.range (k + 1) = 0 :: (List.range k).map (· + 1) := by
      rw [List.range_succ_eq_map]
    rw [hrange, List.all_cons, List.all_map]
    by_cases heq : (a.val[idx.val]?.getD 0#u8) = (b.val[idx.val]?.getD 0#u8)
    · have hbody : up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq_loop.body
          a b len idx = ok (.cont (core.num.Usize.wrapping_add idx 1#usize)) := by
        simp [up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq_loop.body, hlt',
          array_byte_or_eq, heq, lift]
      have hstep : up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq_loop a b len idx =
          up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq_loop a b len
            (core.num.Usize.wrapping_add idx 1#usize) := by
        conv_lhs => unfold up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq_loop; rw [loop.eq_1]
        simp only [hbody, bind_ok]
        rfl
      have hinc := usize_wrapping_add_one hlt
      rw [hstep, ih (core.num.Usize.wrapping_add idx 1#usize) (by omega)]
      simp only [Nat.add_zero, heq, beq_self_eq_true, Bool.true_and]
      congr 2
      funext d
      simp only [Function.comp_def, hinc, Nat.add_assoc, Nat.add_comm 1 d]
    · have hbody : up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq_loop.body
          a b len idx = ok (.done false) := by
        simp [up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq_loop.body, hlt',
          array_byte_or_eq, heq]
      have hbeq : ((a.val[idx.val]?.getD 0#u8) == (b.val[idx.val]?.getD 0#u8)) = false := by
        simp [heq]
      conv_lhs => unfold up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq_loop; rw [loop.eq_1]
      simp [hbody, hbeq]

theorem authority_eq_eq (a b : up_core.uri.AuthorityName) :
    up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq a b =
      ok (authorityEqModel a b) := by
  unfold up_core.uri.AuthorityName.Insts.CoreCmpPartialEqAuthorityName.eq authorityEqModel
  by_cases hlen : a.byte_len = b.byte_len
  · have hcast : (UScalar.cast .Usize a.byte_len).val = a.byte_len.val :=
      UScalar.cast_val_mod_pow_greater_numBits_eq _ _ (by
        cases System.Platform.numBits_eq <;> simp_all [UScalarTy.numBits])
    simp only [hlen, bne_self_eq_false, Bool.false_eq_true, ite_false, lift, bind_ok,
      beq_self_eq_true, Bool.true_and]
    have hloop := authority_eq_loop_spec a.octets b.octets (UScalar.cast .Usize b.byte_len)
      b.byte_len.val 0#usize (by rw [← hlen, hcast]; simp)
    simpa [hlen] using hloop
  · simp [hlen]

theorem EntityId_eq_spec (a b : up_core.uri.EntityId) :
    ∃ v, up_core.uri.EntityId.Insts.CoreCmpPartialEqEntityId.eq a b = ok v ∧ (v = true ↔ a = b) := by
  cases a; cases b
  simp [up_core.uri.EntityId.Insts.CoreCmpPartialEqEntityId.eq]

theorem uuri_eq_eq (a b : up_core.uri.UUri) :
    up_core.uri.UUri.Insts.CoreCmpPartialEqUUri.eq a b = ok (uuriEqModel a b) := by
  unfold up_core.uri.UUri.Insts.CoreCmpPartialEqUUri.eq
    up_core.uri.EntityId.Insts.CoreCmpPartialEqEntityId.eq uuriEqModel
  by_cases h1 : a.entity_field.packed = b.entity_field.packed
  · by_cases h2 : a.major_field = b.major_field
    · by_cases h3 : a.resource_field = b.resource_field
      · simp [h1, h2, h3, authority_eq_eq]
      · simp [h1, h2, h3]
    · simp [h1, h2]
  · simp [h1]

theorem string_toUTF8_inj {s t : String} (h : s.toUTF8 = t.toUTF8) : s = t :=
  String.toByteArray_inj.mp h

theorem authorityEqModel_matches {ru1 ru2 : up_core.uri.UUri} {su1 su2 : Uri}
    (h1 : UriMatches ru1 su1) (h2 : UriMatches ru2 su2) :
    authorityEqModel ru1.authority_field ru2.authority_field = decide (su1.host = su2.host) := by
  unfold authorityEqModel
  rw [Bool.eq_iff_iff, Bool.and_eq_true, beq_iff_eq, List.all_eq_true, decide_eq_true_eq]
  constructor
  · rintro ⟨hlen, hall⟩
    have hsz : su1.host.toUTF8.size = su2.host.toUTF8.size := by
      rw [← h1.hostLen, ← h2.hostLen, hlen]
    apply string_toUTF8_inj
    apply ByteArray.ext
    apply Array.ext
    · exact hsz
    · intro i hi1 hi2
      have hmem : i ∈ List.range ru1.authority_field.byte_len.val :=
        List.mem_range.mpr (by rw [h1.hostLen]; exact hi1)
      have heq := beq_iff_eq.mp (hall i hmem)
      have hb1 := h1.hostBytes i hi1
      have hb2 := h2.hostBytes i hi2
      cases hg1 : ru1.authority_field.octets.val[i]? with
      | none => rw [hg1] at hb1; cases hb1
      | some b1 =>
        rw [hg1] at hb1 heq
        cases hg2 : ru2.authority_field.octets.val[i]? with
        | none => rw [hg2] at hb2; cases hb2
        | some b2 =>
          rw [hg2] at heq hb2
          simp only [Option.getD_some] at heq
          simp only [Option.map_some, Option.some.injEq] at hb1 hb2
          subst heq
          have hv : su1.host.toUTF8.data[i]!.toNat = su2.host.toUTF8.data[i]!.toNat :=
            hb1.symm.trans hb2
          have hi1' : su1.host.toUTF8.data[i]! = su1.host.toUTF8.data[i] := by
            simp only [Array.getElem!_eq_getD, Array.getD, hi1, _root_.dite_true]; rfl
          have hi2' : su2.host.toUTF8.data[i]! = su2.host.toUTF8.data[i] := by
            simp only [Array.getElem!_eq_getD, Array.getD, hi2, _root_.dite_true]; rfl
          rw [hi1', hi2'] at hv
          exact UInt8.toNat_inj.mp hv
  · intro heq
    refine ⟨UScalar.eq_of_val_eq (by rw [h1.hostLen, h2.hostLen, heq]), fun i hi => ?_⟩
    have hi' : i < su1.host.toUTF8.size := by rw [← h1.hostLen]; exact List.mem_range.mp hi
    have hb1 := h1.hostBytes i hi'
    have hb2 := h2.hostBytes i (by rw [← heq]; exact hi')
    cases hg1 : ru1.authority_field.octets.val[i]? with
    | none => rw [hg1] at hb1; cases hb1
    | some b1 =>
      rw [hg1] at hb1
      cases hg2 : ru2.authority_field.octets.val[i]? with
      | none => rw [hg2] at hb2; cases hb2
      | some b2 =>
        rw [hg2] at hb2
        simp only [Option.map_some, Option.some.injEq] at hb1 hb2
        simp only [Option.getD_some, beq_iff_eq]
        rw [← heq] at hb2
        exact UScalar.eq_of_val_eq (hb1.trans hb2.symm)

theorem uuriEqModel_matches {ru1 ru2 : up_core.uri.UUri} {su1 su2 : Uri}
    (h1 : UriMatches ru1 su1) (h2 : UriMatches ru2 su2) :
    uuriEqModel ru1 ru2 = decide (su1 = su2) := by
  unfold uuriEqModel
  rw [authorityEqModel_matches h1 h2]
  rw [Bool.eq_iff_iff]
  simp only [Bool.and_eq_true, beq_iff_eq, decide_eq_true_eq]
  have hs1 := su1.service.toNat_lt
  have hs2 := su2.service.toNat_lt
  constructor
  · rintro ⟨⟨⟨he, hm⟩, hr⟩, hh⟩
    have hep : ru1.entity_field.packed.val = ru2.entity_field.packed.val := congrArg UScalar.val he
    rw [h1.entity, h2.entity] at hep
    have hsi : su1.service.toNat = su2.service.toNat := by omega
    have hii : su1.instanceId.toNat = su2.instanceId.toNat := by omega
    have hmi : su1.major.toNat = su2.major.toNat := by rw [← h1.major, ← h2.major, hm]
    have hri : su1.resource.toNat = su2.resource.toNat := by rw [← h1.resource, ← h2.resource, hr]
    obtain ⟨h1', s1, i1, m1, r1⟩ := su1
    obtain ⟨h2', s2, i2, m2, r2⟩ := su2
    simp only [Uri.mk.injEq]
    exact ⟨hh, UInt16.toNat_inj.mp hsi, UInt16.toNat_inj.mp hii,
      UInt8.toNat_inj.mp hmi, UInt16.toNat_inj.mp hri⟩
  · intro heq
    subst heq
    refine ⟨⟨⟨UScalar.eq_of_val_eq (by rw [h1.entity, h2.entity]),
      UScalar.eq_of_val_eq (by rw [h1.major, h2.major])⟩,
      UScalar.eq_of_val_eq (by rw [h1.resource, h2.resource])⟩, rfl⟩

theorem uuri_eq_spec {ru1 ru2 : up_core.uri.UUri} {su1 su2 : Uri}
    (h1 : UriMatches ru1 su1) (h2 : UriMatches ru2 su2) :
    up_core.uri.UUri.Insts.CoreCmpPartialEqUUri.eq ru1 ru2 = ok (decide (su1 = su2)) := by
  rw [uuri_eq_eq, uuriEqModel_matches h1 h2]

theorem uuri_clone_eq (u : up_core.uri.UUri) :
    up_core.uri.UUri.Insts.CoreCloneClone.clone u = ok u := by
  unfold up_core.uri.UUri.Insts.CoreCloneClone.clone
    up_core.uri.AuthorityName.Insts.CoreCloneClone.clone
    up_core.uri.EntityId.Insts.CoreCloneClone.clone
  have hcl : core.array.CloneArray.clone core.clone.CloneU8 u.authority_field.octets =
      ok u.authority_field.octets := by
    have hs := core.array.CloneArray.clone_spec core.clone.CloneU8 u.authority_field.octets
      (fun _ _ => rfl)
    obtain ⟨a, ha, heq⟩ := spec_value hs
    rw [ha, heq]
  simp [hcl, lift, core.clone.impls.CloneU8.clone, core.clone.impls.CloneU16.clone]

theorem entity_type_id_eq (e : up_core.uri.EntityId) :
    ∃ v, up_core.uri.EntityId.impl.type_id e = ok v ∧ v.val = e.packed.val % 65536 := by
  unfold up_core.uri.EntityId.impl.type_id
  have hand : (e.packed &&& 65535#u32).val = e.packed.val % 65536 := by
    have hbv : (e.packed &&& 65535#u32).val = e.packed.val &&& 65535 := by
      cases e with | mk p => cases p with | mk bv =>
        exact BitVec.toNat_and bv (BitVec.ofNat 32 65535)
    rw [hbv, show (65535 : Nat) = 2 ^ 16 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod]
  refine ⟨UScalar.cast .U16 (e.packed &&& 65535#u32), by simp [lift], ?_⟩
  change (e.packed &&& 65535#u32).val % 2 ^ 16 = _
  rw [hand, Nat.mod_eq_of_lt (Nat.mod_lt _ (by decide))]

theorem bitvec32_hi16 (bv : BitVec 32) :
    let b2 := ((bv >>> 8).setWidth 24 >>> 8).setWidth 16 |>.setWidth 8
    let b3 := (((bv >>> 8).setWidth 24 >>> 8).setWidth 16 >>> 8).setWidth 8 |>.setWidth 8
    (b2.setWidth 16 ||| ((b3.setWidth 8 ||| ((BitVec.ofNat 0 0).setWidth 8 <<< 8)).setWidth 16 <<< 8)) =
      (bv >>> 16).setWidth 16 := by
  ext i hi
  simp only [BitVec.getElem_or, BitVec.getElem_shiftLeft, BitVec.getElem_setWidth,
    BitVec.getLsbD_or, BitVec.getLsbD_shiftLeft,
    BitVec.getLsbD_setWidth, BitVec.getLsbD_ushiftRight, BitVec.getLsbD_ofNat]
  have hlt2 : 8 + i < 24 := by omega
  have heq : 8 + (8 + i) = 16 + i := by omega
  by_cases h8 : i < 8
  · simp [h8, hi, hlt2, heq]
  · have hsub1 : i - 8 < 8 := by omega
    have hge : 8 ≤ i := by omega
    simp [h8, hi, hlt2, hsub1, hge, heq]

theorem entity_instance_id_eq (e : up_core.uri.EntityId) :
    ∃ v, up_core.uri.EntityId.impl.instance_id e = ok v ∧ v.val = e.packed.val / 65536 := by
  unfold up_core.uri.EntityId.impl.instance_id
  cases e with | mk p =>
  obtain ⟨bv⟩ := p
  have hbytes : (core.num.U32.to_le_bytes ⟨bv⟩).val =
      [⟨bv.setWidth 8⟩,
       ⟨((bv >>> 8).setWidth 24).setWidth 8⟩,
       ⟨(((bv >>> 8).setWidth 24 >>> 8).setWidth 16).setWidth 8⟩,
       ⟨((((bv >>> 8).setWidth 24 >>> 8).setWidth 16 >>> 8).setWidth 8).setWidth 8⟩] := by
    simp [core.num.U32.to_le_bytes, BitVec.toLEBytes]
  refine ⟨core.num.U16.from_le_bytes (Array.make 2#usize
    [⟨(((bv >>> 8).setWidth 24 >>> 8).setWidth 16).setWidth 8⟩,
     ⟨((((bv >>> 8).setWidth 24 >>> 8).setWidth 16 >>> 8).setWidth 8).setWidth 8⟩]),
    by simp [lift, Array.index_usize, hbytes], ?_⟩
  change (BitVec.fromLEBytes
    [(((bv >>> 8).setWidth 24 >>> 8).setWidth 16).setWidth 8,
     ((((bv >>> 8).setWidth 24 >>> 8).setWidth 16 >>> 8).setWidth 8).setWidth 8]).toNat =
    bv.toNat / 65536
  have hbv := congrArg BitVec.toNat (bitvec32_hi16 bv)
  simp only [BitVec.toNat_setWidth, BitVec.toNat_ushiftRight, Nat.shiftRight_eq_div_pow] at hbv
  have hlt : bv.toNat / 2 ^ 16 < 2 ^ 16 := by have := bv.isLt; omega
  rw [Nat.mod_eq_of_lt hlt] at hbv
  simpa [BitVec.fromLEBytes] using hbv

theorem uuri_is_concrete_matches {ru : up_core.uri.UUri} {su : Uri}
    (h : UriMatches ru su) (hv : su.valid = true) :
    up_core.uri.UUri.impl.is_concrete ru = ok su.concrete := by
  have hs := su.service.toNat_lt
  have hi := su.instanceId.toNat_lt
  obtain ⟨ty, hty, htyv⟩ := entity_type_id_eq ru.entity_field
  obtain ⟨inst, hinst, hinstv⟩ := entity_instance_id_eq ru.entity_field
  have hty_eq : ty.val = su.service.toNat := by rw [htyv, h.entity]; omega
  have hinst_eq : inst.val = su.instanceId.toNat := by rw [hinstv, h.entity]; omega
  have hwa : up_core.uri.UUri.impl.has_wildcard_authority ru = ok (su.host == "*") := by
    unfold up_core.uri.UUri.impl.has_wildcard_authority
      up_core.uri.authority.AuthorityName.impl.is_wildcard
    by_cases hl : ru.authority_field.byte_len = 1#u8
    · have hsz : su.host.toUTF8.size = 1 := by rw [← h.hostLen, hl]; rfl
      have hb0 := h.hostBytes 0 (by omega)
      cases hg0 : ru.authority_field.octets.val[0]? with
      | none => rw [hg0] at hb0; cases hb0
      | some b0 =>
        rw [hg0] at hb0
        simp only [Option.map_some, Option.some.injEq] at hb0
        have h0eq : ru.authority_field.octets.val[0] = b0 := by
          rw [List.getElem?_eq_getElem (by simp)] at hg0
          exact Option.some.inj hg0
        have hidx : Array.index_usize ru.authority_field.octets 0#usize = ok b0 := by
          simp [Array.index_usize, h0eq]
        simp only [hl, ite_true, hidx, bind_ok, global_simps]
        congr 1
        rw [Bool.eq_iff_iff, decide_eq_true_eq, beq_iff_eq]
        constructor
        · intro heq
          apply string_toUTF8_inj
          apply ByteArray.ext
          apply Array.ext
          · exact hsz
          · intro i hi1 hi2
            have hsz' : su.host.toUTF8.data.size = 1 := hsz
            have hi0 : i = 0 := by omega
            subst hi0
            have h0 : su.host.toUTF8.data[0]! = su.host.toUTF8.data[0] := by
              simp only [Array.getElem!_eq_getD, Array.getD, hi1, _root_.dite_true]; rfl
            rw [h0] at hb0
            have hv0 : su.host.toUTF8.data[0].toNat = 42 := by
              rw [← hb0, heq]; rfl
            exact UInt8.toNat_inj.mp hv0
        · intro heq
          apply UScalar.eq_of_val_eq
          rw [hb0, heq]; decide
    · have hne : su.host ≠ "*" := fun heq => by
        have h1 : ru.authority_field.byte_len.val = 1 := by rw [h.hostLen, heq]; decide
        exact hl (UScalar.eq_of_val_eq h1)
      simp [hl, hne]
  have hwt : up_core.uri.UUri.impl.has_wildcard_entity_type ru = ok (su.service == 65535) := by
    unfold up_core.uri.UUri.impl.has_wildcard_entity_type
      up_core.uri.EntityId.impl.has_wildcard_type
    simp only [hty, bind_ok, global_simps]
    congr 1
    rw [Bool.eq_iff_iff, decide_eq_true_eq, beq_iff_eq]
    constructor
    · intro heq; exact UInt16.toNat_inj.mp (by rw [← hty_eq, heq]; rfl)
    · intro heq; exact UScalar.eq_of_val_eq (by rw [hty_eq, heq]; rfl)
  have hwi : up_core.uri.UUri.impl.has_wildcard_entity_instance ru = ok (su.instanceId == 65535) := by
    unfold up_core.uri.UUri.impl.has_wildcard_entity_instance
      up_core.uri.EntityId.impl.has_wildcard_instance
    simp only [hinst, bind_ok, global_simps]
    congr 1
    rw [Bool.eq_iff_iff, decide_eq_true_eq, beq_iff_eq]
    constructor
    · intro heq; exact UInt16.toNat_inj.mp (by rw [← hinst_eq, heq]; rfl)
    · intro heq; exact UScalar.eq_of_val_eq (by rw [hinst_eq, heq]; rfl)
  have hwv : up_core.uri.UUri.impl.has_wildcard_version ru = ok (su.major == 255) := by
    unfold up_core.uri.UUri.impl.has_wildcard_version
    simp only [global_simps]
    congr 1
    rw [Bool.eq_iff_iff, decide_eq_true_eq, beq_iff_eq]
    constructor
    · intro heq; exact UInt8.toNat_inj.mp (by rw [← h.major, heq]; rfl)
    · intro heq; exact UScalar.eq_of_val_eq (by rw [h.major, heq]; rfl)
  have hwr : up_core.uri.UUri.impl.has_wildcard_resource_id ru = ok (su.resource == 65535) := by
    unfold up_core.uri.UUri.impl.has_wildcard_resource_id
    simp only [global_simps]
    congr 1
    rw [Bool.eq_iff_iff, decide_eq_true_eq, beq_iff_eq]
    constructor
    · intro heq; exact UInt16.toNat_inj.mp (by rw [← h.resource, heq]; rfl)
    · intro heq; exact UScalar.eq_of_val_eq (by rw [h.resource, heq]; rfl)
  unfold up_core.uri.UUri.impl.is_concrete up_core.uri.UUri.impl.is_wildcard Uri.concrete
  simp only [hwa, hwt, hwi, hwv, hwr, bind_ok, hv, Bool.true_and]
  cases h1 : (su.host == "*") <;> cases h2 : (su.service == 65535) <;>
    cases h3 : (su.instanceId == 65535) <;> cases h4 : (su.major == 255) <;>
    cases h5 : (su.resource == 65535) <;> simp [bne, h1, h2, h3, h4, h5]

/-! ## Models of the extracted functions -/

/-- Model of `reuses_metadata`. -/
def reusesModel (c : carrier.OpaqueCarrier) : Bool :=
  match c.evidence.mode with
  | .Reused _ => true
  | _ => false

/-- Model of `metadata_supported`. -/
def supportedModel (c : carrier.OpaqueCarrier) : Bool :=
  match c.evidence.mode with
  | .Unsupported => false
  | _ => true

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

/-- Model of `LeaseEvidence::is_valid`. -/
def leaseValidModel (l : up_core.frame.LeaseEvidence) : Bool :=
  let alignOk := l.payload_align != 0#u32 &&
    ((l.payload_align &&& core.num.U32.wrapping_sub l.payload_align 1#u32) == 0#u32)
  let baseOk :=
    if l.payload_base == 0#usize then true
    else
      let alignMask := core.num.Usize.wrapping_sub (UScalar.cast .Usize l.payload_align) 1#usize
      ((l.payload_base &&& alignMask) == 0#usize) &&
      (Usize.checked_add l.payload_base (UScalar.cast .Usize l.extent)).isSome
  alignOk && decide (l.initialized_len.val ≤ l.extent.val) && baseOk

theorem lease_is_valid_eq (l : up_core.frame.LeaseEvidence) :
    up_core.frame.LeaseEvidence.impl.is_valid l = ok (leaseValidModel l) := by
  unfold up_core.frame.LeaseEvidence.impl.is_valid leaseValidModel
  simp only [lift, bind_ok]
  have halign : (if (l.payload_align != 0#u32) = true then
      ok (decide (l.payload_align &&& core.num.U32.wrapping_sub l.payload_align 1#u32 = 0#u32))
      else ok false) =
      ok (l.payload_align != 0#u32 &&
        ((l.payload_align &&& core.num.U32.wrapping_sub l.payload_align 1#u32) == 0#u32)) := by
    by_cases ha : l.payload_align != 0#u32
    · by_cases hp : l.payload_align &&& core.num.U32.wrapping_sub l.payload_align 1#u32 = 0#u32 <;>
        simp [ha, hp]
    · simp [ha]
  have hbase : (if l.payload_base = 0#usize then ok true else
      if l.payload_base &&&
          core.num.Usize.wrapping_sub (UScalar.cast .Usize l.payload_align) 1#usize = 0#usize
      then ok (core.option.Option.is_some (Usize.checked_add l.payload_base (UScalar.cast .Usize l.extent)))
      else ok false) =
      ok (if l.payload_base == 0#usize then true else
        ((l.payload_base &&&
          core.num.Usize.wrapping_sub (UScalar.cast .Usize l.payload_align) 1#usize) == 0#usize) &&
        (Usize.checked_add l.payload_base (UScalar.cast .Usize l.extent)).isSome) := by
    by_cases hb : l.payload_base = 0#usize
    · simp [hb]
    · by_cases hal : l.payload_base &&&
          core.num.Usize.wrapping_sub (UScalar.cast .Usize l.payload_align) 1#usize = 0#usize <;>
        simp [hb, hal, core.option.Option.is_some]
  rw [halign, bind_ok, hbase, bind_ok]
  by_cases h1 : (l.payload_align != 0#u32 &&
      ((l.payload_align &&& core.num.U32.wrapping_sub l.payload_align 1#u32) == 0#u32)) = true
  · by_cases hle : l.initialized_len.val ≤ l.extent.val
    · have hle' : l.initialized_len ≤ l.extent := by scalar_tac
      simp [h1, hle, hle']
    · have hle' : ¬ l.initialized_len ≤ l.extent := by scalar_tac
      simp [h1, hle, hle']
  · simp [h1]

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

/-! ## MetadataEvidence constructors -/

theorem MetadataEvidence_reused_spec (r : Route) (f : Frame) (layout : Std.U32)
    (cov : carrier.CoverageChange) (claim : carrier.ProtectionClaim)
    (hru : useRaw r.semantics r f = true)
    (hcov : isChanged cov =
      r.semantics.coveredInputChanged f.layout f.metadata.raw r.outputLayout f.metadata.raw)
    (hcl : isClaimed claim = f.claimed) (hlay : layout.val = f.layout) :
    ∃ e, carrier.MetadataEvidence.impl.reused layout cov claim = ok e ∧ MetadataMatches r f e :=
  ⟨_, rfl, .reused cov claim layout hru hcov hcl hlay⟩

theorem MetadataEvidence_converted_spec (r : Route) (f : Frame) (layout : Std.U32)
    (cov decl : carrier.CoverageChange) (claim : carrier.ProtectionClaim) (out : Bytes)
    (hru : useRaw r.semantics r f = false) (hout : f.metadata.conversion = some out)
    (hsound : conversionSound r.semantics r f out = true)
    (hcov : isChanged cov =
      r.semantics.coveredInputChanged f.layout f.metadata.raw r.outputLayout out)
    (hdecl : isChanged decl = f.metadata.changed)
    (hcl : isClaimed claim = f.claimed) (hlay : layout.val = f.layout) :
    ∃ e, carrier.MetadataEvidence.impl.converted layout cov decl claim = ok e ∧
      MetadataMatches r f e :=
  ⟨_, rfl, .converted cov decl claim layout out hru hout hsound hcov hdecl hcl hlay⟩

theorem MetadataEvidence_unsupported_spec (r : Route) (f : Frame) (layout : Std.U32)
    (hok : metadataOK r.semantics r f = false) (hcl : f.claimed = false)
    (hlay : layout.val = f.layout) :
    ∃ e, carrier.MetadataEvidence.impl.unsupported layout = ok e ∧ MetadataMatches r f e :=
  ⟨_, rfl, .unsupported .Unclaimed layout hok hcl.symm hlay⟩

/-! ## Checked ingress construction (`OpaqueCarrier::from_ingress`) -/

/-- Exact relation between borrowed ingress attributes, payload length / native representation /
lease evidence, and the spec `Frame` being described. -/
structure IngressInputsMatch (attrs : up_core.attributes.header.UAttributesRef)
    (payloadLen : Option Std.U32) (nativeRepr : Option Std.U64)
    (lease : up_core.frame.LeaseEvidence) (f : Frame) : Prop where
  id : ∃ id, attrs.id = some id ∧ (msbWord id).val = f.id.high.toNat ∧
    (lsbWord id).val = f.id.low.toNat
  source : ∃ u, attrs.source = some u ∧ UriMatches u f.source
  ttl : attrs.ttl.val = f.ttl.toNat
  sinkPresent : attrs.sink.isSome = f.sink.isSome
  tokenPresent : attrs.token.isSome = f.token.isSome
  tokenLen : match attrs.token with
    | none => f.token = none
    | some bs => bs.val.length = (f.token.getD []).length ∧ bs.val.length ≤ 4294967295
  reqidPresent : attrs.request_id.isSome = f.reqid.isSome
  statusPresent : attrs.commstatus.isSome = f.status.isSome
  permPresent : attrs.permission_level.isSome = f.permission.isSome
  tracePresent : attrs.traceparent.isSome = f.trace.isSome
  validateOk : ∃ r, up_core.attributes.validate.UAttributesRef.impl.validate attrs
    (if payloadLen.isNone then false else if nativeRepr.isNone then true else attrs.encoding.isSome) =
    ok r ∧ (match r with | .Ok _ => true | .Err _ => false) = envelope f
  payloadMatch : match f.payload with
    | .absent => payloadLen = none ∧ nativeRepr = none
    | .serialized enc bs =>
      ∃ len, payloadLen = some len ∧ nativeRepr = none ∧ len.val = bs.length ∧
        toU16 (attrs.encoding.getD 0#u16) = enc
    | .native repr ext init _ =>
      ∃ len reprU, payloadLen = some len ∧ nativeRepr = some reprU ∧
        reprU.val = repr ∧ len.val = ext ∧ lease.initialized_len.val = init

theorem validate_has_payload_eq (payloadLen : Option Std.U32) (nativeRepr : Option Std.U64)
    (encoding : Option up_core.attributes.encoding.EncodingId) :
    carrier.validate_has_payload payloadLen nativeRepr encoding =
      ok (if payloadLen.isNone then false else if nativeRepr.isNone then true else encoding.isSome) := by
  unfold carrier.validate_has_payload
  cases payloadLen <;> cases nativeRepr <;> cases encoding <;>
    simp [core.option.Option.is_none, core.option.Option.is_some]

theorem flag_u8_eq (b : Bool) : carrier.flag_u8 b = ok (if b then 1#u8 else 0#u8) := by
  cases b <;> rfl

theorem add_flag_u8 (a : Std.U8) (b : Bool) (h : a.val < 255) :
    (core.num.U8.saturating_add a (if b then 1#u8 else 0#u8)).val =
      a.val + (if b then 1 else 0) := by
  cases b
  · simpa using u8_saturating_add_exact a 0#u8 (by simp; omega)
  · simpa using u8_saturating_add_exact a 1#u8 (by simp; omega)

theorem fields_sum_eq (b1 b2 b3 b4 b5 b6 b7 : Bool) :
    (core.num.U8.saturating_add
      (core.num.U8.saturating_add
        (core.num.U8.saturating_add
          (core.num.U8.saturating_add
            (core.num.U8.saturating_add
              (core.num.U8.saturating_add
                (core.num.U8.saturating_add 5#u8 (if b1 then 1#u8 else 0#u8))
                (if b2 then 1#u8 else 0#u8))
              (if b3 then 1#u8 else 0#u8))
            (if b4 then 1#u8 else 0#u8))
          (if b5 then 1#u8 else 0#u8))
        (if b6 then 1#u8 else 0#u8))
      (if b7 then 1#u8 else 0#u8)).val =
    5 + [b1, b2, b3, b4, b5, b6, b7].count true := by
  have h1 := add_flag_u8 5#u8 b1 (by decide)
  have h2 := add_flag_u8 _ b2 (by rw [h1]; cases b1 <;> decide)
  have h3 := add_flag_u8 _ b3 (by rw [h2, h1]; cases b1 <;> cases b2 <;> decide)
  have h4 := add_flag_u8 _ b4 (by rw [h3, h2, h1]; cases b1 <;> cases b2 <;> cases b3 <;> decide)
  have h5 := add_flag_u8 _ b5 (by
    rw [h4, h3, h2, h1]; cases b1 <;> cases b2 <;> cases b3 <;> cases b4 <;> decide)
  have h6 := add_flag_u8 _ b6 (by
    rw [h5, h4, h3, h2, h1]
    cases b1 <;> cases b2 <;> cases b3 <;> cases b4 <;> cases b5 <;> decide)
  have h7 := add_flag_u8 _ b7 (by
    rw [h6, h5, h4, h3, h2, h1]
    cases b1 <;> cases b2 <;> cases b3 <;> cases b4 <;> cases b5 <;> cases b6 <;> decide)
  rw [h7, h6, h5, h4, h3, h2, h1]
  simp only [List.count_cons, List.count_nil]
  cases b1 <;> cases b2 <;> cases b3 <;> cases b4 <;> cases b5 <;> cases b6 <;> cases b7 <;> decide

/-- Model of `is_serialized`. -/
def isSerializedModel : carrier.CarrierBody → Bool
  | .Serialized _ _ => true
  | _ => false

/-- Per-arrival lease gate for a forwarded payload length. -/
def payloadLeaseOk (payloadLen : Option Std.U32) (lease : up_core.frame.LeaseEvidence) : Prop :=
  match payloadLen with
  | none => True
  | some flen => lease.payload_base ≠ 0#usize ∧ flen.val ≤ lease.initialized_len.val

/-- `OpaqueCarrier::from_ingress` enforces UUIDv7 validity, full `UUri` equality with the route
source (zero key-injectivity hypothesis), `LeaseEvidence::is_valid`, non-zero `payload_base`
whenever a payload is present, and strict separation of forwarded payload length (`payload_len`)
from loan capacity (`lease.extent`), enforcing `forwarded_len <= lease.initialized_len <= lease.extent`
and producing a carrier satisfying `CarrierMatches r f c`. -/
theorem OpaqueCarrier_from_ingress_spec (r : Route) (f : Frame)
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
        (¬ leaseOk → res = .Err .LoanRejected)) := by
  obtain ⟨uid, hid, hhi, hlo⟩ := hin.id
  obtain ⟨srcU, hsrcU, hsrcM⟩ := hin.source
  obtain ⟨valRes, hval, hvalEnv⟩ := hin.validateOk
  have hidValid : isUProtocolModel uid = f.id.valid := by
    unfold isUProtocolModel Id.valid; rw [hhi, hlo]
  have hvalIsOk : core.result.Result.is_ok valRes = ok (envelope f) := by
    cases valRes <;> simpa [core.result.Result.is_ok] using hvalEnv
  unfold carrier.OpaqueCarrier.impl.from_ingress
  simp only [hid, uuid_is_uprotocol_eq, hidValid, bind_ok]
  cases hfvalid : f.id.valid
  · exact ⟨.Err .Malformed, by simp, fun _ => rfl, fun h => (by cases h), fun h => (by cases h)⟩
  simp only [ite_true, bind_ok, validate_has_payload_eq, hval, hvalIsOk]
  have hcrs : carrier.check_route_source attrs.source routeSource =
      ok (if f.source = r.source then .Ok routeSource else .Err .Unreserved) := by
    unfold carrier.check_route_source
    simp only [hsrcU, uuri_eq_spec hsrcM hsrc, bind_ok]
    by_cases he : f.source = r.source
    · simp [he, uuri_clone_eq]
    · simp [he]
  rw [hcrs]
  by_cases hsame : f.source = r.source
  swap
  · exact ⟨.Err .Unreserved, by simp [hsame], fun h => (by cases h), fun _ _ => rfl,
      fun _ h => absurd h hsame⟩
  simp only [hsame, ite_true, bind_ok, lease_is_valid_eq]
  have hleaseLe : leaseValidModel lease = true → lease.initialized_len.val ≤ lease.extent.val := by
    intro hl
    unfold leaseValidModel at hl
    simp only [Bool.and_eq_true, decide_eq_true_eq] at hl
    exact hl.1.2
  cases hlv : leaseValidModel lease
  · refine ⟨.Err .LoanRejected, by simp, fun h => (by cases h), fun _ h => absurd rfl h,
      fun _ _ => ⟨fun h => absurd h.1 (by simp), fun _ => rfl⟩⟩
  simp only [ite_true]
  have htok : ∃ tl, carrier.measure_token attrs.token = ok (tl, true) ∧
      tl.val = (f.token.getD []).length := by
    unfold carrier.measure_token
    have htl := hin.tokenLen
    rcases htk : attrs.token with _ | bs
    · rw [htk] at htl; exact ⟨0#u32, rfl, by simp [htl]⟩
    · rw [htk] at htl
      have hlen : (Slice.len bs).val = bs.val.length := by simp
      have hle : (Slice.len bs) ≤ 4294967295#usize := by scalar_tac
      have hcast : (UScalar.cast .U32 (Slice.len bs)).val = bs.val.length := by scalar_tac
      exact ⟨UScalar.cast .U32 (Slice.len bs),
        by simp [up_core.platform.usize_to_u32, hle, lift], by rw [hcast, htl.1]⟩
  obtain ⟨tl, htokEq, htokVal⟩ := htok
  have hbodyAnd :
      payloadLeaseOk payloadLen lease →
      ∃ b, carrier.build_carrier_body payloadLen nativeRepr attrs.encoding lease = ok (.Ok b) ∧
        BodyMatches b f.payload ∧
        (∀ flen, payloadLen = some flen → (bodySize b).val = flen.val) ∧
        isSerializedModel b =
          (match f.payload with | .serialized _ _ => true | _ => false) := by
    intro hgate
    have hpm := hin.payloadMatch
    cases hfp : f.payload with
    | absent =>
      rw [hfp] at hpm
      obtain ⟨rfl, rfl⟩ := hpm
      exact ⟨.Absent, rfl, .absent, fun _ h => (by cases h), rfl⟩
    | serialized enc bs =>
      rw [hfp] at hpm
      obtain ⟨len, rfl, rfl, hlen, henc⟩ := hpm
      obtain ⟨hbnz, hfle⟩ := hgate
      have hnotgt : ¬ len > lease.initialized_len := by scalar_tac
      have hcast : (UScalar.cast .U64 len).val = len.val :=
        UScalar.cast_val_mod_pow_greater_numBits_eq _ _ (by simp [UScalarTy.numBits])
      refine ⟨.Serialized (attrs.encoding.getD 0#u16) (UScalar.cast .U64 len), ?_, ?_, ?_, rfl⟩
      · unfold carrier.build_carrier_body
        cases attrs.encoding <;> simp [hbnz, hnotgt, lift]
      · rw [← henc]
        exact .serialized (attrs.encoding.getD 0#u16) (UScalar.cast .U64 len) bs (by rw [hcast, hlen])
      · intro flen hfe; cases hfe; exact hcast
    | native repr ext init storage =>
      rw [hfp] at hpm
      obtain ⟨len, reprU, rfl, rfl, hrepr, hext, hinit⟩ := hpm
      obtain ⟨hbnz, hfle⟩ := hgate
      have hnotgt : ¬ len > lease.initialized_len := by scalar_tac
      have hcast1 : (UScalar.cast .U64 len).val = len.val :=
        UScalar.cast_val_mod_pow_greater_numBits_eq _ _ (by simp [UScalarTy.numBits])
      have hcast2 : (UScalar.cast .U64 lease.initialized_len).val = lease.initialized_len.val :=
        UScalar.cast_val_mod_pow_greater_numBits_eq _ _ (by simp [UScalarTy.numBits])
      refine ⟨.Loaned reprU (UScalar.cast .U64 len) (UScalar.cast .U64 lease.initialized_len),
        by simp [carrier.build_carrier_body, hbnz, hnotgt, lift], ?_, ?_, rfl⟩
      · have : BodyMatches (.Loaned reprU (UScalar.cast .U64 len) (UScalar.cast .U64 lease.initialized_len))
            (.native reprU.val (UScalar.cast .U64 len).val (UScalar.cast .U64 lease.initialized_len).val storage) :=
          .loaned _ _ _ storage
        rwa [hrepr, hcast1, hext, hcast2, hinit] at this
      · intro flen hfe; cases hfe; exact hcast1
  by_cases hgate : payloadLeaseOk payloadLen lease
  · obtain ⟨b, hbeq, hbm, hbsz, hbser⟩ := hbodyAnd hgate
    have hiser : carrier.is_serialized b = ok (isSerializedModel b) := by
      cases b <;> rfl
    let flds : Std.U8 :=
      core.num.U8.saturating_add
        (core.num.U8.saturating_add
          (core.num.U8.saturating_add
            (core.num.U8.saturating_add
              (core.num.U8.saturating_add
                (core.num.U8.saturating_add
                  (core.num.U8.saturating_add 5#u8
                    (if core.option.Option.is_some attrs.sink then 1#u8 else 0#u8))
                  (if core.option.Option.is_some attrs.token then 1#u8 else 0#u8))
                (if core.option.Option.is_some attrs.request_id then 1#u8 else 0#u8))
              (if core.option.Option.is_some attrs.commstatus then 1#u8 else 0#u8))
            (if core.option.Option.is_some attrs.permission_level then 1#u8 else 0#u8))
          (if core.option.Option.is_some attrs.traceparent then 1#u8 else 0#u8))
        (if isSerializedModel b then 1#u8 else 0#u8)
    refine ⟨.Ok ⟨⟨routeSource, uid, attrs.ttl, (true && envelope f), flds, tl⟩, b, evidence⟩, ?_,
      fun h => (by cases h), fun _ h => absurd rfl h, fun _ _ => ⟨fun _ => ⟨_, rfl, ?_, ?_⟩,
        fun h => absurd ⟨trivial, hgate⟩ h⟩⟩
    · simp only [hbeq, htokEq, hiser, flag_u8_eq, lift, bind_ok, flds]
      rfl
    · refine ⟨by rw [hsame]; exact hsrc, hhi, hlo, hfvalid, hin.ttl, by simp, ?_, htokVal, hbm, hev⟩
      have hfs := fields_sum_eq (core.option.Option.is_some attrs.sink)
        (core.option.Option.is_some attrs.token) (core.option.Option.is_some attrs.request_id)
        (core.option.Option.is_some attrs.commstatus)
        (core.option.Option.is_some attrs.permission_level)
        (core.option.Option.is_some attrs.traceparent) (isSerializedModel b)
      have hopt : ∀ {α : Type} (o : Option α), core.option.Option.is_some o = o.isSome := by
        intro α o; cases o <;> rfl
      change flds.val = width f
      unfold width
      rw [show flds.val = 5 + [core.option.Option.is_some attrs.sink,
        core.option.Option.is_some attrs.token, core.option.Option.is_some attrs.request_id,
        core.option.Option.is_some attrs.commstatus,
        core.option.Option.is_some attrs.permission_level,
        core.option.Option.is_some attrs.traceparent, isSerializedModel b].count true from hfs]
      rw [hopt, hopt, hopt, hopt, hopt, hopt, hin.sinkPresent, hin.tokenPresent, hin.reqidPresent,
        hin.statusPresent, hin.permPresent, hin.tracePresent, hbser]
      rfl
    · intro flen hfe
      rw [hfe] at hgate
      exact ⟨hbsz flen hfe, hgate.2, hleaseLe hlv⟩
  · cases hpl : payloadLen with
    | none => rw [hpl] at hgate; exact absurd trivial hgate
    | some flen =>
      rw [hpl] at hgate
      have hbad : lease.payload_base = 0#usize ∨ lease.initialized_len.val < flen.val := by
        by_cases hb : lease.payload_base = 0#usize
        · exact Or.inl hb
        · right; by_contra hle; exact hgate ⟨hb, Nat.not_lt.mp hle⟩
      have hberr : carrier.build_carrier_body (some flen) nativeRepr attrs.encoding lease =
          ok (.Err .LoanRejected) := by
        unfold carrier.build_carrier_body
        rcases hbad with hb | hgt
        · simp [hb]
        · have hgt' : flen > lease.initialized_len := by scalar_tac
          by_cases hb : lease.payload_base = 0#usize <;> simp [hb, hgt']
      refine ⟨.Err .LoanRejected, by simp [hberr], fun h => (by cases h),
        fun _ h => absurd rfl h, fun _ _ => ⟨fun h => absurd h.2 hgate, fun _ => rfl⟩⟩

/-! ## Accessors -/

theorem OpaqueCarrier_source_spec (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) :
    ∃ u, carrier.OpaqueCarrier.impl.source c = ok u ∧ UriMatches u f.source :=
  ⟨c.header.source, rfl, hc.source⟩

theorem OpaqueCarrier_body_spec (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) :
    ∃ b, carrier.OpaqueCarrier.impl.body c = ok b ∧ BodyMatches b f.payload :=
  ⟨c.payload, rfl, hc.body⟩

theorem created_ms_eq (c : carrier.OpaqueCarrier) :
    ∃ v, carrier.OpaqueCarrier.impl.created_ms c = ok v ∧ v.val = (msbWord c.header.id).val / 65536 :=
  uuid_timestamp_ms_eq c.header.id

theorem OpaqueCarrier_created_ms_spec (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) :
    ∃ v, carrier.OpaqueCarrier.impl.created_ms c = ok v ∧ v.val = f.id.created := by
  obtain ⟨v, hv, hval⟩ := created_ms_eq c
  exact ⟨v, hv, by rw [hval, hc.high]; rfl⟩

theorem OpaqueCarrier_header_width_spec (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) :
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

theorem expiry_refines (r : Route) (f : Frame) (c : carrier.OpaqueCarrier)
    (hc : CarrierMatches r f c) (wall : Option Std.U64) :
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

theorem OpaqueCarrier_check_expiry_spec (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) (wall : Option Std.U64) :
    ∃ o, carrier.OpaqueCarrier.impl.check_expiry c wall = ok o ∧ refusalOf o = expiry f (wall.map (·.val)) :=
  ⟨_, expiry_eq c wall, expiry_refines r f c hc wall⟩

/-! ## Header accessors used by admission -/

theorem token_length_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.impl.token_length c = ok c.header.token_length := rfl

theorem has_valid_envelope_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.impl.has_valid_envelope c = ok c.header.envelope_valid := rfl

theorem fields_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.impl.fields c = ok c.header.fields := rfl

/-! ## Metadata decision -/

theorem reuses_metadata_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.impl.reuses_metadata c = ok (reusesModel c) := by
  unfold carrier.OpaqueCarrier.impl.reuses_metadata reusesModel
  cases c.evidence.mode <;> rfl

theorem metadata_supported_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.impl.metadata_supported c = ok (supportedModel c) := by
  unfold carrier.OpaqueCarrier.impl.metadata_supported supportedModel
  cases c.evidence.mode <;> simp

theorem reusesModel_refines (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) :
    reusesModel c = useRaw r.semantics r f := by
  obtain ⟨h, b, ev⟩ := c
  have hev := hc.evidence
  unfold reusesModel
  cases hev with
  | reused _ _ _ hru _ _ _ => exact hru.symm
  | converted _ _ _ _ _ hru _ _ _ _ _ _ => exact hru.symm
  | unsupported _ _ hok _ _ =>
    unfold metadataOK at hok
    cases hu : useRaw r.semantics r f <;> simp_all

theorem metadata_supported_refines (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) :
    supportedModel c = metadataOK r.semantics r f := by
  obtain ⟨h, b, ev⟩ := c
  have hev := hc.evidence
  unfold supportedModel metadataOK
  cases hev with
  | reused _ _ _ hru _ _ _ => simp [hru]
  | converted _ _ _ _ out _ hout hsound _ _ _ _ => simp [hout, hsound]
  | unsupported _ _ hok _ _ => exact hok.symm

/-- Every frame whose metadata is supported produces a faithful egress transfer. -/
theorem faithful_transfer (r : Route) (f : Frame) (hok : metadataOK r.semantics r f = true) :
    faithfulUnder r.semantics r f (transfer r f) = true := by
  unfold faithfulUnder witnessedUnder witnessed transfer transferUnder
  unfold metadataOK at hok
  cases hru : useRaw r.semantics r f
  · rw [hru] at hok
    simp only [Bool.false_or] at hok
    rcases hc : f.metadata.conversion with _ | out
    · rw [hc] at hok; simp at hok
    · rw [hc] at hok
      simp only [Option.any_some] at hok
      simp only [Bool.false_eq_true, ite_false, Bool.not_false, ite_true, Option.getD_some,
        beq_self_eq_true, Bool.true_and, Bool.and_true, hc, hok, Bool.not_true]
      cases r.semantics.coveredInputChanged f.layout f.metadata.raw r.outputLayout out <;> simp
  · have hru' := hru
    unfold useRaw reuseSound conversionSound at hru'
    simp only [Bool.and_eq_true, Bool.or_eq_true] at hru'
    have hreus : f.metadata.reusable = true := hru'.1
    have hdec : r.semantics.decodeEgress r.outputLayout f.metadata.raw == some (f.meaning, f.protection) := by
      rcases hru'.2 with ⟨h1, _⟩ | ⟨_, h2⟩
      · exact h1
      · exact h2
    simp only [Bool.not_true, Bool.false_eq_true, ite_false, ite_true, beq_self_eq_true,
      Bool.true_and, Bool.and_true, Bool.not_false, hreus, conversionSound, hdec]
    cases r.semantics.coveredInputChanged f.layout f.metadata.raw r.outputLayout f.metadata.raw <;> simp

/-! ## Egress placement -/

/-- Model of `placement`. -/
def placementModel (c : carrier.OpaqueCarrier) (egress : carrier.CarrierLeg)
    (access : carrier.LoanAccess) (layout : Std.U32) : carrier.CarrierPlacement :=
  let reuse := reusesModel c
  let (covered, declaredKept) : carrier.CoverageChange × Bool :=
    match c.evidence.mode with
    | .Reused rawCov => (rawCov, true)
    | .Converted cov decl => (cov, !isChanged decl)
    | .Unsupported => (.Changed, false)
  let claimed := isClaimed c.evidence.claim && (reuse || declaredKept) && !isChanged covered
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
  obtain ⟨h, b, ⟨mode, claim, lay⟩⟩ := c
  cases mode with
  | Reused cov =>
    cases cov <;> cases claim <;> cases b <;> cases egress <;>
      simp [reusesModel, CarrierBody_is_present_eq, presentModel, isClaimed, isChanged]
  | Converted cov decl =>
    cases cov <;> cases decl <;> cases claim <;> cases b <;> cases egress <;>
      simp [reusesModel, CarrierBody_is_present_eq, presentModel, isClaimed, isChanged]
  | Unsupported =>
    cases claim <;> cases b <;> cases egress <;>
      simp [reusesModel, CarrierBody_is_present_eq, presentModel, isClaimed, isChanged]

theorem placement_refines (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) (hc : CarrierMatches r f c) (egress : carrier.CarrierLeg)
    (access : carrier.LoanAccess) (layout : Std.U32)
    (hegress : absLeg egress = r.egress) (haccess : absAccess access = r.nativePath)
    (hlayout : layout.val = r.outputLayout) (hok : metadataOK r.semantics r f = true) :
    PlacementMatches (placementModel c egress access layout) (transfer r f) := by
  have hru := reusesModel_refines r f c hc
  obtain ⟨hd, b, ev⟩ := c
  have hev := hc.evidence
  unfold transfer transferUnder placementModel
  constructor
  · simp [hlayout]
  · simp only [hru, isConverted_ite]
  · have hlay : ev.layout.val = f.layout := by cases hev <;> assumption
    simp only [← hlay, ← hlayout, u32_bne_val]
  · simp only [isClaimed_ite, hru]
    cases hev with
    | reused cov claim lay hru' hcov hcl _ =>
      simp [hru', hcov, hcl]
    | converted cov decl claim lay out hru' hout _ hcov hdecl hcl _ =>
      simp [hru', hout, hcov, hdecl, hcl, Option.getD_some]
    | unsupported _ _ hbad _ _ =>
      rw [hbad] at hok; cases hok
  · have hp := hc.body
    generalize f.payload = p at hp ⊢
    cases hp <;> simp [haccess]
  · exact hegress
  · have hp := hc.body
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

theorem OpaqueCarrier_clone_eq (c : carrier.OpaqueCarrier) :
    carrier.OpaqueCarrier.Insts.CoreCloneClone.clone c = ok c := by
  unfold carrier.OpaqueCarrier.Insts.CoreCloneClone.clone
    carrier.CarrierHeader.Insts.CoreCloneClone.clone
    carrier.CarrierBody.Insts.CoreCloneClone.clone
    carrier.MetadataEvidence.Insts.CoreCloneClone.clone
  simp [uuri_clone_eq, up_core.uuid.UUID.Insts.CoreCloneClone.clone, lift,
    core.clone.impls.CloneU32.clone, core.clone.impls.CloneBool.clone,
    core.clone.impls.CloneU8.clone]

end UpStreamerCoreProofs
