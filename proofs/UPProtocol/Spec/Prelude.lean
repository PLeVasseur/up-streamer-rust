/-!
# Eclipse uProtocol — Executable Specification Prelude

Shared foundational data types aligned with the Eclipse uProtocol core protobuf
contracts (`up-core-api/uprotocol/v1/*.proto`) and the sealed `up-spec`
tree (`tree_oid: 44d43ce34f28020c1a7d0ea400c6d661fe86c2ba`).

Following the `cedar-spec` separation pattern, this file contains only computable
specifications and core data definitions. Proofs of Prelude properties live in
`UPProtocol/Thm/Prelude.lean`.

## Main definitions
* `UPProtocol.UCode` — canonical status codes (`ucode.proto`, tags `0..16`).
* `UPProtocol.UMessageType` — canonical message kinds (`uattributes.proto`).
* `UPProtocol.UPriority` — canonical QoS priority classes (`CS0..CS6`).
* `UPProtocol.MonotonicMs` & `UPProtocol.isWithinDeadline` — monotonic deadline predicate.
* `UPProtocol.HeapClass` — post-startup allocation discipline classes.

## up-spec References
* `up-core-api/uprotocol/v1/ucode.proto`
* `up-core-api/uprotocol/v1/uattributes.proto`
* basics/upriority.adoc, `def~upriority-classes~1`, `dsn~upriority-default-class~1`
* `basics/resources/heap-classes-and-permits.adoc`
-/

namespace UPProtocol

/-- Canonical uProtocol error and status codes (`up-core-api/uprotocol/v1/ucode.proto`). -/
inductive UCode where
  /-- Success (`0`). -/
  | ok
  /-- Caller cancelled the operation (`1`). -/
  | cancelled
  /-- Unknown error (`2`). -/
  | unknown
  /-- Invalid argument supplied by caller (`3`). -/
  | invalidArgument
  /-- Deadline expired before operation completed (`4`). -/
  | deadlineExceeded
  /-- Requested entity was not found (`5`). -/
  | notFound
  /-- Entity already exists (`6`). -/
  | alreadyExists
  /-- Caller lacks permission for the operation (`7`). -/
  | permissionDenied
  /-- Resource or quota exhausted (`8`). -/
  | resourceExhausted
  /-- System is not in a state required for execution (`9`). -/
  | failedPrecondition
  /-- Operation aborted due to concurrency conflict (`10`). -/
  | aborted
  /-- Operation attempted past valid range (`11`). -/
  | outOfRange
  /-- Operation is not implemented or supported (`12`). -/
  | unimplemented
  /-- Internal error (`13`). -/
  | internal
  /-- Service or transport currently unavailable (`14`). -/
  | unavailable
  /-- Unrecoverable data loss or corruption (`15`). -/
  | dataLoss
  /-- Request lacks valid authentication credentials (`16`). -/
  | unauthenticated
  deriving DecidableEq, Repr, BEq

/-- Wire numeric tag for `UCode` matching `up-core-api/uprotocol/v1/ucode.proto`. -/
def UCode.toNat : UCode → Nat
  | .ok                 => 0
  | .cancelled          => 1
  | .unknown            => 2
  | .invalidArgument    => 3
  | .deadlineExceeded   => 4
  | .notFound           => 5
  | .alreadyExists      => 6
  | .permissionDenied   => 7
  | .resourceExhausted  => 8
  | .failedPrecondition => 9
  | .aborted            => 10
  | .outOfRange         => 11
  | .unimplemented      => 12
  | .internal           => 13
  | .unavailable        => 14
  | .dataLoss           => 15
  | .unauthenticated    => 16

