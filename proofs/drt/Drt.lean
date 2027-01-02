-- SPDX-License-Identifier: Apache-2.0
import UPProtocol.Spec.Execution.Wire
import UPProtocol.Spec.Execution.Carrier
import UPProtocol.Spec.Execution.Streamer

/-!
# Executable Lean 4 DRT Oracle (`up-streamer-drt`)

Standalone `lake exe` target strictly outside `UpStreamerCoreAllProofs` and `defaultTargets`
(zero `IO` in proof modules). Reads deterministic test vectors on stdin and emits one verdict line
per vector computed directly from live `UPProtocol.Spec.Execution.Wire`,
`UPProtocol.Spec.Execution.Carrier`, and `UPProtocol.Spec.Execution.Streamer`
(`up-spec-lean4` `v0.12.3`).
-/

open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer

namespace UpStreamerDrt

private def u32Max : Nat := 4294967295
private def u64Max : Nat := 18446744073709551615
private def validTrace : String := "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
private def authOnlyUri : Uri := ⟨"dst", 65535, 65535, 255, 65535⟩
private def methodUri : Uri := ⟨"dst", 1, 1, 1, 1⟩
private def validUuid : Id := ⟨65564672, 0x8000000000000000⟩

private def bStr (b : Bool) : String := if b then "1" else "0"

private def optNatStr : Option Nat → String
  | none => "-"
  | some n => toString n

private def parseNat (tok : String) : Except String Nat :=
  match tok.toNat? with
  | some n => .ok n
  | none => .error s!"invalid nat: {tok}"

private def parseBool (tok : String) : Except String Bool :=
  match tok with
  | "0" => .ok false
  | "1" => .ok true
  | _ => .error s!"invalid bool: {tok}"

private def parseOptNat (tok : String) : Except String (Option Nat) :=
  if tok == "-" then .ok none else (parseNat tok).map some

private def parseU8 (tok : String) : Except String Nat := do
  let n ← parseNat tok
  if n > 255 then throw s!"u8 overflow: {n}"
  return n

private def parseU16 (tok : String) : Except String UInt16 := do
  let n ← parseNat tok
  if n > 65535 then throw s!"u16 overflow: {n}"
  return UInt16.ofNat n

private def parseU32 (tok : String) : Except String UInt32 := do
  let n ← parseNat tok
  if n > u32Max then throw s!"u32 overflow: {n}"
  return UInt32.ofNat n

private def parseU64 (tok : String) : Except String UInt64 := do
  let n ← parseNat tok
  if n > u64Max then throw s!"u64 overflow: {n}"
  return UInt64.ofNat n

private def parseLeg (tok : String) : Except String Binding :=
  match tok with
  | "0" => .ok .bytes
  | "1" => .ok .slot
  | _ => .error s!"invalid leg: {tok}"

private def legStr : Binding → String
  | .bytes => "bytes"
  | .slot => "slot"
  | .owned => "owned"

private def parseAccess (tok : String) : Except String NativePath :=
  match tok with
  | "0" => .ok .held
  | "1" => .ok .sourceAccess
  | "2" => .ok .invalid
  | _ => .error s!"invalid loan access: {tok}"

private def accessStr : NativePath → String
  | .held => "held"
  | .sourceAccess => "source_access"
  | .invalid => "invalid"

private def optAccessStr : Option NativePath → String
  | none => "none"
  | some p => accessStr p

private def parseOverflow (tok : String) : Except String Overflow :=
  match tok with
  | "0" => .ok .newest
  | "1" => .ok .oldest
  | "2" => .ok .atomic
  | _ => .error s!"invalid overflow: {tok}"

private def parseCapacity (tok : String) : Except String Capacity :=
  match tok with
  | "0" => .ok .leave
  | "1" => .ok .full
  | "2" => .ok .available
  | _ => .error s!"invalid capacity: {tok}"

private def parseUCode (tok : String) : Except String UCode := do
  let n ← parseNat tok
  match UCode.ofNat? n with
  | some c => return c
  | none => throw s!"invalid UCode: {tok}"

private def parseRefusalCode (tok : String) : Except String UCode := do
  let c ← parseUCode tok
  if c == .ok then throw "refusal code cannot be ok (0)"
  return c

private def decodeCodeMask (mask : Nat) : List UCode :=
  (List.range 17).filterMap fun i =>
    if (mask >>> i) % 2 == 1 then UCode.ofNat? i else none

private def stageStr : Stage → String
  | .preparing => "preparing"
  | .invoked => "invoked"
  | .parked => "parked"

private def causeStr : Cause → String
  | .malformed => "malformed"
  | .expired => "expired"
  | .clock => "clock"
  | .gated => "gated"
  | .unreserved => "unreserved"
  | .native => "loan"
  | .metadata => "metadata"
  | .encoding f => s!"encoding:{f}"
  | .payload => "payload"
  | .token => "token"
  | .envelope => "envelope"
  | .routeUnauthorized => "unauthorized"
  | .full => "full"
  | .failed c => s!"failed:{c.toNat}"
  | .retentionFull c => s!"retention_full:{c.toNat}"
  | .gatedFailed c => s!"gated_failed:{c.toNat}"

