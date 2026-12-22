-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Funs
import UPProtocol.Spec.Execution.Streamer

/-!
# Abstraction layer between the extracted `up_streamer_core` model and the frozen spec

The Rust kernel never reads payload bytes: a binding describes each frame through evidence it already holds.
`CarrierMatches key r f c` states that carrier `c` is the faithful description of frame `f`
for route `r`, and `RouteMatches key ρ r` that the validated route `ρ` describes the spec
route `r`. Reserved addresses are compared through a key `key : Uri → U64`. A `Uri` carries an
unbounded host string, so no key is injective; each theorem that compares two addresses assumes
only that the key separates the pair it compares (`key u = key v → u = v`), which a concrete
binding satisfies.
Every refinement theorem quantifies over all frames, routes and keys satisfying these
relations; no theorem excludes a bad clock, a closed gate or a saturated counter.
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

/-- Envelope test result as the spec boolean. -/
def isValid : carrier.EnvelopeCheck → Bool
  | .Valid => true
  | .Invalid => false

/-- Reuse eligibility as the spec boolean. -/
def isEligible : carrier.MetadataReuse → Bool
  | .Eligible => true
  | .Ineligible => false

/-- Exact decoding as the spec boolean. -/
def isExact : carrier.EgressDecoding → Bool
  | .Exact => true
  | .Mismatch => false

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

/-- Status wire number to canonical code, if recognized. -/
def absStatus (s : Std.U8) : Option UCode := UCode.ofNat? s.val

/-- Rust cause to spec cause. Configuration errors and unrecognized statuses have none. -/
def absCause : forwarding.StreamerError → Option Cause
  | .Malformed => some .malformed
  | .Expired => some .expired
  | .ClockUnreadable => some .clock
  | .Gated => some .gated
  | .Unreserved => some .unreserved
  | .LoanRejected => some .native
  | .MetadataUnsupported => some .metadata
  | .EncodingDenied filter => some (.encoding filter.val)
  | .PayloadTooLarge => some .payload
  | .TokenTooLong => some .token
  | .EnvelopeUnrepresentable => some .envelope
  | .RouteUnauthorized => some .routeUnauthorized
  | .Full => some .full
  | .Failed s => (absStatus s).map .failed
  | .RetentionFull s => (absStatus s).map .retentionFull
  | .GatedFailed s => (absStatus s).map .gatedFailed
  | .InvalidRoute => none
  | .DuplicateRoute => none
  | .NothingPending => none

/-- An optional Rust cause refines an optional spec cause: both absent, or both present with
the Rust cause mapping exactly onto the spec cause. -/
def CauseRefines (o : Option forwarding.StreamerError) (s : Option Cause) : Prop :=
  o.map absCause = s.map some

/-- Rust disposition to spec decision. -/
def absDisposition : forwarding.ForwardDisposition → Option Decision
  | .Retain => some .retain
  | .Discard cause => (absCause cause).map .refuse

/-- Rust 16-bit value as a spec `UInt16`. -/
def toU16 (x : Std.U16) : UInt16 := UInt16.ofNat x.val

/-- Status codes held by a retry set, in order. Unrecognized numbers are dropped. -/
def codesOf (rc : config.RetryCodes) : List UCode :=
  rc.codes.val.filterMap fun s => UCode.ofNat? s.val

/-- Declared monitors, in setup order. -/
def monitorsOf (d : config.RouteDescriptor) : List Nat :=
  (d.monitors.val.take d.monitor_count.val).map (·.val)

/-! ## Carrier and route relations -/

/-- Payload description relation. -/
inductive BodyMatches : carrier.CarrierBody → Payload → Prop where
  | absent : BodyMatches .Absent .absent
  | serialized (e : Std.U16) (l : Std.U64) (b : Bytes) :
      l.val = b.length → BodyMatches (.Serialized e l) (.serialized (toU16 e) b)
  | loaned (n x i : Std.U64) (storage : Nat) :
      BodyMatches (.Loaned n x i) (.native n.val x.val i.val storage)

/-- Conversion evidence relation under the route's bound semantics. -/
inductive ConversionMatches (r : Route) (f : Frame) :
    carrier.ConversionEvidence → Option Bytes → Prop where
  | absent : ConversionMatches r f .Absent none
  | present (d : carrier.EgressDecoding) (cov : carrier.CoverageChange) (out : Bytes) :
      isExact d = conversionSound r.semantics r f out →
      isChanged cov = r.semantics.coveredInputChanged f.layout f.metadata.raw r.outputLayout out →
      ConversionMatches r f (.Present d cov) (some out)

