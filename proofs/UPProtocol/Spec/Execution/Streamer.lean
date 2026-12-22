import UPProtocol.Spec.Execution.Carrier

/-!
# One locked route, its worker and reserved reverse slot

## Main definitions
Each taken occurrence owns a stable ordinal. `step` latches gates separately from
worker release. `account` executes the error attempt while recording a loss.
The journal is proof instrumentation. Fixed counters are projections of its contents.
`Streamer.ingest` records explicit `UnreservedEvent` / `GenerationResult` evidence for
every unreserved ingress frame (`req~up-streamer-config-unreserved-counted~1`).

## up-spec References
* `basics/uattributes.adoc`: `dsn~up-attributes-id~3`
* `up-l2/streamer/route-config-and-safety.adoc`: `req~up-streamer-config-unreserved-counted~1`
* `up-l2/streamer/forwarding-and-payloads.adoc`: `req~up-streamer-carrier-one-payload-copy~2`
* `up-l2/streamer/workers-and-route-gates.adoc`: `req~up-streamer-submit-eligibility-sampled~3`,
  `req~up-streamer-submit-success-forwarded~1`, `req~up-streamer-failed-submit-disposition~1`,
  `req~up-streamer-gate-cause-arithmetic-documented~1`
* `up-l2/dispatchers/README.adoc`: `dsn~dispatcher-loss-cause-reported~2`,
  `dsn~dispatcher-rpc-error-commstatus-permission-denied~3`,
  `dsn~dispatcher-rpc-error-commstatus-internal~3`
* `up-l2/streamer/loss-accounting-and-rpc-errors.adoc`:
  `req~up-streamer-dispatch-obligations~2`, `req~up-streamer-discard-only-listed~2`,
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
  `req~up-streamer-carrier-metadata-conversion-no-protection-claim-on-input-change~1`
* `up-l2/streamer/per-frame-checks-and-filters.adoc`:
  `req~up-streamer-refusal-cause-precedence~2`,
  `req~up-streamer-selection-order-documented~1`
-/

namespace UPProtocol.Execution.Streamer

/-- Runtime observations, independent of static address reservation. -/
structure Reverse where
  /-- Reverse gate. -/
  enabled : Bool := true
  /-- Egress has capacity. -/
  capacity : Bool := true
  /-- One nonwaiting handoff result. -/
  submit : UCode := .ok
  /-- Whether the response-ID generator can supply a valid fresh UUIDv7
  (`loss-accounting-and-rpc-errors.adoc`,
  generation-failure contrast). -/
  idSourceAvailable : Bool := true
  deriving Repr

/-- Issuer-local allocation keys in one history. An unsent generation still uses its ordinal.
The global allocator cannot alias any route, including route zero. -/
inductive ReplyKey where
  /-- Reserved route and occurrence. -/
  | reserved (route ordinal : Nat)
  /-- Global unreserved occurrence. -/
  | unreserved (ordinal : Nat)
  deriving DecidableEq, Repr

/-- Correlated RPC error, including its abstract allocation key. -/
structure ErrorReply where
  /-- Fresh UUID allocation key. -/
  fresh : ReplyKey
  /-- Original request id. -/
  reqid : Id
  /-- Original target. -/
  source : Uri
  /-- Original source. -/
  sink : Uri
  /-- Copied priority. -/
  priority : UPriority
  /-- Copied timeout. -/
  ttl : UInt32
  /-- Selected code. -/
  status : UCode
  deriving DecidableEq, Repr

/-- Attempt and handoff outcome. A failed attempt frees its reservation immediately. -/
inductive Outcome where
  /-- No submission possible. -/
  | skipped
  /-- Acquired and returned the slot. -/
  | failed
  /-- Transferred ownership until reverse release. -/
  | sent
  deriving DecidableEq, Repr

/-- One report for a recognizable RPC request, regardless of reverse availability. -/
structure Report where
  /-- Absent if the target is missing. -/
  generated : Option ErrorReply
  /-- Exactly one disposition. -/
  outcome : Outcome
  deriving DecidableEq, Repr

