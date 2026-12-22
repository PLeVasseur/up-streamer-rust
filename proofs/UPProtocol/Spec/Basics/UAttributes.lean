import UPProtocol.Spec.Basics.Proto
import UPProtocol.Spec.Basics.Status

/-!
# Classic validation at the descriptor boundary

## Main definitions
`decode?` handles presence and open enums. `rawOfDecoded`, `toDecoded`, `sendWireWith` and
`sendBytesWith` connect `Proto.DecodedAttributes` and `Proto.WireMessage` losslessly to checked
submission (`canSend`, `sendRawWith`).

## Main theorems
See `UPProtocol.Thm.Basics.UAttributes` for `validation_iff`, `invalid_first`,
`traceValue_eq_knownPrefix`, `validWith_knownPrefix` and `sendWith_knownPrefix`.

## up-spec References
basics/uattributes.adoc:377–381,741–745,980–1045,
`def~uattributes-value-rules-schema~1`, `def~umessage-send-validation-set~2`,
`dsn~up-attributes-traceparent~3`, `dsn~up-attributes-request-priority~2`,
basics/upriority.adoc:26–58,
up-core-api/uprotocol/v1/uattributes.proto:29–130, umessage.proto:27–35,
up-l1/utransport.adoc:334–338, `dsn~utransport-send-refusal-order~1`.
up-l1/utransport.adoc:243–245, `dsn~utransport-send-error-invalid-parameter~2`.
-/

namespace UPProtocol.Basics

/-- Scalar values already read as uint32. -/
abbrev Scalar32 := Fin (2^32)

/-- Preserve optional fields and implicit scalar defaults across the descriptor boundary. -/
structure Header (Kind Encoding : Type) where
  /-- Message type, tag 2. -/
  kind : Kind
  /-- Message identifier. -/
  id : Option UUID := none
  /-- Sending endpoint. -/
  source : Option UUri := none
  /-- Destination or authority restriction. -/
  sink : Option UUri := none
  /-- Open priority number. -/
  priority : Int32 := 0
  /-- Implicit presence at tag 6. -/
  ttl : Scalar32 := 0
  /-- Explicit zero is distinguishable from absence. -/
  permissionLevel : Option Scalar32 := none
  /-- Request credentials. -/
  token : Option String := none
  /-- Correlation identifier. -/
  requestId : Option UUID := none
  /-- Preserve even an unrecognized present signed tag. -/
  commstatus : Option Int32 := none
  /-- Optional distributed tracing context. -/
  traceparent : Option String := none
  /-- Encoding presence tracks payload presence exactly. -/
  encoding : Option Encoding := none
  deriving DecidableEq, BEq

/-- Descriptor scalars after ordinary protobuf field extraction. Tag 12 keeps every wire
occurrence in order, so no out-of-width occurrence can be lost to last-value-wins merging
before the enclosing read is checked (`req~uattributes-data-model-proto-read-width~2`). -/
abbrev Raw := Header Int32 (List Scalar32)

/-- Known type and narrow encoding, still subject to validation. -/
abbrev UAttributes := Header UMessageType Id16

/-- Absence of attributes or payload remains observable. -/
structure UMessage where
  /-- Optional header on input. -/
  attributes : Option UAttributes
  /-- A present empty message has value some []. -/
  payload : Option Proto.Bytes := none
  deriving DecidableEq, BEq

/-- Wire tag and CloudEvents name, with no name for the sentinel. -/
def descriptor : UMessageType → Int32 × Option String
  | .unspecified => (0, none)
  | .publish => (1, some "up-pub.v1")
  | .request => (2, some "up-req.v1")
  | .response => (3, some "up-res.v1")
  | .notification => (4, some "up-not.v1")

/-- Unknown tags have no known message kind. -/
def kind? (n : Int32) : Option UMessageType :=
  if n = 0 then some .unspecified else if n = 1 then some .publish
  else if n = 2 then some .request else if n = 3 then some .response
  else if n = 4 then some .notification else none

/-- Rebind only type and encoding, retaining every other field including optional defaults. -/
def rebind {K E K' E' : Type} (a : Header K E) (kind : K') (enc : Option E') :
    Header K' E' :=
  ⟨kind, a.id, a.source, a.sink, a.priority, a.ttl, a.permissionLevel, a.token, a.requestId,
    a.commstatus, a.traceparent, enc⟩

/-- Widen the checked ID for the descriptor as its single occurrence. -/
def encode (a : UAttributes) : Raw :=
  rebind a (descriptor a.kind).1 (a.encoding.map fun n => [Fin.ofNat _ n.val])

