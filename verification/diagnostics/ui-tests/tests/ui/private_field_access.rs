// SPDX-License-Identifier: Apache-2.0
use up_core::{LeaseEvidence, LoanAccessClass, TopicAddress, UAttributesRef, UUri, UUID};
use up_streamer_core::{
    CarrierLeg, CoverageChange, ForwardQueue, ForwardRoute, LoanAccess, LossCounters,
    MetadataEvidence, OpaqueCarrier, OverflowStrategy, PayloadPolicy, ProtectionClaim, QueuePolicy,
    RetryCodes, RetryPolicy, ReverseReservation, RouteDescriptor, RouteLimits, RoutePath,
    UStreamerKernel, ValidatedStreamerConfig, WorkerWatchdog,
};

fn mutate_private_fields() {
    let source = UUri::local(10, 1, 1, 0x8001).unwrap();
    let id = UUID::from_words((1000 << 16) | 0x7000, 1 << 63);
    let attrs = UAttributesRef::publish(id, TopicAddress::new(&source).unwrap())
        .unwrap()
        .with_ttl(50);
    let lease = LeaseEvidence {
        payload_base: 0,
        payload_align: 64,
        extent: 0,
        initialized_len: 0,
        generation: 0,
        access_class: LoanAccessClass::Held,
    };
    let mut evidence =
        MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed);
    evidence.layout = 7;

    let mut carrier =
        OpaqueCarrier::from_ingress(&attrs, &source, None, None, lease, evidence).unwrap();
    let _ = &mut carrier.header;

    let mut codes = RetryCodes::new();
    codes.members = u32::MAX;

    let mut route = ForwardRoute::new(RouteDescriptor::<2, 1> {
        id: 1,
        source,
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
        monitors: [Some(7), None],
    })
    .unwrap();
    route.descriptor.monitors = [None, Some(7)];

    let mut reverse = ReverseReservation::vacant();
    reverse.holder = Some(0);

    let mut queue = ForwardQueue::<2>::new(1).unwrap();
    queue.held = 2;
    queue.bound = 10;

    let mut losses = LossCounters::new(Some(6));
    losses.filter = Some(7);

    let mut watchdog = WorkerWatchdog::new([1, 2]);
    watchdog.budgets[0] = 99;
    watchdog.spent[0] = 0;

    let config = ValidatedStreamerConfig::<1, 2, 1, 2, 1>::new();
    let _ = &config.table;

    let kernel = UStreamerKernel::new(config);
    let _ = (&kernel.table, &kernel.unreserved);
}

fn main() {
    mutate_private_fields();
}
