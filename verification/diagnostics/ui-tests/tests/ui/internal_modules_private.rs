// SPDX-License-Identifier: Apache-2.0
use up_streamer_core::carrier::OpaqueCarrier;
use up_streamer_core::config::code_bit;
use up_streamer_core::forwarding::LossTally;
use up_streamer_core::queue::ForwardQueue;
use up_streamer_core::routing::{LaneTable, RouteLane};
use up_streamer_core::slots::{ForwardSlot, SlotLedger, SlotTally};
use up_streamer_core::watchdog::WorkerWatchdog;

fn main() {
    let _ = code_bit;
    let _: Option<OpaqueCarrier> = None;
    let _: Option<LossTally> = None;
    let _: Option<ForwardQueue<1>> = None;
    let _: Option<RouteLane<1, 1, 0, 0>> = None;
    let _: Option<LaneTable<1, 1, 1, 0, 0>> = None;
    let _: Option<ForwardSlot> = None;
    let _: Option<SlotTally> = None;
    let _: Option<SlotLedger<1>> = None;
    let _: Option<WorkerWatchdog<1>> = None;
}
