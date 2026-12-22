-- SPDX-License-Identifier: Apache-2.0
import UPProtocol.Spec.Execution.Streamer

/-!
# G10 oracle: the pinned Streamer specification on the harness corpus

Imports only the pinned `UPProtocol.Spec.Execution.Streamer` module (and its pinned closure).
No extracted model, proof module or Aeneas library is linked. Each stdin line is one harness
vector `<case-id>\t<op>\t<arg>...`; each stdout line is the specification's observation
`<case-id>\t<op>\t<field>=<value>...\tbranch=<label>`, in the same format as
`verification/oracle/runner.rs`. The input construction (frame, route, queue script, worker
script) is shared with the Rust runner, which builds the binding's carrier description from the
same arguments.
-/

open UPProtocol UPProtocol.Execution UPProtocol.Execution.Streamer

namespace StreamerOracle

def on (n : Nat) : Bool := n != 0
def nb (x : Bool) : Nat := if x then 1 else 0
def pick (xs : List Nat) (i : Nat) : Nat := xs.getD i 0

def ttls : List Nat := [0, 0, 1, 50, 100, 4294967295]
def createds : List Nat := [0, 1000, 5000, 2 ^ 48 - 1]
def walls : List Nat := [0, 999, 1000, 1050, 1051, 1100, 5000, 5100, 2 ^ 64 - 1]
def encs : List Nat := [0, 1, 2, 3, 65535]
def filters : List Nat := [0, 6, 4294967295]
def acc0s : List Nat := [1, 2, 3, 65535]
def acc1s : List Nat := [2, 3, 65535]
def maxps : List Nat := [0, 8, 64]
def maxts : List Nat := [0, 8]

def uriAt (key res : Nat) : Uri := ⟨"", key.toUInt16, 1, 1, res.toUInt16⟩
def authority : Uri := ⟨"h", 65535, 65535, 255, 65535⟩
def mkId (created : Nat) (valid : Bool) : Id :=
  ⟨(created * 65536 + 0x7000).toUInt64, if valid then (2 ^ 63 : Nat).toUInt64 else 0⟩
def wallOf (kind value : Nat) : Option Nat := if kind == 0 then none else some (pick walls value)

/-- Presence bits after the shared canonicalisation step: 0 sink, 1 token, 2 permission,
3 reqid, 4 status, 5 trace. -/
def canonOpts (kind opts canon : Nat) : Nat :=
  if canon == 0 then opts
  else if kind == 0 then opts % 2 + (opts / 32 % 2) * 32
  else if kind == 1 then 1 + (opts / 2 % 4) * 2 + (opts / 32 % 2) * 32
  else 1 + 8 + (opts / 16 % 2) * 16 + (opts / 32 % 2) * 32

/-- Cause as `(code, detail)`, shared with the Rust runner. -/
def enc : Option Cause → Nat × Nat
  | none => (0, 0)
  | some c => match c with
    | .malformed => (1, 0) | .expired => (2, 0) | .clock => (3, 0) | .gated => (4, 0)
    | .unreserved => (5, 0) | .native => (6, 0) | .metadata => (7, 0)
    | .encoding i => (8, i) | .payload => (9, 0) | .token => (10, 0) | .envelope => (11, 0)
    | .routeUnauthorized => (12, 0) | .full => (13, 0) | .failed s => (14, s.toNat)
    | .retentionFull s => (15, s.toNat) | .gatedFailed s => (16, s.toNat)

def label : Option Cause → String
  | none => "none"
  | some c => match c with
    | .malformed => "malformed" | .expired => "expired" | .clock => "clock" | .gated => "gated"
    | .unreserved => "unreserved" | .native => "native" | .metadata => "metadata"
    | .encoding _ => "encoding" | .payload => "payload" | .token => "token"
    | .envelope => "envelope" | .routeUnauthorized => "unauthorized" | .full => "full"
    | .failed _ => "failed" | .retentionFull _ => "retention_full" | .gatedFailed _ => "gated_failed"

def decision : Decision → Option Cause
  | .retain => none
  | .refuse c => some c

def leg (n : Nat) : Binding := if n == 0 then .bytes else .slot
def access (n : Nat) : NativePath := if n == 0 then .held else if n == 1 then .sourceAccess else .invalid

def sem (rawExact rawChanged convExact convChanged : Bool) : MetadataSemantics :=
  { decodeEgress := fun _ bs =>
      if bs == [1] then (if rawExact then some ([], 0) else none)
      else if bs == [2] then (if convExact then some ([], 0) else none) else none
    coveredInputChanged := fun _ _ _ bs =>
      if bs == [1] then rawChanged else if bs == [2] then convChanged else true }

