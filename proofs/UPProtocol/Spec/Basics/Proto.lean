import UPProtocol.Spec.Basics.UUID
import UPProtocol.Spec.Basics.UUri

/-!
# Protobuf wire language, explicit descriptor selection and submessage merging

## Supported wire language
Every decoder in this module parses a closed protobuf wire language:
* Field keys are 32-bit unsigned varints (`readVar 5`) naming field numbers in `1 ..= 2^29 - 1`
  (`keyValid`) with wire types `0` (64-bit varint via `readU64`), `1` (8-byte `fixed64`), `2`
  (length-delimited with non-negative `int32` length via `readBlock`), `3`/`4` (well-nested
  start/end groups matched by field number via `skipGroups`), and `5` (4-byte `fixed32`).
* Unknown fields (field numbers outside the message's schema) are skipped by wire type via
  `skipFieldValue`, including balanced nested unknown groups. Unmatched or mismatched end-group
  tags, invalid field numbers, truncated bodies, and wire types `6`/`7` fail decoding.
* Known fields with a mismatched wire type fail decoding.
* String fields enforce strict UTF-8 (`String.fromUTF8?`).
* `UUri` numeric occurrences and `UAttributes.payload_encoding_id` occurrences are width-checked
  per occurrence before last-value-wins merging, including across merged submessage fragments.

## Main definitions
`uuid?`, `uri?`, `mergeUUri?`, `batch?`, `status?`, `uattributes?` and `umessage?` decode the
modeled protobuf messages; `writeStatus?`, `uattributes`, `writeAttributes?`, `umessage` and
`writeMessage?` provide current-descriptor encoding with shared representability predicates.

## Main theorems
See `UPProtocol.Thm.Basics.Proto` for universal proofs of `little_inverse`, `uuid_round_trip`,
`uri_round_trip`, `status_round_trip`, `writeStatus_round_trip`, `uattributes_round_trip`,
`umessage_round_trip`, `width_at_cursor`, `mergeUUri_rejects_bad_fragment`,
`umessage_rejects_overwidth_encoding` and `umessage_rejects_overwidth_endpoint`, plus the finite
regression vectors `unknown_fields_and_groups_skipped` and `umessage_fragment_width_rejected`.

## up-spec References
basics/uuid.adoc:133–148, `req~uuid-proto-read~1`, `req~uuid-proto-write~1`.
basics/uri.adoc:104–162,220–222,273–330, `req~uri-data-model-proto-read-width-type-id~2`,
`dsn~uri-schema-generation-no-trial~1`, `dsn~uri-schema-generation-adapter-explicit~1`,
`dsn~uri-schema-generation-no-default~3`.
basics/uri.adoc:107–109,116–118, `req~uri-data-model-proto-write~1`,
`req~uri-data-model-proto-read~1`.
basics/error_model.adoc:37–93, `req~ustatus-data-model-impl~4`,
`req~ustatus-data-model-proto-read~2`, `req~ustatus-data-model-proto-write~2`.
basics/uattributes.adoc:63–85, `req~uattributes-data-model-proto-write~2`,
`req~uattributes-data-model-proto-read~2`, `req~uattributes-data-model-proto-read-width~2`.
basics/umessage.adoc:57–98, `req~umessage-data-model-proto-read~1`,
`req~umessage-data-model-proto-write~1`.
up-core-api/uprotocol/v1/uri.proto:25–58, uuid.proto:24–27, ustatus.proto:27–41,
uattributes.proto:29–73, umessage.proto:27–35.
-/

namespace UPProtocol.Basics.Proto

/-- Byte strings, including empty strings. -/
abbrev Bytes := List UInt8

/-- Low-order octets first for protobuf fixed64. -/
def little : Nat → Nat → Bytes
  | 0, _ => []
  | k + 1, n => UInt8.ofNat n :: little k (n / 256)

/-- Read a fixed number of octets, leaving the following fields untouched. -/
def takeWord : Nat → Bytes → Option (Nat × Bytes)
  | 0, xs => some (0, xs)
  | _ + 1, [] => none
  | k + 1, x :: xs => (takeWord k xs).map fun (n, rest) => (x.toNat + 256 * n, rest)

/-- Implicit zero words need no tag. -/
def word (tag : UInt8) (w : Fin (2^64)) : Bytes :=
  if w.val = 0 then [] else tag :: little 8 w.val

/-- Current UUID descriptor, independent of the UUID version. -/
def uuid (id : UUID) : Bytes := word 9 id.msb ++ word 17 id.lsb

/-- Base-128 encoding. The caller supplies the maximum octet count for the domain. -/
def varint : Nat → Nat → Bytes
  | 0, _ => []
  | k + 1, n =>
    if n < 128 then [UInt8.ofNat n]
    else UInt8.ofNat (128 + n % 128) :: varint k (n / 128)

/-- Decode up to the given number of groups, refusing an unterminated continuation. -/
def readVar : Nat → Bytes → Option (Nat × Bytes)
  | 0, _ | _, [] => none
  | k + 1, x :: xs =>
    if x.toNat < 128 then some (x.toNat, xs)
    else (readVar k xs).map fun (n, rest) => (x.toNat - 128 + 128 * n, rest)

/-- Emit one scalar with default elision. -/
def scalar (tag : UInt8) (n : Nat) : Bytes :=
  if n = 0 then [] else tag :: varint 5 n

/-- A length-delimited field retains an explicitly empty body. -/
def block (tag : UInt8) (xs : Bytes) : Bytes := tag :: varint 5 xs.length ++ xs

/-- Largest protobuf field number, `2^29 - 1`. -/
def maxField : Nat := 2^29 - 1

/-- A protobuf field key names a field number in `1..= 2^29 - 1`. -/
def keyValid (key : Nat) : Bool := decide (1 ≤ key / 8 ∧ key / 8 ≤ maxField)

/-- Unsigned 64-bit varint: at most ten groups and no overflow in the tenth byte. -/
def readU64 (bs : Bytes) : Option (Nat × Bytes) :=
  (readVar 10 bs).filter fun (n, _) => decide (n < 2^64)

/-- Extract exactly the declared number of bytes. A length is a non-negative `int32`. -/
def readBlock (bs : Bytes) : Option (Bytes × Bytes) := do
  let (n, xs) ← readVar 5 bs
  if n < 2^31 ∧ n ≤ xs.length then some (xs.take n, xs.drop n) else none

/-- Strict UTF-8 decoder for the string fields. -/
def string? (bs : Bytes) : Option String := String.fromUTF8? ⟨bs.toArray⟩

/-- Advance past open protobuf groups (wire types `3` / `4`) until every open group on the stack
closes with a matching field number. Each step consumes at least one field-key byte. -/
def skipGroups : Nat → List Nat → Bytes → Option Bytes
  | _, [], xs => some xs
  | 0, _ :: _, _ => none
  | fuel + 1, openField :: stack, bs => do
    let (key, rest) ← readVar 5 bs
    guard (keyValid key)
    let f := key / 8
    let wt := key % 8
    match wt with
    | 0 => let (_, after) ← readU64 rest; skipGroups fuel (openField :: stack) after
    | 1 => if 8 ≤ rest.length then skipGroups fuel (openField :: stack) (rest.drop 8) else none
    | 2 => let (_, after) ← readBlock rest; skipGroups fuel (openField :: stack) after
    | 3 => skipGroups fuel (f :: openField :: stack) rest
    | 4 => if f = openField then skipGroups fuel stack rest else none
    | 5 => if 4 ≤ rest.length then skipGroups fuel (openField :: stack) (rest.drop 4) else none
    | _ => none

/-- Advance past one unknown field body of the given protobuf wire type, including well-nested
groups (`wireType = 3` closed by a matching `wireType = 4`). -/
def skipFieldValue (field wireType : Nat) (xs : Bytes) : Option Bytes :=
  match wireType with
  | 0 => (readU64 xs).map (·.2)
  | 1 => if 8 ≤ xs.length then some (xs.drop 8) else none
  | 2 => (readBlock xs).map (·.2)
  | 3 => skipGroups xs.length [field] xs
  | 5 => if 4 ≤ xs.length then some (xs.drop 4) else none
  | _ => none

/-- Advance past one field body of the given protobuf wire type. For group start (`wireType = 3`),
supply the field number via `field`. -/
def skipField (wireType : Nat) (xs : Bytes) (field : Nat := 0) : Option Bytes :=
  skipFieldValue field wireType xs

/-- Read UUID fixed64 fields in any order, skipping well-formed unknown fields and balanced groups
by wire type. Repeated scalar fields use the last value; wrong wire types on fields `1`–`2` fail. -/
def readWords : Nat → UUID → Bytes → Option UUID
  | _, id, [] => some id
  | 0, _, _ :: _ => none
  | fuel + 1, id, x :: xs => do
    let (key, rest) ← readVar 5 (x :: xs)
    guard (keyValid key)
    let field := key / 8
    let wt := key % 8
    if field = 1 then
      guard (wt = 1)
      let (n, after) ← takeWord 8 rest
      readWords fuel { id with msb := Fin.ofNat _ n } after
    else if field = 2 then
      guard (wt = 1)
      let (n, after) ← takeWord 8 rest
      readWords fuel { id with lsb := Fin.ofNat _ n } after
    else
      let after ← skipFieldValue field wt rest
      readWords fuel id after

/-- Decode recognized fixed64 fields with implicit defaults, skipping skippable unknown fields. -/
def uuid? (bs : Bytes) : Option UUID := readWords bs.length ⟨0, 0⟩ bs

/-- Write separate type and instance fields using the current tag numbers. -/
def uri (u : UUri) : Bytes :=
  let host := if u.authorityName = "" then [] else block 10 u.authorityName.toUTF8.toList
  host ++ scalar 16 u.typeId.val ++ scalar 24 u.instanceId.val ++
    scalar 32 u.major.val ++ scalar 40 u.resourceId.val

/-- Descriptor choice comes from configuration before decoding. -/
inductive Descriptor where
  /-- Type and instance are separate. -/
  | current
  /-- Packed low type and high instance, with no invented instance. -/
  | packedAdapter

/-- Exclusive numeric bounds by selected descriptor and protobuf field key. -/
def limit : Descriptor → Nat → Nat
  | .current, 16 | .current, 24 | .current, 40 => 65536
  | .current, 32 => 256
  | .packedAdapter, 16 => 2^32
  | .packedAdapter, 24 => 256
  | .packedAdapter, 32 => 65536
  | _, _ => 0

/-- Retain presence through descriptor interpretation, including explicit zero values. -/
structure Fields where
  /-- Tag 1. `none` means the tag did not occur; an explicitly encoded empty string is held. -/
  host : Option String := none
  /-- Tag 2, packed only under the ancestor descriptor. -/
  entity : Option Nat := none
  /-- Instance or ancestor major. -/
  third : Option Nat := none
  /-- Major or ancestor resource. -/
  fourth : Option Nat := none
  /-- Current resource. -/
  fifth : Option Nat := none
  deriving DecidableEq, BEq

/-- Whether a protobuf field number is a known numeric scalar under the selected descriptor. -/
def knownUriNumeric (widths : Option Descriptor) (field : Nat) : Bool :=
  match widths with
  | some .packedAdapter => field == 2 || field == 3 || field == 4
  | _ => field == 2 || field == 3 || field == 4 || field == 5

/-- A missing width table is for comparing the merge-first interpretation only. With a selected
descriptor, every occurrence of a known repeated scalar is width-checked before last-value-wins
merging (`req~uri-data-model-proto-read-width-type-id~2` and its three siblings,
basics/uri.adoc:121–162). Well-formed unknown fields and balanced groups are skipped by wire type;
known fields with mismatched wire types fail. -/
def fields? (widths : Option Descriptor) : Nat → Fields → Bytes → Option Fields
  | _, f, [] => some f
  | 0, _, _ :: _ => none
  | fuel + 1, f, x :: xs => do
    let (key, rest) ← readVar 5 (x :: xs)
    guard (keyValid key)
    let field := key / 8
    let wt := key % 8
    if field = 1 then
      guard (wt = 2)
      let (sbs, after) ← readBlock rest
      let host ← string? sbs
      fields? widths fuel { f with host := some host } after
    else if knownUriNumeric widths field then
      guard (wt = 0)
      let (n, after) ← readVar 5 rest
      guard (n < 2^32 && widths.all (fun d => decide (n < limit d key)))
      let next ← match field with
        | 2 => some { f with entity := some n }
        | 3 => some { f with third := some n }
        | 4 => some { f with fourth := some n }
        | 5 => some { f with fifth := some n }
        | _ => none
      fields? widths fuel next after
    else
      let after ← skipFieldValue field wt rest
      fields? widths fuel f after

/-- `dsn~uri-schema-generation-no-default~3`. Only current fields have implicit defaults. The
ancestor conversion needs all four ancestor fields (authority tag 1, packed identifier tag 2,
major tag 3, resource tag 4) and fails instead of defaulting when a tag does not occur. A held
tag 2 supplies both halves, including a zero half; an explicitly encoded empty authority or zero
scalar is held. -/
def convert? (d : Descriptor) (f : Fields) : Option UUri := do
  match d with
  | .current =>
    UUri.fromFields? (f.host.getD "") (f.entity.getD 0) (f.third.getD 0) (f.fourth.getD 0)
      (f.fifth.getD 0)
  | .packedAdapter =>
    let host ← f.host
    let n ← f.entity
    UUri.fromFields? host (n % 65536) (n / 65536) (← f.third) (← f.fourth)

/-- Select before reading. Reject over-wide occurrences without retrying a different layout. -/
def uri? (d : Descriptor) (bs : Bytes) : Option UUri :=
  (fields? (some d) bs.length {} bs).bind (convert? d)

/-- Merge a sequence of length-delimited `UUri` submessage fragments under descriptor `d`,
enforcing per-occurrence width checks across every fragment before descriptor conversion. -/
def mergeUUri? (d : Descriptor) (fragments : List Bytes) : Option UUri := do
  let acc ← fragments.foldlM (fun f bs => fields? (some d) bs.length f bs) {}
  convert? d acc

/-- UUriBatch is a sequence of length-delimited tag-1 messages. -/
def batch (us : List UUri) : Bytes := us.flatMap (fun u => block 10 (uri u))

/-- Decode a batch in order under one descriptor, skipping well-formed unknown fields and groups. -/
def batch? (d : Descriptor) : Nat → Bytes → Option (List UUri)
  | _, [] => some []
  | 0, _ :: _ => none
  | k + 1, x :: xs => do
    let (key, rest) ← readVar 5 (x :: xs)
    guard (keyValid key)
    let field := key / 8
    let wt := key % 8
    if field = 1 then
      guard (wt = 2)
      let (ubs, after) ← readBlock rest
      return (← uri? d ubs) :: (← batch? d k after)
    else
      let after ← skipFieldValue field wt rest
      batch? d k after

/-- Envelope check for one serialized `google.protobuf.Any`: every field key names a field number
in `1..= 2^29 - 1`, every body is complete and within its wire-type bounds (including well-nested
unknown groups), `type_url` (field 1) is length-delimited UTF-8 and `value` (field 2) is
length-delimited. Embedded application contents stay opaque and an unknown type URL is accepted. -/
def anyEnvelope : Nat → Bytes → Bool
  | _, [] => true
  | 0, _ :: _ => false
  | k + 1, x :: xs =>
    match readVar 5 (x :: xs) with
    | none => false
    | some (key, rest) =>
      let field := key / 8
      let wireType := key % 8
      if !keyValid key then false
      else if field = 1 then
        wireType == 2 && match readBlock rest with
          | some (bs, r) => (string? bs).isSome && anyEnvelope k r
          | none => false
      else if field = 2 then
        wireType == 2 && match readBlock rest with
          | some (_, r) => anyEnvelope k r
          | none => false
      else match skipFieldValue field wireType rest with
        | some r => anyEnvelope k r
        | none => false

/-- A decodable `google.protobuf.Any` envelope. -/
def anyValid (bs : Bytes) : Bool := anyEnvelope bs.length bs

/-- Decode a protobuf `int32` varint, including the ten-byte sign-extended negative form. -/
def int32? (n : Nat) : Option Int32 :=
  if n < 2^31 then some (Int32.ofNat n)
  else if 2^64 - 2^31 ≤ n ∧ n < 2^64 then some (Int32.ofInt ((n : Int) - 2^64))
  else none

/-- Encode a protobuf `int32` varint. Negative values use the ten-byte sign-extended form. -/
def int32Bytes (v : Int32) : Bytes :=
  varint 10 (if 0 ≤ v.toInt then v.toInt.toNat else (2^64 + v.toInt).toNat)

/-- UStatus with serialized google.protobuf.Any elements kept opaque
(`req~ustatus-data-model-impl~4`). -/
structure UStatus where
  /-- Mandatory code as its signed 32-bit number. Values `0` through `16` are the canonical
  codes. Any other value is a retained unrecognized failure number, never `Ok` or `Unknown`. -/
  code : Int32
  /-- Optional English developer message. -/
  message : Option String := none
  /-- Serialized Any envelopes in application order. -/
  details : List Bytes := []
  deriving DecidableEq, BEq

/-- The canonical code, or `none` for a retained unrecognized number. -/
def UStatus.ucode? (s : UStatus) : Option UCode :=
  if 0 ≤ s.code.toInt then UCode.ofNat? s.code.toInt.toNat else none

/-- Numeric form of a canonical code. -/
def ofUCode (c : UCode) : Int32 := Int32.ofNat c.toNat

/-- Serialize all three UStatus fields, including present empty messages. Implicit presence elides
a zero code. -/
def status (s : UStatus) : Bytes :=
  (if s.code = 0 then [] else 8 :: int32Bytes s.code) ++
    (s.message.map (fun m => block 18 m.toUTF8.toList)).getD [] ++ s.details.flatMap (block 26)

/-- Shared wire representability for `UStatus`: UTF-8 message and every valid `Any` detail fit
below `2^31` (`req~ustatus-data-model-proto-write~2`, `req~ustatus-data-model-proto-read~2`). -/
def statusRepresentable (s : UStatus) : Bool :=
  s.message.all (fun m => decide (m.toUTF8.size < 2^31)) &&
  s.details.all (fun d => anyValid d && decide (d.length < 2^31))

/-- Checked `UStatus` protobuf writer enforcing `statusRepresentable`. -/
def writeStatus? (s : UStatus) : Option Bytes :=
  if statusRepresentable s then some (status s) else none

/-- Extract `UStatus` fields, skipping well-formed unknown fields and balanced groups by wire type.
An unrecognized signed code is retained. A detail that is not a decodable `Any` envelope fails
decoding, and it never implies success. -/
def readStatus : Nat → UStatus → Bytes → Option UStatus
  | _, s, [] => some s
  | 0, _, _ :: _ => none
  | k + 1, s, x :: xs => do
    let (key, rest) ← readVar 5 (x :: xs)
    guard (keyValid key)
    let field := key / 8
    let wt := key % 8
    if field = 1 then
      guard (wt = 0)
      let (n, after) ← readU64 rest
      let code ← int32? n
      readStatus k { s with code } after
    else if field = 2 then
      guard (wt = 2)
      let (sbs, after) ← readBlock rest
      let text ← string? sbs
      readStatus k { s with message := some text } after
    else if field = 3 then
      guard (wt = 2)
      let (dbs, after) ← readBlock rest
      guard (anyValid dbs)
      readStatus k { s with details := s.details ++ [dbs] } after
    else
      let after ← skipFieldValue field wt rest
      readStatus k s after

/-- Start with protobuf defaults. An omitted code decodes to `0` (`Ok`). -/
def status? (bs : Bytes) : Option UStatus := readStatus bs.length { code := 0 } bs

/-- Intermediate accumulator for `UAttributes` protobuf decoding across merged submessage fragments
(`uattributes.proto:29–73`). Every occurrence of `payload_encoding_id` (tag 12) and every numeric
occurrence in nested `source`/`sink` `UUri` fragments is width-checked before merging. -/
structure WireAttributes where
  /-- Field 1 (`UUID`), merged across fragments. -/
  id : Option UUID := none
  /-- Field 2 (`UMessageType`), signed 32-bit open enum. -/
  kind : Int32 := 0
  /-- Field 3 (`UUri`), merged across fragments before descriptor conversion. -/
  source : Option Fields := none
  /-- Field 4 (`UUri`), merged across fragments before descriptor conversion. -/
  sink : Option Fields := none
  /-- Field 5 (`UPriority`), signed 32-bit open enum. -/
  priority : Int32 := 0
  /-- Field 6 (`uint32`), proto3 implicit presence. -/
  ttl : Fin (2^32) := 0
  /-- Field 7 (`optional uint32`), explicit presence. -/
  permissionLevel : Option (Fin (2^32)) := none
  /-- Field 8 (`optional UCode`), signed 32-bit open enum. -/
  commstatus : Option Int32 := none
  /-- Field 9 (`optional UUID`), merged across fragments. -/
  requestId : Option UUID := none
  /-- Field 10 (`optional string`), strict UTF-8. -/
  token : Option String := none
  /-- Field 11 (`optional string`), strict UTF-8. -/
  traceparent : Option String := none
  /-- Field 12 (`optional uint32`), every occurrence width-checked `< 65536`. -/
  encoding : Option Id16 := none
  deriving DecidableEq, BEq

/-- Finalized `UAttributes` wire record after `UUri` conversion on merged `source`/`sink`. -/
structure DecodedAttributes where
  /-- Field 1. -/
  id : Option UUID := none
  /-- Field 2. -/
  kind : Int32 := 0
  /-- Field 3. -/
  source : Option UUri := none
  /-- Field 4. -/
  sink : Option UUri := none
  /-- Field 5. -/
  priority : Int32 := 0
  /-- Field 6. -/
  ttl : Fin (2^32) := 0
  /-- Field 7. -/
  permissionLevel : Option (Fin (2^32)) := none
  /-- Field 8. -/
  commstatus : Option Int32 := none
  /-- Field 9. -/
  requestId : Option UUID := none
  /-- Field 10. -/
  token : Option String := none
  /-- Field 11. -/
  traceparent : Option String := none
  /-- Field 12. -/
  encoding : Option Id16 := none
  deriving DecidableEq, BEq

/-- Decoded `UMessage` wire record (`umessage.proto:27–35`). -/
structure WireMessage where
  /-- Field 1 (`UAttributes`); omitted or empty field 1 yields default attributes. -/
  attributes : DecodedAttributes
  /-- Field 2 (`optional bytes`), preserving absence versus present empty bytes. -/
  payload : Option Bytes := none
  deriving DecidableEq, BEq

/-- Parse and merge one `UAttributes` byte fragment into `a`, enforcing per-occurrence width checks
on `payload_encoding_id` (`req~uattributes-data-model-proto-read-width~2`) and on every nested
`source`/`sink` `UUri` fragment, while skipping well-formed unknown fields and balanced groups. -/
def readAttributes (d : Descriptor) : Nat → WireAttributes → Bytes → Option WireAttributes
  | _, a, [] => some a
  | 0, _, _ :: _ => none
  | fuel + 1, a, x :: xs => do
    let (key, rest) ← readVar 5 (x :: xs)
    guard (keyValid key)
    let field := key / 8
    let wt := key % 8
    match field with
    | 1 =>
      guard (wt = 2)
      let (ubs, after) ← readBlock rest
      let id ← readWords ubs.length (a.id.getD ⟨0, 0⟩) ubs
      readAttributes d fuel { a with id := some id } after
    | 2 =>
      guard (wt = 0)
      let (n, after) ← readU64 rest
      let kind ← int32? n
      readAttributes d fuel { a with kind } after
    | 3 =>
      guard (wt = 2)
      let (ubs, after) ← readBlock rest
      let f ← fields? (some d) ubs.length (a.source.getD {}) ubs
      readAttributes d fuel { a with source := some f } after
    | 4 =>
      guard (wt = 2)
      let (ubs, after) ← readBlock rest
      let f ← fields? (some d) ubs.length (a.sink.getD {}) ubs
      readAttributes d fuel { a with sink := some f } after
    | 5 =>
      guard (wt = 0)
      let (n, after) ← readU64 rest
      let priority ← int32? n
      readAttributes d fuel { a with priority } after
    | 6 =>
      guard (wt = 0)
      let (n, after) ← readVar 5 rest
      if h : n < 2^32 then readAttributes d fuel { a with ttl := ⟨n, h⟩ } after else none
    | 7 =>
      guard (wt = 0)
      let (n, after) ← readVar 5 rest
      if h : n < 2^32 then readAttributes d fuel { a with permissionLevel := some ⟨n, h⟩ } after
      else none
    | 8 =>
      guard (wt = 0)
      let (n, after) ← readU64 rest
      let c ← int32? n
      readAttributes d fuel { a with commstatus := some c } after
    | 9 =>
      guard (wt = 2)
      let (ubs, after) ← readBlock rest
      let rid ← readWords ubs.length (a.requestId.getD ⟨0, 0⟩) ubs
      readAttributes d fuel { a with requestId := some rid } after
    | 10 =>
      guard (wt = 2)
      let (sbs, after) ← readBlock rest
      let tok ← string? sbs
      readAttributes d fuel { a with token := some tok } after
    | 11 =>
      guard (wt = 2)
      let (sbs, after) ← readBlock rest
      let tr ← string? sbs
      readAttributes d fuel { a with traceparent := some tr } after
    | 12 =>
      guard (wt = 0)
      let (n, after) ← readVar 5 rest
      if h : n < 65536 then readAttributes d fuel { a with encoding := some ⟨n, h⟩ } after
      else none
    | _ =>
      let after ← skipFieldValue field wt rest
      readAttributes d fuel a after

/-- Finalize merged `UAttributes` fragments by converting `source` and `sink` under `d`. -/
def finalizeAttributes (d : Descriptor) (a : WireAttributes) : Option DecodedAttributes := do
  let src ← a.source.mapM (convert? d)
  let dst ← a.sink.mapM (convert? d)
  return ⟨a.id, a.kind, src, dst, a.priority, a.ttl, a.permissionLevel, a.commstatus,
    a.requestId, a.token, a.traceparent, a.encoding⟩

/-- Decode a standalone `UAttributes` protobuf message under descriptor `d`. -/
def uattributes? (d : Descriptor) (bs : Bytes) : Option DecodedAttributes :=
  (readAttributes d bs.length {} bs).bind (finalizeAttributes d)

/-- Parse a `UMessage` wire stream, merging repeated field-1 (`attributes`) fragments and retaining
explicit presence on field 2 (`payload`), while skipping well-formed unknown fields and groups. -/
def readMessage (d : Descriptor) :
    Nat → WireAttributes × Option Bytes → Bytes → Option (WireAttributes × Option Bytes)
  | _, acc, [] => some acc
  | 0, _, _ :: _ => none
  | fuel + 1, (attrs, pay), x :: xs => do
    let (key, rest) ← readVar 5 (x :: xs)
    guard (keyValid key)
    let field := key / 8
    let wt := key % 8
    if field = 1 then
      guard (wt = 2)
      let (abs, after) ← readBlock rest
      let attrs' ← readAttributes d abs.length attrs abs
      readMessage d fuel (attrs', pay) after
    else if field = 2 then
      guard (wt = 2)
      let (pbs, after) ← readBlock rest
      readMessage d fuel (attrs, some pbs) after
    else
      let after ← skipFieldValue field wt rest
      readMessage d fuel (attrs, pay) after

/-- Full `UMessage` protobuf byte decoder (`req~umessage-data-model-proto-read~1`): connects the
enclosing message reader and submessage merges directly to every nested `UAttributes` and `UUri`
per-occurrence width check. -/
def umessage? (d : Descriptor) (bs : Bytes) : Option WireMessage := do
  let (attrs, pay) ← readMessage d bs.length (({} : WireAttributes), none) bs
  let decoded ← finalizeAttributes d attrs
  return { attributes := decoded, payload := pay }

/-- Current-descriptor protobuf writer for `DecodedAttributes`, preserving optional defaults,
signed open enums and nested fields (`req~uattributes-data-model-proto-write~2`). -/
def uattributes (a : DecodedAttributes) : Bytes :=
  (a.id.map (fun i => block 10 (uuid i))).getD [] ++
  (if a.kind = 0 then [] else 16 :: int32Bytes a.kind) ++
  (a.source.map (fun u => block 26 (uri u))).getD [] ++
  (a.sink.map (fun u => block 34 (uri u))).getD [] ++
  (if a.priority = 0 then [] else 40 :: int32Bytes a.priority) ++
  scalar 48 a.ttl.val ++
  (a.permissionLevel.map (fun n => 56 :: varint 5 n.val)).getD [] ++
  (a.commstatus.map (fun c => 64 :: int32Bytes c)).getD [] ++
  (a.requestId.map (fun i => block 74 (uuid i))).getD [] ++
  (a.token.map (fun s => block 82 s.toUTF8.toList)).getD [] ++
  (a.traceparent.map (fun s => block 90 s.toUTF8.toList)).getD [] ++
  (a.encoding.map (fun e => 96 :: varint 5 e.val)).getD []

/-- Representability predicate for current-descriptor `DecodedAttributes` protobuf writing. -/
def attributesRepresentable (a : DecodedAttributes) : Bool :=
  a.source.all (fun u => decide (u.authorityName.toUTF8.size < 2^31 ∧ (uri u).length < 2^31)) &&
  a.sink.all (fun u => decide (u.authorityName.toUTF8.size < 2^31 ∧ (uri u).length < 2^31)) &&
  a.token.all (fun s => decide (s.toUTF8.size < 2^31)) &&
  a.traceparent.all (fun s => decide (s.toUTF8.size < 2^31))

/-- Checked current-descriptor `UAttributes` protobuf writer. -/
def writeAttributes? (a : DecodedAttributes) : Option Bytes :=
  if attributesRepresentable a then some (uattributes a) else none

/-- Current-descriptor protobuf writer for `WireMessage`, preserving absence versus present empty
payload (`req~umessage-data-model-proto-write~1`). -/
def umessage (m : WireMessage) : Bytes :=
  let ab := uattributes m.attributes
  (if ab.isEmpty then [] else block 10 ab) ++ (m.payload.map (block 18)).getD []

/-- Representability predicate for current-descriptor `WireMessage` protobuf writing. -/
def messageRepresentable (m : WireMessage) : Bool :=
  attributesRepresentable m.attributes && decide ((uattributes m.attributes).length < 2^31) &&
  m.payload.all (fun p => decide (p.length < 2^31))

/-- Checked current-descriptor `UMessage` protobuf writer. -/
def writeMessage? (m : WireMessage) : Option Bytes :=
  if messageRepresentable m then some (umessage m) else none

end UPProtocol.Basics.Proto