private def parseCause (tok : String) : Except String Cause := do
  match tok with
  | "malformed" => return .malformed
  | "expired" => return .expired
  | "clock" => return .clock
  | "gated" => return .gated
  | "unreserved" => return .unreserved
  | "loan" => return .native
  | "metadata" => return .metadata
  | "payload" => return .payload
  | "token" => return .token
  | "envelope" => return .envelope
  | "unauthorized" => return .routeUnauthorized
  | "full" => return .full
  | _ =>
    let parts := tok.splitOn ":" |>.toArray
    if parts.size != 2 then throw s!"invalid cause: {tok}"
    match parts[0]! with
    | "encoding" => return .encoding (← parseU32 parts[1]!).toNat
    | "failed" => return .failed (← parseRefusalCode parts[1]!)
    | "retention_full" => return .retentionFull (← parseRefusalCode parts[1]!)
    | "gated_failed" => return .gatedFailed (← parseRefusalCode parts[1]!)
    | _ => throw s!"invalid cause: {tok}"

private def closureStr : Closure → String
  | .disabled => "disabled"
  | .tripped m c => s!"tripped:{m}:{c}"

private def optClosureStr : Option Closure → String
  | none => "-"
  | some c => closureStr c

private def parseClosure (tok : String) : Except String Closure := do
  if tok == "disabled" then return .disabled
  let parts := tok.splitOn ":" |>.toArray
  if parts.size == 3 && parts[0]! == "tripped" then
    let m ← parseNat parts[1]!
    let c ← parseU32 parts[2]!
    return .tripped m c.toNat
  throw s!"invalid closure: {tok}"

private def placementStr (x : Transfer) : String :=
  let md := if x.converted then "converted" else "reused"
  let cl := if x.claimed then "claimed" else "unclaimed"
  s!"ok:{x.layout}:{md}:{bStr x.rebuilt}:{cl}:{optAccessStr x.readPath}:{legStr x.destination}:{x.copies}"

/-- Concrete injective `Uri` mapping for source keys `1..=65534`:
even keys map to concrete topic URIs (`Uri.topic = true`),
odd keys map to concrete reply URIs (`Uri.reply = true`). -/
private def uriOfSource (key : Nat) : Uri :=
  if key % 2 == 0 then
    ⟨"veh", UInt16.ofNat key, 1, 1, 32769⟩
  else
    ⟨"veh", UInt16.ofNat key, 1, 1, 0⟩

/-- Exact DRT `MetadataSemantics` encoding `[exactFlag, changedFlag]` directly on raw and converted
metadata bytes so `Carrier.{useRaw,metadataOK,transfer,faithful}` evaluate the exact binding
evidence without approximation. -/
private def drtSemantics : MetadataSemantics :=
  { decodeEgress := fun _ bytes =>
      match bytes with
      | [1, _] => some ([1], 1)
      | _ => none
    coveredInputChanged := fun _ _ _ outBytes =>
      match outBytes with
      | [_, 0] => false
      | _ => true }

private def parseBody (csv : String) : Except String Payload := do
  let parts := csv.splitOn "," |>.toArray
  if parts.isEmpty then throw s!"empty body: {csv}"
  match parts[0]! with
  | "absent" =>
    if parts.size != 1 then throw s!"invalid absent body: {csv}"
    return .absent
  | "ser" =>
    if parts.size != 3 then throw s!"invalid ser body: {csv}"
    let enc ← parseU16 parts[1]!
    let len ← parseNat parts[2]!
    if len > 4096 then throw s!"serialized body len too large for DRT: {len}"
    return .serialized enc (List.replicate len 0)
  | "loan" =>
    if parts.size != 4 then throw s!"invalid loan body: {csv}"
    let repr ← parseU64 parts[1]!
    let ext ← parseU64 parts[2]!
    let init ← parseU64 parts[3]!
    return .native repr.toNat ext.toNat init.toNat 0
  | _ => throw s!"invalid body: {csv}"

private def parseEvidence (csv : String) : Except String (Metadata × Bool × Nat) := do
  let parts := csv.splitOn "," |>.toArray
  if parts.size != 9 then throw s!"invalid evidence (expected 9 parts): {csv}"
  let reuse ← parseBool parts[0]!
  let rawExact ← parseBool parts[1]!
  let rawChanged ← parseBool parts[2]!
  let convKind ← parseBool parts[3]!
  let convExact ← parseBool parts[4]!
  let convChanged ← parseBool parts[5]!
  let declChanged ← parseBool parts[6]!
  let claim ← parseBool parts[7]!
  let layout ← parseU32 parts[8]!
  let rawBytes : Bytes := [if rawExact then 1 else 0, if rawChanged then 1 else 0]
  let convBytes : Option Bytes :=
    if convKind then some [if convExact then 1 else 0, if convChanged then 1 else 0] else none
  let md : Metadata :=
    { raw := rawBytes
      parses := reuse
      sameMeaning := true
      fits := true
      update := false
      conversion := convBytes
      changed := declChanged }
  return (md, claim, layout.toNat)

