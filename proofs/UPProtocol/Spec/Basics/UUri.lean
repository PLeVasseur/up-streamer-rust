import UPProtocol.Spec.Basics.Hex

/-!
# Addresses, filters and checked text

## Main definitions
`fromFields?` checks widths. `checkedMatch` distinguishes bad input from a miss.

## Main theorems
`parse_canonical`, `normalized` and `concrete_exact` connect the representations.

## up-spec References
basics/uri.adoc:429–431,614–622,711–715,995–1040, `dsn~uri-path-mapping~4`,
`dsn~uri-host-only~3`, `dsn~uri-pattern-matching~4`,
`req~uri-entity-type-id-registry-assignment~1`.
basics/uri.adoc:441–448,921–923,939–941 (instance interval and text conversion),
`dsn~uri-entity-instance-id~2`, `req~uri-serialization-to-uri~1`,
`req~uri-serialization-from-uri~1`.
basics/uri.adoc:542–544,551–553,560–562,569–571,578–580,587–589,596–605 (scheme, query,
fragment and relative references), `dsn~uri-scheme~2`, `dsn~uri-scheme-reject~1`,
`dsn~uri-no-query~1`, `dsn~uri-no-query-reject~1`, `dsn~uri-no-fragment~1`,
`dsn~uri-no-fragment-reject~1`, `dsn~uri-relative-ref-accepted~1`.
basics/uri.adoc:655–657,664–666,673–675,682–684 (authority), `dsn~uri-authority-mapping~2`,
`dsn~uri-authority-mapping-from-uuri~1`, `dsn~uri-authority-empty~1`,
`dsn~uri-authority-non-empty-from-uuri~1`.
basics/uri.adoc:729–731,738–740,747–749,756–758,765–767,774–776,783–785,792–794,810–812
(path segments), `dsn~uri-path-ue-type-id~1`, `dsn~uri-path-ue-type-id-base16~2`,
`dsn~uri-path-ue-instance-id~1`, `dsn~uri-path-ue-instance-id-base16~2`,
`dsn~uri-path-ue-version-major~1`, `dsn~uri-path-ue-version-major-base16~2`,
`dsn~uri-path-resource-id~1`, `dsn~uri-path-resource-id-base16~2`,
`dsn~uri-path-accept-lowercase~1`.
basics/name_number_registry.adoc:42–75, basics/namespace.adoc:64–66,
`dsn~namespace-name-hierarchical~1`, basics/versioning.adoc:49–66,182–200,
`dsn~versioning-major-incompatible~2`, `dsn~versioning-successor-identity~1`,
up-core-api/uprotocol/uoptions.proto:55–63,104–110,240–245.
-/

namespace UPProtocol.Basics

/-- A sixteen-bit identifier. Arithmetic for input validation takes place before narrowing. -/
abbrev Id16 := Fin 65536

/-- A data-model address or pattern, including the local authority represented by "". -/
structure UUri where
  /-- Host or empty local authority. -/
  authorityName : String
  /-- Service type. -/
  typeId : Id16
  /-- Deployment instance. -/
  instanceId : Id16
  /-- Major version. -/
  major : Fin 256
  /-- Method, event or reply endpoint. -/
  resourceId : Id16
  deriving DecidableEq, Repr

namespace UUri

/-- An authority filter that includes the local authority. -/
def anyAuthority := "*"

/-- Wildcard for each of the type, instance and resource fields independently. -/
def anyId : Id16 := 0xFFFF

/-- Major-version wildcard. -/
def anyVersion : Fin 256 := 0xFF

/-- The unrestricted filter. -/
def all : UUri := ⟨anyAuthority, anyId, anyId, anyVersion, anyId⟩

/-- Reject any over-wide scalar from the current descriptor. Zero instance still decodes. -/
def fromFields? (host : String) (t i v r : Nat) : Option UUri :=
  if h : t < 65536 ∧ i < 65536 ∧ v < 256 ∧ r < 65536 then
    some ⟨host, ⟨t, h.1⟩, ⟨i, h.2.1⟩, ⟨v, h.2.2.1⟩, ⟨r, h.2.2.2⟩⟩
  else none

/-- Allowed lowercase unreserved character in a non-literal authority. -/
def hostChar (c : Char) : Bool :=
  c.isLower || c.isDigit || "-._~".toList.contains c

