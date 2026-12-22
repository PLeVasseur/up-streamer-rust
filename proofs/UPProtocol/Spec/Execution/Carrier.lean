import UPProtocol.Spec.Execution.Wire
import UPProtocol.Spec.Basics.UAttributes

/-!
# Immutable Streamer admission and egress projections

## Main definitions
An ingress either contains a message or is malformed. Header and payload data
determine representation checks and carrier transfer. Traceparent validation is
single-sourced from `UPProtocol.Basics.traceValueOptional`. Semantic metadata
conversion soundness (`MetadataSemantics`, `conversionSound`, `limitsUnder`,
`witnessedUnder`, `faithfulUnder`) relates ingress and egress meanings, layouts,
protection contexts, and covered-input changes.

## up-spec References
* `basics/uattributes.adoc`: `dsn~up-attributes-traceparent~3`
* `up-l2/dispatchers/README.adoc`: `def~dispatcher-selected-cause-ucode-mapping~1`,
  `dsn~dispatcher-rpc-error-commstatus-invalid-argument~3`,
  `dsn~dispatcher-rpc-error-commstatus-resource-exhausted~3`,
  `dsn~dispatcher-loss-cause-reported~2`,
  `dsn~dispatcher-rpc-error-commstatus-permission-denied~3`,
  `dsn~dispatcher-rpc-error-commstatus-internal~3`
* `up-l2/streamer/loss-accounting-and-rpc-errors.adoc`:
  `req~up-streamer-discard-cause-counted~1`, `req~up-streamer-dispatch-obligations~2`,
  `req~up-streamer-discard-only-listed~2`,
  `req~up-streamer-rpc-error-response~3`, `req~up-streamer-rpc-error-permission-denied~2`,
  `req~up-streamer-rpc-error-other-cause-code~3`,
  `req~up-streamer-rpc-response-not-sent-counted~1`
* `up-l2/streamer/workers-and-route-gates.adoc`: `req~up-streamer-gate-reported~1`,
  `req~up-streamer-gate-causes-reported~1`, `req~up-streamer-gate-trip-condition-reported~1`,
  `def~up-streamer-gate-cause-record~1`, `req~up-streamer-gate-cause-presence-shown~1`,
  `req~up-streamer-gate-cause-overflow-shown~1`
* `up-l2/streamer/egress-metadata-and-invariants.adoc`:
  `def~up-streamer-metadata-context-and-protection-claim~1`,
  `req~up-streamer-carrier-metadata-egress-row~1`,
  `req~up-streamer-carrier-metadata-convert-or-refuse~1`,
  `req~up-streamer-carrier-metadata-conversion-meaning-preserved~1`,
  `req~up-streamer-carrier-metadata-conversion-context-preserved~1`,
  `req~up-streamer-carrier-metadata-conversion-no-protection-claim-on-input-change~1`,
  `req~up-streamer-carrier-metadata-rebuild-placement~1`
* `up-l2/streamer/per-frame-checks-and-filters.adoc`:
  `req~up-streamer-refusal-cause-precedence~2`,
  `req~up-streamer-selection-order-documented~1`,
  `req~up-streamer-frame-checked~1`, `req~up-streamer-frame-checked-positive-ttl~2`,
  `req~up-streamer-frame-checked-positive-ttl-clock-refused~3`
* `up-l2/streamer/forwarding-and-payloads.adoc`: `req~up-streamer-carrier-route~1`,
  `req~up-streamer-byte-identity~1`, `req~up-streamer-carrier-one-payload-copy~2`,
  `req~up-streamer-carrier-lending-copy-into-loan~1`, `req~up-streamer-carrier-lending-copy-once~2`
-/

namespace UPProtocol.Execution.Streamer

/-- Bound transport kind. -/
inductive Binding where
  /-- Byte-only leg. -/
  | bytes
  /-- Direct egress slot. -/
  | slot
  deriving DecidableEq, Repr