def causeFields (c : Option Cause) : String :=
  let (code, detail) := enc c
  s!"cause={code}\tdetail={detail}"

/-- `admit`: route admission of one frame (refusal precedence, then the transfer plan). -/
def admit (a : Array Nat) : String :=
  let kind := a[2]!
  let opts := canonOpts kind a[3]! a[4]!
  let bit := fun (i : Nat) => on (opts / 2 ^ i % 2)
  let res := if kind == 0 then 32769 else if kind == 1 then 0 else 1
  let sinkUri := if kind == 0 then authority else if kind == 1 then uriAt 3 1 else uriAt 3 0
  let payload : Payload :=
    if a[5]! == 0 then .absent
    else if a[5]! == 1 then .serialized (pick encs a[6]!).toUInt16 (List.replicate a[7]! 0)
    else .native a[8]! a[9]! a[10]! 0
  let md : Metadata :=
    { raw := [1], parses := on a[11]!, sameMeaning := true, fits := true, update := false
      conversion := if on a[14]! then some [2] else none, changed := a[17]! == 3 }
  let f : Frame :=
    { id := mkId (pick createds a[22]!) (on a[1]!)
      kind := if kind == 0 then .publish else if kind == 1 then .request else .response
      source := uriAt 1 res
      sink := if bit 0 then some sinkUri else none
      ttl := (pick ttls a[21]!).toUInt32
      token := if bit 1 then some (List.replicate a[20]! 0) else none
      reqid := if bit 3 then some (mkId 1 true) else none
      status := if bit 4 then some 0 else none
      permission := if bit 2 then some 0 else none
      trace := if bit 5 then some "" else none
      payload := payload, layout := a[19]!, metadata := md, claimed := on a[18]! }
  let r : Route :=
    { id := 7, source := uriAt (if on a[0]! then 1 else 2) res
      ingress := leg (nb (on a[26]!)), egress := leg (nb (on a[27]!)), nativePath := access a[28]!
      outputLayout := a[29]!, names := if on a[30]! then [a[31]!] else []
      encoding := if a[32]! == 0 then
          some (pick filters a[33]!, [(pick acc0s a[34]!).toUInt16, (pick acc1s a[35]!).toUInt16])
        else none
      maxPayload := pick maxps a[36]!, maxToken := pick maxts a[37]!, envelopeSlots := a[38]!
      semantics := sem (on a[12]!) (a[13]! == 3) (on a[15]!) (a[16]! == 3) }
  let wall := wallOf a[23]! a[24]!
  let why := refusal r (a[25]! == 0) wall f
  let place := match why with
    | some _ => "layout=-\tconverted=-\trebuilt=-\tclaimed=-\tread=-\tdest=-\tcopies=-"
    | none =>
      let x := transfer r f
      let read := match x.readPath with
        | none => 0 | some .held => 1 | some .sourceAccess => 2 | some .invalid => 3
      s!"layout={x.layout}\tconverted={nb x.converted}\trebuilt={nb x.rebuilt}\tclaimed={nb x.claimed}\tread={read}\tdest={nb (x.destination == Binding.slot)}\tcopies={x.copies}"
  let br := match why with | none => "admitted" | some _ => label why
  s!"{causeFields why}\t{place}\tcreated={f.id.created}\twidth={headerWidth f}\tsize={f.payload.size}\treserves={nb (reserves r f)}\tbranch={br}"

def codes (a : Array Nat) (i : Nat) : List UCode :=
  [a[i]!, a[i+1]!, a[i+2]!, a[i+3]!].filterMap UCode.ofNat?

/-- `retry`: post-failure decision, isolated retry decision and eviction cause. -/
def retry (a : Array Nat) : String :=
  let status := (UCode.ofNat? a[0]!).getD .ok
  let room := on a[1]!
  let fuel := a[2]!
  let closed := a[11]! == 0
  let r : Route := { id := 7, source := uriAt 1 32769, transient := codes a 3, eligible := codes a 7 }
  let f : Frame :=
    { id := mkId (pick createds a[13]!) true, kind := .publish, source := uriAt 1 32769
      ttl := (pick ttls a[12]!).toUInt32 }
  let wall := wallOf a[14]! a[15]!
  let t : Ticket := ⟨f, fuel, .parked, transfer r f⟩
  let s : State :=
    { pending := fun i => if i == 0 then some t else none
      gate := if closed then some .disabled else none }
  let post := decision (postFailure r closed t wall status room)
  let iso := decision (failed r status room fuel)
  let (pc, pd) := enc post
  let (ic, id) := enc iso
  let (vc, vd) := enc (some (victimCause s 0 wall))
  let br := match post with | none => "retain" | some _ => label post
  s!"post={pc}\tpost_detail={pd}\tdecision={ic}\tdecision_detail={id}\tvictim={vc}\tvictim_detail={vd}\tbranch={br}"