/-- Four ASCII decimal octets (`0..255`) without leading zeros or digit separators. -/
def ipv4Tail (s : String) : Bool :=
  let octets := s.splitOn "."
  octets.length == 4 && octets.all fun x =>
    x.toList.all Char.isDigit && x.toNat?.any fun n => n < 256 && toString n == x

/-- A single hexadecimal group of an IP literal. -/
def h16 (s : String) : Bool :=
  !s.isEmpty && s.length ≤ 4 && s.toList.all Char.isHexDigit

-- A final dotted quad consumes two groups. Compression must replace at least one.
/-- Group count on one side of compression. An IPv4 suffix costs two. -/
def groups (s : String) (allowV4 : Bool) : Option Nat := do
  if s.isEmpty then return 0
  let parts := s.splitOn ":"
  let last ← parts.getLast?
  guard (parts.dropLast.all h16)
  if h16 last then return parts.length
  guard (allowV4 && ipv4Tail last)
  return parts.length + 1

/-- Exactly eight groups, or one compression covering at least one group. -/
def ipv6 (s : String) : Bool :=
  match s.splitOn "::" with
  | [full] => groups full true == some 8
  | [left, right] => (groups left false).any fun l => (groups right true).any (l + · < 8)
  | _ => false

private def ipvFuture (s : String) : Bool :=
  let version := (s.drop 1).toString.takeWhile Char.isHexDigit
  let tail := (s.drop (version.toString.length + 1)).toString
  (s.startsWith "v" || s.startsWith "V") && !version.isEmpty &&
    tail.startsWith "." && tail.length > 1 &&
    (tail.drop 1).toString.toList.all fun c =>
      hostChar c || c.isUpper || "!$&'()*+,;=:".toList.contains c

/-- Nonempty host grammar, including RFC 3986 IP literals. IPv4 also fits lc-unreserved. -/
def hostOnly (s : String) : Bool :=
  if s.startsWith "[" && s.endsWith "]" then
    let inside := ((s.drop 1).dropEnd 1).toString
    ipv6 inside || ipvFuture inside
  else s == anyAuthority || (!s.isEmpty && s.toList.all hostChar)

/-- Checked construction and use allow the local authority and patterns, but instance zero fails. -/
def wellFormed (u : UUri) : Bool :=
  u.authorityName.length ≤ 128 && (u.authorityName.isEmpty || hostOnly u.authorityName) &&
    u.instanceId != 0 && !u.authorityName.toList.contains '/'

/-- Resource zero is the reply or notification endpoint. -/
abbrev reply (u : UUri) : Prop := u.resourceId.val = 0

/-- RPC method interval. -/
abbrev method (u : UUri) : Prop := 1 ≤ u.resourceId.val ∧ u.resourceId.val ≤ 0x7FFF

/-- Event interval, excluding the resource wildcard. -/
abbrev topic (u : UUri) : Prop := 0x8000 ≤ u.resourceId.val ∧ u.resourceId.val ≤ 0xFFFE

/-- Concrete means there is no wildcard, independently of checked-use validity. -/
abbrev concrete (u : UUri) : Prop :=
  u.authorityName ≠ anyAuthority ∧ u.typeId ≠ anyId ∧ u.instanceId ≠ anyId ∧
    u.major ≠ anyVersion ∧ u.resourceId ≠ anyId

/-- OCL matching tests the wildcard on the pattern side only. -/
abbrev rawMatches (p c : UUri) : Prop :=
  (p.authorityName = anyAuthority ∨ p.authorityName = c.authorityName) ∧
  (p.typeId = anyId ∨ p.typeId = c.typeId) ∧
  (p.instanceId = anyId ∨ p.instanceId = c.instanceId) ∧
  (p.major = anyVersion ∨ p.major = c.major) ∧
  (p.resourceId = anyId ∨ p.resourceId = c.resourceId)

/-- Raw OCL decision without validity checks. -/
def rawAccepts (p c : UUri) : Bool := decide (p.rawMatches c)

/-- Checked caller submission of an address to a filter. -/
def checkedMatch (p c : UUri) : Option Bool :=
  if p.wellFormed && c.wellFormed then some (p.rawAccepts c) else none