/-- Serialized data and native storage have distinct identifier spaces. -/
inductive Payload where
  /-- No identifier. -/
  | absent
  /-- Opaque serialized data. -/
  | serialized (encoding : UInt16) (bytes : Bytes)
  /-- Opaque loan. -/
  | native (name : Nat) (extent initialized : Nat) (storage : Nat)
  deriving DecidableEq, Repr

/-- Size is available without reading opaque data. -/
def Payload.size : Payload → Nat
  | .absent => 0
  | .serialized _ b => b.length
  | .native _ n _ _ => n

/-- Results from the egress wire grammar and its specified converter.
These are route-specific observations, independent of envelope placement. -/
structure Metadata where
  /-- Original metadata. -/
  raw : Bytes := []
  /-- Parses in the selected egress grammar. -/
  parses : Bool := true
  /-- Interpretation agrees in both grammars. -/
  sameMeaning : Bool := true
  /-- Fits the egress metadata limits. -/
  fits : Bool := true
  /-- A field still requires an update. -/
  update : Bool := false
  /-- Output of a specified meaning- and context-preserving conversion, if available. -/
  conversion : Option Bytes := none
  /-- Protection coverage includes an input changed by conversion. -/
  changed : Bool := false
  deriving DecidableEq, Repr

/-- Exact conjunction for metadata byte reuse in the decision matrix. -/
def Metadata.reusable (m : Metadata) : Bool :=
  m.parses && m.sameMeaning && m.fits && !m.update

/-- Native route admission evidence furnished by the binding. -/
inductive NativePath where
  /-- Stable held view, compatible layout and trusted writer. -/
  | held
  /-- Upward or unknown writer with separate race-free access and validated copy. -/
  | sourceAccess
  /-- Invalid tenure, incompatible representation or missing access evidence. -/
  | invalid
  deriving DecidableEq, Repr

/-- Header plus preserved protection and representation context. -/
structure Frame where
  /-- Message UUID. -/
  id : Id
  /-- Message class. -/
  kind : UMessageType
  /-- Ingress source. -/
  source : Uri
  /-- Destination when required. -/
  sink : Option Uri := none
  /-- Original priority. -/
  priority : UPriority := .cs4
  /-- Zero bypasses the wall-clock test. -/
  ttl : UInt32 := 0
  /-- Token bytes. -/
  token : Option Bytes := none
  /-- Request correlation. -/
  reqid : Option Id := none
  /-- Response status (retaining signed 32-bit unrecognized wire codes). -/
  status : Option RawCode := none
  /-- Consumer permission. -/
  permission : Option UInt32 := none
  /-- Trace parent. -/
  trace : Option String := none
  /-- Retained value. -/
  payload : Payload := .absent
  /-- Metadata layout. -/
  layout : Nat := 0
  /-- Metadata bytes and egress evidence. -/
  metadata : Metadata := {}
  /-- Protection claim independent of retained context. -/
  claimed : Bool := false
  /-- Decoded metadata semantics. -/
  meaning : Bytes := []
  /-- Opaque protection context. -/
  protection : Nat := 0
  deriving DecidableEq, Repr

/-- Single-sourced W3C traceparent validation delegating directly to
`UPProtocol.Basics.traceValueOptional` (`dsn~up-attributes-traceparent~3`, known-prefix
and visible-ASCII character domain check; empty means no trace). -/
def traceValid (s : String) : Bool :=
  UPProtocol.Basics.traceValueOptional UPProtocol.Basics.knownPrefixPolicy s

/-- Parameterized W3C traceparent validation exposing the explicit future-version extension
policy from `UPProtocol.Basics.traceValueOptional`. -/
def traceValidWith (policy : UPProtocol.Basics.TraceExtensionPolicy) (s : String) : Bool :=
  UPProtocol.Basics.traceValueOptional policy s

/-- A targeted Publish names only a valid non-local, non-wildcard authority. All four numeric
fields are wildcards. -/
def authorityOnly (u : Uri) : Bool :=
  validHost u.host && u.host != "" && u.host != "*" && u.service == 65535 &&
    u.instanceId == 65535 && u.major == 255 && u.resource == 65535

