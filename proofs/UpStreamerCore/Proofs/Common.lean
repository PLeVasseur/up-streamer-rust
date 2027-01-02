-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Funs
import UPProtocol.Spec.Execution.Streamer

/-!
# Abstraction layer between the extracted `up_streamer_core` model and the frozen spec

The Rust kernel never reads payload bytes: a binding describes each frame through evidence it already holds.
`UriMatches ru su` states that the Rust `up_core::UUri` carries the exact UTF-8 authority bytes,
packed entity `(instanceId, service)`, major version, and resource ID of the spec `Uri` (with no
lossy hash key or injectivity hypothesis). `CarrierMatches r f c` states that carrier `c` is the
faithful description of frame `f` for route `r`, and `RouteMatches ρ r` that the validated route
`ρ` describes the spec route `r`. Every deployment capacity (`M` monitors, `E` encodings, and
later `S` slots, `R` reservations and `N` routes) is universally quantified.
Every refinement theorem quantifies over all frames and routes satisfying these relations; no
theorem excludes a bad clock, a closed gate or a saturated counter.
-/

open Aeneas Aeneas.Std Result
open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer
open UpStreamerCore

namespace UpStreamerCoreProofs

deriving instance DecidableEq for up_core.status.UCode
deriving instance DecidableEq for carrier.NativeIdentity
deriving instance DecidableEq for forwarding.SettlementState

/-! ## Enumeration abstractions -/

/-- Rust leg to spec binding. -/
def absLeg : carrier.CarrierLeg → Binding
  | .Bytes => .bytes
  | .Slot => .slot

/-- Rust loan access to spec native path. -/
def absAccess : carrier.LoanAccess → NativePath
  | .Held => .held
  | .SourceAccess => .sourceAccess
  | .Invalid => .invalid

/-- Covered-input change as the spec boolean. -/
def isChanged : carrier.CoverageChange → Bool
  | .Unchanged => false
  | .Changed => true

/-- Protection claim as the spec boolean. -/
def isClaimed : carrier.ProtectionClaim → Bool
  | .Claimed => true
  | .Unclaimed => false

/-- Metadata source as the spec `converted` flag. -/
def isConverted : carrier.MetadataSource → Bool
  | .Reused => false
  | .Converted => true

/-- Gate as the spec `closed` flag. -/
def isClosed : routing.RouteGate → Bool
  | .Open => false
  | .Closed => true

/-- Rust closure to spec closure. -/
def absClosure : routing.RouteClosure → Closure
  | .Disabled => .disabled
  | .Tripped m c => .tripped m.val c.val

/-- Rust overflow strategy to spec overflow. -/
def absOverflow : config.OverflowStrategy → Overflow
  | .Newest => .newest
  | .Oldest => .oldest
  | .Atomic => .atomic

/-- Rust settlement stage to spec stage. -/
def absStage : forwarding.SettlementState → Stage
  | .Preparing => .preparing
  | .Invoked => .invoked
  | .Parked => .parked

/-- Rust capacity sample to spec capacity. -/
def absCapacity : queue.QueueCapacity → Capacity
  | .Leave => .leave
  | .Full => .full
  | .Available => .available

/-- The spec code of an `up-core` canonical code. -/
def absCode : up_core.status.UCode → UCode
  | .Ok => .ok | .Cancelled => .cancelled | .Unknown => .unknown
  | .InvalidArgument => .invalidArgument | .DeadlineExceeded => .deadlineExceeded
  | .NotFound => .notFound | .AlreadyExists => .alreadyExists
  | .PermissionDenied => .permissionDenied | .ResourceExhausted => .resourceExhausted
  | .FailedPrecondition => .failedPrecondition | .Aborted => .aborted
  | .OutOfRange => .outOfRange | .Unimplemented => .unimplemented | .Internal => .internal
  | .Unavailable => .unavailable | .DataLoss => .dataLoss | .Unauthenticated => .unauthenticated

/-- The spec code of an `up-core` refusal. -/
def absStatus (s : up_core.status.RefusalCode) : UCode := absCode s.refused_code

