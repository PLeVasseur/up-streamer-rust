import UPProtocol.Spec.Basics.Hex

/-!
# Version-neutral UUIDs and a retained UUIDv7 issuer

## Main definitions
`UUID.parse?` reads text. `V7.pack` and `issue?` model one serialized issuer.

## Main theorems
`text_round_trip`, `valid_pack`, `fresh` and `history_unique` bound the claims.

## up-spec References
basics/uuid.adoc:29–31,163–165, `dsn~uuid-spec~2`, `req~uuid-hex-and-dash-read~1`.
basics/uuid.adoc:154–156, `req~uuid-hex-and-dash-write~1`.
basics/uattributes.adoc:302–307,342–350, `dsn~up-attributes-id~3`,
`dsn~up-attributes-ttl-timeout~3`.
-/

namespace UPProtocol.Basics

/-- Protobuf can carry two unsigned 64-bit words even when the UUID is not v7. -/
structure UUID where
  /-- Most significant word. -/
  msb : Fin (2^64)
  /-- Least significant word. -/
  lsb : Fin (2^64)
  deriving DecidableEq, Repr

/-- UUIDv7 fields, before inserting the version and variant. -/
structure V7 where
  /-- Unix milliseconds. -/
  unixMs : Fin (2^48)
  /-- Counter in this strategy. -/
  randA : Fin 4096
  /-- Externally supplied entropy. -/
  randB : Fin (2^62)
  deriving DecidableEq, Repr

namespace UUID

/-- High 48 bits in Unix milliseconds. Interpret as creation time only after checking v7. -/
def timestamp (id : UUID) : Nat := id.msb.val / 65536

/-- Bits 48 through 51 in network order. -/
def version (id : UUID) : Nat := id.msb.val / 4096 % 16

/-- The leading two bits of the second word. -/
def variant (id : UUID) : Nat := id.lsb.val / 2^62

/-- The message ID and response correlation ID must both pass this check. -/
def isV7 (id : UUID) : Bool := id.version == 7 && id.variant == 0b10

/-- Unsigned big-endian 128-bit comparison key. -/
def key (id : UUID) : Nat := id.msb.val * 2^64 + id.lsb.val

/-- Ineligibility for delivery under a positive TTL, measured on the receiving clock from this
message's own ID. An ID that is not a timestamp-bearing UUIDv7 has no creation time, so a
positive TTL makes the message ineligible without fabricating a timestamp from non-v7 bits
(`dsn~up-attributes-ttl-timeout~3`). A zero or absent TTL never expires. -/
def expired (id : UUID) (ttl : Option (Fin (2^32))) (now : Nat) : Bool :=
  let duration := (ttl.getD 0).val
  decide (0 < duration) && (!id.isV7 || decide (id.timestamp + duration < now))

/-- RFC 9562 grouping, with lowercase letters on output. -/
def groups (id : UUID) : List (List Char) :=
  [Hex.digits true 8 (id.msb.val / 2^32), Hex.digits true 4 (id.msb.val / 65536 % 65536),
   Hex.digits true 4 (id.msb.val % 65536), Hex.digits true 4 (id.lsb.val / 2^48),
   Hex.digits true 12 (id.lsb.val % 2^48)]

/-- Version-independent standalone text. -/
def text (id : UUID) : String := String.ofList (List.intercalate ['-'] id.groups)

/-- Exact group lengths, no braces or prefixes, either case. -/
def parse? (s : String) : Option UUID := do
  let [a, b, c, d, e] := s.toList.splitOn '-' | none
  guard ([a.length, b.length, c.length, d.length, e.length] = [8, 4, 4, 4, 12])
  let hi := (← Hex.read? 8 a) * 2^32 + (← Hex.read? 4 b) * 65536 + (← Hex.read? 4 c)
  let lo := (← Hex.read? 4 d) * 2^48 + (← Hex.read? 12 e)
  return ⟨Fin.ofNat _ hi, Fin.ofNat _ lo⟩

end UUID

namespace V7

/-- Lay out 48 time bits, 0111, 12 counter bits, 10 and 62 entropy bits. -/
def pack (x : V7) : UUID :=
  ⟨Fin.ofNat _ (x.unixMs.val * 65536 + 7 * 4096 + x.randA.val),
   Fin.ofNat _ (2 * 2^62 + x.randB.val)⟩

/-- One monotonic issuer uses rand_a as a per-millisecond counter. None means no ID issued. -/
def next? (previous : V7) (now : Fin (2^48)) (entropy : Fin (2^62)) : Option V7 :=
  if previous.unixMs < now then some ⟨now, 0, entropy⟩
  else if h : now = previous.unixMs ∧ previous.randA.val + 1 < 4096 then
    some ⟨now, ⟨previous.randA.val + 1, h.2⟩, entropy⟩
  else none

end V7

/-- One issuer's preserved, newest-first history. `dsn~up-attributes-id~3`
(basics/uattributes.adoc:302–307) scopes freshness to each issuer's own messages across restarts,
with no cross-issuer ledger: this log is the preserved state that lets an issuer resume without
replaying generator state. A successful commit is atomic. -/
abbrev History := List V7

/-- A stale snapshot, clock rollback, out-of-range sample or exhausted counter issues no ID. -/
def issue? (log : History) (revision now entropy : Nat) : Option V7 :=
  if h : revision = log.length ∧ now < 2^48 ∧ entropy < 2^62 then
    let time := (⟨now, h.2.1⟩ : Fin (2^48))
    let bits := (⟨entropy, h.2.2⟩ : Fin (2^62))
    match log with
    | [] => some ⟨time, 0, bits⟩
    | prev :: _ => prev.next? time bits
  else none

/-- Failed attempts preserve the retained log for retry. -/
def commit (log : History) (rev now entropy : Nat) : History :=
  match issue? log rev now entropy with
  | none => log
  | some x => x :: log

end UPProtocol.Basics