/-- Decoded Classic shape. Payload constructors carry their required representation IDs. -/
def shape (f : Frame) : Bool :=
  let noAuth := f.permission.isNone && f.token.isNone
  let noReply := f.reqid.isNone && f.status.isNone
  match f.kind with
  | .unspecified => false
  | .publish => f.source.topic && f.sink.all authorityOnly && noReply && noAuth
  | .notification => f.source.topic && f.sink.any Uri.reply && noReply && noAuth
  | .request => f.source.reply && f.sink.any Uri.method && f.ttl > 0 &&
    f.priority.isRpcEligible && noReply
  | .response => f.source.method && f.sink.any Uri.reply && f.reqid.any Id.valid && noAuth

/-- Common checked-use boundary before binding-specific capacity tests. -/
def envelope (f : Frame) : Bool := f.id.valid && f.trace.all traceValid && shape f

/-- Static non-waiting overflow strategies. -/
inductive Overflow where
  /-- Refuse incoming. -/
  | newest
  /-- Evict oldest retained frame. -/
  | oldest
  /-- Binding-specific all-or-nothing refusal. -/
  | atomic
  deriving DecidableEq, Repr

/-- Diagnostics distinguish operator action from each monitor condition. -/
inductive Closure where
  /-- Operator disable. -/
  | disabled
  /-- Setup index and its declared trip condition. -/
  | tripped (monitor condition : Nat)
  deriving DecidableEq, Repr

/-- Semantic egress wire-grammar contract relating ingress and egress metadata meanings,
layouts, protection contexts, and protection-covered input changes
(`req~up-streamer-carrier-metadata-conversion-meaning-preserved~1`,
`req~up-streamer-carrier-metadata-conversion-context-preserved~1`,
`req~up-streamer-carrier-metadata-conversion-no-protection-claim-on-input-change~1`). -/
structure MetadataSemantics where
  /-- Decode egress metadata bytes under `egressLayout` into `(meaning, protectionContext)`. -/
  decodeEgress : Nat → Bytes → Option (Bytes × Nat)
  /-- Whether translating `(ingressLayout, ingressRaw)` to `(egressLayout, egressBytes)`
  changed any input covered by the active protection profile. -/
  coveredInputChanged : Nat → Bytes → Nat → Bytes → Bool

instance : Repr MetadataSemantics where
  reprPrec _ _ := "<MetadataSemantics>"

/-- Default neutral metadata semantics for routes with empty meaning and zero protection
context when no stricter wire-grammar decoder is configured. It binds no coverage evidence, so
it fails closed: every placement is reported as a covered-input change (changed or unknown)
and no protection claim survives a route that binds no semantics of its own
(`req~up-streamer-carrier-metadata-conversion-no-protection-claim-on-input-change~1`). -/
def MetadataSemantics.default : MetadataSemantics :=
  { decodeEgress := fun _ _ => some ([], 0)
    coveredInputChanged := fun _ _ _ _ => true }

/-- Locked deployment projection. -/
structure Route where
  /-- Route identity. -/
  id : Nat
  /-- Exact reserved ingress address. -/
  source : Uri
  /-- Input binding. -/
  ingress : Binding := .bytes
  /-- Output binding. -/
  egress : Binding := .slot
  /-- Setup-time native access classification. -/
  nativePath : NativePath := .held
  /-- Egress placement format. -/
  outputLayout : Nat := 0
  /-- Declared native representations. -/
  names : List Nat := []
  /-- Filter id and exact members. -/
  encoding : Option (Nat × List UInt16) := none
  /-- Byte or extent limit. -/
  maxPayload : Nat := 65535
  /-- Token limit in bytes. -/
  maxToken : Nat := 1024
  /-- Representable optional and mandatory fields. -/
  envelopeSlots : Nat := 12
  /-- Retention bound. -/
  slots : Nat := 2
  /-- Positive for retry-eligible deployments. -/
  retries : Nat := 1
  /-- Transient result codes. -/
  transient : List UCode := [.unavailable]
  /-- Independently retryable codes. -/
  eligible : List UCode := [.unavailable]
  /-- Declared non-waiting profile. -/
  overflow : Overflow := .newest
  /-- Total forward slots including active, parked and awaiting release. -/
  capacity : Nat := 8
  /-- Setup-locked trip condition at each monitor index. Conditions may coincide. -/
  monitors : List Nat := []
  /-- Semantic evidence for the egress metadata decision. -/
  semantics : MetadataSemantics := MetadataSemantics.default
  deriving Repr