/-- Parse a 9-field colon-separated `Frame` token into a live `UPProtocol.Execution.Streamer.Frame`. -/
private def parseFrame (tok : String) : Except String Frame := do
  let parts := tok.splitOn ":" |>.toArray
  if parts.size != 9 then throw s!"invalid frame (expected 9 parts): {tok}"
  let srcKey ← parseNat parts[0]!
  let idHi ← parseU64 parts[1]!
  let idLo ← parseU64 parts[2]!
  let ttlMs ← parseU32 parts[3]!
  let envOk ← parseBool parts[4]!
  let extraMask ← parseU8 parts[5]!
  let tokLen ← parseNat parts[6]!
  if tokLen > 256 then throw s!"token length too large for DRT: {tokLen}"
  let body ← parseBody parts[7]!
  let (md, claimed, layout) ← parseEvidence parts[8]!
  let id : Id := ⟨idHi, idLo⟩
  let source := uriOfSource srcKey
  let tokenOpt : Option Bytes := if tokLen > 0 then some (List.replicate tokLen 1) else none
  if envOk && srcKey % 2 == 0 then
    return {
      id := id
      kind := .publish
      source := source
      sink := if (extraMask &&& 1) != 0 then some authOnlyUri else none
      priority := .cs4
      ttl := ttlMs
      token := tokenOpt
      reqid := none
      status := none
      permission := none
      trace := if (extraMask &&& 2) != 0 then some validTrace else none
      payload := body
      layout := layout
      metadata := md
      claimed := claimed
      meaning := [1]
      protection := 1
    }
  else if envOk && srcKey % 2 == 1 then
    return {
      id := id
      kind := .request
      source := source
      sink := some methodUri
      priority := .cs4
      ttl := ttlMs
      token := tokenOpt
      reqid := none
      status := none
      permission := if (extraMask &&& 1) != 0 then some 1 else none
      trace := if (extraMask &&& 2) != 0 then some validTrace else none
      payload := body
      layout := layout
      metadata := md
      claimed := claimed
      meaning := [1]
      protection := 1
    }
  else
    return {
      id := id
      kind := .unspecified
      source := source
      sink := if (extraMask &&& 1) != 0 then some authOnlyUri else none
      priority := .cs4
      ttl := ttlMs
      token := tokenOpt
      reqid := if (extraMask &&& 2) != 0 then some validUuid else none
      status := if (extraMask &&& 4) != 0 then some 1 else none
      permission := if (extraMask &&& 8) != 0 then some 1 else none
      trace := if (extraMask &&& 16) != 0 then some "bad" else none
      payload := body
      layout := layout
      metadata := md
      claimed := claimed
      meaning := [1]
      protection := 1
    }

/-- Raw route description before setup validation (retaining raw monitor slots for gap detection). -/
private structure RawRoute where
  route : Route
  monitorsRaw : List (Option Nat)

private def hasMonitorGap : List (Option Nat) → Bool
  | [] => false
  | [_] => false
  | none :: some _ :: _ => true
  | _ :: rest => hasMonitorGap rest

private def parseOptNative (tok : String) : Except String (Option NativeIdentity) := do
  if tok == "-" then return none
  let parts := tok.splitOn "," |>.toArray
  if parts.size != 3 then throw s!"invalid native identity: {tok}"
  let name ← parseU64 parts[0]!
  let enc ← parseU16 parts[1]!
  let align ← parseU32 parts[2]!
  return some ⟨name.toNat, enc, align.toNat⟩

private def routeCheckBody (r : Route) (p : Payload) : Option Cause :=
  match r.ingressNative, r.egressNative with
  | some ingressId, some egressId => checkNative r r.declaredNative ingressId egressId p
  | _, _ => checkNative r [] ⟨0, 0, 0⟩ ⟨0, 0, 0⟩ p

private def routeLimits (r : Route) (f : Frame) : Option Cause :=
  match r.ingressNative, r.egressNative with
  | some ingressId, some egressId => limitsNative r r.declaredNative ingressId egressId f
  | _, _ => limitsNative r [] ⟨0, 0, 0⟩ ⟨0, 0, 0⟩ f

private def parseRoute (tok : String) : Except String RawRoute := do
  let parts := tok.splitOn ":" |>.toArray
  if parts.size != 20 then throw s!"invalid route (expected 20 parts): {tok}"
  let rid ← parseU32 parts[0]!
  let srcKey ← parseNat parts[1]!
  let ingress ← parseLeg parts[2]!
  let egress ← parseLeg parts[3]!
  let ingressNative ← parseOptNative parts[4]!
  let egressNative ← parseOptNative parts[5]!
  let access ← parseAccess parts[6]!
  let outLayout ← parseU32 parts[7]!
  let declaredNative ← parseOptNative parts[8]!
  let encFilt ←
    if parts[9]! == "-" then pure none
    else do
      let ep := parts[9]!.splitOn "," |>.toArray
      if ep.size != 4 then throw s!"invalid encoding filter: {parts[9]!}"
      let fid ← parseU32 ep[0]!
      let mut acc : List UInt16 := []
      for idx in [1, 2, 3] do
        if ep[idx]! != "-" then
          acc := acc ++ [← parseU16 ep[idx]!]
      pure (some (fid.toNat, acc))
  let maxPayload ← parseU64 parts[10]!
  let maxToken ← parseU32 parts[11]!
  let envSlots ← parseU8 parts[12]!
  let retries ← parseU8 parts[13]!
  let transMask ← parseU32 parts[14]!
  let eligMask ← parseU32 parts[15]!
  let retention ← parseNat parts[16]!
  let capacity ← parseNat parts[17]!
  let overflow ← parseOverflow parts[18]!
  let mp := parts[19]!.splitOn "," |>.toArray
  if mp.size != 2 then throw s!"invalid monitors: {parts[19]!}"
  let m0 ← parseOptNat mp[0]!
  let m1 ← parseOptNat mp[1]!
  let monsRaw := [m0, m1]
  let monsList : List Nat := monsRaw.filterMap id
  let r : Route :=
    { id := rid.toNat
      source := uriOfSource srcKey
      ingress := ingress
      egress := egress
      nativePath := access
      outputLayout := outLayout.toNat
      names := (declaredNative.map (·.name)).toList
      declaredNative := declaredNative.toList
      ingressNative := ingressNative
      egressNative := egressNative
      encoding := encFilt
      maxPayload := maxPayload.toNat
      maxToken := maxToken.toNat
      envelopeSlots := envSlots
      slots := retention
      retries := retries
      transient := decodeCodeMask transMask.toNat
      eligible := decodeCodeMask eligMask.toNat
      overflow := overflow
      capacity := capacity
      monitors := monsList
      semantics := drtSemantics }
  return { route := r, monitorsRaw := monsRaw }

