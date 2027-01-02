<!-- SPDX-License-Identifier: Apache-2.0 -->
# `up-streamer` (QM Streamer Library)

> `PRODUCTION = NO-GO` · `SILICON_QUALIFICATION = NO-GO` · `ASIL-B = NO-GO` · `QEMU_EMULATED_ONLY` · `PRODUCT_QUALIFICATION_PASS = false`

Quality Management (`qm/`) Rust library (`qm/crates/up-streamer/`) wrapping the
`up-streamer-core` kernel and generic forwarding driver
(`safety-core/crates/up-streamer-core/`) with zero wire payload or metadata
decoding and zero third-party dependencies.

## Scope and Honesty Boundary

- **Quality Management (`qm/`), `UNPROVED_IN_AENEAS`:** Rust Edition 2024 `std` workspace with
  its own `qm/Cargo.lock` and pinned `qm/rust-toolchain.toml` (`1.100.1`), `#![forbid(unsafe_code)]`,
  zero third-party dependencies, and zero wire codecs. This crate is not formally extracted to
  Lean 4 / Aeneas and makes **no** safety, ASIL, certification, shared-memory (SHM), network
  delivery, end-to-end (E2E) protection, or zero-copy claim.
- **Synchronous single-slot adapter:** Configures `UStreamerKernel<1, 1, 0, 0, 1>` (1 route,
  1 forward slot, 0 retention, 0 retries) and delegates submit custody and transport forwarding
  to `up_streamer_core::ForwardDriver`.

## Verification

Run from `qm/` using the pinned `qm/rust-toolchain.toml` (`1.100.1`):

```sh
cd qm
cargo fmt --check
cargo clippy --offline --locked --all-targets -- -D warnings
cargo test --offline --locked
cargo deny --config ../deny.toml --offline --locked check
```