/-- `queue`: a script of park / remove / mark-invoked steps on one route's reservations. -/
def queue (a : Array Nat) : String := Id.run do
  let r : Route := { id := 7, source := uriAt 1 32769, slots := a[0]! }
  let f : Frame := { id := mkId 0 true, kind := .publish, source := uriAt 1 32769 }
  let t : Ticket := ⟨f, 1, .preparing, transfer r f⟩
  let mut s : State := {}
  let mut steps : List String := []
  let mut full := false
  let mut missing := false
  for k in [0:a[1]!] do
    let op := a[2 + 2 * k]!
    let i := a[3 + 2 * k]!
    let mut res := 0
    if op == 0 then
      if hasRoom r s i then s := enqueue s i ((s.pending i).getD t) else res := 1
    else if op == 1 then
      if s.owners.contains i then
        s := { s with owners := s.owners.erase i, pending := fun n => if n == i then none else s.pending n }
      else res := 2
    else
      if s.owners.contains i then s := hold s i { (s.pending i).getD t with stage := .invoked }
      else res := 2
    if res == 1 then full := true
    if res == 2 then missing := true
    let mask := (s.owners.map (2 ^ ·)).sum
    steps := steps ++ [s!"{res}:{s.owners.length}:{mask}:{(s.parked.head?.map (· + 1)).getD 0}"]
  let br := if full then "full" else if missing then "missing" else "ok"
  return s!"steps={",".intercalate steps}\tbranch={br}"

/-- `activate`: checked activation of one or two routes. -/
def activate (a : Array Nat) : String :=
  let r1 : Route := { id := a[1]!, source := uriAt (a[2]! + 1) 32769 }
  let r2 : Route := { id := a[3]!, source := uriAt (a[4]! + 1) 32769 }
  let ok := (activateChecked (if on a[0]! then [r1, r2] else [r1])).isSome
  s!"accepted={nb ok}\tbranch={if ok then "accepted" else "duplicate"}"

/-- `watch`: a worker pass charging units to the two routes. -/
def watch (a : Array Nat) : String := Id.run do
  let l := a[0]!
  let k := a[1]!
  let r : Route := { id := 1, source := uriAt 1 32769 }
  let q : Route := { id := 2, source := uriAt 2 32769 }
  let mut p : Pool := {}
  let mut steps : List String := []
  for i in [0:a[2]!] do
    let before := p.spentLeft + p.spentRight
    p := dispatch r q l k p (a[3 + i]! == 0, { event := .drain 0 })
    let after := p.spentLeft + p.spentRight
    steps := steps ++ [s!"{nb (after != before)}:{p.spentLeft}:{p.spentRight}:{nb (after ≥ l + k)}"]
  let br := if p.spentLeft + p.spentRight ≥ l + k then "exhausted" else "open"
  return s!"steps={",".intercalate steps}\tbranch={br}"

/-- `declares`: whether a closure is declared by the route's setup. -/
def declares (a : Array Nat) : String :=
  let r : Route := { id := 7, source := uriAt 1 32769, monitors := [a[1]!, a[2]!].take a[0]! }
  let cl : Closure := if a[3]! == 0 then .disabled else .tripped a[4]! a[5]!
  let d := declared r cl
  s!"declared={nb d}\tbranch={if a[3]! == 0 then "operator" else if d then "monitor" else "undeclared"}"

/-- Frame of a kernel step, shared with the Rust runner: below 4, `x % 2` selects a 50 ms time to
live and `x / 2` a serialized body (encoding 1); from 4 on, a plain frame without either. -/
def kframe (x : Nat) : Frame :=
  { id := mkId 1000 true, kind := .publish, source := uriAt 1 32769
    ttl := if x == 1 || x == 3 then 50 else 0
    payload := if x == 2 || x == 3 then .serialized 1 [0, 0, 0] else .absent
    metadata := { raw := [1], parses := true, sameMeaning := true, fits := true, update := false
                  conversion := none, changed := false } }

/-- Wall samples of a kernel step. -/
def kwall (y : Nat) : Option Nat :=
  if y == 0 then some 1000 else if y == 1 then some 1051 else if y == 2 then none else some 5000

/-- Discard causes of a kernel step: two route causes, the route's filter, another filter. -/
def kcause (y : Nat) : Cause :=
  if y == 0 then .expired else if y == 1 then .gated else if y == 2 then .encoding 6 else .encoding 7

/-- The binding's discard domain: an encoding denial only by the route's own filter. -/
def inDomain (r : Route) : Cause → Bool
  | .encoding k => match r.encoding with
    | some (f, _) => f == k
    | none => false
  | _ => true