private def inDomain (r : Route) : Cause → Bool
  | .encoding f => r.encoding.map (·.1) == some f
  | _ => true

/-! ## Category 1: `carrier` -/

private def evalCarrier (tokens : Array String) : Except String String := do
  if tokens.size != 8 then throw s!"carrier: expected 8 tokens, got {tokens.size}"
  let id := tokens[1]!
  let routeSrcKey ← parseNat tokens[2]!
  let f ← parseFrame tokens[3]!
  let wall ← parseOptNat tokens[4]!
  let egress ← parseLeg tokens[5]!
  let access ← parseAccess tokens[6]!
  let outLayout ← parseU32 tokens[7]!
  if !f.id.valid then
    return s!"carrier {id} err:malformed"
  if f.source != uriOfSource routeSrcKey then
    return s!"carrier {id} err:unreserved"
  match f.payload with
  | .native _ ext init _ =>
    if init < ext then
      return s!"carrier {id} err:loan"
  | _ => pure ()
  let expStr := match expiry f wall with
    | none => "ok"
    | some c => causeStr c
  let nativeId : Option NativeIdentity := match f.payload with
    | .native n _ _ _ => some ⟨n, 1, 8⟩
    | _ => none
  let permRoute : Route :=
    { id := 1
      source := f.source
      ingress := .slot
      egress := egress
      nativePath := access
      outputLayout := outLayout.toNat
      names := (nativeId.map (·.name)).toList
      declaredNative := nativeId.toList
      ingressNative := nativeId
      egressNative := nativeId
      encoding := none
      maxPayload := u64Max
      maxToken := u32Max
      envelopeSlots := 12
      slots := 1
      retries := 0
      transient := []
      eligible := []
      overflow := .newest
      capacity := 2
      monitors := []
      semantics := drtSemantics }
  let admitStr ← match routeRefusal permRoute false (some f.id.created) f with
    | some c => pure s!"err:{causeStr c}"
    | none =>
      let tr := transfer permRoute f
      if !faithful permRoute f tr then
        throw s!"carrier {id}: faithful check failed on admitted transfer"
      pure (placementStr tr)
  return s!"carrier {id} ok {f.id.created} {f.payload.size} {bStr (f.payload != .absent)} {headerWidth f} {expStr} {admitStr}"

/-! ## Category 2: `route` -/

private def evalRoute (tokens : Array String) : Except String String := do
  if tokens.size != 8 then throw s!"route: expected 8 tokens, got {tokens.size}"
  let id := tokens[1]!
  let raw ← parseRoute tokens[2]!
  let f ← parseFrame tokens[3]!
  let closed ← parseBool tokens[4]!
  let wall ← parseOptNat tokens[5]!
  let probeEnc ← parseU16 tokens[6]!
  let probeClosure ← parseClosure tokens[7]!
  if !f.id.valid then throw s!"route {id}: carrier frame must have valid UUIDv7"
  let r := raw.route
  if r.slots > r.capacity then
    return s!"route {id} err:retention_exceeds_capacity"
  if hasMonitorGap raw.monitorsRaw then
    return s!"route {id} err:sparse_monitors"
  let resv := reserves r f
  let encAcc := match r.encoding with
    | none => "-"
    | some (_, ids) => bStr (ids.contains probeEnc)
  let bodyStr := match routeCheckBody r f.payload with
    | none => "ok"
    | some c => s!"err:{causeStr c}"
  let limStr := match routeLimits r f with
    | none => "ok"
    | some c => s!"err:{causeStr c}"
  let refOpt := routeRefusal r closed wall f
  let frameStr := match refOpt with
    | none => "ok"
    | some c => s!"err:{causeStr c}"
  let admitStr ← match refOpt with
    | some c => pure s!"err:{causeStr c}"
    | none =>
      let tr := transfer r f
      if !faithful r f tr then
        throw s!"route {id}: faithful check failed on admitted transfer"
      pure (placementStr tr)
  let decl := declared r probeClosure
  return s!"route {id} ok {bStr resv} {encAcc} {bodyStr} {limStr} {frameStr} {admitStr} {bStr decl}"