/-- Correlation and copied attributes must be usable in a generated response. -/
def answerable (f : Frame) : Bool :=
  f.id.valid && f.source.reply && f.sink.any Uri.method && f.priority.isRpcEligible &&
    f.ttl > 0

/-- An actual reverse transport call requires a valid generated response (including an
available response-ID source) and a free reservation. -/
def attempts (r : Route) (f : Frame) (busy : Option Nat) (rev : Reverse) : Bool :=
  f.source == r.source && rev.idSourceAvailable && answerable f && busy.isNone &&
    rev.enabled && rev.capacity

/-- Generation failure (unusable attributes or unavailable response-ID source) makes zero
transport calls, consumes no reserved slot, and still contributes an unsent outcome. -/
def report (r : Route) (id : Nat) (f : Frame) (why : Cause) (busy : Option Nat)
    (rev : Reverse) : Report :=
  let answer := if rev.idSourceAvailable && answerable f then f.sink.map fun source =>
      ErrorReply.mk (.reserved r.id id) f.id source f.source f.priority f.ttl (code why)
    else none
  if attempts r f busy rev then ⟨answer, if rev.submit = .ok then .sent else .failed⟩
  else ⟨answer, .skipped⟩

/-- Responsibility for a single recorded refusal. -/
inductive CounterOwner where
  /-- Prior primitive increment. -/
  | primitive
  /-- Streamer increment. -/
  | worker
  deriving DecidableEq, Repr

/-- Reasons attached to the one selected cause at a failed transfer's disposition.
Each flag records an independent fact before releasing the ticket and its reservation
(`dsn~dispatcher-selected-cause~2`, up-l2/dispatchers/README.adoc:301-314,
up-l2/streamer/loss-accounting-and-rpc-errors.adoc:468-470,518-526). -/
structure FailureDetail where
  /-- Actual next-hop result, including an operation timeout. -/
  status : UCode
  /-- The route did not classify this failure as transient. -/
  terminal : Bool
  /-- The route did not permit a retry for this result. -/
  ineligible : Bool
  /-- No further attempts remain. -/
  boundReached : Bool
  /-- No reservation is available to this occurrence. -/
  noRoom : Bool
  /-- Gate state at the same disposition, even if the clock took precedence. -/
  gateClosed : Bool
  deriving DecidableEq, Repr

/-- Exactly one cause and counter owner per occurrence. -/
structure Loss where
  /-- Locked route id. -/
  route : Nat
  /-- Named refusal. -/
  cause : Cause
  /-- Primitive or worker. -/
  counted : CounterOwner
  /-- RPC disposition if applicable. -/
  rpc : Option Report
  /-- The selected cause's failure evidence, only for a discarded failed submission. -/
  failure : Option FailureDetail := none
  deriving DecidableEq, Repr

/-- Terminal ownership decision, keyed in the journal by admission ordinal. -/
inductive Final where
  /-- Ownership transferred. -/
  | forwarded (carrier : Transfer)
  /-- Release by worker. -/
  | discarded (loss : Loss)
  deriving DecidableEq, Repr

/-- A live ticket retains the immutable carrier and remaining retry budget. -/
inductive Stage where
  /-- Unsubmitted. -/
  | preparing
  /-- Submit outstanding. -/
  | invoked
  /-- Waiting for a worker retry. -/
  | parked
  deriving DecidableEq, Repr

/-- Worker-held frame with its checked egress transfer retained across parking, retry,
invocation, and final settlement. -/
structure Ticket where
  /-- Original immutable message. -/
  frame : Frame
  /-- Remaining retries plus any unspent initial attempt while parked. -/
  fuel : Nat
  /-- Current handoff state. -/
  stage : Stage
  /-- Checked egress transfer built at admission under the route's bound metadata semantics. -/
  carrier : Transfer
  deriving DecidableEq, Repr

/-- Unsigned 32-bit saturating arithmetic. Presence and overflow are sticky.
The increment reaching 0xffffffff is exact. The next is the first inexact one. -/
structure Tally where
  /-- At least one occurrence. -/
  present : Bool := false
  /-- Exact until saturation overflows. -/
  count : UInt32 := 0
  /-- The count is now a lower bound. -/
  overflow : Bool := false
  deriving DecidableEq, Repr

