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
| `safety-core/` | Cargo workspace with `up-streamer-core`: Rust Edition 2021, MSRV 1.89, `#![no_std]`, `#![forbid(unsafe_code)]`, its own `Cargo.lock`, and `safety-core/clippy.toml`. Its only dependency is `up-core`, pinned to a full commit of `PLeVasseur/up-rust`. Opaque carrier, static routing, bounded retention, per-ordinal slot release, forwarding and worker watchdog. Every capacity (routes, forward slots, reservations, monitors, encodings) is a const generic. |
| `qm/` | Runnable `up-streamer` Unix domain socket IPC process and library (`qm/crates/up-streamer/`) driving `up-streamer-core` with zero wire decoding and zero third-party dependencies. `qm/` is the non-safety-critical Rust Edition 2024 `std` workspace with its own `Cargo.lock` and no formal extraction. QM denotes ISO 26262 Quality Management scope and makes no certification claim. |
| `proofs/` | Lean 4 refinement proofs of the Charon/Aeneas extraction of `safety-core` against the pinned `PLeVasseur/up-spec-lean4` `v0.12.1` (`ef16835a8a83b422f54e35fefe436079d826e693`) specification, for every value of the const generics, plus the standalone `up-streamer-drt` Lean 4 DRT oracle (`proofs/drt/Drt.lean`, strictly outside `UpStreamerCoreAllProofs`). |
| `verification/` | Bare-metal ELF audit probe (`verification/elf/probe.rs`) and QEMU smoke driver (`verification/elf/smoke.rs`) checked across all 5 bare-metal targets via `up-elf-check`, and the zero-third-party-dep Rust-vs-Lean DRT diagnostic lane (`verification/diagnostics/drt/`). |
| `.github/workflows/ci.yml` | Stock Rust (`fmt`, `clippy`, `test`, `rustdoc`, `cargo deny`, 5-ISA `up-elf-check` + QEMU) and Lean (`lake --no-cache --wfail build`, `up-lean-check`, `nanoda_bin`, `lake check --from-export ... --paranoid`, live Rust-vs-Lean DRT cross-check) CI. |

## Verification

CI and local runs use stock compiler and toolchain oracles:
- Rust: `cargo +1.100.1 fmt --check`, `cargo +1.100.1 clippy --all-targets -- -D warnings`, `cargo +1.100.1 test`, `RUSTDOCFLAGS="-D warnings" cargo +1.100.1 doc --no-deps`, `cargo deny --config deny.toml check`, and 5-ISA bare-metal `up-elf-check --qemu --stack-budget 4096` (`QEMU_EMULATED_ONLY`).
- Lean: Charon/Aeneas extraction into `proofs/UpStreamerCore/{Types,Funs}.lean`, `lake --no-cache --wfail build` with `autoImplicit = false` and `relaxedAutoImplicit = false`, `up-lean-check proofs`, `nanoda_bin` replay (`unpermitted_axiom_hard_error: true`), `lake check --from-export ... --paranoid`, and live DRT (`lake --no-cache --wfail build up-streamer-drt` + `UP_STREAMER_DRT_REQUIRE=1 cargo +1.100.1 test --manifest-path verification/diagnostics/drt/Cargo.toml --locked`, 660 deterministic vectors plus comparator and live-oracle negative controls).