/-! ## Category 3: `forwarding` -/

private def parseReport (tok : String) : Except String Return := do
  if tok == "success" then return .success
  if tok == "ack_lost" then return .ackLost
  let parts := tok.splitOn ":" |>.toArray
  if parts.size == 2 && parts[0]! == "failure" then
    return .failure (← parseRefusalCode parts[1]!)
  throw s!"invalid report: {tok}"

private def decisionStr : Decision → String
  | .retain => "retain"
  | .refuse c => s!"discard:{causeStr c}"

private def evalForwarding (tokens : Array String) : Except String String := do
  if tokens.size < 18 then throw s!"forwarding: too few tokens ({tokens.size})"
  let id := tokens[1]!
  let rid ← parseU32 tokens[2]!
  let egress ← parseLeg tokens[3]!
  let filterOpt ← parseOptNat tokens[4]!
  let transMask ← parseU32 tokens[5]!
  let eligMask ← parseU32 tokens[6]!
  let rep ← parseReport tokens[7]!
  let status ← parseRefusalCode tokens[8]!
  let hasRm ← parseBool tokens[9]!
  let fuel ← parseU8 tokens[10]!
  let closed ← parseBool tokens[11]!
  let wall ← parseOptNat tokens[12]!
  let f ← parseFrame tokens[13]!
  let ordinal ← parseU64 tokens[14]!
  let attemptNum ← parseU32 tokens[15]!
  let queryCause ← parseCause tokens[16]!
  let nLosses ← parseNat tokens[17]!
  if tokens.size != 18 + nLosses then
    throw s!"forwarding {id}: expected {18 + nLosses} tokens, got {tokens.size}"
  if !f.id.valid then throw s!"forwarding {id}: frame must have valid UUIDv7"
  let r : Route :=
    { id := rid.toNat
      source := f.source
      ingress := .slot
      egress := egress
      encoding := filterOpt.map fun fid => (fid, [])
      transient := decodeCodeMask transMask.toNat
      eligible := decodeCodeMask eligMask.toNat
      semantics := drtSemantics }
  let repStatusStr := match rep.failureStatus with
    | none => "none"
    | some c => toString c.toNat
  let retryDec := failed r status hasRm fuel
  let ticket : Ticket := ⟨f, fuel, .invoked, transfer r f⟩
  let failDec := postFailure r closed ticket wall status hasRm
  let vState : State :=
    { gate := if closed then some .disabled else none
      pending := fun n => if n == 0 then some ticket else none }
  let vCause := victimCause vState 0 wall
  let att := attempt r ordinal.toNat f attemptNum.toNat
  let attStr := match att.slot with
    | none => s!"none:{att.copies}"
    | some (ar, ao, aa) => s!"some:{ar}:{ao}:{aa}:{att.copies}"
  let qBucket := bucket queryCause
  let qCovers := inDomain r queryCause
  let mut recorded : List Cause := []
  let mut marks : List String := []
  for idx in [:nLosses] do
    let c ← parseCause tokens[18 + idx]!
    if inDomain r c then
      recorded := recorded ++ [c]
      marks := marks ++ ["1"]
    else
      marks := marks ++ ["0"]
  let countBucket (target : Cause) : Tally :=
    if !inDomain r target then {}
    else
      let bTarget := bucket target
      recorded.foldl (fun t c => if bucket c == bTarget then t.bump else t) {}
  let qTally := countBucket queryCause
  let sfTally := countBucket (.failed .unknown)
  let marksStr := if marks.isEmpty then "-" else String.intercalate "" marks
  return s!"forwarding {id} {repStatusStr} {decisionStr retryDec} {decisionStr failDec} {causeStr vCause} {attStr} {causeStr qBucket} {bStr qCovers} {marksStr} {qTally.count.toNat} {bStr qTally.overflow} {sfTally.count.toNat}"

/-! ## Category 4: `queue` -/

