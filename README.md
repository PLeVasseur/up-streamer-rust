<!-- SPDX-License-Identifier: Apache-2.0 -->
# up-streamer-rust (proven from scratch)

The [uProtocol](https://github.com/eclipse-uprotocol) Streamer for Rust, grown slice by slice
with machine-checked evidence. Its safety core routes, retains and forwards opaque carrier
descriptions; it never decodes or copies payload bytes, and it depends on no wire format.

**PRODUCTION = NO-GO · SILICON_QUALIFICATION = NO-GO · ASIL-B = NO-GO.** No qualified
toolchain build, ECU silicon or safety case exists yet.

## Layout

| Path | Contents |
|---|---|
| `safety-core/` | Cargo workspace with `up-streamer-core`: Rust Edition 2021, MSRV 1.88, `#![no_std]`, `#![forbid(unsafe_code)]`, its own `Cargo.lock`. Its only dependency is `up-core`, pinned to a full commit of `PLeVasseur/up-rust`. Opaque carrier, static routing, bounded retention, per-ordinal slot release, forwarding and worker watchdog. Every capacity (routes, forward slots, reservations, monitors, encodings) is a const generic. |
| `proofs/` | Lean 4 refinement proofs of the Charon/Aeneas extraction of `safety-core` against the pinned `up-spec-lean4` specification, for every value of the const generics. |
| `verification/` | Slice manifests and adapters for the shared `up-verify-harness` toolbox. |

## Verification

Each slice is checked by `up-verify-harness` `verify_slice.sh`: workspace boundaries, `cargo fmt`,
Clippy with `-D warnings`, tests and doctests, MSRV 1.88, Miri on four targets, the Charon →
Aeneas → Lean proof gate with `leanchecker --fresh` and a kernel axiom sweep, a differential
oracle against the Lean specification with a production mutant, and a target ELF audit with
QEMU smoke runs.

`verify_slice.sh --slice-manifest verification/slices/c3.json` needs `--deps-root` with an `up-rust`
clone, from which the pinned `up-core` is staged offline. Emulated runs are `QEMU_EMULATED_ONLY`.