/-- Rust cause to spec cause. Every `ForwardError` is one. -/
def absCause : forwarding.ForwardError → Cause
  | .Malformed => .malformed
  | .Expired => .expired
  | .ClockUnreadable => .clock
  | .Gated => .gated
  | .Unreserved => .unreserved
  | .LoanRejected => .native
  | .MetadataUnsupported => .metadata
  | .EncodingDenied filter => .encoding filter.val
  | .PayloadTooLarge => .payload
  | .TokenTooLong => .token
  | .EnvelopeUnrepresentable => .envelope
  | .RouteUnauthorized => .routeUnauthorized
  | .Full => .full
  | .Failed s => .failed (absStatus s)
  | .RetentionFull s => .retentionFull (absStatus s)
  | .GatedFailed s => .gatedFailed (absStatus s)

/-- The cause a check reports: `Ok` is the spec's `none`, `Err` its `some`. -/
def refusalOf {α : Type} : core.result.Result α forwarding.ForwardError → Option Cause
  | .Ok _ => none
  | .Err e => some (absCause e)

/-- Rust disposition to spec decision. -/
def absDisposition : forwarding.ForwardDisposition → Decision
  | .Retain => .retain
  | .Discard cause => .refuse (absCause cause)

/-- Rust 16-bit value as a spec `UInt16`. -/
def toU16 (x : Std.U16) : UInt16 := UInt16.ofNat x.val

/-- Rust native identity to spec native identity. -/
def absNativeIdentity (id : carrier.NativeIdentity) : NativeIdentity :=
  ⟨id.name.val, toU16 id.encoding, id.alignment.val⟩

/-- The bit `code_bit` returns for a code. -/
def bitOf : up_core.status.UCode → Std.U32
  | .Ok => 1#u32 | .Cancelled => 2#u32 | .Unknown => 4#u32 | .InvalidArgument => 8#u32
  | .DeadlineExceeded => 16#u32 | .NotFound => 32#u32 | .AlreadyExists => 64#u32
  | .PermissionDenied => 128#u32 | .ResourceExhausted => 256#u32 | .FailedPrecondition => 512#u32
  | .Aborted => 1024#u32 | .OutOfRange => 2048#u32 | .Unimplemented => 4096#u32
  | .Internal => 8192#u32 | .Unavailable => 16384#u32 | .DataLoss => 32768#u32
  | .Unauthenticated => 65536#u32

/-- Membership of a code in a retry set. -/
def holdsCode (rc : config.RetryCodes) (c : up_core.status.UCode) : Bool :=
  (rc.members &&& bitOf c) != 0#u32

/-- A retry set and a spec code list have the same members. -/
def CodesMatch (rc : config.RetryCodes) (l : List UCode) : Prop :=
  ∀ c, holdsCode rc c = l.any (fun x => decide (x = absCode c))

/-- Encodings a filter admits, in position order. -/
def acceptedOf {E : Std.Usize} (f : config.EncodingFilter E) : List Std.U16 :=
  f.accepted.val.filterMap id