private def evalQueue (tokens : Array String) : Except String String := do
  if tokens.size < 6 then throw s!"queue: too few tokens ({tokens.size})"
  let id := tokens[1]!
  let retention ← parseNat tokens[2]!
  let probeOrd ← parseU64 tokens[3]!
  let wallOpt ← parseOptNat tokens[4]!
  let nOps ← parseNat tokens[5]!
  if tokens.size != 6 + nOps then
    throw s!"queue {id}: expected {6 + nOps} tokens, got {tokens.size}"
  if retention > 4 then
    return s!"queue {id} err:retention_exceeds_storage"
  let r : Route := { id := 1, source := uriOfSource 2, slots := retention, capacity := 4, semantics := drtSemantics }
  let mut s : State := {}
  let mut results : List String := []
  for idx in [:nOps] do
    let opTok := tokens[6 + idx]!
    let parts := opTok.splitOn ";" |>.toArray
    if parts.isEmpty then throw s!"queue {id}: empty op"
    match parts[0]! with
    | "p" =>
      if parts.size != 3 then throw s!"queue {id}: invalid park op: {opTok}"
      let ord ← parseU64 parts[1]!
      let f ← parseFrame parts[2]!
      if !f.id.valid then throw s!"queue {id}: frame must have valid UUIDv7"
      if hasRoom r s ord.toNat then
        let t : Ticket :=
          match s.pending ord.toNat with
          | some existing => existing
          | none => ⟨f, 0, .parked, transfer r f⟩
        s := enqueue s ord.toNat t
        results := results ++ ["ok"]
      else
        results := results ++ ["err:full"]
    | "i" =>
      if parts.size != 2 then throw s!"queue {id}: invalid invoke op: {opTok}"
      let ord ← parseU64 parts[1]!
      if s.owners.contains ord.toNat then
        match s.pending ord.toNat with
        | some t =>
          s := hold s ord.toNat { t with stage := .invoked }
          results := results ++ ["ok"]
        | none => throw s!"queue {id}: missing ticket for owner {ord.toNat}"
      else
        results := results ++ ["err:not_retained"]
    | "r" =>
      if parts.size != 2 then throw s!"queue {id}: invalid remove op: {opTok}"
      let ord ← parseU64 parts[1]!
      if s.owners.contains ord.toNat then
        s := { s with
          owners := s.owners.erase ord.toNat
          pending := fun n => if n == ord.toNat then none else s.pending n }
        results := results ++ ["ok"]
      else
        results := results ++ ["err:not_retained"]
    | "e" =>
      if parts.size != 3 then throw s!"queue {id}: invalid expiry op: {opTok}"
      let ord ← parseU64 parts[1]!
      let w ← parseOptNat parts[2]!
      let res := match s.pending ord.toNat with
        | none => "-"
        | some t => match expiry t.frame w with | none => "ok" | some c => causeStr c
      results := results ++ [res]
    | other => throw s!"queue {id}: unknown op '{other}'"
  let opCsv := if results.isEmpty then "-" else String.intercalate "," results
  let oldest := optNatStr s.parked.head?
  let hasRm := hasRoom r s probeOrd.toNat
  let cont := s.owners.contains probeOrd.toNat
  let stg := match s.pending probeOrd.toNat with
    | none => "-"
    | some t => stageStr t.stage
  let carCreated := match s.pending probeOrd.toNat with
    | none => "-"
    | some t => toString t.frame.id.created
  let probeExp := match s.pending probeOrd.toNat with
    | none => "-"
    | some t => match expiry t.frame wallOpt with | none => "ok" | some c => causeStr c
  return s!"queue {id} ok {retention} {opCsv} {s.owners.length} {bStr s.owners.isEmpty} {oldest} {bStr hasRm} {bStr cont} {stg} {carCreated} {probeExp}"

/-! ## Category 5: `kernel` -/

private def onRoute (st : Streamer) (rid : Nat) (g : Route → State → State) : Streamer :=
  { st with routes := st.routes.map fun x => if x.1.id == rid then (x.1, g x.1 x.2) else x }

private def awaitingCount (s : State) : Nat :=
  (s.occupied.filter fun i => match s.journal i with | some (.discarded _) => true | _ => false).length