/-- Distinct counters including the full filter identity. -/
inductive Cause where
  /-- No message. -/
  | malformed
  /-- Strictly late. -/
  | expired
  /-- Unreadable wall clock. -/
  | clock
  /-- Closed route. -/
  | gated
  /-- Wrong source. -/
  | unreserved
  /-- Unsupported or insufficiently initialized native carrier. -/
  | native
  /-- No conversion. -/
  | metadata
  /-- Named policy denial. -/
  | encoding (id : Nat)
  /-- Payload too large. -/
  | payload
  /-- Token too long. -/
  | token
  /-- Unrepresentable header. -/
  | envelope
  /-- Client verified and permitted to invoke, but unauthorized to send on this route
  (`dsn~dispatcher-rpc-error-commstatus-permission-denied~3`). -/
  | routeUnauthorized
  /-- Capacity or eviction. -/
  | full
  /-- Unparked failure with reason preserved for the reverse response. -/
  | failed (reason : UCode)
  /-- Retention alone prevented retry. Keep the next-hop detail for diagnostics. -/
  | retentionFull (detail : UCode)
  /-- Post-submit failure disposed while the route gate is disabled
  (`req~up-streamer-refusal-cause-precedence~2`): deciding condition is the closed gate
  (RPC status `Unavailable`), counted once under the egress send-failure bucket with no extra
  gated count, while preserving the underlying next-hop failure `detail`. -/
  | gatedFailed (detail : UCode)
  deriving DecidableEq, Repr

/-- Only serialized carriers enter a deployment filter. -/
def checkPayload (r : Route) (p : Payload) : Option Cause :=
  match p with
  | .absent => none
  | .native n size initialized _ =>
    if r.names.contains n && initialized ≥ size && r.ingress == .slot &&
        r.egress == .slot && r.nativePath != .invalid then
      none else some .native
  | .serialized id _ =>
    match r.encoding with
    | none => none
    | some (name, ids) => if ids.contains id then none else some (.encoding name)

/-- Count fields to be represented by this binding's envelope. -/
def width (f : Frame) : Nat :=
  5 + [f.sink.isSome, f.token.isSome, f.reqid.isSome, f.status.isSome, f.permission.isSome,
    f.trace.isSome, (match f.payload with | .serialized .. => true | _ => false)].count true

/-- A supplied conversion output `out` is semantically sound under `sem` for `(r, f)` iff `out`
decodes in `r.outputLayout` to the exact ingress `(f.meaning, f.protection)`, preserving both
metadata meaning and protection context. Any covered-input change reported by `sem` suppresses
the protection claim on the resulting `Transfer`. -/
def conversionSound (sem : MetadataSemantics) (r : Route) (f : Frame) (out : Bytes) : Bool :=
  sem.decodeEgress r.outputLayout out == some (f.meaning, f.protection)

/-- Reused ingress metadata bytes are semantically sound under `sem` iff they decode in
`r.outputLayout` to `(f.meaning, f.protection)` with no covered-input change. -/
def reuseSound (sem : MetadataSemantics) (r : Route) (f : Frame) : Bool :=
  sem.decodeEgress r.outputLayout f.metadata.raw == some (f.meaning, f.protection) &&
    !sem.coveredInputChanged f.layout f.metadata.raw r.outputLayout f.metadata.raw