/-- Saturate before arithmetic could wrap. -/
def Tally.bump (c : Tally) : Tally :=
  if c.count == 0xffffffff then ⟨true, c.count, true⟩
  else ⟨true, c.count + 1, c.overflow⟩

/-- Bounded view of an exact proof ordinal. -/
def Tally.ofOrdinal (n : Nat) : Tally :=
  ⟨decide (0 < n), (min 0xffffffff n).toUInt32, decide (0xffffffff < n)⟩

/-- One executed transmit attempt. A slot key identifies a fresh loan generation. -/
structure Attempt where
  /-- Route, occurrence, zero-based attempt. Absent on a byte leg. -/
  slot : Option (Nat × Nat × Nat)
  /-- Direct payload copies into this loan. -/
  copies : Nat
  deriving DecidableEq, Repr

/-- Execute the payload part of the plan once at submit-start, with no staging. -/
def attempt (r : Route) (i : Nat) (f : Frame) (n : Nat) : Attempt :=
  match r.egress with
  | .bytes => ⟨none, 0⟩
  | .slot => ⟨some (r.id, i, n), if f.payload == .absent then 0 else 1⟩

/-- Route state plus a ghost journal keyed by unique occurrence, independent of UUID equality. -/
structure State where
  /-- Fresh ordinal. -/
  next : Nat := 0
  /-- Forward resources held until successful transfer or explicit discard release. -/
  occupied : List Nat := []
  /-- Admission history independent of terminal classification. -/
  taken : Nat → Option Frame := fun _ => none
  /-- Counter increments performed by forwarding primitives. -/
  primitive : List Nat := []
  /-- Actual reverse submissions, excluding skips. -/
  attemptsLog : List Nat := []
  /-- First gate change. -/
  gate : Option Closure := none
  /-- Fixed operator and declared monitor cells, addressed by their setup keys. -/
  causes : Closure → Tally := fun _ => {}
  /-- Open obligations. -/
  pending : Nat → Option Ticket := fun _ => none
  /-- Reservation order including owners currently inside a transport call. -/
  owners : List Nat := []
  /-- Per-occurrence attempt history, including failed consuming sends. -/
  tx : Nat → List Attempt := fun _ => []
  /-- Immutable completed decisions. -/
  journal : Nat → Option Final := fun _ => none
  /-- Reserved reverse owner. -/
  busy : Option Nat := none
  /-- Completed worker-side releases. -/
  released : List Nat := []
  /-- Possible external transfers, including lost acknowledgments. -/
  physical : List Nat := []

/-- Runnable FIFO derived from the reservations. An invoked owner is ineligible for eviction. -/
def State.parked (s : State) : List Nat :=
  s.owners.filter fun i => (s.pending i).any (·.stage == .parked)

/-- Total executed copies, independent of whether a send was acknowledged. -/
def State.copies (s : State) (i : Nat) : Nat := ((s.tx i).map Attempt.copies).sum

/-- Only an outstanding submit holds its latest transmit loan. A return consumes that loan
even on a failed or unacknowledged transfer. Retention is a separate reservation. -/
def State.activeSlot (s : State) (i : Nat) : Option (Nat × Nat × Nat) :=
  if (s.pending i).any (·.stage == .invoked) then (s.tx i).getLast?.bind Attempt.slot else none

/-- Gate projection shared between route and mode reports. -/
structure GateReport where
  /-- First closure, unchanged by subsequent events. -/
  gate : Option Closure
  /-- Operator first, then one record for each monitor in setup order. -/
  records : List (Closure × Tally)
  deriving DecidableEq, Repr

/-- All and only configured records, including absent causes. -/
def routeReport (r : Route) (s : State) : GateReport :=
  let keys := Closure.disabled :: r.monitors.zipIdx.map (fun (c, m) => .tripped m c)
  ⟨s.gate, keys.map fun k => (k, s.causes k)⟩

/-- Gate information for this route in the mode report. -/
def modeReport (r : Route) (s : State) : Nat × GateReport := (r.id, routeReport r s)

/-- A monitor can trip only for its setup condition. -/
def declared (r : Route) : Closure → Bool
  | .disabled => true
  | .tripped m c => r.monitors[m]? == some c