private def evalKernel (tokens : Array String) : Except String String := do
  if tokens.size < 6 then throw s!"kernel: too few tokens ({tokens.size})"
  let id := tokens[1]!
  let probeFrame ← parseFrame tokens[2]!
  let unknownRid ← parseU32 tokens[3]!
  let nRoutes ← parseNat tokens[4]!
  if tokens.size < 6 + nRoutes then throw s!"kernel {id}: missing route tokens"
  let nOps ← parseNat tokens[5 + nRoutes]!
  if tokens.size != 6 + nRoutes + nOps then
    throw s!"kernel {id}: expected {6 + nRoutes + nOps} tokens, got {tokens.size}"
  if !probeFrame.id.valid then throw s!"kernel {id}: probe frame must have valid UUIDv7"
  -- Part A: setup validation (N=3, S=6, R=3, M=2, E=3) matching activateChecked + storage bounds.
  let mut accepted : List Route := []
  let mut addResults : List String := []
  for idx in [:nRoutes] do
    let raw ← parseRoute tokens[5 + idx]!
    let r := raw.route
    if r.slots > r.capacity then
      addResults := addResults ++ ["err:retention_exceeds_capacity"]
    else if hasMonitorGap raw.monitorsRaw then
      addResults := addResults ++ ["err:sparse_monitors"]
    else if accepted.any (·.id == r.id) then
      addResults := addResults ++ ["err:duplicate_id"]
    else if accepted.any (·.source == r.source) then
      addResults := addResults ++ ["err:duplicate_source"]
    else if r.capacity > 6 then
      addResults := addResults ++ ["err:capacity_exceeds_storage"]
    else if r.slots > 3 then
      addResults := addResults ++ ["err:retention_exceeds_storage"]
    else if accepted.length >= 3 then
      addResults := addResults ++ ["err:deployment_full"]
    else
      accepted := accepted ++ [r]
      addResults := addResults ++ ["ok"]
  let mut st ← match activateChecked accepted with
    | some s => pure s
    | none => throw s!"kernel {id}: activateChecked refused validated routes"
  let mut revBusy : Option Nat := none
  let mut opResults : List String := []
  -- Part B: multi-step kernel and reverse-reservation operations.
  for idx in [:nOps] do
    let opTok := tokens[6 + nRoutes + idx]!
    let parts := opTok.splitOn ";" |>.toArray
    if parts.isEmpty then throw s!"kernel {id}: empty op"
    match parts[0]! with
    | "in" =>
      if parts.size != 4 then throw s!"kernel {id}: invalid ingest op: {opTok}"
      let f ← parseFrame parts[1]!
      let cap ← parseCapacity parts[2]!
      let wall ← parseOptNat parts[3]!
      if !f.id.valid then throw s!"kernel {id}: ingest frame must have valid UUIDv7"
      let outcome ← match st.routes.find? (fun x => reserves x.1 f) with
        | none => pure "unreserved"
        | some (r, s) =>
          if cap == .leave || s.occupied.length ≥ r.capacity then
            pure s!"deferred:{r.id}"
          else
            let ord := s.next
            match routeRefusal r s.gate.isSome wall f with
            | some why => pure s!"refused:{r.id}:{ord}:{causeStr why}"
            | none =>
              let tr := transfer r f
              if !faithful r f tr then
                throw s!"kernel {id}: faithful failed on admitted transfer"
              let pStr := placementStr tr
              if cap == .available then
                pure s!"admitted:{r.id}:{ord}:{pStr}"
              else if hasRoom r s ord then
                pure s!"parked:{r.id}:{ord}:{pStr}"
              else match r.overflow, s.parked with
                | .oldest, v :: _ =>
                  let vc := victimCause s v wall
                  pure s!"evicted:{r.id}:{ord}:{pStr}:{v}:{causeStr vc}"
                | _, _ =>
                  pure s!"refused:{r.id}:{ord}:full"
      st := Streamer.ingest st f cap wall .worker {}
      opResults := opResults ++ [outcome]
    | "fw" =>
      if parts.size != 3 then throw s!"kernel {id}: invalid fw op: {opTok}"
      let rid ← parseU32 parts[1]!
      let ord ← parseU64 parts[2]!
      match st.routes.find? (fun x => x.1.id == rid.toNat) with
      | none => opResults := opResults ++ ["err:unknown_route"]
      | some (_, s) =>
        if (s.pending ord.toNat).isSome then
          st := onRoute st rid.toNat fun _ st0 =>
            (st0.pending ord.toNat).elim st0 fun t => settle st0 ord.toNat (.forwarded t.carrier)
          opResults := opResults ++ ["ok"]
        else
          opResults := opResults ++ ["err:not_live"]
    | "ds" =>
      if parts.size != 4 then throw s!"kernel {id}: invalid ds op: {opTok}"
      let rid ← parseU32 parts[1]!
      let ord ← parseU64 parts[2]!
      let cause ← parseCause parts[3]!
      match st.routes.find? (fun x => x.1.id == rid.toNat) with
      | none => opResults := opResults ++ ["err:unknown_route"]
      | some (r, s) =>
        if !inDomain r cause then
          opResults := opResults ++ ["err:foreign_cause"]
        else if (s.pending ord.toNat).isSome then
          st := onRoute st rid.toNat fun r0 st0 => drop r0 st0 ord.toNat cause {}
          opResults := opResults ++ ["ok"]
        else
          opResults := opResults ++ ["err:not_live"]
    | "rl" =>
      if parts.size != 3 then throw s!"kernel {id}: invalid rl op: {opTok}"
      let rid ← parseU32 parts[1]!
      let ord ← parseU64 parts[2]!
      match st.routes.find? (fun x => x.1.id == rid.toNat) with
      | none => opResults := opResults ++ ["err:unknown_route"]
      | some (_, s) =>
        let isDisc := match s.journal ord.toNat with | some (.discarded _) => true | _ => false
        if s.occupied.contains ord.toNat && isDisc then
          st := onRoute st rid.toNat fun r0 st0 => step r0 st0 none {} (.release ord.toNat)
          opResults := opResults ++ ["ok"]
        else
          opResults := opResults ++ ["err:not_awaiting_release"]
    | "cl" =>
      if parts.size != 3 then throw s!"kernel {id}: invalid cl op: {opTok}"
      let rid ← parseU32 parts[1]!
      let cl ← parseClosure parts[2]!
      match st.routes.find? (fun x => x.1.id == rid.toNat) with
      | none => opResults := opResults ++ ["err:unknown_route"]
      | some (r, _) =>
        if !declared r cl then
          opResults := opResults ++ ["err:undeclared_closure"]
        else
          st := onRoute st rid.toNat fun r0 st0 => step r0 st0 none {} (.close cl)
          let latched := match st.routes.find? (fun x => x.1.id == rid.toNat) with
            | some (_, s1) => optClosureStr s1.gate
            | none => "-"
          opResults := opResults ++ [s!"ok:{latched}"]
    | "rc" =>
      if parts.size != 2 then throw s!"kernel {id}: invalid rc op: {opTok}"
      let ord ← parseU64 parts[1]!
      match revBusy with
      | some _ => opResults := opResults ++ ["err:occupied"]
      | none =>
        revBusy := some ord.toNat
        opResults := opResults ++ ["ok"]
    | "rr" =>
      if parts.size != 2 then throw s!"kernel {id}: invalid rr op: {opTok}"
      let ord ← parseU64 parts[1]!
      if revBusy == some ord.toNat then
        revBusy := none
        opResults := opResults ++ ["ok"]
      else
        opResults := opResults ++ ["err:not_owner"]
    | other => throw s!"kernel {id}: unknown op '{other}'"
  let addCsv := if addResults.isEmpty then "-" else String.intercalate "," addResults
  let opCsv := if opResults.isEmpty then "-" else String.intercalate "," opResults
  let routeForOpt := optNatStr ((st.routes.find? (fun x => reserves x.1 probeFrame)).map (·.1.id))
  let unknownMissing := !(st.routes.any (·.1.id == unknownRid.toNat))
  let summaries := st.routes.map fun (r, s) =>
    let gateStr := if s.gate.isSome then "closed" else "open"
    let encCnt := match r.encoding with
      | some (fid, _) => (counter s (.encoding fid)).toNat
      | none => 0
    let fencCnt := (counter s (.encoding 99999)).toNat
    s!"{r.id}@occ={s.occupied.length}/aw={awaitingCount s}/ret={s.owners.length}/gate={gateStr}/cl={optClosureStr s.gate}/flt=0/exp={(counter s .expired).toNat}/clk={(counter s .clock).toNat}/gat={(counter s .gated).toNat}/ful={(counter s .full).toNat}/fld={(counter s (.failed .unknown)).toNat}/enc={encCnt}/fenc={fencCnt}"
  let sumCsv := if summaries.isEmpty then "-" else String.intercalate "," summaries
  return s!"kernel {id} {addCsv} {opCsv} {routeForOpt} {st.unreserved.toNat} {bStr st.unreservedReport.overflow} {optNatStr revBusy} {bStr unknownMissing} {sumCsv}"

