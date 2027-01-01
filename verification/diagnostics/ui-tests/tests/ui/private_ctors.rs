// SPDX-License-Identifier: Apache-2.0
use up_core::UUID;
use up_streamer_core::{
    CarrierBody, CarrierHeader, CarrierLeg, ConversionEvidence, CoverageChange, EgressDecoding,
    EnvelopeCheck, ForwardQueue, ForwardRoute, LoanAccess, LossCounters, MetadataEvidence,
    MetadataReuse, OpaqueCarrier, OverflowStrategy, PayloadPolicy, ProtectionClaim, QueuePolicy,
    RetryCodes, RetryPolicy, ReverseReservation, RouteDescriptor, RouteLimits, RoutePath,
    UStreamerKernel, ValidatedStreamerConfig, WorkerWatchdog,
};

fn sample_descriptor() -> RouteDescriptor<2, 1> {
    RouteDescriptor {
        id: 1,
        source: 10,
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
    let header = CarrierHeader {
        source: 10,
        id: UUID::NIL,
        ttl_ms: 50,
        envelope: EnvelopeCheck::Valid,
        fields: 0,
        token_length: 0,
    };
    let evidence = MetadataEvidence {
        reuse: MetadataReuse::Eligible,
        raw_decoding: EgressDecoding::Exact,
        raw_coverage: CoverageChange::Unchanged,
        conversion: ConversionEvidence::Absent,
        declared_change: CoverageChange::Unchanged,
        claim: ProtectionClaim::Unclaimed,
        layout: 0,
    };

    let _bad_carrier = OpaqueCarrier {
        header,
        payload: CarrierBody::Absent,
        evidence,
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
