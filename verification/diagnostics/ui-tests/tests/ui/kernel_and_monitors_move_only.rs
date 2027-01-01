// SPDX-License-Identifier: Apache-2.0
use up_streamer_core::{
    ForwardQueue, LossCounters, UStreamerKernel, ValidatedStreamerConfig, WorkerWatchdog,
};

type MonitoredConfig = ValidatedStreamerConfig<2, 4, 2, 2, 1>;
type MonitoredKernel = UStreamerKernel<2, 4, 2, 2, 1>;

fn assert_clone<T: Clone>() {}
fn assert_copy<T: Copy>() {}

fn config_consumed_by_kernel(config: MonitoredConfig) {
    let _kernel = UStreamerKernel::new(config);
    let _reused = config.route(1);
}

fn kernel_use_after_move(kernel: MonitoredKernel) {
    let moved = kernel;
    let _again = kernel.unreserved();
    let _ = moved;
}

fn watchdog_use_after_move(watchdog: WorkerWatchdog<2>) {
    let moved = watchdog;
    let _again = watchdog.is_exhausted();
    let _ = moved;
}

fn clone_methods_rejected() {
    let config = MonitoredConfig::new();
    let _dup_cfg = config.clone();
    let kernel = UStreamerKernel::new(config);
    let _dup_kernel = kernel.clone();
    let queue = ForwardQueue::<2>::new(1).unwrap();
    let _dup_queue = queue.clone();
    let losses = LossCounters::new(None);
    let _dup_losses = losses.clone();
    let watchdog = WorkerWatchdog::new([1, 2]);
    let _dup_watchdog = watchdog.clone();
}

fn main() {
    assert_clone::<MonitoredConfig>();
    assert_copy::<MonitoredConfig>();
    assert_clone::<MonitoredKernel>();
    assert_copy::<MonitoredKernel>();
    assert_clone::<ForwardQueue<2>>();
    assert_copy::<ForwardQueue<2>>();
    assert_clone::<LossCounters>();
    assert_copy::<LossCounters>();
    assert_clone::<WorkerWatchdog<2>>();
    assert_copy::<WorkerWatchdog<2>>();
    let _ = (
        config_consumed_by_kernel,
        kernel_use_after_move,
        watchdog_use_after_move,
        clone_methods_rejected,
    );
}