/-- `c` is the binding's faithful description of frame `f` on route `r`. -/
structure CarrierMatches (key : Uri → Std.U64) (r : Route) (f : Frame)
    (c : carrier.OpaqueCarrier) : Prop where
  source : c.header.source = key f.source
  high : c.header.id_high.val = f.id.high.toNat
  ttl : c.header.ttl_ms.val = f.ttl.toNat
  envelope : isValid c.header.envelope = envelope f
  fields : c.header.fields.val = width f
  token : c.header.token_length.val = (f.token.getD []).length
  body : BodyMatches c.payload f.payload
  reuse : isEligible c.evidence.reuse = f.metadata.reusable
  rawExact : isExact c.evidence.raw_decoding = conversionSound r.semantics r f f.metadata.raw
  rawChanged : isChanged c.evidence.raw_coverage =
    r.semantics.coveredInputChanged f.layout f.metadata.raw r.outputLayout f.metadata.raw
  conversion : ConversionMatches r f c.evidence.conversion f.metadata.conversion
  declared : isChanged c.evidence.declared_change = f.metadata.changed
  claim : isClaimed c.evidence.claim = f.claimed
  layout : c.evidence.layout.val = f.layout

/-- The validated route `ρ` describes the spec route `r`. -/
structure RouteMatches (key : Uri → Std.U64) (ρ : routing.ForwardRoute) (r : Route) : Prop where
  id : ρ.descriptor.id.val = r.id
  source : ρ.descriptor.source = key r.source
  ingress : absLeg ρ.descriptor.ingress = r.ingress
  egress : absLeg ρ.descriptor.egress = r.egress
  access : absAccess ρ.descriptor.loan_access = r.nativePath
  outputLayout : ρ.descriptor.output_layout.val = r.outputLayout
  names : r.names = (ρ.descriptor.representation.map (·.val)).toList
  encoding : r.encoding =
    ρ.descriptor.encoding_filter.map fun e => (e.filter.val, e.accepted.val.map toU16)
  maxPayload : ρ.descriptor.max_payload.val = r.maxPayload
  maxToken : ρ.descriptor.max_token.val = r.maxToken
  envelopeSlots : ρ.descriptor.envelope_fields.val = r.envelopeSlots
  slots : ρ.descriptor.retention.val = r.slots
  retries : ρ.descriptor.retries.val = r.retries
  transient : r.transient = codesOf ρ.descriptor.transient
  eligible : r.eligible = codesOf ρ.descriptor.eligible
  overflow : absOverflow ρ.descriptor.overflow = r.overflow
  capacity : ρ.descriptor.capacity.val = r.capacity
  monitors : r.monitors = monitorsOf ρ.descriptor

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

theorem array4_index {α : Type} (a : Array α 4#usize) :
    ∃ x0 x1 x2 x3 : α,
      a.val = [x0, x1, x2, x3] ∧
      Array.index_usize a 0#usize = ok x0 ∧
      Array.index_usize a 1#usize = ok x1 ∧
      Array.index_usize a 2#usize = ok x2 ∧
      Array.index_usize a 3#usize = ok x3 := by
  have hlen : a.val.length = 4 := by simp
  rcases h : a.val with _ | ⟨x0, _ | ⟨x1, _ | ⟨x2, _ | ⟨x3, _ | _⟩⟩⟩⟩
  · simp [h] at hlen
  · simp [h] at hlen
  · simp [h] at hlen
  · simp [h] at hlen
  · refine ⟨x0, x1, x2, x3, rfl, ?_, ?_, ?_, ?_⟩ <;> simp [Array.index_usize, h]
  · simp [h] at hlen

theorem array2_index {α : Type} (a : Array α 2#usize) :
    ∃ x0 x1 : α,
      a.val = [x0, x1] ∧
      Array.index_usize a 0#usize = ok x0 ∧
      Array.index_usize a 1#usize = ok x1 := by
  have hlen : a.val.length = 2 := by simp
  rcases h : a.val with _ | ⟨x0, _ | ⟨x1, _ | _⟩⟩
  · simp [h] at hlen
  · simp [h] at hlen
  · refine ⟨x0, x1, rfl, ?_, ?_⟩ <;> simp [Array.index_usize, h]
  · simp [h] at hlen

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

theorem u8_saturating_add_exact (x y : Std.U8) (h : x.val + y.val < 2 ^ 8) :
    (core.num.U8.saturating_add x y).val = x.val + y.val := by
  simp only [core.num.U8.saturating_add, UScalar.saturating_add]
  simp only [UScalar.val, BitVec.toNat_ofNat, UScalar.max_def, UScalarTy.numBits] at *
  rw [Nat.min_eq_right (by omega), Nat.mod_eq_of_lt h]

theorem u32_saturating_sub_exact (x y : Std.U32) (h : y.val ≤ x.val) :
    (core.num.U32.saturating_sub x y).val = x.val - y.val := by
  simp only [core.num.U32.saturating_sub, UScalar.saturating_sub]
  have hx := x.bv.isLt
  simp only [UScalar.val, BitVec.toNat_ofNat, UScalarTy.numBits] at *
  rw [Nat.zero_max, Nat.mod_eq_of_lt (by omega)]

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

/-- Canonical decoding of a status wire number is exactly the inverse of `UCode.toNat`. -/
theorem ofNat?_eq_some (n : Nat) (c : UCode) : UCode.ofNat? n = some c ↔ n = c.toNat := by
  constructor
  · intro h
    unfold UCode.ofNat? at h
    split at h <;> cases h <;> rfl
  · intro h; subst h; cases c <;> rfl

end UpStreamerCoreProofs