/-- Single metadata decision shared by admission, transfer and the independent witness.
Prefer unchanged covered inputs. When reuse would break the claim, prefer a sound conversion.
With no such converter, eligible bytes that still decode correctly may be placed afresh with
the claim cleared (`req~up-streamer-carrier-metadata-egress-row~1`,
up-l2/streamer/egress-metadata-and-invariants.adoc:376, MD1). -/
def useRaw (sem : MetadataSemantics) (r : Route) (f : Frame) : Bool :=
  f.metadata.reusable && (reuseSound sem r f ||
    (!f.metadata.conversion.any (conversionSound sem r f) &&
      conversionSound sem r f f.metadata.raw))

/-- A declined reuse must have a specified, meaning- and context-preserving alternative. -/
def metadataOK (sem : MetadataSemantics) (r : Route) (f : Frame) : Bool :=
  useRaw sem r f || f.metadata.conversion.any (conversionSound sem r f)

/-- Static admission under `req~up-streamer-discard-only-listed~2`. Dispatcher authorization
is a code mapping outside this exhaustive Streamer decision. -/
def limitsUnder (sem : MetadataSemantics) (r : Route) (f : Frame) : Option Cause :=
  if f.source != r.source then some .unreserved
  else if !envelope f || width f > r.envelopeSlots then some .envelope
  else if !metadataOK sem r f then some .metadata
  else checkPayload r f.payload <|>
    if f.payload.size > r.maxPayload then some .payload
    else if (f.token.getD []).length > r.maxToken then some .token
    else none

/-- Envelope width including a named native representation. The held `width` counts a
serialized payload's encoding identifier but not the native representation that a native
frame's header names, so a native frame needs one more envelope field than `width` reports
(`req~up-streamer-frame-checked-envelope~1`, `req~up-streamer-frame-checked-native-repr~1`). -/
def headerWidth (f : Frame) : Nat :=
  width f + (match f.payload with | .native .. => 1 | _ => 0)

/-- Static checks cannot change while a request is parked. Uses the route's bound
`r.semantics` to validate metadata reuse or conversion before payload checks. A reserved frame
whose `headerWidth` exceeds the egress envelope is refused as `.envelope` at the envelope
position of the held `limitsUnder` order (after the reservation check, before metadata). -/
def limits (r : Route) (f : Frame) : Option Cause :=
  if f.source == r.source && headerWidth f > r.envelopeSlots then some .envelope
  else limitsUnder r.semantics r f

/-- Wall time comes from the sampling event. Creation comes only from the identifier. -/
def expiry (f : Frame) (wall : Option Nat) : Option Cause :=
  if f.ttl == 0 then none
  else match wall with
    | none => some .clock
    | some now => if now > f.id.created + f.ttl.toNat then some .expired else none

/-- Route-scoped refusal precedence (`req~up-streamer-refusal-cause-precedence~2`, evaluated
after route identification): expiry first, then unreadable clock, then closed gate, then static
`limits` (including semantic metadata reuse/conversion validation before payload checks). -/
def refusal (r : Route) (closed : Bool) (wall : Option Nat) (f : Frame) : Option Cause :=
  match expiry f wall with
  | some why => some why
  | none => if closed then some .gated else limits r f

/-- Checked transfer plan. Only a successful submit decision executes its copy. -/
structure Transfer where
  /-- Original logical message. -/
  frame : Frame
  /-- Physical output layout. -/
  layout : Nat
  /-- Conversion was required. -/
  converted : Bool
  /-- Rebuilding placement is independent of byte conversion. -/
  rebuilt : Bool
  /-- Egress metadata bytes. -/
  metadata : Bytes
  /-- Surviving protection claim. -/
  claimed : Bool
  /-- Native read mechanism when applicable. -/
  readPath : Option NativePath
  /-- Address of direct handoff or destination slot. -/
  destination : Binding
  /-- Planned direct copies per attempt. The worker records actual attempts separately. -/
  copies : Nat
  /-- Payload-reader invocation. -/
  decoded : Bool
  deriving DecidableEq, Repr