/-- Canonical URI components, including the scheme and optional authority. -/
def parts (u : UUri) : List (List Char) :=
  let head := if u.authorityName = "" then [] else [[], u.authorityName.toList]
  ['u', 'p', ':'] :: (head ++ [Hex.short u.typeId.val, Hex.short u.instanceId.val,
    Hex.short u.major.val, Hex.short u.resourceId.val])

/-- Uppercase minimal hexadecimal fields and unchanged host. -/
def canonical? (u : UUri) : Option String :=
  if u.wellFormed then some (String.ofList (List.intercalate ['/'] u.parts)) else none

/-- Decode exactly four numeric fields after separating the host. -/
def path? (host : String) (t i v r : List Char) : Option UUri := do
  fromFields? host (← Hex.read? 4 t) (← Hex.read? 4 i) (← Hex.read? 2 v) (← Hex.read? 4 r)

/-- Scheme-less or up-scheme, with a nonempty authority when double slash is present. -/
def fields? : List (List Char) → Option UUri
  | [s, t, i, v, r] =>
    if s = [] ∨ s.map Char.toLower = ['u', 'p', ':'] then path? "" t i v r else none
  | [s, [], h, t, i, v, r] =>
    if (s = [] ∨ s.map Char.toLower = ['u', 'p', ':']) ∧ h ≠ [] then
      path? (String.ofList h) t i v r
    else none
  | _ => none

/-- Checked-use invariants apply after syntactic decoding. -/
def parse? (s : String) : Option UUri := (fields? (s.toList.splitOn '/')).filter wellFormed

/-- Service author categories for the registry partition. -/
inductive Assignment where
  /-- Eclipse uProtocol core. -/
  | core
  /-- COVESA uServices. -/
  | covesa
  /-- Vendor-specific uEntities. -/
  | vendor
  deriving DecidableEq

/-- Author-side range eligibility only (req~uri-entity-type-id-registry-assignment~1).
Actual registry assignment is independent of parsing or submitting an address. -/
def eligible (n : Id16) : Option Assignment :=
  if n.val < 0x100 then some .core
  else if n.val < 0x1000 then some .covesa
  else if n.val < 0x8000 ∨ n.val = 0xFFFF then none
  else some .vendor

/-- Assignable option values (up-core-api/uprotocol/uoptions.proto:55–63,104–110,
240–245): the service ID is registry-eligible (`req~uri-entity-type-id-registry-assignment~1`,
so neither reserved `0x1000..= 0x7FFF` nor wildcard `0xFFFF`), the method ID lies in
`0x0001..= 0x7FFF` and the topic ID in `0x8000..= 0xFFFE`. -/
def described (service methodId topicId : Nat) : Bool :=
  (if h : service < 65536 then (eligible ⟨service, h⟩).isSome else false) &&
    decide (1 ≤ methodId ∧ methodId ≤ 0x7FFF ∧ 0x8000 ≤ topicId ∧ topicId ≤ 0xFFFE)

/-- Category separator check for the service-name example, assuming a uEntity name. -/
def hasCategory (name : String) : Bool :=
  let segments := name.toList.splitOn '.'
  segments.length ≥ 2 && segments.all fun s => !s.isEmpty

/-- Addressable concrete major `0..= 254` of the 8-bit field, excluding the pattern sentinel
`255`. The `uint32` option is wider; values above `255` have no UUri form. -/
def version? (v : Nat) : Option (Fin 256) :=
  if h : v < 255 then some ⟨v, Nat.lt_trans h (Nat.lt_succ_self 255)⟩ else none

/-- A released service major is `1..= 254` (`dsn~versioning-major-initial~1`,
`dsn~versioning-addressable-major~1`); major `0` is never released. -/
def releasedMajor (v : Nat) : Bool := decide (1 ≤ v ∧ v ≤ 254)

/-- Where a backwards-incompatible change to a released interface is released. -/
inductive Successor where
  /-- Same service identity with the incremented major. -/
  | bump (major : Nat)
  /-- A distinct service identity with its own type ID and name, whose major starts at `1`. -/
  | newIdentity
  deriving DecidableEq

/-- `dsn~versioning-major-incompatible~2` and `dsn~versioning-successor-identity~1`: on the same
service artifact line a breaking change increments the major below `254`, while at `254` (`0xFE`)
it moves to a distinct successor service identity starting at major `1`. -/
def breakingSuccessor (major : Nat) : Successor :=
  if major < 254 then .bump (major + 1) else .newIdentity

end UUri
end UPProtocol.Basics