/-- The big-endian word in the first eight bytes of an `up-core` UUID, as `UUID::msb` reads it. -/
def msbWord (u : up_core.uuid.UUID) : Std.U64 :=
  core.num.U64.from_be_bytes (Array.make 8#usize (u.bytes.val.take 8))

/-- The big-endian word in the last eight bytes of an `up-core` UUID, as `UUID::lsb` reads it. -/
def lsbWord (u : up_core.uuid.UUID) : Std.U64 :=
  core.num.U64.from_be_bytes (Array.make 8#usize (u.bytes.val.drop 8))

/-- Whether an `up-core` UUID has version 7 and RFC 9562 variant `0b10` (`UUID::is_uprotocol`). -/
def isUProtocolModel (u : up_core.uuid.UUID) : Bool :=
  (msbWord u).val / 4096 % 16 == 7 && (lsbWord u).val / 2 ^ 62 == 2

/-! ## Full URI, carrier and route relations -/

/-- Full structural agreement between an `up_core::UUri` and a spec `Uri`, replacing any lossy
address key or injectivity assumption. -/
structure UriMatches (ru : up_core.uri.UUri) (su : Uri) : Prop where
  hostLen : ru.authority_field.byte_len.val = su.host.toUTF8.size
  hostLenLe : ru.authority_field.byte_len.val ≤ 128
  hostBytes : ∀ i, i < su.host.toUTF8.size →
    (ru.authority_field.octets.val[i]?).map (·.val) = some (su.host.toUTF8.data[i]!.toNat)
  entity : ru.entity_field.packed.val = su.instanceId.toNat * 65536 + su.service.toNat
  major : ru.major_field.val = su.major.toNat
  resource : ru.resource_field.val = su.resource.toNat
  valid : up_core.uri.UUri.impl.is_valid ru = ok su.valid

/-- Payload description relation. -/
inductive BodyMatches : carrier.CarrierBody → Payload → Prop where
  | absent : BodyMatches .Absent .absent
  | serialized (e : Std.U16) (l : Std.U64) (b : Bytes) :
      l.val = b.length → BodyMatches (.Serialized e l) (.serialized (toU16 e) b)
  | loaned (n x i : Std.U64) (storage : Nat) :
      BodyMatches (.Loaned n x i) (.native n.val x.val i.val storage)

/-- Checked metadata-evidence relation under the route's bound semantics. -/
inductive MetadataMatches (r : Route) (f : Frame) : carrier.MetadataEvidence → Prop where
  | reused (cov : carrier.CoverageChange) (claim : carrier.ProtectionClaim) (layout : Std.U32) :
      useRaw r.semantics r f = true →
      isChanged cov =
        r.semantics.coveredInputChanged f.layout f.metadata.raw r.outputLayout f.metadata.raw →
      isClaimed claim = f.claimed →
      layout.val = f.layout →
      MetadataMatches r f ⟨.Reused cov, claim, layout⟩
  | converted (cov decl : carrier.CoverageChange) (claim : carrier.ProtectionClaim)
      (layout : Std.U32) (out : Bytes) :
      useRaw r.semantics r f = false →
      f.metadata.conversion = some out →
      conversionSound r.semantics r f out = true →
      isChanged cov = r.semantics.coveredInputChanged f.layout f.metadata.raw r.outputLayout out →
      isChanged decl = f.metadata.changed →
      isClaimed claim = f.claimed →
      layout.val = f.layout →
      MetadataMatches r f ⟨.Converted cov decl, claim, layout⟩
  | unsupported (claim : carrier.ProtectionClaim) (layout : Std.U32) :
      metadataOK r.semantics r f = false →
      isClaimed claim = f.claimed →
      layout.val = f.layout →
      MetadataMatches r f ⟨.Unsupported, claim, layout⟩

/-- `c` is the binding's faithful description of frame `f` on route `r`. -/
structure CarrierMatches (r : Route) (f : Frame) (c : carrier.OpaqueCarrier) : Prop where
  source : UriMatches c.header.source f.source
  high : (msbWord c.header.id).val = f.id.high.toNat
  low : (lsbWord c.header.id).val = f.id.low.toNat
  idValid : f.id.valid = true
  ttl : c.header.ttl_ms.val = f.ttl.toNat
  envelope : c.header.envelope_valid = envelope f
  fields : c.header.fields.val = width f
  token : c.header.token_length.val = (f.token.getD []).length
  body : BodyMatches c.payload f.payload
  evidence : MetadataMatches r f c.evidence

/-- The validated route `ρ` describes the spec route `r`. -/
structure RouteMatches {M E : Std.Usize} (ρ : routing.ForwardRoute M E) (r : Route) : Prop where
  id : ρ.descriptor.id.val = r.id
  source : UriMatches ρ.descriptor.source r.source
  concrete : r.source.concrete = true
  ingress : absLeg ρ.descriptor.path.ingress = r.ingress
  egress : absLeg ρ.descriptor.path.egress = r.egress
  access : absAccess ρ.descriptor.path.loan_access = r.nativePath
  outputLayout : ρ.descriptor.path.output_layout.val = r.outputLayout
  names : r.names = (ρ.descriptor.payload.declared_native.map (·.name.val)).toList
  declaredNative :
    r.declaredNative = (ρ.descriptor.payload.declared_native.map absNativeIdentity).toList
  ingressNative : r.ingressNative = ρ.descriptor.path.ingress_native.map absNativeIdentity
  egressNative : r.egressNative = ρ.descriptor.path.egress_native.map absNativeIdentity
  encoding : r.encoding =
    ρ.descriptor.payload.encoding_filter.map fun e => (e.filter.val, (acceptedOf e).map toU16)
  maxPayload : ρ.descriptor.limits.max_payload.val = r.maxPayload
  maxToken : ρ.descriptor.limits.max_token.val = r.maxToken
  envelopeSlots : ρ.descriptor.limits.envelope_fields.val = r.envelopeSlots
  slots : ρ.descriptor.queue.retention.val = r.slots
  retries : ρ.descriptor.retry.retries.val = r.retries
  transient : CodesMatch ρ.descriptor.retry.transient r.transient
  eligible : CodesMatch ρ.descriptor.retry.eligible r.eligible
  overflow : absOverflow ρ.descriptor.queue.overflow = r.overflow
  capacity : ρ.descriptor.queue.capacity.val = r.capacity
  /-- Setup index by setup index. The spec declares monitors without gaps. -/
  monitors : ∀ m : Nat, r.monitors[m]? = (ρ.descriptor.monitors.val[m]?.join).map (fun x : Std.U32 => x.val)

/-- Placement relation to the spec transfer plan. -/
structure PlacementMatches (p : carrier.CarrierPlacement) (x : Transfer) : Prop where
  layout : p.layout.val = x.layout
  converted : isConverted p.metadata = x.converted
  rebuilt : p.rebuilt = x.rebuilt
  claimed : isClaimed p.claim = x.claimed
  readPath : p.read_access.map absAccess = x.readPath
  destination : absLeg p.destination = x.destination
  copies : p.copies.val = x.copies
  decoded : x.decoded = false

/-! ## Scalar and array lemmas -/

@[simp] theorem uscalar_val_inj {ty : UScalarTy} (a b : UScalar ty) : a.val = b.val ↔ a = b :=
  ⟨UScalar.eq_of_val_eq, fun h => h ▸ rfl⟩

theorem u64_saturating_add_exact (x y : Std.U64) (h : x.val + y.val < 2 ^ 64) :
    (core.num.U64.saturating_add x y).val = x.val + y.val := by
  simp only [core.num.U64.saturating_add, UScalar.saturating_add]
  simp only [UScalar.val, BitVec.toNat_ofNat, UScalar.max_def, UScalarTy.numBits] at *
  rw [Nat.min_eq_right (by omega), Nat.mod_eq_of_lt h]

theorem u32_saturating_add_exact (x y : Std.U32) (h : x.val + y.val < 2 ^ 32) :
    (core.num.U32.saturating_add x y).val = x.val + y.val := by
  simp only [core.num.U32.saturating_add, UScalar.saturating_add]
  simp only [UScalar.val, BitVec.toNat_ofNat, UScalar.max_def, UScalarTy.numBits] at *
  rw [Nat.min_eq_right (by omega), Nat.mod_eq_of_lt h]

theorem u16_saturating_add_exact (x y : Std.U16) (h : x.val + y.val < 2 ^ 16) :
    (core.num.U16.saturating_add x y).val = x.val + y.val := by
  simp only [core.num.U16.saturating_add, UScalar.saturating_add]
  simp only [UScalar.val, BitVec.toNat_ofNat, UScalar.max_def, UScalarTy.numBits] at *
  rw [Nat.min_eq_right (by omega), Nat.mod_eq_of_lt h]

theorem u16_saturating_sub_one (x : Std.U16) :
    (core.num.U16.saturating_sub x 1#u16).val = x.val - 1 := by
  simp only [core.num.U16.saturating_sub, UScalar.saturating_sub]
  have hx := x.hBounds
  show (BitVec.ofNat _ (max 0 (x.val - (1#u16 : Std.U16).val))).toNat = _
  rw [BitVec.toNat_ofNat, Nat.zero_max, Nat.mod_eq_of_lt (lt_of_le_of_lt (Nat.sub_le _ _) hx)]
  rfl

theorem u8_saturating_add_exact (x y : Std.U8) (h : x.val + y.val < 2 ^ 8) :
    (core.num.U8.saturating_add x y).val = x.val + y.val := by
  simp only [core.num.U8.saturating_add, UScalar.saturating_add]
  simp only [UScalar.val, BitVec.toNat_ofNat, UScalar.max_def, UScalarTy.numBits] at *
  rw [Nat.min_eq_right (by omega), Nat.mod_eq_of_lt h]

theorem toU16_inj (a b : Std.U16) : toU16 a = toU16 b ↔ a = b := by
  constructor
  · intro h
    have ha := a.hBounds; have hb := b.hBounds
    simp only [toU16, UInt16.ofNat] at h
    have h2 := congrArg UInt16.toNat h
    simp only [UInt16.toNat, BitVec.toNat_ofNat] at h2
    simp only [UScalarTy.numBits] at ha hb
    apply UScalar.eq_of_val_eq
    rw [Nat.mod_eq_of_lt (by omega), Nat.mod_eq_of_lt (by omega)] at h2
    exact h2
  · intro h; rw [h]

theorem absNativeIdentity_inj (a b : carrier.NativeIdentity) :
    absNativeIdentity a = absNativeIdentity b ↔ a = b := by
  constructor
  · intro h
    obtain ⟨an, ae, aa⟩ := a
    obtain ⟨bn, be, ba⟩ := b
    simp only [absNativeIdentity, NativeIdentity.mk.injEq] at h
    obtain ⟨hn, he, ha⟩ := h
    rw [UScalar.eq_of_val_eq hn, (toU16_inj ae be).mp he, UScalar.eq_of_val_eq ha]
  · intro h; rw [h]

theorem absCode_inj {a b : up_core.status.UCode} (h : absCode a = absCode b) : a = b := by
  cases a <;> cases b <;> first | rfl | cases h

/-- A specification of a total computation names its value. -/
theorem spec_value {α : Type} {m : Result α} {p : α → Prop} (h : WP.spec m p) :
    ∃ v, m = ok v ∧ p v := by
  revert h
  refine Result.cases (motive := fun m => WP.spec m p → ∃ v, m = ok v ∧ p v) m ?_ ?_ ?_
  · intro v h; exact ⟨v, rfl, by simpa using h⟩
  · intro i k h; simp at h
  · intro h; simp at h

theorem list16 {α : Type} (l : List α) (h : l.length = 16) :
    ∃ x0 x1 x2 x3 x4 x5 x6 x7 y0 y1 y2 y3 y4 y5 y6 y7,
      l = [x0, x1, x2, x3, x4, x5, x6, x7, y0, y1, y2, y3, y4, y5, y6, y7] := by
  rcases l with _ | ⟨x0, _ | ⟨x1, _ | ⟨x2, _ | ⟨x3, _ | ⟨x4, _ | ⟨x5, _ | ⟨x6, _ | ⟨x7, _ | ⟨y0,
    _ | ⟨y1, _ | ⟨y2, _ | ⟨y3, _ | ⟨y4, _ | ⟨y5, _ | ⟨y6, _ | ⟨y7, _ | ⟨z, l⟩⟩⟩⟩⟩⟩⟩⟩⟩⟩⟩⟩⟩⟩⟩⟩⟩ <;>
    simp at h
  exact ⟨x0, x1, x2, x3, x4, x5, x6, x7, y0, y1, y2, y3, y4, y5, y6, y7, rfl⟩

/-- `UUID::msb` reads the big-endian word in the first eight bytes. -/
theorem uuid_msb_eq (u : up_core.uuid.UUID) : up_core.uuid.UUID.impl.msb u = ok (msbWord u) := by
  obtain ⟨x0, x1, x2, x3, x4, x5, x6, x7, y0, y1, y2, y3, y4, y5, y6, y7, h⟩ :=
    list16 u.bytes.val (by simp)
  simp [up_core.uuid.UUID.impl.msb, Array.index_usize, h, msbWord]

/-- `UUID::lsb` reads the big-endian word in the last eight bytes. -/
theorem uuid_lsb_eq (u : up_core.uuid.UUID) : up_core.uuid.UUID.impl.lsb u = ok (lsbWord u) := by
  obtain ⟨x0, x1, x2, x3, x4, x5, x6, x7, y0, y1, y2, y3, y4, y5, y6, y7, h⟩ :=
    list16 u.bytes.val (by simp)
  simp [up_core.uuid.UUID.impl.lsb, Array.index_usize, h, lsbWord]

/-- `UUID::timestamp_ms` is the high 48 bits of that word. -/
theorem uuid_timestamp_ms_eq (u : up_core.uuid.UUID) :
    ∃ v, up_core.uuid.UUID.impl.timestamp_ms u = ok v ∧ v.val = (msbWord u).val / 65536 := by
  unfold up_core.uuid.UUID.impl.timestamp_ms
  rw [uuid_msb_eq]
  have h := UScalar.ShiftRight_IScalar_spec (msbWord u) 16#i32 (by simp) (by simp)
  obtain ⟨v, hv, hval, _⟩ := spec_value h
  refine ⟨v, by simpa using hv, ?_⟩
  rw [hval, Nat.shiftRight_eq_div_pow]
  rfl

/-- `UUID::version` reads bits 48..51 (`(msb / 4096) % 16`). -/
theorem uuid_version_eq (u : up_core.uuid.UUID) :
    ∃ v, up_core.uuid.UUID.impl.version u = ok v ∧ v.val = (msbWord u).val / 4096 % 16 := by
  unfold up_core.uuid.UUID.impl.version
  rw [uuid_msb_eq]
  have h := UScalar.ShiftRight_IScalar_spec (msbWord u) 12#i32 (by simp) (by simp)
  obtain ⟨i1, hi1, hval, _⟩ := spec_value h
  have hand : (i1 &&& 15#u64).val = (msbWord u).val / 4096 % 16 := by
    have hv1 : i1.val = (msbWord u).val / 4096 := by
      rw [hval, Nat.shiftRight_eq_div_pow]; rfl
    change (i1.bv &&& (15#u64 : Std.U64).bv).toNat = _
    rw [BitVec.toNat_and]
    change i1.val &&& 15 = _
    rw [show (15 : Nat) = 2 ^ 4 - 1 from rfl, Nat.and_two_pow_sub_one_eq_mod, hv1]
  refine ⟨UScalar.cast .U8 (i1 &&& 15#u64), by simp [hi1, lift], ?_⟩
  have hlt : (i1 &&& 15#u64).val < 2 ^ 8 := by omega
  change (i1 &&& 15#u64).val % 2 ^ 8 = _
  rw [Nat.mod_eq_of_lt hlt, hand]

/-- `UUID::variant` reads the top two bits of the least-significant word (`lsb / 2^62`). -/
theorem uuid_variant_eq (u : up_core.uuid.UUID) :
    ∃ v, up_core.uuid.UUID.impl.variant u = ok v ∧ v.val = (lsbWord u).val / 2 ^ 62 := by
  unfold up_core.uuid.UUID.impl.variant
  rw [uuid_lsb_eq]
  have h := UScalar.ShiftRight_IScalar_spec (lsbWord u) 62#i32 (by simp) (by simp)
  obtain ⟨i1, hi1, hval, _⟩ := spec_value h
  have hv1 : i1.val = (lsbWord u).val / 2 ^ 62 := by
    rw [hval, Nat.shiftRight_eq_div_pow]; rfl
  have hlb := (lsbWord u).hBounds
  simp only [UScalarTy.numBits] at hlb
  have hlt : i1.val < 2 ^ 8 := by omega
  refine ⟨UScalar.cast .U8 i1, by simp [hi1], ?_⟩
  change i1.val % 2 ^ 8 = _
  rw [Nat.mod_eq_of_lt hlt, hv1]

/-- `UUID::is_uprotocol` decides version 7 and RFC 9562 variant `0b10` (`Id.valid`). -/
theorem uuid_is_uprotocol_eq (u : up_core.uuid.UUID) :
    up_core.uuid.UUID.impl.is_uprotocol u = ok (isUProtocolModel u) := by
  obtain ⟨v, hv, hvv⟩ := uuid_version_eq u
  obtain ⟨w, hw, hwv⟩ := uuid_variant_eq u
  unfold up_core.uuid.UUID.impl.is_uprotocol isUProtocolModel
  simp only [hv, bind_ok]
  by_cases h7 : (msbWord u).val / 4096 % 16 = 7
  · have hv7 : v = 7#u8 := UScalar.eq_of_val_eq (by rw [hvv, h7]; rfl)
    simp only [hv7, ite_true, hw, bind_ok, h7, beq_self_eq_true, Bool.true_and]
    by_cases h2 : (lsbWord u).val / 2 ^ 62 = 2
    · have hw2 : w = 2#u8 := UScalar.eq_of_val_eq (by rw [hwv, h2]; rfl)
      simp only [hw2, h2, beq_self_eq_true, decide_true]
    · have hw2 : w ≠ 2#u8 := fun e => h2 (by rw [← hwv, e]; rfl)
      simp only [hw2, decide_false, beq_eq_false_iff_ne.mpr h2]
  · have hv7 : v ≠ 7#u8 := fun e => h7 (by rw [← hvv, e]; rfl)
    simp only [hv7, ite_false, beq_eq_false_iff_ne.mpr h7, Bool.false_and]

end UpStreamerCoreProofs