/-- Remove the open obligation before recording its unique terminal disposition. -/
def settle (s : State) (id : Nat) (result : Final) : State :=
  if (s.journal id).isSome then s else
    { s with
      occupied := match result with
        | .forwarded _ => s.occupied.erase id
        | .discarded _ => s.occupied
      pending := fun n => if n == id then none else s.pending n,
      owners := s.owners.erase id,
      journal := fun n => if n == id then some result else s.journal n }

/-- Account at the loss site, including evictions, admission refusals and gate drains. -/
def account (r : Route) (s : State) (id : Nat) (input : Option Frame)
    (why : Cause) (who : CounterOwner) (rev : Reverse)
    (failure : Option FailureDetail := none) : State :=
  if (s.journal id).isSome then s else
    let rpc := input.bind fun f =>
      if f.kind = .request then some (report r id f why s.busy rev) else none
    let busy := if rpc.any (·.outcome == .sent) then some id else s.busy
    let called := input.any fun f => decide (f.kind = .request) && attempts r f s.busy rev
    let attemptsLog := if called then id :: s.attemptsLog else s.attemptsLog
    let primitive := if who == .primitive then id :: s.primitive else s.primitive
    settle { s with busy, attemptsLog, primitive } id (.discarded ⟨r.id, why, who, rpc, failure⟩)

/-- Replace an open ticket. -/
def hold (s : State) (id : Nat) (t : Ticket) : State :=
  { s with pending := fun n => if n == id then some t else s.pending n }

/-- Worker drop for a held ticket. -/
def drop (r : Route) (s : State) (id : Nat) (why : Cause) (rev : Reverse)
    (failure : Option FailureDetail := none) : State :=
  match s.pending id with
  | none => s
  | some t => account r s id (some t.frame) why .worker rev failure

/-- The eviction victim's own cause, classified with the current wall sample under full
precedence: `expired` (`DeadlineExceeded`), then `clock` (`Internal`),
then `gated` (`Unavailable`), otherwise `full` (`ResourceExhausted`). -/
def victimCause (s : State) (x : Nat) (wall : Option Nat) : Cause :=
  match s.pending x with
  | some vt =>
    match expiry vt.frame wall with
    | some why => why
    | none => if s.gate.isSome then .gated else .full
  | none => .full

/-- Existing owners need no further space, even at a failed retry disposition. -/
def hasRoom (r : Route) (s : State) (i : Nat) : Bool :=
  s.owners.contains i || s.owners.length < r.slots

/-- Move the owner to the runnable tail without duplicating its reservation. -/
def enqueue (s : State) (i : Nat) (t : Ticket) : State :=
  { hold s i { t with stage := .parked } with owners := s.owners.erase i ++ [i] }

/-- Park without spending fuel. Oldest evicts only a runnable victim. When all owners are
invoked there is no evictable victim, so the incoming frame is refused. -/
def park (r : Route) (s : State) (id : Nat) (t : Ticket) (wall : Option Nat) (rev : Reverse) :
    State :=
  if hasRoom r s id then enqueue s id t
  else match r.overflow, s.parked with
    | .oldest, x :: _ =>
      let u := drop r s x (victimCause s x wall) rev
      if hasRoom r u id then enqueue u id t
      else account r u id (some t.frame) .full .worker rev
    | _, _ => account r s id (some t.frame) .full .worker rev

/-- Admission samples capacity before take. Untaken values remain with ingress. -/
inductive Capacity where
  /-- Defer before taking. -/
  | leave
  /-- Take into retention or apply overflow. -/
  | full
  /-- Take for preparation. -/
  | available
  deriving DecidableEq, Repr

/-- Malformation has its own input and needs no invented message. -/
inductive Ingress where
  /-- Unrecognizable carrier. -/
  | malformed
  /-- Recognized header. -/
  | message (f : Frame)
  deriving DecidableEq, Repr

/-- Charge one forward slot and record its original message before any checks. -/
def takeSlot (s : State) (f : Option Frame) : State :=
  { s with
    next := s.next + 1, occupied := s.next :: s.occupied,
    taken := fun i => if i == s.next then f else s.taken i }

