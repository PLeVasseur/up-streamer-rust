<!-- SPDX-License-Identifier: Apache-2.0 -->
# up-streamer-rust (proven from scratch)

The [uProtocol](https://github.com/eclipse-uprotocol) Streamer for Rust, grown slice by slice
with machine-checked evidence. Its safety core routes, retains and forwards opaque carrier
descriptions; it never decodes or copies payload bytes, and it depends on no wire format.

> `PRODUCTION = NO-GO` · `SILICON_QUALIFICATION = NO-GO` · `ASIL-B = NO-GO` · `QEMU_EMULATED_ONLY` · `PRODUCT_QUALIFICATION_PASS = false`

No qualified toolchain build, ECU silicon, or safety case exists yet.

## Layout

| Path | Contents |
|---|---|
| `safety-core/` | Cargo workspace with `up-streamer-core`: Rust Edition 2021, MSRV 1.88, `#![no_std]`, `#![forbid(unsafe_code)]`, its own `Cargo.lock`, and `safety-core/clippy.toml`. Its only dependency is `up-core`, pinned to a full commit of `PLeVasseur/up-rust`. Opaque carrier, static routing, bounded retention, per-ordinal slot release, forwarding and worker watchdog. Every capacity (routes, forward slots, reservations, monitors, encodings) is a const generic. |
| `proofs/` | Lean 4 refinement proofs of the Charon/Aeneas extraction of `safety-core` against the pinned `PLeVasseur/up-spec-lean4` `v0.12.0` specification, for every value of the const generics. |
| `verification/elf/` | Bare-metal ELF audit probe (`up_audit_entry`) and QEMU smoke driver (`up_smoke`) checked across all 5 bare-metal targets via `up-elf-check`. |
| `.github/workflows/ci.yml` | Stock Rust (`fmt`, `clippy`, `test`, `rustdoc`, `cargo deny`, 5-ISA `up-elf-check` + QEMU) and Lean (`lake --no-cache --wfail build`, `up-lean-check`, `nanoda_bin`, `lake check --from-export ... --paranoid`) CI. |

## Verification

CI and local runs use stock compiler and toolchain oracles:
- Rust: `cargo +1.88.0 fmt --check`, `cargo +1.88.0 clippy --all-targets -- -D warnings`, `cargo +1.88.0 test`, `RUSTDOCFLAGS="-D warnings" cargo +1.88.0 doc --no-deps`, `cargo deny --config deny.toml check`, and 5-ISA bare-metal `up-elf-check --qemu --stack-budget 4096` (`QEMU_EMULATED_ONLY`).
- Lean: Charon/Aeneas extraction into `proofs/UpStreamerCore/{Types,Funs}.lean`, `lake --no-cache --wfail build` with `autoImplicit = false` and `relaxedAutoImplicit = false`, `up-lean-check proofs`, `nanoda_bin` replay (`unpermitted_axiom_hard_error: true`), and `lake check --from-export ... --paranoid`.
