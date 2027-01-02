// SPDX-License-Identifier: Apache-2.0
use up_core::UUri;
use up_streamer_core::{
    CarrierLeg, ForwardError, ForwardQueue, LoanAccess, LossCounters, OpaqueCarrier,
    OverflowStrategy, PayloadPolicy, QueuePolicy, RetryCodes, RetryPolicy, RouteDescriptor,
    RouteLimits, RoutePath, UStreamerKernel, ValidatedStreamerConfig,
};

fn anonymous_release_rejected(kernel: &mut UStreamerKernel<2, 4, 2, 1, 1>) {
    let _ = kernel.release(1);
}

fn monitor_capacity_mismatch_rejected(config: &mut ValidatedStreamerConfig<2, 4, 2, 1, 1>) {
    let two_monitors = RouteDescriptor::<2, 1> {
        id: 1,
        source: UUri::local(10, 1, 1, 0x8001).unwrap(),
        path: RoutePath {
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: None,
            egress_native: None,
            loan_access: LoanAccess::Held,
            output_layout: 0,
        },
        payload: PayloadPolicy {
            declared_native: None,
            encoding_filter: None,
        },
        limits: RouteLimits {
            max_payload: 64,
            max_token: 8,
            envelope_fields: 12,
        },
        retry: RetryPolicy {
            retries: 1,
            transient: RetryCodes::new(),
            eligible: RetryCodes::new(),
        },
        queue: QueuePolicy {
            retention: 1,
            capacity: 2,
            overflow: OverflowStrategy::Oldest,
        },
        monitors: [Some(7), Some(9)],
    };
    let _ = config.add_route(two_monitors);
}

fn losses_borrow_cannot_overlap_mutation(kernel: &mut UStreamerKernel<2, 4, 2, 1, 1>) {
    let counters: &LossCounters = kernel.losses(1).unwrap();
    let _ = kernel.discard(1, 0, ForwardError::Expired);
    let _ = counters.count(ForwardError::Expired);
}

fn queue_carrier_cannot_escape() -> Option<&'static OpaqueCarrier> {
    let queue = ForwardQueue::<2>::new(1).unwrap();
    queue.carrier(0)
}

fn main() {
    let _ = (
        anonymous_release_rejected,
        monitor_capacity_mismatch_rejected,
        losses_borrow_cannot_overlap_mutation,
        queue_carrier_cannot_escape,
    );
}
