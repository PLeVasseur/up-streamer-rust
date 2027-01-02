<!-- SPDX-License-Identifier: Apache-2.0 -->
# `up-streamer` (QM Generic Mixed-Leg Streamer Driver)

> `PRODUCTION = NO-GO` · `SILICON_QUALIFICATION = NO-GO` · `ASIL-B = NO-GO` · `QEMU_EMULATED_ONLY` · `PRODUCT_QUALIFICATION_PASS = false`

Quality Management (`qm/`) Rust library (`qm/crates/up-streamer/`) providing a
generic mixed-leg forwarding driver over `up-streamer-core`, `up-core`, and
`up-rust` with zero concrete transport (`iceoryx2`, `zenoh`, `vsomeip`), wire
codec (`protobuf`, `xcdrv2`, `native`), or async runtime dependencies.

## Scope and Honesty Boundary

- **Quality Management (`qm/`), `UNPROVED_IN_AENEAS`:** Rust Edition 2024 `std`
  workspace with its own `qm/Cargo.lock` and pinned `qm/rust-toolchain.toml`
  (`1.100.1`), `#![forbid(unsafe_code)]`, and no concrete transport, wire codec,
  or async executor dependency. This crate is not formally extracted to Lean 4 /
  Aeneas; both mixed-leg drivers copy present payload bytes across transport
  legs and make **no** safety, ASIL, certification, shared-memory (SHM), network
  delivery, end-to-end (E2E) protection, or zero-copy claim.
- **SHM -> Classic (`ShmToClassicDriver`, `ForwardOneFuture`):** Keeps `!Send`
  `up_core::Rx` strictly synchronous. `ShmToClassicDriver::forward_one` executes
  a synchronous preamble before returning the borrow-scoped, drop-guarded
  `ForwardOneFuture`: it rejects native-loan bindings/routes before calling
  `Rx::poll`, admits through `UStreamerKernel`, copies present payload bytes
  (`copy_payload_into` on `SourceAccess`, `payload` on `Held`), unconditionally
  releases the SHM `RxLease` before returning, and verifies exact metadata
  round-trip (`encode(decode(bytes)) == bytes`) plus header consistency via the
  injected `up_rust::AttributesCodec` (or bridged `up_core::WireCodec` via
  `CoreAttributesCodec`). `ForwardOneFuture` does not borrow `Rx` or
  `AttributesCodec`, exclusively borrows the owning kernel until completion or
  drop (no detached staging token and no public `kernel_mut()`), resamples
  `WallClock` at admission, submit start, and failed disposition, cancels via
  `SendFuture::cancel` on drop, settles `Exposure::Uncertain` via
  `ForwardReport::AckLost` with zero retry, and settles `Exposure::NotExposed`
  cancellation cleanly without stranding kernel slots.
- **Classic -> SHM (`ClassicToShmListener`, `ClassicInboxListener`,
  `ClassicToShmDriver`):** Validates route and native-leg constraints upfront in
  `ClassicToShmListener::new` and before consuming ingress (`inbox.try_pop` /
  `kernel.ingest`), rejects unsupported `Reused` / `Claimed` metadata placements
  without verifiable raw ingress bytes before encoding and before `Tx::reserve`,
  resamples `WallClock` at admission, submit start, and failed disposition,
  validates and encodes metadata via the injected codec (`CoreAttributesCodec`
  uses fallible scratch reservation so an oversized configured buffer bound
  returns a `MetadataRejected` encode error instead of panicking), reserves an
  egress slot on `up_core::Tx`, copies payload bytes, commits, and settles
  `NotExposed` / `Uncertain` exposure without leaking slots.
- **Unwind Custody:** Under unwinding Rust builds (the workspace release profile
  uses `panic = "abort"` where no post-panic recovery executes), both drivers
  maintain continuous RAII ownership of live `RxLease` / `TxReservation` tokens
  and admitted `UStreamerKernel` ordinals across external `Rx`, `Tx`,
  `WallClock`, `AttributesCodec`, `UTransport`, and `SendFuture` calls:
  - SHM receive leases are released on unwind before `Rx::release` and consumed
    immediately before `Rx::release` so a panicking release is never called
    twice.
  - SHM transmit reservations are aborted on unwind before `Tx::commit` and
    consumed immediately before `Tx::commit` or `Tx::abort` so a consumed token
    is never aborted twice or retried after an unwinding commit.
  - In-flight `SendFuture` instances inside both `ForwardOneFuture`
    (`forward_one`) and the persistent-state future returned by
    `ShmToClassicDriver::drain` are held in persistent future storage and polled
    strictly in place without moving them onto `poll()`'s stack or awaiting a
    local child future. When a caller retains ownership of `ForwardOneFuture` or
    the `drain` future and catches only a borrowed `poll()`, a panic during
    `SendFuture::poll` defers inner teardown until the caller drops the future
    outside unwind (avoiding a nested destructor panic during `poll()`'s unwind
    after the caller repairs state; an external executor that independently
    destroys a task/future during unwind still runs teardown during that
    unwind). Once `SendFuture::poll` returns a terminal `Poll::Ready` outcome
    (after `up-rust`'s `SendFuture::poll` clears its inner box), the driver
    settles the kernel ordinal before dropping the outer `SendFuture` wrapper
    outside unwind.
  - Admitted kernel ordinals unwind-settle once, skipping `WallClock` both after
    a poll-side panic and during an active caller unwind
    (`std::thread::panicking()`), while preserving ordinary non-panicking
    cancellation resampling. On cancellation/drop, any in-flight `SendFuture` is
    cancelled once via `SendFuture::cancel`, retaining its final `Exposure`
    witness on non-poll-panic drops, treating uncertain or poll/send/cancel/
    commit unwinds conservatively as `ForwardReport::AckLost` (zero retry) and
    pre-exposure unwinds via `RefusalCode::CANCELLED`, restoring slot capacity
    for subsequent frames.

## Verification

Run from `qm/` using the pinned `qm/rust-toolchain.toml` (`1.100.1`):

```sh
cd qm
cargo fmt --check
cargo clippy --offline --locked --all-targets -- -D warnings
cargo test --offline --locked
RUSTDOCFLAGS="-D warnings" cargo doc --offline --locked --no-deps
cargo deny --config ../deny.toml --offline --locked check
```
