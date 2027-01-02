// SPDX-License-Identifier: Apache-2.0
#![cfg(test)]

//! Zero-dependency exact-`Eq` BFS model checker driving `UStreamerKernel`
//! directly across both:
//! 1. Single-route `OverflowStrategy::Oldest` concurrent-submit eviction checks
//!    verifying that an in-flight ordinal marked invoked via
//!    `UStreamerKernel::start_submit` cannot be evicted before `finish_submit`.
//! 2. A two-hop multi-leg relay model (`Bytes -> Slot -> Bytes`) with drop,
//!    duplicate, reorder, relay restart, retry retention, `AckLost` uncertain
//!    exposure, native slot/loan custody, and a bounded sliding replay window.

use core::hash::{Hash, Hasher};
use std::collections::{BTreeMap, HashSet, VecDeque};
use up_core::{
    EncodingId, LeaseEvidence, LoanAccessClass, RefusalCode, TopicAddress, UAttributesRef, UCode,
    UUri, UUID,
};
use up_streamer_core::{
    CarrierLeg, CoverageChange, ForwardError, ForwardReport, LoanAccess, MetadataEvidence,
    OpaqueCarrier, OverflowStrategy, PayloadPolicy, ProtectionClaim, QueueCapacity, QueuePolicy,
    RetryCodes, RetryPolicy, RouteAdmission, RouteDescriptor, RouteError, RouteLimits, RoutePath,
    SubmitFinish, SubmitStart, UStreamerKernel, ValidatedStreamerConfig,
};

const WALL_MS: u64 = 1_000;
const ROUTE_R0: u32 = 1;
const ROUTE_R1: u32 = 2;
const ROUTE_RETRIES: u8 = 1;
const ROUTE_CAPACITY: usize = 2;
const ROUTE_RETENTION: usize = 1;

const NUM_FRAMES: usize = 2;
const REPLAY_WINDOW_WIDTH: u8 = 2;
const REPLAY_WINDOW_MASK: u8 = (1u8 << REPLAY_WINDOW_WIDTH) - 1;

fn relay_topic() -> UUri {
    UUri::local(10, 1, 1, 0x8001).expect("concrete relay topic")
}

const fn frame_uuid(frame_id: u8) -> UUID {
    let ts_ms = WALL_MS.saturating_add(frame_id as u64);
    UUID::from_words((ts_ms << 16) | 0x7000, (1u64 << 63) | (frame_id as u64))
}

fn make_carrier(frame_id: u8) -> OpaqueCarrier {
    let source = relay_topic();
    let attrs =
        UAttributesRef::publish(frame_uuid(frame_id), TopicAddress::new(&source).expect("t"))
            .expect("valid v7 id")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
    let lease = LeaseEvidence {
        payload_base: 64,
        payload_align: 64,
        extent: 8,
        initialized_len: 8,
        generation: 1,
        access_class: LoanAccessClass::Held,
    };
    let evidence = MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Claimed);
    OpaqueCarrier::from_ingress(&attrs, &source, Some(8), None, lease, evidence)
        .expect("valid OpaqueCarrier")
}

// ---------------------------------------------------------------------------
// Part 1: Single-route `OverflowStrategy::Oldest` in-flight eviction BFS
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Hash, Eq, PartialEq, Debug)]
enum EvictEvent {
    Take0,
    Start0,
    Take1,
    FinishSuccess0,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum EvictStage {
    Idle,
    Parked,
    Invoked,
}

struct EvictTraceState {
    stage: EvictStage,
    settled: Option<Result<SubmitFinish, RouteError>>,
    victim: Option<u64>,
    internal_fault: bool,
}

fn replay_eviction(schedule: &[EvictEvent]) -> EvictTraceState {
    let source = relay_topic();
    let codes = RetryCodes::new().including(UCode::Unavailable);
    let mut cfg = ValidatedStreamerConfig::<1, 2, 1, 0, 0>::new();
    cfg.add_route(RouteDescriptor {
        id: 1,
        source: source.clone(),
        path: RoutePath {
            ingress: CarrierLeg::Bytes,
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
            max_payload: 65_535,
            max_token: 1_024,
            envelope_fields: 12,
        },
        retry: RetryPolicy {
            retries: 1,
            transient: codes,
            eligible: codes,
        },
        queue: QueuePolicy {
            retention: 1,
            capacity: 2,
            overflow: OverflowStrategy::Oldest,
        },
        monitors: [],
    })
    .expect("valid route");
    let frame = make_carrier(0);
    let mut kernel = UStreamerKernel::new(cfg);

    let mut stage = EvictStage::Idle;
    let mut settled = None;
    let mut victim = None;

    for &ev in schedule {
        match ev {
            EvictEvent::Take0 => {
                assert!(matches!(
                    kernel.ingest(&frame, QueueCapacity::Full, Some(WALL_MS)),
                    RouteAdmission::Parked { ordinal: 0, .. }
                ));
                stage = EvictStage::Parked;
            }
            EvictEvent::Start0 => {
                assert!(matches!(
                    kernel.start_submit(1, 0, &frame, Some(WALL_MS)),
                    Ok(SubmitStart::Invoked { attempt: 0, .. })
                ));
                stage = EvictStage::Invoked;
            }
            EvictEvent::Take1 => match kernel.ingest(&frame, QueueCapacity::Full, Some(WALL_MS)) {
                RouteAdmission::Evicted { victim: v, .. } => {
                    victim = Some(v);
                    if stage == EvictStage::Parked {
                        stage = EvictStage::Idle;
                    }
                }
                RouteAdmission::Refused {
                    ordinal: 1,
                    cause: ForwardError::Full,
                    ..
                } => {
                    kernel.release(1, 1).expect("release refused ordinal 1");
                }
                RouteAdmission::Parked { ordinal: 1, .. } => {}
                other => panic!("unexpected admission during eviction BFS: {other:?}"),
            },
            EvictEvent::FinishSuccess0 => {
                settled =
                    Some(kernel.finish_submit(1, 0, &frame, ForwardReport::Success, Some(WALL_MS)));
                stage = EvictStage::Idle;
            }
        }
    }

    EvictTraceState {
        stage,
        settled,
        victim,
        internal_fault: kernel.has_internal_fault(1).expect("known route"),
    }
}

type EvictFailure = (
    Vec<EvictEvent>,
    Option<u64>,
    Option<Result<SubmitFinish, RouteError>>,
);

#[test]
fn oldest_eviction_bfs_never_evicts_inflight_ordinal() {
    let mut visited: HashSet<Vec<EvictEvent>> = HashSet::new();
    let mut queue: VecDeque<Vec<EvictEvent>> = VecDeque::new();
    let mut failing: Option<EvictFailure> = None;
    let mut saw_inflight_protected = false;

    visited.insert(Vec::new());
    queue.push_back(Vec::new());

    while let Some(prefix) = queue.pop_front() {
        let state = replay_eviction(&prefix);
        assert!(
            !state.internal_fault,
            "internal fault latched on prefix {prefix:?}"
        );
        if failing.is_none() && matches!(state.settled, Some(Err(_))) {
            failing = Some((prefix.clone(), state.victim, state.settled));
        }
        if prefix
            == [
                EvictEvent::Take0,
                EvictEvent::Start0,
                EvictEvent::Take1,
                EvictEvent::FinishSuccess0,
            ]
        {
            assert_eq!(
                state.victim, None,
                "in-flight ordinal 0 must not be evicted"
            );
            assert_eq!(state.settled, Some(Ok(SubmitFinish::Forwarded)));
            saw_inflight_protected = true;
        }

        let mut nexts = Vec::new();
        if prefix.is_empty() {
            nexts.push(EvictEvent::Take0);
        } else {
            if state.stage == EvictStage::Parked {
                nexts.push(EvictEvent::Start0);
            }
            if !prefix.contains(&EvictEvent::Take1) {
                nexts.push(EvictEvent::Take1);
            }
            if state.stage == EvictStage::Invoked {
                nexts.push(EvictEvent::FinishSuccess0);
            }
        }
        for act in nexts {
            let mut nxt = prefix.clone();
            nxt.push(act);
            if visited.insert(nxt.clone()) {
                queue.push_back(nxt);
            }
        }
    }

    assert!(
        saw_inflight_protected,
        "BFS must explore the in-flight race"
    );
    assert_eq!(
        failing, None,
        "exact-Eq eviction BFS found in-flight eviction failure: {failing:?}"
    );
}

// ---------------------------------------------------------------------------
// Part 2: Two-hop multi-leg exact-`Eq` BFS model checker
// ---------------------------------------------------------------------------

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
enum AdapterMode {
    Clean,
    PlantedReplayLoss,
    PlantedNativeLeak,
}

impl AdapterMode {
    const fn planted_replay_loss(self) -> bool {
        matches!(self, AdapterMode::PlantedReplayLoss)
    }