def lossCause : Option Final → Option Cause
  | some (.discarded l) => some l.cause
  | _ => none

/-- `kernel`: one route driven through `receiveCore` (sample `full`, `available` or `leave`),
`settle` with `forwarded`, `drop`, `step .release` and `step .close`, observed after every step
like the Rust runner. A settlement or discard applies only to an open obligation (otherwise
`N`), and a discard only with a cause in the route's domain (otherwise `I`). -/
def kernel (a : Array Nat) : String := Id.run do
  let r : Route :=
    { id := 1, source := uriAt 1 32769, ingress := .slot, egress := .slot, nativePath := .held
      outputLayout := 0, names := []
      encoding := if on a[3]! then some (6, [2, 3]) else none
      maxPayload := 65535, maxToken := 1024, envelopeSlots := 12, slots := a[0]!
      capacity := max a[1]! a[0]!, retries := 1
      overflow := if a[2]! ≤ 1 then .oldest else if a[2]! == 2 then .newest else .atomic
      semantics := sem true false false false }
  let mut s : State := {}
  let mut steps : List String := []
  let mut seen : List Bool := [false, false, false, false, false, false]
  for i in [0:a[4]!] do
    let act := a[5 + 3 * i]!
    let x := a[6 + 3 * i]!
    let y := a[7 + 3 * i]!
    let mut res := "X"
    if act ≤ 5 then
      let cap : Capacity := if act ≤ 3 then .full else if act == 4 then .available else .leave
      let u := receiveCore r s (.message (kframe x)) cap (kwall y) .worker {}
      let id := s.next
      if u.next == s.next then
        res := "D"; seen := seen.set 5 true
      else
        match lossCause (u.journal id) with
        | some c =>
          let (k, d) := enc (some c)
          res := s!"R{id}.{k}.{d}"; seen := seen.set 2 true
        | none =>
          match s.owners.find? (fun o => (lossCause (u.journal o)).isSome) with
          | some v =>
            let (k, d) := enc (lossCause (u.journal v))
            res := s!"E{id}.{v}.{k}.{d}"; seen := seen.set 0 true
          | none =>
            if (u.pending id).any (·.stage == .parked) then
              res := s!"P{id}"; seen := seen.set 3 true
            else
              res := s!"A{id}"; seen := seen.set 4 true
      s := u
    else if act == 6 || act == 7 || act == 11 then
      let o := if act == 11 then 100 + x else x
      match s.pending o with
      | some t => s := settle s o (.forwarded t.carrier); res := "O"
      | none => res := "N"; if act != 11 then seen := seen.set 1 true
    else if act == 8 then
      let c := kcause y
      if !inDomain r c then res := "I"
      else
        match s.pending x with
        | some _ => s := drop r s x c {}; res := "O"
        | none => res := "N"; seen := seen.set 1 true
    else if act == 9 then
      match s.occupied.find? (fun i => (lossCause (s.journal i)).isSome) with
      | some i => s := step r s (some 0) {} (.release i); res := "O"
      | none => res := "N"
    else
      s := step r s (some 0) {} (.close .disabled); res := "C"
    let debt := (s.occupied.filter fun i => (lossCause (s.journal i)).isSome).length
    let counts := ".".intercalate ([Cause.full, .expired, .clock, .gated, .encoding 6, .encoding 7].map
      fun c => toString (counter s c).toNat)
    steps := steps ++ [s!"{res}:{s.occupied.length}:{debt}:{s.owners.length}:{counts}"]
  let labels := ["evicted", "duplicate", "refused", "parked", "admitted", "deferred"]
  let br := ((labels.zip seen).find? (·.2)).map (·.1) |>.getD "idle"
  return s!"steps={",".intercalate steps}\tbranch={br}"

def row (op : String) (a : Array Nat) : String :=
  match op with
  | "admit" => admit a
  | "retry" => retry a
  | "queue" => queue a
  | "activate" => activate a
  | "watch" => watch a
  | "declares" => declares a
  | "kernel" => kernel a
  | _ => "unknown=1\tbranch=unknown"

end StreamerOracle

partial def loop (inp : IO.FS.Stream) (out : IO.FS.Stream) : IO Unit := do
  let line ← inp.getLine
  if line.isEmpty then return
  let line := String.ofList (line.toList.filter (· != (Char.ofNat 10)))
  match line.splitOn "\t" with
  | cid :: op :: args =>
    let a := (args.map String.toNat!).toArray
    out.putStrLn s!"{cid}\t{op}\t{StreamerOracle.row op a}"
  | _ => pure ()
  loop inp out

def main : IO UInt32 := do
  loop (← IO.getStdin) (← IO.getStdout)
  return 0
