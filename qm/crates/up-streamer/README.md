<!-- SPDX-License-Identifier: Apache-2.0 -->
# `up-streamer` (QM Local IPC Adapter)

> `PRODUCTION = NO-GO` · `SILICON_QUALIFICATION = NO-GO` · `ASIL-B = NO-GO` · `QEMU_EMULATED_ONLY` · `PRODUCT_QUALIFICATION_PASS = false`

Runnable Unix domain socket IPC process and library (`qm/crates/up-streamer/`) driving the
verified `up-streamer-core` kernel (`safety-core/crates/up-streamer-core/`) over opaque binary
frames without wire payload or metadata decoding.

## Scope and Honesty Boundary (`LOCAL_IPC_ONLY`)

- **Quality Management (`qm/`), `UNPROVED_IN_AENEAS`:** Rust Edition 2024 `std` workspace with
  its own `qm/Cargo.lock` and pinned `qm/rust-toolchain.toml` (`1.100.1`), `#![forbid(unsafe_code)]`,
  zero third-party dependencies, and zero wire codecs. This crate is not formally extracted to
  Lean 4 / Aeneas and makes **no** safety, ASIL, certification, shared-memory (SHM), network
  delivery, end-to-end (E2E) protection, or zero-copy claim.
- **Synchronous single-frame adapter:** Configures `UStreamerKernel<1, 1, 0, 0, 1>` (1 route,
  1 forward slot, 0 retention, 0 retries) serving one ingress Unix domain socket connection to one
  egress Unix domain socket with a bounded egress write timeout.
- **Synthetic IPC inputs vs. real `UAttributes` library path:** Exact source reservation,
  encoding filter admission, and payload-length limits are evaluated directly by
  `up-streamer-core`. The local IPC framing path (`process_frame` / `pump_stream`) synthesizes
  deterministic UUIDv7 IDs anchored at `CREATED_BASE_MS`, hard-codes `EnvelopeCheck::Valid` with
  `fields = 6`, trusts sender-declared `age_ms` without reading a host wall clock, and forwards
  `age_ms` unchanged across hops (`ttl_ms = 0` disables expiry regardless of `age_ms`).
  For transport-agnostic bridging without linking any transport or wire codec crate,
  `AttributesCarrierInput` and `StreamerEngine::forward_with_attributes` drive the same
  `UStreamerKernel` admission and settlement lifecycle from real `up_core::UAttributes` headers
  (real UUIDv7 timestamps checked against caller `now_ms`, real `ttl`, `encoding`, `token`
  length, explicit `Option<&[u8]>` payload presence distinguishing absent `None` from present
  empty `Some(&[])`, and fail-closed `validate(payload_bytes.is_some())` -> `EnvelopeCheck`),
  invoking a caller-supplied egress sink closure `(&[u8], Option<&[u8]>) -> Result<(), E>` with
  unchanged opaque metadata and optional payload bytes. `AttributesCarrierInput` redacts raw
  metadata and payload slices in `Debug` output to byte lengths and rejects serialized body
  overrides that disagree with `payload_bytes` or the header's declared encoding.
- **Local socket semantics:** `write_frame` performs `write_all` + `flush` before settling
  `UStreamerKernel::forwarded`. On a local `UnixStream`, `flush` is a no-op, so `frames_forwarded`
  means only that the local OS kernel accepted the frame into the socket send buffer — not remote
  peer receipt or end-to-end acknowledgement. Any write or flush failure retires the egress stream,
  records uncertain exposure (`ForwardReport::AckLost`), discards and releases the ordinal, prints
  summary counters to stderr, and exits non-zero.
- **Cleanup and fail-closed binding:** Because `#![forbid(unsafe_code)]` with zero external crates
  installs no POSIX `SIGTERM`/`SIGINT` signal handler, owned `--ingress-sock` and `--ready-file`
  paths are removed via RAII drop guards on normal and error exit. Binding `--ingress-sock` calls
  `UnixListener::bind` directly and fails closed on `AddrInUse` (or any bind error) without
  connecting to or unlinking an existing socket; stale socket cleanup after abrupt
  `SIGTERM`/`SIGKILL` is left to the launcher. Aliased paths (`--ingress-sock`, `--egress-sock`,
  `--ready-file`) and `--max-payload > 16_777_216` are rejected before binding.

## Verification

Run from `qm/` using the pinned `qm/rust-toolchain.toml` (`1.100.1`):

```sh
cd qm
cargo fmt --check
cargo clippy --offline --locked --all-targets -- -D warnings
cargo test --offline --locked
cargo deny --offline check bans licenses sources
```