/-- Record every wire occurrence of tag 12, in order, without merging. -/
def withEncoding (a : Raw) (values : List Scalar32) : Raw :=
  { a with encoding := if values.isEmpty then none else some values }

/-- The enclosing read fails if any tag-12 occurrence is over-wide, before last-value-wins
merging; otherwise the last occurrence wins. -/
def mergeEncoding? (values : List Scalar32) : Option Id16 :=
  if values.all (fun n => decide (n.val < 65536)) then
    values.getLast?.bind fun n => if h : n.val < 65536 then some ⟨n.val, h⟩ else none
  else none

/-- Unknown type or any over-wide encoding occurrence fails conversion, even on an empty
payload. A successful read therefore validated every occurrence. -/
def decode? (a : Raw) : Option UAttributes := do
  let k ← kind? a.kind
  match a.encoding with
  | none => some (rebind a k none)
  | some ns => (mergeEncoding? ns).map fun n => rebind a k (some n)

/-- Tag 6 has implicit proto3 presence (basics/uattributes.adoc:28–32): an omitted tag and an
explicit zero both decode to `0`. A richer API normalizes through this elision. -/
def wireTtl (t : Option Scalar32) : Option Scalar32 := t.filter (· != 0)

/-- At request creation apply CS4 only for an omitted choice. -/
def originatePriority (p : Option UPriority) : Int32 := Int32.ofNat (p.getD .cs4).rank

/-- Non-RPC scheduling uses CS1 for zero, preserving unknown numbers for the caller. -/
def effectivePriority (n : Int32) : Int32 := if n = 0 then 2 else n

/-- Only the recognized CS4, CS5 and CS6 tags pass. -/
def rpcPriority (n : Int32) : Bool := n == 5 || n == 6 || n == 7

/-- Lowercase W3C hex field of an exact width. -/
def traceField (n : Nat) (cs : List Char) : Bool :=
  cs.length == n && cs.all (fun c => c.isDigit || ('a' ≤ c && c ≤ 'f'))

/-- Version-independent header character domain: visible ASCII only, with no space, control
character or NUL in any field, including an extension field. -/
def headerChars (cs : List Char) : Bool := cs.all fun c => 0x21 ≤ c.toNat && c.toNat ≤ 0x7e

/-- External validation policy for later-version W3C traceparent extensions
(`v ≠ "00"`, `v ≠ "ff"`). Receives the 2-hex-char version `v` and an `Option String`
suffix preserving the distinction between an absent extension (`none`, four hyphen-separated
fields) and a present extension (`some ext`, including `some ""` after a trailing `-`). -/
abbrev TraceExtensionPolicy := List Char → Option String → Bool

/-- Default known-prefix extension policy accepting any extension suffix once the
version-independent visible-ASCII header character domain (`headerChars`) holds. -/
def knownPrefixPolicy : TraceExtensionPolicy := fun _ _ => true

/-- Opt-in stricter later-version policy that refuses a present but empty extension (`some ""`,
a bare trailing `-`). The pinned W3C text only requires the flags to end the value or be
followed by `-`, and leaves later fields unparsed, so `knownPrefixPolicy` keeps accepting a bare
trailing `-` (`dsn~up-attributes-traceparent~3`). A deployment that wants to refuse it selects
this policy through `traceValueWithPolicy`. -/
def nonEmptyExtensionPolicy : TraceExtensionPolicy := fun _ ext => ext != some ""