    const fn planted_native_leak(self) -> bool {
        matches!(self, AdapterMode::PlantedNativeLeak)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
enum SubmitReportKind {
    FailureUnavailable,
    AckLost,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
enum KernelOp {
    Ingest {
        frame_id: u8,
    },
    StartSubmit {
        ordinal: u64,
        frame_id: u8,
    },
    FinishSuccess {
        ordinal: u64,
        frame_id: u8,
    },
    FinishFailed {
        ordinal: u64,
        frame_id: u8,
        report: SubmitReportKind,
    },
    Release {
        ordinal: u64,
    },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
struct KernelSnapshot {
    occupied: u8,
    awaiting_release: u8,
    kernel_retained: u8,
    losses_failed: u8,
    losses_full: u8,
    unreserved: u8,
    internal_fault: bool,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum OpOutcome {
    IngestAdmitted { ordinal: u64 },
    IngestDeferred,
    IngestRefused { ordinal: u64 },
    SubmitInvoked { loan: Option<(u32, u64, u32)> },
    Forwarded,
    Retained,
    Discarded { discard_status: Option<UCode> },
    Released,
}

struct RealRelay {
    route_id: u32,
    kernel: UStreamerKernel<1, 2, 1, 0, 0>,
}

impl RealRelay {
    fn new(relay_idx: usize) -> Self {
        let (route_id, ingress, egress) = match relay_idx {
            0 => (ROUTE_R0, CarrierLeg::Bytes, CarrierLeg::Slot),
            1 => (ROUTE_R1, CarrierLeg::Slot, CarrierLeg::Bytes),
            _ => panic!("only two relays (0, 1) are defined"),
        };
        let transient = RetryCodes::new().including(UCode::Unavailable);
        let desc = RouteDescriptor {
            id: route_id,
            source: relay_topic(),
            path: RoutePath {
                ingress,
                egress,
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
                retries: ROUTE_RETRIES,
                transient,
                eligible: transient,
            },
            queue: QueuePolicy {
                retention: ROUTE_RETENTION,
                capacity: ROUTE_CAPACITY,
                overflow: OverflowStrategy::Oldest,
            },
            monitors: [],
        };
        let mut config = ValidatedStreamerConfig::<1, 2, 1, 0, 0>::new();
        config.add_route(desc).expect("valid route descriptor");
        Self {
            route_id,
            kernel: UStreamerKernel::new(config),
        }
    }

    fn apply(&mut self, op: KernelOp) -> OpOutcome {
        match op {
            KernelOp::Ingest { frame_id } => {
                let carrier = make_carrier(frame_id);
                match self
                    .kernel
                    .ingest(&carrier, QueueCapacity::Available, Some(WALL_MS))
                {
                    RouteAdmission::Admitted { route, ordinal, .. } => {
                        assert_eq!(route, self.route_id);
                        OpOutcome::IngestAdmitted { ordinal }
                    }
                    RouteAdmission::Deferred { route } => {
                        assert_eq!(route, self.route_id);
                        OpOutcome::IngestDeferred
                    }
                    RouteAdmission::Refused { route, ordinal, .. } => {
                        assert_eq!(route, self.route_id);
                        OpOutcome::IngestRefused { ordinal }
                    }
                    other => panic!("unexpected RouteAdmission under Available: {other:?}"),
                }
            }
            KernelOp::StartSubmit { ordinal, frame_id } => {
                let carrier = make_carrier(frame_id);
                match self
                    .kernel
                    .start_submit(self.route_id, ordinal, &carrier, Some(WALL_MS))
                    .expect("live non-invoked ordinal starts cleanly")
                {
                    SubmitStart::Invoked { plan, .. } => {
                        let loan = plan.loan.map(|k| (k.route, k.ordinal, k.attempt));
                        OpOutcome::SubmitInvoked { loan }
                    }
                    SubmitStart::Discarded { cause } => {
                        panic!("unexpected discard at start_submit: {cause:?}");
                    }
                }
            }
            KernelOp::FinishSuccess { ordinal, frame_id } => {
                let carrier = make_carrier(frame_id);
                assert_eq!(
                    self.kernel.finish_submit(
                        self.route_id,
                        ordinal,
                        &carrier,
                        ForwardReport::Success,
                        Some(WALL_MS)
                    ),
                    Ok(SubmitFinish::Forwarded)
                );
                OpOutcome::Forwarded
            }
            KernelOp::FinishFailed {
                ordinal,
                frame_id,
                report,
            } => {
                let carrier = make_carrier(frame_id);
                let fwd_report = match report {
                    SubmitReportKind::FailureUnavailable => ForwardReport::Failure {
                        status: RefusalCode::UNAVAILABLE,
                    },
                    SubmitReportKind::AckLost => ForwardReport::AckLost,
                };
                match self
                    .kernel
                    .finish_submit(self.route_id, ordinal, &carrier, fwd_report, Some(WALL_MS))
                    .expect("invoked ordinal finishes cleanly")
                {
                    SubmitFinish::Retained => OpOutcome::Retained,
                    SubmitFinish::Discarded { cause } => {
                        let discard_status = match cause {
                            ForwardError::Failed { status }
                            | ForwardError::RetentionFull { status }
                            | ForwardError::GatedFailed { status } => Some(status.code()),
                            _ => None,
                        };
                        OpOutcome::Discarded { discard_status }
                    }
                    SubmitFinish::Forwarded => panic!("failed report cannot settle forwarded"),
                }
            }
            KernelOp::Release { ordinal } => {
                self.kernel
                    .release(self.route_id, ordinal)
                    .expect("discarded ordinal releases cleanly");
                OpOutcome::Released
            }
        }
    }

    fn snapshot(&self) -> KernelSnapshot {
        let losses = self.kernel.losses(self.route_id).expect("known route");
        let sample_failed = ForwardError::Failed {
            status: RefusalCode::UNKNOWN,
        };
        KernelSnapshot {
            occupied: u8::try_from(self.kernel.occupied(self.route_id).expect("known"))
                .expect("bounded occupied"),
            awaiting_release: u8::try_from(
                self.kernel.awaiting_release(self.route_id).expect("known"),
            )
            .expect("bounded awaiting_release"),
            kernel_retained: u8::try_from(self.kernel.retained(self.route_id).expect("known"))
                .expect("bounded retained"),
            losses_failed: u8::try_from(losses.count(sample_failed)).expect("bounded failed"),
            losses_full: u8::try_from(losses.count(ForwardError::Full)).expect("bounded full"),
            unreserved: u8::try_from(self.kernel.unreserved()).expect("bounded unreserved"),
            internal_fault: self
                .kernel
                .has_internal_fault(self.route_id)
                .expect("known"),
        }
    }
}

fn step_real_relay(
    relay_idx: usize,
    prior_ops: &[KernelOp],
    expected_prior: &KernelSnapshot,
    next_op: KernelOp,
) -> (OpOutcome, KernelSnapshot) {
    let mut relay = RealRelay::new(relay_idx);
    for &op in prior_ops {
        let _ = relay.apply(op);
    }
    let replayed = relay.snapshot();
    assert_eq!(
        &replayed, expected_prior,
        "canonical snapshot diverged from replayed UStreamerKernel on relay {relay_idx}"
    );
    let outcome = relay.apply(next_op);
    let post = relay.snapshot();
    (outcome, post)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
struct FaultBudgets {
    drops_left: u8,
    dups_left: u8,
    restarts_left: u8,
    transient_fails_left: u8,
    ack_lost_left: u8,
}

impl FaultBudgets {
    const fn default_bounded() -> Self {
        Self {
            drops_left: 1,
            dups_left: 1,
            restarts_left: 1,
            transient_fails_left: 1,
            ack_lost_left: 1,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum TicketStage {
    Preparing,
    Invoked,
    Parked,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
struct TicketState {
    ordinal: u8,
    frame_id: u8,
    stage: TicketStage,
    attempts: u8,
    ever_ack_lost: bool,
}

#[derive(Clone, Debug)]
struct RelayState {
    next_ordinal: u8,
    tickets: Vec<TicketState>,
    retained_order: Vec<u8>,
    kernel_discarded_ordinals: Vec<u8>,
    pending_releases: Vec<u8>,
    active_loans: Vec<(u8, u8)>,
    snapshot: KernelSnapshot,
    ack_lost_disposition_violated: bool,
    ack_lost_retransmit_violated: bool,
    kernel_ops: Vec<KernelOp>,
}

impl RelayState {
    fn empty() -> Self {
        Self {
            next_ordinal: 0,
            tickets: Vec::new(),
            retained_order: Vec::new(),
            kernel_discarded_ordinals: Vec::new(),
            pending_releases: Vec::new(),
            active_loans: Vec::new(),
            snapshot: KernelSnapshot {
                occupied: 0,
                awaiting_release: 0,
                kernel_retained: 0,
                losses_failed: 0,
                losses_full: 0,
                unreserved: 0,
                internal_fault: false,
            },
            ack_lost_disposition_violated: false,
            ack_lost_retransmit_violated: false,
            kernel_ops: Vec::new(),
        }
    }

    fn canonical_fields(&self) -> RelayCanonical<'_> {
        RelayCanonical {
            next_ordinal: self.next_ordinal,
            tickets: &self.tickets,
            retained_order: &self.retained_order,
            kernel_discarded_ordinals: &self.kernel_discarded_ordinals,
            pending_releases: &self.pending_releases,
            active_loans: &self.active_loans,
            snapshot: self.snapshot,
            ack_lost_disposition_violated: self.ack_lost_disposition_violated,
            ack_lost_retransmit_violated: self.ack_lost_retransmit_violated,
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
struct RelayCanonical<'a> {
    next_ordinal: u8,
    tickets: &'a [TicketState],
    retained_order: &'a [u8],
    kernel_discarded_ordinals: &'a [u8],
    pending_releases: &'a [u8],
    active_loans: &'a [(u8, u8)],
    snapshot: KernelSnapshot,
    ack_lost_disposition_violated: bool,
    ack_lost_retransmit_violated: bool,
}

impl PartialEq for RelayState {
    fn eq(&self, other: &Self) -> bool {
        self.canonical_fields() == other.canonical_fields()
    }
}

impl Eq for RelayState {}

impl Hash for RelayState {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.canonical_fields().hash(state);
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
struct LinkBag {
    counts: [u8; NUM_FRAMES],
}

impl LinkBag {
    const fn empty() -> Self {
        Self {
            counts: [0; NUM_FRAMES],
        }
    }

    fn add(&mut self, frame_id: u8) {
        let idx = usize::from(frame_id.saturating_sub(1));
        if let Some(cell) = self.counts.get_mut(idx) {
            *cell = cell.saturating_add(1);
        }
    }

    fn remove_one(&mut self, frame_id: u8) -> bool {
        let idx = usize::from(frame_id.saturating_sub(1));
        match self.counts.get_mut(idx) {
            Some(cell) if *cell > 0 => {
                *cell = cell.saturating_sub(1);
                true
            }
            _ => false,
        }
    }

    fn count(&self, frame_id: u8) -> u8 {
        let idx = usize::from(frame_id.saturating_sub(1));
        self.counts.get(idx).copied().unwrap_or(0)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
enum ReplayVerdict {
    AcceptedInOrder,
    AcceptedOutOfOrder,
    RejectedBelowFloor,
    RejectedOutside,
    RejectedDuplicate,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
struct ReceiverState {
    floor: u8,
    high: u8,
    seen_mask: u8,
    evicted_holes: u8,
    app_delivered: [u8; NUM_FRAMES],
    ooo_filled: bool,
    dup_rejected: bool,
}

impl ReceiverState {
    const fn established() -> Self {
        Self {
            floor: 0,
            high: 0,
            seen_mask: 1,
            evicted_holes: 0,
            app_delivered: [0; NUM_FRAMES],
            ooo_filled: false,
            dup_rejected: false,
        }
    }

    fn lose_replay_window(&mut self) {
        self.floor = 0;
        self.high = 0;
        self.seen_mask = 1;
    }

    fn judge_and_deliver(&mut self, c: u8) -> ReplayVerdict {
        if c < self.floor {
            return ReplayVerdict::RejectedBelowFloor;
        }
        if c > self.high {
            let shift = c.saturating_sub(self.high);
            for bit in 0..REPLAY_WINDOW_WIDTH {
                let is_seen = (self.seen_mask & (1u8 << bit)) != 0;
                let counter_exists = self.high >= self.floor.saturating_add(bit);
                if counter_exists && !is_seen && bit.saturating_add(shift) >= REPLAY_WINDOW_WIDTH {
                    self.evicted_holes = self.evicted_holes.saturating_add(1);
                }
            }
            if shift >= REPLAY_WINDOW_WIDTH {
                self.seen_mask = 1;
            } else {
                self.seen_mask = ((self.seen_mask << shift) | 1) & REPLAY_WINDOW_MASK;
            }
            self.high = c;
            if let Some(cell) = self.app_delivered.get_mut(usize::from(c.saturating_sub(1))) {
                *cell = cell.saturating_add(1);
            }
            ReplayVerdict::AcceptedInOrder
        } else {
            let delta = self.high.saturating_sub(c);
            if delta >= REPLAY_WINDOW_WIDTH {
                ReplayVerdict::RejectedOutside
            } else if (self.seen_mask & (1u8 << delta)) != 0 {
                self.dup_rejected = true;
                ReplayVerdict::RejectedDuplicate
            } else {
                self.seen_mask |= 1u8 << delta;
                self.ooo_filled = true;
                if let Some(cell) = self.app_delivered.get_mut(usize::from(c.saturating_sub(1))) {
                    *cell = cell.saturating_add(1);
                }
                ReplayVerdict::AcceptedOutOfOrder
            }
        }
    }
}

const WIT_FLAG_RETRY: u8 = 1 << 0;
const WIT_FLAG_ACK_LOST: u8 = 1 << 1;
const WIT_FLAG_RELEASE: u8 = 1 << 2;
const WIT_FLAG_RESTART: u8 = 1 << 3;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct NetworkState {
    sender_next: u8,
    relays: [RelayState; 2],
    links: [LinkBag; 2],
    receiver: ReceiverState,
    budgets: FaultBudgets,
    witness_flags: u8,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
enum FinishOutcome {
    Success,
    FailureUnavailable,
    AckLost,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
enum NetworkAction {
    SendAndIngestR0(u8),
    Relay1Ingest(u8),
    RelayStartSubmit {
        relay: u8,
        ordinal: u8,
    },
    RelayFinishSubmit {
        relay: u8,
        ordinal: u8,
        outcome: FinishOutcome,
    },
    RelayRelease {
        relay: u8,
        ordinal: u8,
    },
    LinkDrop {
        link: u8,
        frame_id: u8,
    },
    LinkDup {
        link: u8,
        frame_id: u8,
    },
    RelayRestart {
        relay: u8,
    },
    ReceiverDeliver(u8),
}

const PROP_KERNEL_CONSISTENCY: &str = "inv_kernel_consistency";
const PROP_ACK_LOST_UNKNOWN_NO_RETAIN: &str = "inv_ack_lost_maps_to_unknown_no_retain";
const PROP_NO_ACK_LOST_RETRANSMIT: &str = "inv_no_ack_lost_retransmit";
const PROP_NO_DUPLICATE_APP_DELIVERY: &str = "inv_no_duplicate_app_delivery";
const PROP_NO_NATIVE_LEAK: &str = "inv_no_native_leak";

const WIT_E2E_ALL_DELIVERED: &str = "wit_e2e_all_delivered";
const WIT_RETRY_RECOVERY: &str = "wit_retry_recovery_delivered";
const WIT_ACK_LOST_CLEAN_DELIVERY: &str = "wit_ack_lost_clean_delivery";
const WIT_REORDER_HOLE_FILL: &str = "wit_reorder_hole_fill";
const WIT_DUPLICATE_REJECTED: &str = "wit_duplicate_rejected";
const WIT_RELAY_RESTART_DELIVERY: &str = "wit_relay_restart_delivery";
const WIT_DROP_OTHER_DELIVERED: &str = "wit_drop_and_other_delivered";
const WIT_SLOT_RELEASE_COMPLETED: &str = "wit_slot_release_completed";

const ALL_SAFETY_PROPS: &[&str] = &[
    PROP_KERNEL_CONSISTENCY,
    PROP_ACK_LOST_UNKNOWN_NO_RETAIN,
    PROP_NO_ACK_LOST_RETRANSMIT,
    PROP_NO_DUPLICATE_APP_DELIVERY,
    PROP_NO_NATIVE_LEAK,
];

const ALL_WITNESS_PROPS: &[&str] = &[
    WIT_E2E_ALL_DELIVERED,
    WIT_RETRY_RECOVERY,
    WIT_ACK_LOST_CLEAN_DELIVERY,
    WIT_REORDER_HOLE_FILL,
    WIT_DUPLICATE_REJECTED,
    WIT_RELAY_RESTART_DELIVERY,
    WIT_DROP_OTHER_DELIVERED,
    WIT_SLOT_RELEASE_COMPLETED,
];

struct MultiLegStreamerModel {
    mode: AdapterMode,
    initial_budgets: FaultBudgets,
}

impl MultiLegStreamerModel {
    fn new(mode: AdapterMode) -> Self {
        Self {
            mode,
            initial_budgets: FaultBudgets::default_bounded(),
        }
    }

    fn check_kernel_consistency(&self, s: &NetworkState) -> bool {
        for r in &s.relays {
            if r.snapshot.internal_fault {
                return false;
            }
            let live_count = u8::try_from(r.tickets.len()).unwrap_or(u8::MAX);
            let disc_count = u8::try_from(r.kernel_discarded_ordinals.len()).unwrap_or(u8::MAX);
            let retained_count = u8::try_from(r.retained_order.len()).unwrap_or(u8::MAX);
            if r.snapshot.occupied != live_count.saturating_add(disc_count) {
                return false;
            }
            if r.snapshot.awaiting_release != disc_count {
                return false;
            }
            if r.snapshot.kernel_retained != retained_count {
                return false;
            }
            if usize::from(r.snapshot.occupied) > ROUTE_CAPACITY {
                return false;
            }
            if usize::from(r.snapshot.kernel_retained) > ROUTE_RETENTION {
                return false;
            }
        }
        true
    }

    fn check_ack_lost_maps_to_unknown_no_retain(&self, s: &NetworkState) -> bool {
        s.relays.iter().all(|r| !r.ack_lost_disposition_violated)
    }

    fn check_no_ack_lost_retransmit(&self, s: &NetworkState) -> bool {
        s.relays.iter().all(|r| !r.ack_lost_retransmit_violated)
    }

    fn check_no_duplicate_app_delivery(&self, s: &NetworkState) -> bool {
        s.receiver.app_delivered.iter().all(|&count| count <= 1)
    }

    fn check_no_native_leak(&self, s: &NetworkState) -> bool {
        for (relay_idx, r) in s.relays.iter().enumerate() {
            if r.kernel_discarded_ordinals != r.pending_releases {
                return false;
            }
            let mut expected_loans: Vec<(u8, u8)> = if relay_idx == 0 {
                r.tickets
                    .iter()
                    .filter(|t| t.stage == TicketStage::Invoked)
                    .map(|t| (t.ordinal, t.attempts.saturating_sub(1)))
                    .collect()
            } else {
                Vec::new()
            };
            expected_loans.sort_unstable();
            let mut actual_loans = r.active_loans.clone();
            actual_loans.sort_unstable();
            if actual_loans != expected_loans {
                return false;
            }
        }
        true
    }

    fn eval_predicate(&self, name: &str, s: &NetworkState) -> bool {
        match name {
            PROP_KERNEL_CONSISTENCY => self.check_kernel_consistency(s),
            PROP_ACK_LOST_UNKNOWN_NO_RETAIN => self.check_ack_lost_maps_to_unknown_no_retain(s),
            PROP_NO_ACK_LOST_RETRANSMIT => self.check_no_ack_lost_retransmit(s),
            PROP_NO_DUPLICATE_APP_DELIVERY => self.check_no_duplicate_app_delivery(s),
            PROP_NO_NATIVE_LEAK => self.check_no_native_leak(s),
            WIT_E2E_ALL_DELIVERED => s.receiver.app_delivered == [1, 1],
            WIT_RETRY_RECOVERY => {
                (s.witness_flags & WIT_FLAG_RETRY) != 0 && s.receiver.app_delivered.contains(&1)
            }
            WIT_ACK_LOST_CLEAN_DELIVERY => {
                (s.witness_flags & WIT_FLAG_ACK_LOST) != 0
                    && (s.witness_flags & WIT_FLAG_RELEASE) != 0
                    && s.budgets.restarts_left == self.initial_budgets.restarts_left
                    && s.receiver.app_delivered.contains(&1)
                    && s.relays
                        .iter()
                        .all(|r| r.snapshot.occupied == 0 && r.snapshot.awaiting_release == 0)
            }
            WIT_REORDER_HOLE_FILL => s.receiver.ooo_filled && s.receiver.app_delivered == [1, 1],
            WIT_DUPLICATE_REJECTED => {
                s.receiver.dup_rejected && self.check_no_duplicate_app_delivery(s)
            }
            WIT_RELAY_RESTART_DELIVERY => {
                s.budgets.restarts_left < self.initial_budgets.restarts_left
                    && (s.witness_flags & WIT_FLAG_RESTART) != 0
            }
            WIT_DROP_OTHER_DELIVERED => {
                s.budgets.drops_left < self.initial_budgets.drops_left
                    && s.budgets.dups_left == self.initial_budgets.dups_left
                    && s.receiver.app_delivered == [0, 1]
            }
            WIT_SLOT_RELEASE_COMPLETED => {
                (s.witness_flags & WIT_FLAG_RELEASE) != 0
                    && s.relays.iter().all(|r| r.snapshot.awaiting_release == 0)
            }
            other => panic!("unknown property predicate: {other}"),
        }
    }

    fn apply_ingest_to_relay(
        &self,
        relay: &mut RelayState,
        relay_idx: usize,
        frame_id: u8,
    ) -> bool {
        let op = KernelOp::Ingest { frame_id };
        let (outcome, post) = step_real_relay(relay_idx, &relay.kernel_ops, &relay.snapshot, op);
        match outcome {
            OpOutcome::IngestAdmitted { ordinal } => {
                let ord_u8 = u8::try_from(ordinal).expect("bounded ordinal fits u8");
                relay.next_ordinal = ord_u8.saturating_add(1);
                relay.tickets.push(TicketState {
                    ordinal: ord_u8,
                    frame_id,
                    stage: TicketStage::Preparing,
                    attempts: 0,
                    ever_ack_lost: false,
                });
                relay.snapshot = post;
                relay.kernel_ops.push(op);
                true
            }
            OpOutcome::IngestDeferred => false,
            OpOutcome::IngestRefused { ordinal } => {
                let ord_u8 = u8::try_from(ordinal).expect("bounded ordinal fits u8");
                relay.next_ordinal = ord_u8.saturating_add(1);
                relay.kernel_discarded_ordinals.push(ord_u8);
                relay.kernel_discarded_ordinals.sort_unstable();
                if !self.mode.planted_native_leak() {
                    relay.pending_releases.push(ord_u8);
                    relay.pending_releases.sort_unstable();
                }
                relay.snapshot = post;
                relay.kernel_ops.push(op);
                true
            }
            other => panic!("unexpected ingest outcome: {other:?}"),
        }
    }

    fn init_states(&self) -> Vec<NetworkState> {
        vec![NetworkState {
            sender_next: 1,
            relays: [RelayState::empty(), RelayState::empty()],
            links: [LinkBag::empty(), LinkBag::empty()],
            receiver: ReceiverState::established(),
            budgets: self.initial_budgets,
            witness_flags: 0,
        }]
    }

    fn actions(&self, state: &NetworkState, actions: &mut Vec<NetworkAction>) {
        let num_frames_u8 = u8::try_from(NUM_FRAMES).expect("small frame count");
        if usize::from(state.sender_next) <= NUM_FRAMES
            && usize::from(state.relays[0].snapshot.occupied) < ROUTE_CAPACITY
        {
            actions.push(NetworkAction::SendAndIngestR0(state.sender_next));
        }

        if usize::from(state.relays[1].snapshot.occupied) < ROUTE_CAPACITY {
            for frame_id in 1..=num_frames_u8 {
                if state.links[0].count(frame_id) > 0 {
                    actions.push(NetworkAction::Relay1Ingest(frame_id));
                }
            }
        }

        for relay_idx in 0..2u8 {
            let Some(r) = state.relays.get(usize::from(relay_idx)) else {
                continue;
            };
            let has_invoked = r.tickets.iter().any(|t| t.stage == TicketStage::Invoked);

            if !has_invoked {
                for t in &r.tickets {
                    if matches!(t.stage, TicketStage::Preparing | TicketStage::Parked) {
                        actions.push(NetworkAction::RelayStartSubmit {
                            relay: relay_idx,
                            ordinal: t.ordinal,
                        });
                    }
                }
            }

            for t in &r.tickets {
                if t.stage == TicketStage::Invoked {
                    actions.push(NetworkAction::RelayFinishSubmit {
                        relay: relay_idx,
                        ordinal: t.ordinal,
                        outcome: FinishOutcome::Success,
                    });
                    if state.budgets.transient_fails_left > 0 {
                        actions.push(NetworkAction::RelayFinishSubmit {
                            relay: relay_idx,
                            ordinal: t.ordinal,
                            outcome: FinishOutcome::FailureUnavailable,
                        });
                    }
                    if state.budgets.ack_lost_left > 0 {
                        actions.push(NetworkAction::RelayFinishSubmit {
                            relay: relay_idx,
                            ordinal: t.ordinal,
                            outcome: FinishOutcome::AckLost,
                        });
                    }
                }
            }

            for &ord in &r.pending_releases {
                actions.push(NetworkAction::RelayRelease {
                    relay: relay_idx,
                    ordinal: ord,
                });
            }
        }

        for frame_id in 1..=num_frames_u8 {
            if state.links[1].count(frame_id) > 0 {
                actions.push(NetworkAction::ReceiverDeliver(frame_id));
            }
        }

        for link_idx in 0..2u8 {
            let Some(link) = state.links.get(usize::from(link_idx)) else {
                continue;
            };
            for frame_id in 1..=num_frames_u8 {
                if link.count(frame_id) > 0 {
                    if state.budgets.drops_left > 0 {
                        actions.push(NetworkAction::LinkDrop {
                            link: link_idx,
                            frame_id,
                        });
                    }
                    if state.budgets.dups_left > 0 && link.count(frame_id) < 2 {
                        actions.push(NetworkAction::LinkDup {
                            link: link_idx,
                            frame_id,
                        });
                    }
                }
            }
        }

        if state.budgets.restarts_left > 0 && state.sender_next > 1 {
            for relay_idx in 0..2u8 {
                let Some(r) = state.relays.get(usize::from(relay_idx)) else {
                    continue;
                };
                let relay_touched = r.next_ordinal > 0 || !r.tickets.is_empty();
                let rx_has_state = state.receiver.high > 0;
                if relay_touched || rx_has_state {
                    actions.push(NetworkAction::RelayRestart { relay: relay_idx });
                }
            }
        }
    }

    fn next_state(&self, last_state: &NetworkState, action: NetworkAction) -> Option<NetworkState> {
        let mut next = last_state.clone();
        match action {
            NetworkAction::SendAndIngestR0(frame_id) => {
                if frame_id != next.sender_next || usize::from(frame_id) > NUM_FRAMES {
                    return None;
                }
                if !self.apply_ingest_to_relay(&mut next.relays[0], 0, frame_id) {
                    return None;
                }
                next.sender_next = next.sender_next.saturating_add(1);
                Some(next)
            }
            NetworkAction::Relay1Ingest(frame_id) => {
                if !next.links[0].remove_one(frame_id) {
                    return None;
                }
                if !self.apply_ingest_to_relay(&mut next.relays[1], 1, frame_id) {
                    return None;
                }
                Some(next)
            }
            NetworkAction::RelayStartSubmit { relay, ordinal } => {
                let r_idx = usize::from(relay);
                let r = next.relays.get_mut(r_idx)?;
                let pos = r.tickets.iter().position(|t| t.ordinal == ordinal)?;
                let ticket = *r.tickets.get(pos)?;
                if !matches!(ticket.stage, TicketStage::Preparing | TicketStage::Parked) {
                    return None;
                }
                let op = KernelOp::StartSubmit {
                    ordinal: u64::from(ordinal),
                    frame_id: ticket.frame_id,
                };
                let (outcome, post) = step_real_relay(r_idx, &r.kernel_ops, &r.snapshot, op);
                let OpOutcome::SubmitInvoked { loan } = outcome else {
                    panic!("unexpected StartSubmit outcome: {outcome:?}");
                };
                if let Some(t_mut) = r.tickets.get_mut(pos) {
                    if t_mut.ever_ack_lost {
                        r.ack_lost_retransmit_violated = true;
                    }
                    t_mut.stage = TicketStage::Invoked;
                    t_mut.attempts = t_mut.attempts.saturating_add(1);
                }
                if let Some((_route, ord_k, att_k)) = loan {
                    r.active_loans.push((
                        u8::try_from(ord_k).expect("u8"),
                        u8::try_from(att_k).expect("u8"),
                    ));
                    r.active_loans.sort_unstable();
                }
                r.snapshot = post;
                r.kernel_ops.push(op);
                Some(next)
            }
            NetworkAction::RelayFinishSubmit {
                relay,
                ordinal,
                outcome,
            } => {
                let r_idx = usize::from(relay);
                let (pos, ticket) = {
                    let r = next.relays.get(r_idx)?;
                    let pos = r.tickets.iter().position(|t| t.ordinal == ordinal)?;
                    let ticket = *r.tickets.get(pos)?;
                    (pos, ticket)
                };
                if ticket.stage != TicketStage::Invoked {
                    return None;
                }
                match outcome {
                    FinishOutcome::Success => {
                        let op = KernelOp::FinishSuccess {
                            ordinal: u64::from(ordinal),
                            frame_id: ticket.frame_id,
                        };
                        let r = next.relays.get_mut(r_idx)?;
                        let (res, post) = step_real_relay(r_idx, &r.kernel_ops, &r.snapshot, op);
                        assert_eq!(res, OpOutcome::Forwarded);
                        r.tickets.remove(pos);
                        r.retained_order.retain(|&o| o != ordinal);
                        r.active_loans.retain(|&(o, _)| o != ordinal);
                        r.snapshot = post;
                        r.kernel_ops.push(op);
                        if let Some(link) = next.links.get_mut(r_idx) {
                            link.add(ticket.frame_id);
                        }
                        if ticket.attempts > 1 && !ticket.ever_ack_lost {
                            next.witness_flags |= WIT_FLAG_RETRY;
                        }
                        Some(next)
                    }
                    FinishOutcome::FailureUnavailable | FinishOutcome::AckLost => {
                        let report_kind = match outcome {
                            FinishOutcome::FailureUnavailable => {
                                if next.budgets.transient_fails_left == 0 {
                                    return None;
                                }
                                next.budgets.transient_fails_left =
                                    next.budgets.transient_fails_left.saturating_sub(1);
                                SubmitReportKind::FailureUnavailable
                            }
                            FinishOutcome::AckLost => {
                                if next.budgets.ack_lost_left == 0 {
                                    return None;
                                }
                                next.budgets.ack_lost_left =
                                    next.budgets.ack_lost_left.saturating_sub(1);
                                if let Some(link) = next.links.get_mut(r_idx) {
                                    link.add(ticket.frame_id);
                                }
                                next.witness_flags |= WIT_FLAG_ACK_LOST;
                                SubmitReportKind::AckLost
                            }
                            FinishOutcome::Success => return None,
                        };
                        let op = KernelOp::FinishFailed {
                            ordinal: u64::from(ordinal),
                            frame_id: ticket.frame_id,
                            report: report_kind,
                        };
                        let r = next.relays.get_mut(r_idx)?;
                        let (res, post) = step_real_relay(r_idx, &r.kernel_ops, &r.snapshot, op);
                        match res {
                            OpOutcome::Retained => {
                                if outcome == FinishOutcome::AckLost {
                                    r.ack_lost_disposition_violated = true;
                                }
                                r.active_loans.retain(|&(o, _)| o != ordinal);
                                if let Some(t_mut) = r.tickets.get_mut(pos) {
                                    t_mut.stage = TicketStage::Parked;
                                    if outcome == FinishOutcome::AckLost {
                                        t_mut.ever_ack_lost = true;
                                    }
                                }
                                r.retained_order.retain(|&o| o != ordinal);
                                r.retained_order.push(ordinal);
                                r.snapshot = post;
                                r.kernel_ops.push(op);
                            }
                            OpOutcome::Discarded { discard_status } => {
                                if outcome == FinishOutcome::AckLost
                                    && discard_status != Some(UCode::Unknown)
                                {
                                    r.ack_lost_disposition_violated = true;
                                }
                                r.tickets.remove(pos);
                                r.retained_order.retain(|&o| o != ordinal);
                                r.kernel_discarded_ordinals.push(ordinal);
                                r.kernel_discarded_ordinals.sort_unstable();
                                if !self.mode.planted_native_leak() {
                                    r.active_loans.retain(|&(o, _)| o != ordinal);
                                    r.pending_releases.push(ordinal);
                                    r.pending_releases.sort_unstable();
                                }
                                r.snapshot = post;
                                r.kernel_ops.push(op);
                            }
                            other => panic!("unexpected FinishFailed outcome: {other:?}"),
                        }
                        Some(next)
                    }
                }
            }
            NetworkAction::RelayRelease { relay, ordinal } => {
                let r_idx = usize::from(relay);
                let r = next.relays.get_mut(r_idx)?;
                if !r.pending_releases.contains(&ordinal) {
                    return None;
                }
                let op = KernelOp::Release {
                    ordinal: u64::from(ordinal),
                };
                let (res, post) = step_real_relay(r_idx, &r.kernel_ops, &r.snapshot, op);
                assert_eq!(res, OpOutcome::Released);
                r.pending_releases.retain(|&o| o != ordinal);
                r.kernel_discarded_ordinals.retain(|&o| o != ordinal);
                r.snapshot = post;
                r.kernel_ops.push(op);
                next.witness_flags |= WIT_FLAG_RELEASE;
                Some(next)
            }
            NetworkAction::LinkDrop { link, frame_id } => {
                if next.budgets.drops_left == 0 {
                    return None;
                }
                if !next.links.get_mut(usize::from(link))?.remove_one(frame_id) {
                    return None;
                }
                next.budgets.drops_left = next.budgets.drops_left.saturating_sub(1);
                Some(next)
            }
            NetworkAction::LinkDup { link, frame_id } => {
                if next.budgets.dups_left == 0 {
                    return None;
                }
                let l = next.links.get_mut(usize::from(link))?;
                if l.count(frame_id) == 0 || l.count(frame_id) >= 2 {
                    return None;
                }
                l.add(frame_id);
                next.budgets.dups_left = next.budgets.dups_left.saturating_sub(1);
                Some(next)
            }
            NetworkAction::RelayRestart { relay } => {
                if next.budgets.restarts_left == 0 {
                    return None;
                }
                next.budgets.restarts_left = next.budgets.restarts_left.saturating_sub(1);
                let r_idx = usize::from(relay);
                let (prev_disp_viol, prev_retx_viol) = {
                    let prev = next.relays.get(r_idx)?;
                    (
                        prev.ack_lost_disposition_violated,
                        prev.ack_lost_retransmit_violated,
                    )
                };
                let mut fresh = RelayState::empty();
                fresh.ack_lost_disposition_violated = prev_disp_viol;
                fresh.ack_lost_retransmit_violated = prev_retx_viol;
                if let Some(slot) = next.relays.get_mut(r_idx) {
                    *slot = fresh;
                }
                if self.mode.planted_replay_loss() && relay == 1 {
                    next.receiver.lose_replay_window();
                }
                Some(next)
            }
            NetworkAction::ReceiverDeliver(frame_id) => {
                if !next.links[1].remove_one(frame_id) {
                    return None;
                }
                let verdict = next.receiver.judge_and_deliver(frame_id);
                if next.budgets.restarts_left < self.initial_budgets.restarts_left
                    && matches!(
                        verdict,
                        ReplayVerdict::AcceptedInOrder | ReplayVerdict::AcceptedOutOfOrder
                    )
                {
                    next.witness_flags |= WIT_FLAG_RESTART;
                }
                Some(next)
            }
        }
    }
}

struct BfsSummary {
    unique_states: usize,
    shortest_failures: BTreeMap<&'static str, Vec<NetworkAction>>,
    shortest_witnesses: BTreeMap<&'static str, Vec<NetworkAction>>,
}

fn reconstruct(
    parents: &[(Option<usize>, Option<NetworkAction>)],
    mut idx: usize,
) -> Vec<NetworkAction> {
    let mut trace = Vec::new();
    while let Some(&(Some(p), Some(act))) = parents.get(idx) {
        trace.push(act);
        idx = p;
    }
    trace.reverse();
    trace
}

fn exact_eq_bfs(model: &MultiLegStreamerModel) -> BfsSummary {
    let mut visited: HashSet<NetworkState> = HashSet::new();
    let mut parents: Vec<(Option<usize>, Option<NetworkAction>)> = Vec::new();
    let mut queue: VecDeque<(NetworkState, usize)> = VecDeque::new();
    let mut shortest_failures: BTreeMap<&'static str, Vec<NetworkAction>> = BTreeMap::new();
    let mut shortest_witnesses: BTreeMap<&'static str, Vec<NetworkAction>> = BTreeMap::new();
    let mut action_buf: Vec<NetworkAction> = Vec::new();

    for init in model.init_states() {
        if visited.insert(init.clone()) {
            let id = parents.len();
            parents.push((None, None));
            queue.push_back((init, id));
        }
    }

    while let Some((state, id)) = queue.pop_front() {
        for &prop in ALL_SAFETY_PROPS {
            if !shortest_failures.contains_key(prop) && !model.eval_predicate(prop, &state) {
                shortest_failures.insert(prop, reconstruct(&parents, id));
            }
        }
        for &wit in ALL_WITNESS_PROPS {
            if !shortest_witnesses.contains_key(wit) && model.eval_predicate(wit, &state) {
                shortest_witnesses.insert(wit, reconstruct(&parents, id));
            }
        }
        action_buf.clear();
        model.actions(&state, &mut action_buf);
        for act in action_buf.drain(..) {
            if let Some(next) = model.next_state(&state, act) {
                if visited.insert(next.clone()) {
                    let next_id = parents.len();
                    parents.push((Some(id), Some(act)));
                    queue.push_back((next, next_id));
                }
            }
        }
    }

    BfsSummary {
        unique_states: visited.len(),
        shortest_failures,
        shortest_witnesses,
    }
}

#[test]
fn multi_leg_exact_eq_bfs_satisfies_all_invariants_and_witnesses() {
    let model = MultiLegStreamerModel::new(AdapterMode::Clean);
    let summary = exact_eq_bfs(&model);
    assert!(summary.unique_states > 0);
    assert!(
        summary.shortest_failures.is_empty(),
        "clean multi-leg BFS violated invariants: {:?}",
        summary.shortest_failures
    );
    assert_eq!(
        summary.shortest_witnesses.len(),
        ALL_WITNESS_PROPS.len(),
        "all {} reachability witnesses must be hit; got {:?}",
        ALL_WITNESS_PROPS.len(),
        summary.shortest_witnesses.keys().collect::<Vec<_>>()
    );
}

#[test]
fn multi_leg_exact_eq_bfs_catches_planted_adapter_defects() {
    let replay_loss = exact_eq_bfs(&MultiLegStreamerModel::new(AdapterMode::PlantedReplayLoss));
    assert!(
        replay_loss
            .shortest_failures
            .contains_key(PROP_NO_DUPLICATE_APP_DELIVERY),
        "PlantedReplayLoss must violate {PROP_NO_DUPLICATE_APP_DELIVERY}"
    );

    let native_leak = exact_eq_bfs(&MultiLegStreamerModel::new(AdapterMode::PlantedNativeLeak));
    assert!(
        native_leak
            .shortest_failures
            .contains_key(PROP_NO_NATIVE_LEAK),
        "PlantedNativeLeak must violate {PROP_NO_NATIVE_LEAK}"
    );
}