/-- Whether this route reserves the frame's source address. -/
def reserves (r : Route) (f : Frame) : Bool := f.source == r.source

/-- A single ingress action after the capacity observation. The reserved route is determined
before any route capacity is taken or its gate is read: a frame whose source this route does
not reserve leaves the route untouched. It is counted Streamer-wide by `ingest`. -/
def receiveCore (r : Route) (s : State) (input : Ingress) (cap : Capacity) (wall : Option Nat)
    (who : CounterOwner) (rev : Reverse) : State :=
  let id := s.next
  if cap == .leave || s.occupied.length ≥ r.capacity then s else match input with
  | .malformed => account r (takeSlot s none) id none .malformed who rev
  | .message f =>
    match refusal r s.gate.isSome wall f with
    | some why => account r (takeSlot s (some f)) id (some f) why who rev
    | none =>
      let t : Ticket := ⟨f, r.retries, .preparing, transfer r f⟩
      let u := hold (takeSlot s (some f)) id t
      if cap == .full then park r u id { t with fuel := r.retries + 1 } wall rev else u

/-- Whether an ingress input belongs to another route's reserved address. -/
def foreign (r : Route) : Ingress → Bool
  | .message f => !reserves r f
  | .malformed => false

/-- Route-level ingress: a foreign frame is not this route's to take. -/
def receiveFrame (r : Route) (s : State) (input : Ingress) (cap : Capacity) (wall : Option Nat)
    (who : CounterOwner) (rev : Reverse) : State :=
  if foreign r input then s else receiveCore r s input cap wall who rev

/-- Transport result with explicit distinction between failure and a lost acknowledgment. -/
inductive Return where
  /-- Successful completion commits the eligibility decision made at submit-start. -/
  | success
  /-- Failed, no physical delivery. -/
  | failure (code : UCode)
  /-- Delivery possible despite failure. -/
  | ackLost
  deriving DecidableEq, Repr

/-- Isolated retry decision before journal effects. -/
inductive Decision where
  /-- Must retain. -/
  | retain
  /-- Named discard. -/
  | refuse (cause : Cause)
  deriving DecidableEq, Repr

/-- Retention exhaustion is decisive only when every other retry condition holds. -/
def failed (r : Route) (status : UCode) (room : Bool) (fuel : Nat) : Decision :=
  if r.transient.any (fun x => decide (x = status)) &&
      r.eligible.any (fun x => decide (x = status)) && fuel > 0 then
    if room then .retain else .refuse (.retentionFull status)
  else .refuse (.failed status)

/-- Record a single executed attempt and change the stage without releasing ownership. -/
def invoke (r : Route) (s : State) (id : Nat) (t : Ticket) : State :=
  let fuel := if t.stage == .parked then t.fuel - 1 else t.fuel
  let log := s.tx id ++ [attempt r id t.frame (s.tx id).length]
  hold { s with tx := fun i => if i == id then log else s.tx i }
    id { t with fuel, stage := .invoked }

/-- Start or retry only an open, checked frame. Keep any existing reservation. -/
def submit (r : Route) (s : State) (id : Nat) (t : Ticket) (wall : Option Nat)
    (rev : Reverse) : State :=
  if t.stage != .preparing && t.stage != .parked then s
  else match refusal r s.gate.isSome wall t.frame with
    | some why => drop r s id why rev
    | none => invoke r s id t

/-- Single post-failure decision for both `.failure` and `.ackLost`
(`req~up-streamer-refusal-cause-precedence~2`):
expiry -> unreadable clock -> closed-gate failure (preserving underlying `status` detail in
`.gatedFailed status`, counted once in egress send-failure bucket with zero gated count, and
answered `Unavailable`) -> retry eligibility. Both counter bucket and RPC status code derive
from this single selected cause. -/
def postFailure (r : Route) (closed : Bool) (t : Ticket) (wall : Option Nat)
    (status : UCode) (room : Bool) : Decision :=
  match expiry t.frame wall with
  | some why => .refuse why
  | none =>
    if closed then .refuse (.gatedFailed status)
    else failed r status room t.fuel