/-- `dsn~up-attributes-traceparent~3`: Canonical W3C Trace Context Level 3 validator
(Editor's Draft of 29 June 2026, §3.2, commit `acab820be9db7b3433668baa5cdd43f57f4c4be0`).
Enforces the version-independent visible-ASCII character domain (`headerChars`) on every
character including extensions, rejects version `ff`, requires exact four-field syntax for
version `00`, and passes both version and exact optional suffix (`none` vs `some ""`) to
`policy` for later versions. -/
def traceValueWithPolicy (policy : TraceExtensionPolicy) (s : String) : Bool :=
  headerChars s.toList &&
  match s.toList.splitOn '-' with
  | v :: trace :: parent :: flags :: rest =>
    traceField 2 v && v != ['f', 'f'] &&
    (if v == ['0', '0'] then rest.isEmpty
     else policy v (match rest with
       | [] => none
       | _ => some (String.ofList (List.intercalate ['-'] rest)))) &&
    traceField 32 trace && trace.any (· != '0') &&
    traceField 16 parent && parent.any (· != '0') && traceField 2 flags
  | _ => false

/-- Known-prefix and visible-ASCII character-domain check for a non-empty traceparent
(default policy `knownPrefixPolicy`). -/
def traceValueKnownPrefix (s : String) : Bool :=
  traceValueWithPolicy knownPrefixPolicy s

/-- Single-sourced optional traceparent validator reused across Basics, Transport and Execution:
empty string denotes an absent trace, and any non-empty string must satisfy
`traceValueWithPolicy policy`. -/
def traceValueOptional (policy : TraceExtensionPolicy := knownPrefixPolicy) (s : String) : Bool :=
  s.isEmpty || traceValueWithPolicy policy s

/-- Legacy suffix-only projection retained for compatibility; delegates to
`traceValueWithPolicy`, which passes both version and optional suffix (`none` vs `some ""`). -/
def traceValueWith (ext : List Char → Bool) (s : String) : Bool :=
  traceValueWithPolicy (fun _ suffix => ext (suffix.getD "").toList) s

/-- The send check uses the known-prefix and character-domain reading for later versions: no
extension premise beyond `headerChars`. Supply a stricter policy through `traceValueWithPolicy`
or `sendWith`. -/
def traceValue (s : String) : Bool := traceValueKnownPrefix s

/-- Required concrete address with the right role. -/
def endpoint (o : Option UUri) (role : UUri → Prop) [DecidablePred role] : Bool :=
  o.any fun u => u.wellFormed && decide (u.concrete ∧ role u)

/-- An optional Publish sink restricts only the authority. -/
def publishSink (o : Option UUri) : Bool :=
  o.all fun u => u.wellFormed && decide (u.authorityName ≠ "" ∧ u.authorityName ≠ "*" ∧
    u.typeId = 65535 ∧ u.instanceId = 65535 ∧ u.major = 255 ∧ u.resourceId = 65535)

/-- Message-specific address, exclusivity, correlation and RPC checks. -/
def shape (a : UAttributes) : Bool :=
  let noReply := a.requestId.isNone && a.commstatus.isNone
  let noAuth := a.permissionLevel.isNone && a.token.isNone
  match a.kind with
  | .unspecified => false
  | .publish => endpoint a.source UUri.topic && publishSink a.sink && noReply && noAuth
  | .notification =>
    endpoint a.source UUri.topic && endpoint a.sink UUri.reply && noReply && noAuth
  | .request =>
    endpoint a.source UUri.reply && endpoint a.sink UUri.method && noReply &&
    rpcPriority a.priority && a.ttl.val > 0
  | .response =>
    endpoint a.source UUri.method && endpoint a.sink UUri.reply && noAuth &&
    a.requestId.any UUID.isV7

/-- Send validation accepts the unset sentinel or one of the seven classes. -/
def priorityInDomain (n : Int32) : Bool := decide (0 ≤ n ∧ n ≤ 7)

/-- Checked validation parameterized by an explicit later-version traceparent extension policy
(`01:L12`, `dsn~up-attributes-traceparent~3`). -/
def validWith (policy : TraceExtensionPolicy) (a : UAttributes) (hasPayload : Bool) : Bool :=
  priorityInDomain a.priority && shape a && a.id.any UUID.isV7 &&
  a.traceparent.all (traceValueOptional policy) && a.encoding.isSome == hasPayload

/-- Registry assignments and payload content are opaque at this stage. Uses the default
known-prefix and character-domain traceparent check (`knownPrefixPolicy`). -/
def valid (a : UAttributes) (hasPayload : Bool) : Bool :=
  priorityInDomain a.priority && shape a && a.id.any UUID.isV7 &&
  a.traceparent.all (traceValueOptional knownPrefixPolicy) && a.encoding.isSome == hasPayload

/-- Policy-parameterized Classic first stage for a single submission. -/
def canSendWith (policy : TraceExtensionPolicy) (m : UMessage) : Bool :=
  m.attributes.any (validWith policy · m.payload.isSome)

/-- The closed Classic first stage for a single submission. -/
def canSend (m : UMessage) : Bool := m.attributes.any (valid · m.payload.isSome)

/-- A refusal preserves its stage and the supplied cause. -/
inductive Decision where
  /-- Header or payload presence failed validation. -/
  | invalid
  /-- Earlier contract refusal, with cause identifier. -/
  | earlier (code : RefusalCode) (cause : Nat)
  /-- Outside the intrinsic domain. -/
  | outOfRange
  /-- Later negotiated, runtime or delivery failure. -/
  | runtime (code : RefusalCode) (cause : Nat)
  /-- Handover retains both attributes and payload. -/
  | handed (message : UMessage)
  deriving DecidableEq, BEq

/-- Project only the operation status. -/
def Decision.code : Decision → UCode
  | .invalid => .invalidArgument
  | .earlier c _ | .runtime c _ => c.val
  | .outOfRange => .outOfRange
  | .handed _ => .ok

/-- Policy-parameterized checked submission threading `policy` into traceparent validation. -/
def sendWith (policy : TraceExtensionPolicy) (m : UMessage)
    (early : Option (RefusalCode × Nat)) (inside : Bool)
    (failure : Option (RefusalCode × Nat)) : Decision :=
  if !canSendWith policy m then .invalid
  else if let some (c, cause) := early then .earlier c cause
  else if !inside then .outOfRange
  else if let some (c, cause) := failure then .runtime c cause
  else .handed m

/-- Compose the first stage with supplied contract, mapping and handover outcomes. -/
def send (m : UMessage) (early : Option (RefusalCode × Nat)) (inside : Bool)
    (failure : Option (RefusalCode × Nat)) : Decision :=
  sendWith knownPrefixPolicy m early inside failure

/-- Policy-parameterized checked submission of a received header. -/
def sendRawWith (policy : TraceExtensionPolicy) (a : Raw) (payload : Option Proto.Bytes)
    (early : Option (RefusalCode × Nat)) (inside : Bool)
    (failure : Option (RefusalCode × Nat)) : Decision :=
  sendWith policy ⟨decode? a, payload⟩ early inside failure

/-- Checked submission of a received header, including unrecognized raw numeric kinds. -/
def sendRaw (a : Raw) (payload : Option Proto.Bytes) (early : Option (RefusalCode × Nat))
    (inside : Bool) (failure : Option (RefusalCode × Nat)) : Decision :=
  sendRawWith knownPrefixPolicy a payload early inside failure

/-- Lossless adapter from byte-decoded `Proto.DecodedAttributes` to `Raw`, preserving open enums,
optional defaults and narrow payload encoding IDs (`req~uattributes-data-model-proto-read~2`). -/
def rawOfDecoded (a : Proto.DecodedAttributes) : Raw :=
  ⟨a.kind, a.id, a.source, a.sink, a.priority, a.ttl, a.permissionLevel, a.token, a.requestId,
    a.commstatus, a.traceparent, a.encoding.map fun e => [Fin.ofNat _ e.val]⟩

/-- Convert typed `UAttributes` to `Proto.DecodedAttributes` for protobuf writing. -/
def toDecoded (a : UAttributes) : Proto.DecodedAttributes :=
  ⟨a.id, (descriptor a.kind).1, a.source, a.sink, a.priority, a.ttl, a.permissionLevel,
    a.commstatus, a.requestId, a.token, a.traceparent, a.encoding⟩

/-- Checked submission of a decoded `Proto.WireMessage` under an explicit traceparent policy. -/
def sendWireWith (policy : TraceExtensionPolicy) (m : Proto.WireMessage)
    (early : Option (RefusalCode × Nat)) (inside : Bool)
    (failure : Option (RefusalCode × Nat)) : Decision :=
  sendRawWith policy (rawOfDecoded m.attributes) m.payload early inside failure

/-- Checked submission of a decoded `Proto.WireMessage` under `knownPrefixPolicy`. -/
def sendWire (m : Proto.WireMessage) (early : Option (RefusalCode × Nat)) (inside : Bool)
    (failure : Option (RefusalCode × Nat)) : Decision :=
  sendWireWith knownPrefixPolicy m early inside failure

/-- Decode `UMessage` bytes under `d` and run checked submission only on success; malformed bytes
return `none` before send validation runs (`req~umessage-data-model-proto-read~1`). -/
def sendBytesWith (d : Proto.Descriptor) (policy : TraceExtensionPolicy) (bs : Proto.Bytes)
    (early : Option (RefusalCode × Nat)) (inside : Bool)
    (failure : Option (RefusalCode × Nat)) : Option Decision :=
  (Proto.umessage? d bs).map fun m => sendWireWith policy m early inside failure

/-- Decode `UMessage` bytes under `d` and run checked submission under `knownPrefixPolicy`. -/
def sendBytes (d : Proto.Descriptor) (bs : Proto.Bytes) (early : Option (RefusalCode × Nat))
    (inside : Bool) (failure : Option (RefusalCode × Nat)) : Option Decision :=
  sendBytesWith d knownPrefixPolicy bs early inside failure

end UPProtocol.Basics