/-- A byte leg receives the original bytes. A slot receives at most one direct copy.
Suppresses the protection claim whenever `m.changed` or `sem.coveredInputChanged` flags a
covered-input change. -/
def transferUnder (sem : MetadataSemantics) (r : Route) (f : Frame) : Transfer :=
  let copy := if r.egress == .slot && f.payload != .absent then 1 else 0
  let m := f.metadata
  let reuse := useRaw sem r f
  let data := if reuse then m.raw else m.conversion.getD []
  let path := match f.payload with | .native .. => some r.nativePath | _ => none
  let coveredChanged := sem.coveredInputChanged f.layout m.raw r.outputLayout data
  ⟨f, r.outputLayout, !reuse, f.layout != r.outputLayout, data,
    f.claimed && (reuse || !m.changed) && !coveredChanged, path, r.egress, copy, false⟩

/-- Construct the route's egress transfer under its bound `r.semantics`. -/
def transfer (r : Route) (f : Frame) : Transfer :=
  transferUnder r.semantics r f

/-- Syntactic witness for the actual branch. A missing conversion has no default. -/
def witnessed (x : Transfer) : Bool :=
  if x.converted then x.frame.metadata.conversion == some x.metadata
  else x.frame.metadata.reusable && x.metadata == x.frame.metadata.raw

/-- The observed branch must be the selected branch and its bytes must decode correctly. -/
def witnessedUnder (sem : MetadataSemantics) (r : Route) (x : Transfer) : Bool :=
  witnessed x && x.converted == !useRaw sem r x.frame &&
    conversionSound sem r x.frame x.metadata

/-- Check a separately observed egress against the binding, opaque identity, and covered-input
claim suppression contract under `sem`. -/
def faithfulUnder (sem : MetadataSemantics) (r : Route) (f : Frame) (out : Transfer) : Bool :=
  let coveredChanged := sem.coveredInputChanged f.layout f.metadata.raw r.outputLayout out.metadata
  out.frame == f && out.layout == r.outputLayout && out.destination == r.egress &&
    out.rebuilt == (f.layout != r.outputLayout) && !out.decoded &&
    witnessedUnder sem r out &&
    out.claimed == (f.claimed && (!out.converted || !f.metadata.changed) && !coveredChanged) &&
    (!coveredChanged || !out.claimed) &&
    out.readPath == (match f.payload with | .native .. => some r.nativePath | _ => none) &&
    out.copies == (if r.egress == .slot && f.payload != .absent then 1 else 0)

/-- Check a separately observed egress against the route's bound `r.semantics` contract. -/
def faithful (r : Route) (f : Frame) (out : Transfer) : Bool :=
  faithfulUnder r.semantics r f out

/-- Selected disposition's code for a recognizable request (route-only authorization
denial maps to `PermissionDenied` under `dsn~dispatcher-rpc-error-commstatus-permission-denied~3`,
and otherwise unmapped send failures map to `Internal` under
`dsn~dispatcher-rpc-error-commstatus-internal~3`). A transport operation timeout
(up-core-api/uprotocol/v1/ucode.proto:36-37) does not establish request TTL expiry
(`def~dispatcher-selected-cause-ucode-mapping~1`, up-l2/dispatchers/README.adoc:557-570). -/
def code : Cause → UCode
  | .expired => .deadlineExceeded
  | .clock | .unreserved => .internal
  | .gated | .gatedFailed _ => .unavailable
  | .failed reason => match reason with
    | .unavailable | .invalidArgument | .permissionDenied | .unauthenticated
    | .resourceExhausted | .internal | .unknown => reason
    | _ => .internal
  | .encoding _ | .routeUnauthorized => .permissionDenied
  | .full | .retentionFull _ => .resourceExhausted
  | _ => .invalidArgument

/-- Send failures (including post-submit failures disposed under a disabled gate) share the
egress send-failure counter bucket even when their return codes or details differ. -/
def bucket : Cause → Cause
  | .failed _ | .gatedFailed _ | .retentionFull _ => .failed .unknown
  | c => c

end UPProtocol.Execution.Streamer
