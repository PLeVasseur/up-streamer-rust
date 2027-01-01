// SPDX-License-Identifier: Apache-2.0
//! Standalone compile-fail UI test lane (`DIAGNOSTIC_ONLY`).
//!
//! Exercises compile-time rejections for `up-streamer-core` via `trybuild` (`tests/ui.rs`)
//! without adding any dependencies to `safety-core/`.
#![forbid(unsafe_code)]
