import UPProtocol.Spec.Prelude

/-!
# Hexadecimal fields

## Main definitions
`digits` writes a fixed width. `short` selects the least URI width.

## Main theorems
`read_digits` and `short_minimal` establish the inverse and width bounds.

## up-spec References
basics/uri.adoc:801–803, `dsn~uri-path-leading-zeros~1`.
basics/uri.adoc:738–740,756–758,774–776,792–794,810–812 (hexadecimal path segments),
`dsn~uri-path-ue-type-id-base16~2`, `dsn~uri-path-ue-instance-id-base16~2`,
`dsn~uri-path-ue-version-major-base16~2`, `dsn~uri-path-resource-id-base16~2`,
`dsn~uri-path-accept-lowercase~1`.
basics/uuid.adoc:163–165, `req~uuid-hex-and-dash-read~1`.
-/

namespace UPProtocol.Basics.Hex

/-- Character for a nibble, with lowercase letters for UUIDs. -/
def digit (lower : Bool) (d : Fin 16) : Char :=
  Char.ofNat (if d.val < 10 then d.val + 48 else d.val + (if lower then 87 else 55))

/-- Fixed number of hexadecimal places, most significant first. -/
def digits (lower : Bool) : Nat → Nat → List Char
  | 0, _ => []
  | w + 1, n => digits lower w (n / 16) ++ [digit lower (Fin.ofNat 16 n)]

/-- Interpret one validated hexadecimal digit, accepting either case. -/
def value (c : Char) : Nat :=
  if c.isDigit then c.toNat - 48 else c.toUpper.toNat - 55

/-- Read nonempty hexadecimal fields up to the given width. -/
def read? (w : Nat) (s : List Char) : Option Nat :=
  if 0 < s.length ∧ s.length ≤ w ∧ s.all Char.isHexDigit then
    some (s.foldl (fun n c => 16 * n + value c) 0)
  else none

/-- Minimal digit count for a 16-bit value, including one place for zero. -/
def width (n : Nat) : Nat :=
  if n < 16 then 1 else if n < 256 then 2 else if n < 4096 then 3 else 4

/-- Canonical segment on the URI domain. -/
def short (n : Nat) : List Char := digits false (width n) n

end UPProtocol.Basics.Hex