/-! ## Category 6: `watchdog` -/

private def evalWatchdog (tokens : Array String) : Except String String := do
  if tokens.size < 7 then throw s!"watchdog: too few tokens ({tokens.size})"
  let id := tokens[1]!
  let b0 ← parseU32 tokens[2]!
  let b1 ← parseU32 tokens[3]!
  let b2 ← parseU32 tokens[4]!
  let b3 ← parseU32 tokens[5]!
  let nOps ← parseNat tokens[6]!
  if tokens.size != 7 + nOps then
    throw s!"watchdog {id}: expected {7 + nOps} tokens, got {tokens.size}"
  let dummyR : Route := { id := 1, source := uriOfSource 2 }
  let dummyQ : Route := { id := 2, source := uriOfSource 4 }
  let dummyIn : Input := { event := .drain 0, wall := some 0, reverse := {} }
  let mut p01 : Pool := {}
  let mut p23 : Pool := {}
  let isExh (a b : Pool) : Bool :=
    a.spentLeft + a.spentRight ≥ b0.toNat + b1.toNat &&
    b.spentLeft + b.spentRight ≥ b2.toNat + b3.toNat
  let initExh := isExh p01 p23
  let mut opResults : List String := []
  for idx in [:nOps] do
    let opTok := tokens[7 + idx]!
    if opTok == "rearm" then
      p01 := {}
      p23 := {}
      opResults := opResults ++ [s!"rearmed:{bStr (isExh p01 p23)}"]
    else
      let parts := opTok.splitOn ":" |>.toArray
      if parts.size != 2 || parts[0]! != "c" then
        throw s!"watchdog {id}: invalid op: {opTok}"
      let share ← parseNat parts[1]!
      if share >= 4 then
        opResults := opResults ++ ["unknown_share"]
      else if share < 2 then
        let before := p01.spentLeft + p01.spentRight
        p01 := dispatch dummyR dummyQ b0.toNat b1.toNat p01 (share == 0, dummyIn)
        let after := p01.spentLeft + p01.spentRight
        opResults := opResults ++ [if after == before + 1 then "ok" else "budget_spent"]
      else
        let before := p23.spentLeft + p23.spentRight
        p23 := dispatch dummyR dummyQ b2.toNat b3.toNat p23 (share == 2, dummyIn)
        let after := p23.spentLeft + p23.spentRight
        opResults := opResults ++ [if after == before + 1 then "ok" else "budget_spent"]
  let opCsv := if opResults.isEmpty then "-" else String.intercalate "," opResults
  let finalExh := isExh p01 p23
  let spentCsv := s!"{p01.spentLeft},{p01.spentRight},{p23.spentLeft},{p23.spentRight},-"
  return s!"watchdog {id} {bStr initExh} {opCsv} {bStr finalExh} {spentCsv}"

private def evalLine (line : String) : Except String String := do
  let tokens := (line.splitOn " ").filter (!·.isEmpty) |>.toArray
  if tokens.isEmpty then throw "empty line"
  match tokens[0]! with
  | "carrier" => evalCarrier tokens
  | "route" => evalRoute tokens
  | "forwarding" => evalForwarding tokens
  | "queue" => evalQueue tokens
  | "kernel" => evalKernel tokens
  | "watchdog" => evalWatchdog tokens
  | tag => throw s!"unknown vector kind: {tag}"

end UpStreamerDrt

def main : IO UInt32 := do
  let stdin ← IO.getStdin
  let input ← stdin.readToEnd
  let mut lineNo : Nat := 0
  for raw in input.splitOn "\n" do
    lineNo := lineNo + 1
    let trimmed := raw.trimAscii.toString
    if !trimmed.isEmpty then
      match UpStreamerDrt.evalLine trimmed with
      | .ok out => IO.println out
      | .error msg =>
        IO.eprintln s!"DRT_ORACLE_ERROR line {lineNo}: {msg}"
        return 1
  return 0