/-- Apply the unified decision. Retain all concurrent stop reasons in the loss, even when
only one determines the reply. The room test includes an existing reservation. -/
def onFailure (r : Route) (s : State) (id : Nat) (t : Ticket) (wall : Option Nat)
    (status : UCode) (rev : Reverse) : State :=
  let room := hasRoom r s id
  match postFailure r s.gate.isSome t wall status room with
  | .refuse why =>
    let detail : FailureDetail :=
      { status
        terminal := !r.transient.any (fun x => decide (x = status))
        ineligible := !r.eligible.any (fun x => decide (x = status))
        boundReached := t.fuel == 0
        noRoom := !room
        gateClosed := s.gate.isSome }
    drop r s id why rev (some detail)
  | .retain => park r s id t wall rev

/-- A completed `.success` is ALWAYS final (`req~up-streamer-dispatch-obligations~2`,
`req~up-streamer-refusal-cause-precedence~2`): the last eligibility sample is at submit start,
so late success commits as forwarded with zero loss and zero RPC error. Only
failed dispositions recheck time and gate via `onFailure`. -/
def returned (r : Route) (s : State) (id : Nat) (t : Ticket) (wall : Option Nat)
    (result : Return) (rev : Reverse) : State :=
  let sent := { s with physical := s.physical ++ [id] }
  if t.stage != .invoked then s
  else match result with
    | .success =>
      if faithfulUnder r.semantics r t.frame t.carrier then
        settle sent id (.forwarded t.carrier)
      else drop r sent id .metadata rev
    | .failure c => onFailure r s id t wall c rev
    | .ackLost => onFailure r sent id t wall .unavailable rev

/-- Rescan or drain a non-invoked pending ticket under full precedence: expiry, then unreadable
clock, then closed gate. Invoked tickets remain owned until return. -/
def sweep (r : Route) (s : State) (id : Nat) (wall : Option Nat) (rev : Reverse) : State :=
  match s.pending id with
  | none => s
  | some t =>
    if t.stage == .invoked then s
    else match expiry t.frame wall with
      | some why => drop r s id why rev
      | none => if s.gate.isSome then drop r s id .gated rev else s

/-- Events supplied in linearization order. A simultaneous gate and return uses gate-first. -/
inductive Event where
  /-- Take decision. -/
  | receiveFrame (input : Ingress) (capacity : Capacity) (owner : CounterOwner)
  /-- Latch a disable or a declared trip. -/
  | close (cause : Closure)
  /-- Start submit. -/
  | start (id : Nat)
  /-- Return from submit (success is always final). -/
  | finish (id : Nat) (result : Return)
  /-- One worker rescan / drain unit. -/
  | drain (id : Nat)
  /-- Worker release of discarded storage. -/
  | release (id : Nat)
  /-- Successful error-response owner returns. -/
  | reverseDone (id : Nat)

/-- One worker or gate transition. Every mutation respects a terminal journal entry. -/
def step (r : Route) (s : State) (wall : Option Nat) (rev : Reverse) : Event → State
  | .receiveFrame input cap owner => receiveFrame r s input cap wall owner rev
  | .close cause =>
    if declared r cause then
      { s with gate := s.gate <|> some cause
               causes := fun k => if k == cause then (s.causes k).bump else s.causes k }
    else s
  | .start i => (s.pending i).elim s fun t => submit r s i t wall rev
  | .finish i result =>
    (s.pending i).elim s fun t => returned r s i t wall result rev
  | .drain i => sweep r s i wall rev
  | .reverseDone i => if s.busy == some i then { s with busy := none } else s
  | .release i =>
    match s.journal i with
    | some (.discarded _) => { s with
      released := s.released.insert i, occupied := s.occupied.erase i }
    | _ => s

/-- Timed input includes the independently sampled reverse leg. -/
structure Input where
  /-- Worker or control action. -/
  event : Event
  /-- Unreadable is explicit. -/
  wall : Option Nat := some 0
  /-- Reverse route environment. -/
  reverse : Reverse := {}

/-- Apply one sample. -/
def applyInput (r : Route) (s : State) (a : Input) : State :=
  step r s a.wall a.reverse a.event

/-- Execute from an empty activated route. -/
def run (r : Route) (es : List Input) : State := es.foldl (applyInput r) {}