/-- Partial inverse decoding a protobuf numeric tag (`0..16`) to `UCode`. -/
def UCode.ofNat? : Nat → Option UCode
  | 0  => some .ok
  | 1  => some .cancelled
  | 2  => some .unknown
  | 3  => some .invalidArgument
  | 4  => some .deadlineExceeded
  | 5  => some .notFound
  | 6  => some .alreadyExists
  | 7  => some .permissionDenied
  | 8  => some .resourceExhausted
  | 9  => some .failedPrecondition
  | 10 => some .aborted
  | 11 => some .outOfRange
  | 12 => some .unimplemented
  | 13 => some .internal
  | 14 => some .unavailable
  | 15 => some .dataLoss
  | 16 => some .unauthenticated
  | _  => none

/-- Canonical message kinds (`up-core-api/uprotocol/v1/uattributes.proto`, `UMessageType`). -/
inductive UMessageType where
  /-- Unspecified (`0`). -/
  | unspecified
  /-- Publish event (`1`, `"up-pub.v1"`). -/
  | publish
  /-- RPC request (`2`, `"up-req.v1"`). -/
  | request
  /-- RPC response (`3`, `"up-res.v1"`). -/
  | response
  /-- Notification (`4`, `"up-not.v1"`). -/
  | notification
  deriving DecidableEq, Repr, BEq

/-- Canonical QoS priority classes (`up-core-api/uprotocol/v1/uattributes.proto`, `UPriority`).
The closed seven-class domain carries no scheduling or assurance guarantee
(`def~upriority-classes~1`). -/
inductive UPriority where
  /-- Unspecified (`0`). -/
  | unspecified
  /-- Low-priority best-effort traffic (`1`). -/
  | cs0
  /-- Standard traffic (`2`). -/
  | cs1
  /-- Operations, Administration, and Management (OAM), tag 3. -/
  | cs2
  /-- Streaming of multimedia content, tag 4. -/
  | cs3
  /-- Lowest class an RPC Request may carry (`5`). The floor binds the request and the
  provider's copy into its response; isolated validation of a single response does not impose
  it (`dsn~upriority-default-class~1`). -/
  | cs4
  /-- Important traffic, with signaling as a typical use, tag 6. -/
  | cs5
  /-- Highest priority class (`7`); network control is a usage guidance example only. -/
  | cs6
  deriving DecidableEq, Repr, BEq

/-- Numeric priority rank (`0..7`), defining the total order across `UPriority`. -/
def UPriority.rank : UPriority → Nat
  | .unspecified => 0
  | .cs0         => 1
  | .cs1         => 2
  | .cs2         => 3
  | .cs3         => 4
  | .cs4         => 5
  | .cs5         => 6
  | .cs6         => 7

instance : LE UPriority where
  le a b := a.rank ≤ b.rank

instance : DecidableRel (α := UPriority) (· ≤ ·) :=
  fun a b => inferInstanceAs (Decidable (a.rank ≤ b.rank))

/-- True iff `p` meets or exceeds the `CS4` floor for an RPC Request and the response copying it. -/
def UPriority.isRpcEligible (p : UPriority) : Bool :=
  decide (UPriority.cs4 ≤ p)

/-- Monotonic timestamp in milliseconds. -/
abbrev MonotonicMs := Nat

/-- Deadline boundary predicate: `true` iff `nowMs ≤ deadlineMs` (exact tie accepted,
    strictly past `nowMs > deadlineMs` rejected). Callers map `false` to the
    layer-appropriate refusal code (typically `UCode.deadlineExceeded`). -/
def isWithinDeadline (nowMs deadlineMs : MonotonicMs) : Bool :=
  decide (nowMs ≤ deadlineMs)

/-- Post-startup heap allocation discipline classes
    (`basics/resources/heap-classes-and-permits.adoc`). -/
inductive HeapClass where
  /-- Class 1: no post-startup heap allocation along governed paths. -/
  | class1NoHeap
  /-- Class 2: bounded middleware heap allocation governed by a named permit. -/
  | class2PermittedMiddleware
  /-- Class 3: serialized-route heap allocation by explicitly named actors. -/
  | class3SerializedAllocation
  deriving DecidableEq, Repr, BEq

end UPProtocol
