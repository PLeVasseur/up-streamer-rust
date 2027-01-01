-- SPDX-License-Identifier: Apache-2.0
import UpStreamerCore.Proofs.Instances
import UpStreamerCore.Witness

/-!
# `up-streamer-core`: release root of the refinement proofs

Imports every proof module (`Common`, `Loops`, `Carrier`, `Forwarding`, `Queue`, `Slots`,
`Routing`, `Watchdog`, `Accounting`, `Lane`, `Ingest`, `Table`, `Kernel`, `Headline`,
`Instances`) and `Witness` (concrete non-vacuity witnesses for every public operation).

The specification is `up-spec-lean4` `v0.12.1` (`ef16835a8a83b422f54e35fefe436079d826e693`).
-/