/-- All ordinal-tagged results. A missing result is still outstanding. -/
def rows (s : State) : List (Nat × Option Final) :=
  (List.range s.next).map fun i => (i, s.journal i)

/-- Count a projected terminal class on a whole trace. -/
def total (s : State) (p : Option Final → Nat) : Nat :=
  ((rows s).map (fun x => p x.2)).sum

/-- Project the RPC outcome only from recognizable lost requests. -/
def rpc : Option Final → Option Outcome
  | some (.discarded l) => l.rpc.map Report.outcome
  | _ => none

/-- Fixed-width saturating counter projection for a named cause, including primitive counts. -/
def counter (s : State) (why : Cause) : UInt32 :=
  let n := total s fun x => match x with
    | some (.discarded l) => if bucket l.cause == bucket why then 1 else 0
    | _ => 0
  (min 0xffffffff n).toUInt32

/-- A configured retry opportunity consists of at most one start and one return. -/
def opportunity (r : Route) (s : State) (id : Nat) (wall : Option Nat) (result : Return) :
    State :=
  let t := step r s wall {} (.start id)
  step r t wall {} (.finish id result)

/-- A per-route worker slice. No other route can spend this budget. -/
def worker (r : Route) (s : State) (budget : Nat) (es : List Input) : State :=
  (es.take budget).foldl (applyInput r) s

/-- Dedicated service of one retained occurrence. Each sample grants two worker events. -/
def service (r : Route) (id : Nat) (s : State) (passes : List (Option Nat × Return)) :
    State :=
  passes.foldl (fun u p => opportunity r u id p.1 p.2) s

/-- One unit of abstract work per worker action. A retry pair costs two. -/
structure Pool where
  /-- First route. -/
  left : State := {}
  /-- Second route. -/
  right : State := {}
  /-- Per-pass charges. -/
  spentLeft : Nat := 0
  /-- Per-pass charges. -/
  spentRight : Nat := 0

/-- Interleaved service from one worker budget with reservations for both routes. -/
def dispatch (r q : Route) (l k : Nat) (p : Pool) (a : Bool × Input) : Pool :=
  if p.spentLeft + p.spentRight ≥ l + k then p
  else if a.1 then
    if p.spentLeft ≥ l then p else
      { p with left := applyInput r p.left a.2, spentLeft := p.spentLeft + 1 }
  else if p.spentRight ≥ k then p else
    { p with right := applyInput q p.right a.2, spentRight := p.spentRight + 1 }

/-- A single shared pass over an arbitrary interleaving. -/
def shared (r q : Route) (a b : State) (l k : Nat) (xs : List (Bool × Input)) : Pool :=
  xs.foldl (dispatch r q l k) { left := a, right := b }

/-- Unreserved requests follow the dispatcher generation and unsent rules
(`dsn~dispatcher-rpc-error-response~2`, `dsn~dispatcher-rpc-error-response-unsent-accounted~1`,
up-l2/streamer/loss-accounting-and-rpc-errors.adoc:508-511). An isolated address mismatch
maps to Internal under `def~dispatcher-selected-cause-ucode-mapping~1`. The global loss
is separate (`req~up-streamer-config-unreserved-counted~1`). -/
inductive GenerationResult where
  /-- Error response was constructed with correlated attributes and selected status
  (`Internal`), then left unsent because no reserved reverse path exists. -/
  | generated (reply : ErrorReply)
  /-- Generation was attempted and failed (unavailable response-ID source or unusable
  request attributes), explicitly distinguished from a skipped attempt. -/
  | failed (idSourceAvailable : Bool) (requestAnswerable : Bool)
  deriving DecidableEq, Repr

/-- Complete per-occurrence observation for an unreserved frame processed by `Streamer.ingest`. -/
structure UnreservedEvent where
  /-- Occurrence ordinal among unreserved frames. -/
  ordinal : Nat
  /-- Whether an error-response generation attempt occurred (`true` iff `f.kind = .request`). -/
  generationAttempted : Bool
  /-- Outcome of the generation attempt when `generationAttempted = true`. -/
  generation : Option GenerationResult
  /-- Number of transport send calls made for this unreserved frame (always `0`). -/
  transportCalls : Nat
  /-- Number of unsent RPC error reports recorded (`1` for requests, `0` otherwise). -/
  unsentReported : Nat
  deriving DecidableEq, Repr

