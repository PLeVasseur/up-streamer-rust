// SPDX-License-Identifier: Apache-2.0
use up_core::UUri;
use up_streamer_core::{
    CarrierBody, CarrierLeg, CoverageChange, ForwardQueue, ForwardRoute, LoanAccess, LossCounters,
    MetadataEvidence, OpaqueCarrier, OverflowStrategy, PayloadPolicy, ProtectionClaim, QueuePolicy,
    RetryCodes, RetryPolicy, ReverseReservation, RouteDescriptor, RouteLimits, RoutePath,
    UStreamerKernel, ValidatedStreamerConfig, WorkerWatchdog,
};

fn sample_descriptor() -> RouteDescriptor<2, 1> {
    RouteDescriptor {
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
            retention: 2,
            capacity: 1,
            overflow: OverflowStrategy::Oldest,
        },
        monitors: [None, Some(7)],
    }
}

fn main() {
    let _bad_evidence = MetadataEvidence {
        layout: 0,
        ..MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed)
    };
    let _bad_carrier = OpaqueCarrier {
        payload: CarrierBody::Absent,
        evidence: MetadataEvidence::reused(
            0,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
    };
    let _bad_codes = RetryCodes { members: u32::MAX };
    let _bad_route = ForwardRoute {
        descriptor: sample_descriptor(),
    };
    let _bad_reverse = ReverseReservation { holder: Some(99) };
    let _bad_queue = ForwardQueue::<2> {
        entries: [None, None],
        held: 99,
        bound: 99,
    };
    let _bad_watchdog = WorkerWatchdog::<2> {
        budgets: [1, 1],
        spent: [99, 99],
    };
    let _bad_losses = LossCounters {
        filter: Some(6),
        ..LossCounters::new(None)
    };
    let _bad_config = ValidatedStreamerConfig::<1, 2, 1, 2, 1> {
        ..ValidatedStreamerConfig::new()
    };
    let _bad_kernel = UStreamerKernel::<1, 2, 1, 2, 1> {
        ..UStreamerKernel::new(ValidatedStreamerConfig::new())
    };
}