/-- Attempt to construct the correlated error response for an unreserved RPC request. -/
def attemptUnreservedError (ordinal : Nat) (f : Frame) (rev : Reverse) : GenerationResult :=
  if rev.idSourceAvailable && answerable f then
    match f.sink with
    | some source =>
      .generated ⟨.unreserved ordinal, f.id, source, f.source, f.priority, f.ttl, code .unreserved⟩
    | none => .failed rev.idSourceAvailable false
  else
    .failed rev.idSourceAvailable (answerable f)

/-- Build the observable per-frame event for an unreserved ingress frame. -/
def unreservedEvent (ordinal : Nat) (f : Frame) (rev : Reverse) : UnreservedEvent :=
  if f.kind = .request then
    ⟨ordinal, true, some (attemptUnreservedError ordinal f rev), 0, 1⟩
  else
    ⟨ordinal, false, none, 0, 0⟩

/-- Streamer-wide state over several locked routes: a frame no route reserves is
counted once in the global unreserved counter, records its generation attempt and outcome in
`unreservedLog` (with correlated `ErrorReply` and `status` on success, or explicit `.failed`
on generation failure, zero transport calls, and one unsent report for requests), and leaves
every route's capacity, gate and counters unchanged. -/
structure Streamer where
  /-- Routes with their states. -/
  routes : List (Route × State)
  /-- Exact ghost ordinal, independent of saturated reporting. -/
  unreservedOrdinal : Nat := 0
  /-- Recognizable requests among them, whose error reply is not sent (no reserved reverse). -/
  unsentOrdinal : Nat := 0
  /-- Per-occurrence generation and loss evidence for unreserved frames. -/
  unreservedLog : List UnreservedEvent := []

/-- Streamer-wide bounded loss report, separate from route counters. -/
def Streamer.unreservedReport (s : Streamer) : Tally := .ofOrdinal s.unreservedOrdinal

/-- Saturating 32-bit unreserved count. -/
def Streamer.unreserved (s : Streamer) : UInt32 := s.unreservedReport.count

/-- Saturating 32-bit unsent RPC count. -/
def Streamer.unsentRpc (s : Streamer) : UInt32 := (Tally.ofOrdinal s.unsentOrdinal).count

/-- Route identities are unique in the response issuer's reserved namespace. -/
def routeIds (st : Streamer) : List Nat := st.routes.map (·.1.id)

/-- Reject duplicate route identities at setup, before any generation. -/
def activate (routes : List Route) : Option Streamer :=
  if (routes.map Route.id).Nodup then some { routes := routes.map (·, {}) } else none

/-- Checked activation over the held `activate`: besides unique route identities, every route
must reserve a distinct exact source address. Two routes reserving one address make the
deployment inconsistent, because `ingest` would admit and account each such frame on both, so
activation refuses it before any generation (`req~up-streamer-config-exact-addresses~1`,
`req~up-streamer-config-invalid-refused~1`). -/
def activateChecked (routes : List Route) : Option Streamer :=
  if (routes.map Route.source).Nodup then activate routes else none

/-- One ingress message: find the reserving route first, then apply that route's transition;
otherwise record the unreserved count, unsent RPC report, and explicit generation evidence. -/
def ingest (st : Streamer) (f : Frame) (cap : Capacity) (wall : Option Nat) (who : CounterOwner)
    (rev : Reverse) : Streamer :=
  if st.routes.any (fun x => reserves x.1 f) then
    if (routeIds st).Nodup then
      { st with routes := st.routes.map fun x =>
          if reserves x.1 f then (x.1, receiveFrame x.1 x.2 (.message f) cap wall who rev) else x }
    else st
  else
    let ev := unreservedEvent st.unreservedOrdinal f rev
    { st with unreservedOrdinal := st.unreservedOrdinal + 1
              unsentOrdinal := st.unsentOrdinal + ev.unsentReported
              unreservedLog := st.unreservedLog ++ [ev] }

end UPProtocol.Execution.Streamer
