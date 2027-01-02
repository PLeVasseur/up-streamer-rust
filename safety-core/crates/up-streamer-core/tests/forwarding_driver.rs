// SPDX-License-Identifier: Apache-2.0
#![cfg(test)]

//! End-to-end safety forwarding driver tests over two `up_core::Loopback`
//! ends covering `Held` and `SourceAccess` routes, raw encoded metadata
//! preservation, forwarded-length vs loan-capacity separation, uncertain
//! commit exposure handling, `OverflowStrategy::Oldest` with in-flight submit,
//! and strict zero-slot-leak invariants across every exit path.

use up_core::frame::{AdmissionPath, DrainMark, TransportOrigin};
use up_core::lease::{LeaseError, RxLease, TxReservation};
use up_core::loopback::Loopback;
use up_core::{
    CommitExposure, DrainProfile, EncodingId, FrameMetaRef, LeaseEvidence, LoanAccessClass,
    RefusalCode, ReleaseOutcome, RouteDirection, RouteHandle, RouteSetup, RouteSpec, Rx,
    TopicAddress, Tx, UAttributesRef, UCode, UStatusCode, UUri, WireFormatId, UUID,
};
use up_streamer_core::{
    CarrierLeg, CoverageChange, DrainError, DrainSummary, DriverError, ForwardDriver, ForwardError,
    ForwardReport, ForwardStep, ForwardingBinding, LeaseOp, LoanAccess, MetadataEvidence,
    MetadataSource, NativeIdentity, OpaqueCarrier, OverflowStrategy, PayloadPolicy,
    ProtectionClaim, QueueCapacity, QueuePolicy, ReleaseFailure, RetryCodes, RetryPolicy,
    RouteAdmission, RouteClosure, RouteDescriptor, RouteLimits, RoutePath, StepFault, StepOutcome,
    SubmitFinish, SubmitStart, UStreamerKernel, ValidatedStreamerConfig,
};

const SLOTS: usize = 4;
const MTU: usize = 64;
const TOKEN_CAP: usize = 32;
const TRACE_CAP: usize = 64;

type Bus = Loopback<SLOTS, MTU, TOKEN_CAP, TRACE_CAP>;
type Kernel = UStreamerKernel<2, 8, 4, 1, 2>;
type Config = ValidatedStreamerConfig<2, 8, 4, 1, 2>;

const ROUTE_ID: u32 = 1;
const WALL_MS: u64 = 1_000;
const CREATED_MS: u64 = 1_000;
const WIRE_FMT: WireFormatId = WireFormatId(1);

fn topic(service: u16) -> UUri {
    UUri::local(service, 1, 1, 0x8001).expect("concrete topic")
}

fn uuid_at(ms: u64, seq: u64) -> UUID {
    UUID::from_words((ms << 16) | 0x7000, (1u64 << 63) | seq)
}

fn make_descriptor(
    source: UUri,
    loan_access: LoanAccess,
    max_payload: u64,
    retries: u8,
    overflow: OverflowStrategy,
) -> RouteDescriptor<1, 2> {
    let transient = RetryCodes::new().including(UCode::Unavailable);
    let native = Some(NativeIdentity {
        name: 42,
        encoding: 1,
        alignment: 64,
    });
    RouteDescriptor {
        id: ROUTE_ID,
        source,
        path: RoutePath {
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: native,
            egress_native: native,
            loan_access,
            output_layout: 0,
        },
        payload: PayloadPolicy {
            declared_native: native,
            encoding_filter: None,
        },
        limits: RouteLimits {
            max_payload,
            max_token: 32,
            envelope_fields: 12,
        },
        retry: RetryPolicy {
            retries,
            transient,
            eligible: transient,
        },
        queue: QueuePolicy {
            retention: 2,
            capacity: 4,
            overflow,
        },
        monitors: [Some(7)],
    }
}

fn make_kernel(desc: RouteDescriptor<1, 2>) -> Kernel {
    let mut cfg = Config::new();
    cfg.add_route(desc).expect("valid route");
    UStreamerKernel::new(cfg)
}

fn setup_bus_route(
    bus: &mut Bus,
    source: &UUri,
    path: AdmissionPath,
    max_payload_len: u32,
) -> RouteHandle {
    let setup = RouteSetup::new(path, RouteDirection::Bidirectional, 64, max_payload_len)
        .expect("valid setup");
    bus.prepare_tx(RouteSpec::new(source, None, WIRE_FMT), setup)
        .expect("route prepared")
}

struct IngressFrame<'a> {
    source: &'a UUri,
    id: UUID,
    ttl_ms: u32,
    reserve_len: Option<usize>,
    payload: Option<&'a [u8]>,
    encoded_meta: Option<&'a [u8]>,
}

fn enqueue_on_ingress(bus: &mut Bus, route: RouteHandle, frame: IngressFrame<'_>) {
    let mut attrs =
        UAttributesRef::publish(frame.id, TopicAddress::new(frame.source).expect("topic"))
            .expect("valid id")
            .with_ttl(frame.ttl_ms);
    if frame.reserve_len.is_some() {
        attrs = attrs.with_encoding(EncodingId(1));
    }
    let meta = FrameMetaRef::for_len(&attrs, frame.reserve_len, WIRE_FMT).expect("valid meta");
    let tx = bus
        .reserve(route, &meta, frame.encoded_meta)
        .expect("ingress reserve");
    let written = match frame.payload {
        None => None,
        Some(bytes) => {
            let slot = bus.slot_mut(&tx).expect("slot_mut");
            slot.get_mut(..bytes.len())
                .expect("slot capacity")
                .copy_from_slice(bytes);
            Some(u32::try_from(bytes.len()).expect("u32 len"))
        }
    };
    bus.commit(tx, written).expect("ingress commit");
}

fn assert_no_slot_leaks(ingress: &Bus, egress: &Bus, kernel: &Kernel) {
    assert_eq!(
        ingress.free_slots(),
        SLOTS,
        "ingress slots leaked: free={} expected={SLOTS}",
        ingress.free_slots()
    );
    assert_eq!(
        egress.free_slots(),
        SLOTS,
        "egress slots leaked: free={} expected={SLOTS}",
        egress.free_slots()
    );
    assert!(
        ingress.verify_free_slots_wiped(),
        "ingress free slots must be wiped"
    );
    assert!(
        egress.verify_free_slots_wiped(),
        "egress free slots must be wiped"
    );
    assert_eq!(
        kernel.occupied(ROUTE_ID),
        Ok(0),
        "kernel route leaked occupied forward slots"
    );
    assert_eq!(
        kernel.awaiting_release(ROUTE_ID),
        Ok(0),
        "kernel route leaked slots awaiting release"
    );
    assert_eq!(
        kernel.has_internal_fault(ROUTE_ID),
        Ok(false),
        "kernel latched internal fault"
    );
}

#[derive(Copy, Clone)]
enum ReleaseBehavior {
    PassThrough,
    FailConsumed {
        skip: usize,
        code: UStatusCode,
        release_inner: bool,
    },
    ReturnForeignToken {
        code: UStatusCode,
    },
}

/// Counting `Rx` wrapper using `core::cell::Cell` (safe `#![forbid(unsafe_code)]`)
/// to assert exact call counts on `&self` trait methods (`payload`, `copy_payload_into`)
/// and inject poll/copy/release faults.
struct CountingRx<'a> {
    inner: &'a mut Bus,
    forbid_payload: bool,
    payload_calls: core::cell::Cell<usize>,
    copy_calls: core::cell::Cell<usize>,
    meta_calls: core::cell::Cell<usize>,
    metadata_bytes_calls: core::cell::Cell<usize>,
    poll_calls: usize,
    release_calls: usize,
    fail_poll_after: Option<(usize, UStatusCode)>,
    fail_meta_after: Option<(usize, UStatusCode)>,
    fail_metadata_bytes_after: Option<(usize, UStatusCode)>,
    fail_payload: Option<UStatusCode>,
    fail_copy: Option<UStatusCode>,
    release_behavior: ReleaseBehavior,
    override_initialized: Option<u32>,
    override_payload_base: Option<usize>,
}

impl<'a> CountingRx<'a> {
    fn new(inner: &'a mut Bus, forbid_payload: bool) -> Self {
        Self {
            inner,
            forbid_payload,
            payload_calls: core::cell::Cell::new(0),
            copy_calls: core::cell::Cell::new(0),
            meta_calls: core::cell::Cell::new(0),
            metadata_bytes_calls: core::cell::Cell::new(0),
            poll_calls: 0,
            release_calls: 0,
            fail_poll_after: None,
            fail_meta_after: None,
            fail_metadata_bytes_after: None,
            fail_payload: None,
            fail_copy: None,
            release_behavior: ReleaseBehavior::PassThrough,
            override_initialized: None,
            override_payload_base: None,
        }
    }
}

impl Rx for CountingRx<'_> {
    fn prepare_rx(
        &mut self,
        spec: RouteSpec<'_>,
        setup: RouteSetup,
    ) -> Result<RouteHandle, UStatusCode> {
        self.inner.prepare_rx(spec, setup)
    }

    fn retire_rx(&mut self, route: RouteHandle) -> Result<(), UStatusCode> {
        self.inner.retire_rx(route)
    }

    fn drain_profile(&self, route: RouteHandle) -> Result<DrainProfile, UStatusCode> {
        self.inner.drain_profile(route)
    }

    fn drain_mark(&self) -> DrainMark {
        self.inner.drain_mark()
    }

    fn poll(
        &mut self,
        route: RouteHandle,
        mark: DrainMark,
    ) -> Result<Option<RxLease>, UStatusCode> {
        if let Some((after, code)) = self.fail_poll_after {
            if self.poll_calls >= after {
                self.poll_calls = self.poll_calls.saturating_add(1);
                return Err(code);
            }
        }
        self.poll_calls = self.poll_calls.saturating_add(1);
        self.inner.poll(route, mark)
    }

    fn meta(&self, lease: &RxLease) -> Result<FrameMetaRef<'_>, UStatusCode> {
        let count = self.meta_calls.get();
        self.meta_calls.set(count.saturating_add(1));
        if let Some((after, code)) = self.fail_meta_after {
            if count >= after {
                return Err(code);
            }
        }
        self.inner.meta(lease)
    }

    fn metadata_bytes(&self, lease: &RxLease) -> Result<Option<&[u8]>, UStatusCode> {
        let count = self.metadata_bytes_calls.get();
        self.metadata_bytes_calls.set(count.saturating_add(1));
        if let Some((after, code)) = self.fail_metadata_bytes_after {
            if count >= after {
                return Err(code);
            }
        }
        self.inner.metadata_bytes(lease)
    }

    fn lease_evidence(&self, lease: &RxLease) -> Result<LeaseEvidence, UStatusCode> {
        let mut ev = self.inner.lease_evidence(lease)?;
        if let Some(init) = self.override_initialized {
            ev.initialized_len = init;
        }
        if let Some(base) = self.override_payload_base {
            ev.payload_base = base;
        }
        Ok(ev)
    }

    fn payload(&self, lease: &RxLease) -> Result<Option<&[u8]>, UStatusCode> {
        self.payload_calls
            .set(self.payload_calls.get().saturating_add(1));
        assert!(
            !self.forbid_payload,
            "Rx::payload() must NEVER be called on a SourceAccess route"
        );
        if let Some(code) = self.fail_payload {
            return Err(code);
        }
        self.inner.payload(lease)
    }

    fn copy_payload_into(
        &self,
        lease: &RxLease,
        dst: &mut [u8],
    ) -> Result<Option<usize>, UStatusCode> {
        self.copy_calls.set(self.copy_calls.get().saturating_add(1));
        if let Some(code) = self.fail_copy {
            return Err(code);
        }
        self.inner.copy_payload_into(lease, dst)
    }

    fn release(&mut self, lease: RxLease) -> Result<ReleaseOutcome, LeaseError<RxLease>> {
        self.release_calls = self.release_calls.saturating_add(1);
        match self.release_behavior {
            ReleaseBehavior::PassThrough => self.inner.release(lease),
            ReleaseBehavior::FailConsumed {
                ref mut skip,
                code,
                release_inner,
            } => {
                if *skip > 0 {
                    *skip = skip.saturating_sub(1);
                    self.inner.release(lease)
                } else {
                    if release_inner {
                        let _ = self.inner.release(lease);
                    }
                    Err(LeaseError::consumed(code))
                }
            }
            ReleaseBehavior::ReturnForeignToken { code } => Err(LeaseError::returned(code, lease)),
        }
    }
}

#[derive(Copy, Clone)]
enum CommitBehavior {
    PassThrough,
    UncertainOnce(UStatusCode),
    FailNotExposedFirstN { remaining: usize, code: UStatusCode },
    ReturnForeignToken(UStatusCode),
}

#[derive(Copy, Clone)]
enum AbortBehavior {
    PassThrough,
    FailConsumed {
        code: UStatusCode,
        abort_inner: bool,
    },
    FailUncertain {
        code: UStatusCode,
        abort_inner: bool,
    },
    ReturnForeignToken(UStatusCode),
}

/// Fault-injecting and observation wrapper over `Tx`.
struct FaultTx<'a> {
    inner: &'a mut Bus,
    behavior: CommitBehavior,
    abort_behavior: AbortBehavior,
    reserve_calls: usize,
    commit_calls: usize,
    abort_calls: usize,
    last_reserved_len: Option<Option<u32>>,
    last_committed_len: Option<Option<u32>>,
}

impl<'a> FaultTx<'a> {
    fn new(inner: &'a mut Bus, behavior: CommitBehavior) -> Self {
        Self {
            inner,
            behavior,
            abort_behavior: AbortBehavior::PassThrough,
            reserve_calls: 0,
            commit_calls: 0,
            abort_calls: 0,
            last_reserved_len: None,
            last_committed_len: None,
        }
    }
}

impl Tx for FaultTx<'_> {
    fn prepare_tx(
        &mut self,
        spec: RouteSpec<'_>,
        setup: RouteSetup,
    ) -> Result<RouteHandle, UStatusCode> {
        self.inner.prepare_tx(spec, setup)
    }

    fn retire_tx(&mut self, route: RouteHandle) -> Result<(), UStatusCode> {
        self.inner.retire_tx(route)
    }

    fn reserve(
        &mut self,
        route: RouteHandle,
        meta: &FrameMetaRef<'_>,
        encoded_meta: Option<&[u8]>,
    ) -> Result<TxReservation, UStatusCode> {
        self.reserve_calls = self.reserve_calls.saturating_add(1);
        self.last_reserved_len = Some(meta.payload_len());
        self.inner.reserve(route, meta, encoded_meta)
    }

    fn slot_mut(&mut self, reservation: &TxReservation) -> Result<&mut [u8], UStatusCode> {
        self.inner.slot_mut(reservation)
    }

    fn commit(
        &mut self,
        reservation: TxReservation,
        written: Option<u32>,
    ) -> Result<(), LeaseError<TxReservation>> {
        self.commit_calls = self.commit_calls.saturating_add(1);
        self.last_committed_len = Some(written);
        match self.behavior {
            CommitBehavior::PassThrough => self.inner.commit(reservation, written),
            CommitBehavior::UncertainOnce(code) => {
                // Release underlying loopback slot so zero-leak check verifies
                // driver + transport cleanup cleanly.
                let _ = self.inner.abort(reservation);
                Err(LeaseError::uncertain(code))
            }
            CommitBehavior::FailNotExposedFirstN {
                ref mut remaining,
                code,
            } => {
                if *remaining > 0 {
                    *remaining = remaining.saturating_sub(1);
                    let _ = self.inner.abort(reservation);
                    Err(LeaseError::consumed(code))
                } else {
                    self.inner.commit(reservation, written)
                }
            }
            CommitBehavior::ReturnForeignToken(code) => {
                Err(LeaseError::returned(code, reservation))
            }
        }
    }

    fn abort(&mut self, reservation: TxReservation) -> Result<(), LeaseError<TxReservation>> {
        self.abort_calls = self.abort_calls.saturating_add(1);
        match self.abort_behavior {
            AbortBehavior::PassThrough => self.inner.abort(reservation),
            AbortBehavior::FailConsumed { code, abort_inner } => {
                if abort_inner {
                    let _ = self.inner.abort(reservation);
                }
                Err(LeaseError::consumed(code))
            }
            AbortBehavior::FailUncertain { code, abort_inner } => {
                if abort_inner {
                    let _ = self.inner.abort(reservation);
                }
                Err(LeaseError::uncertain(code))
            }
            AbortBehavior::ReturnForeignToken(code) => Err(LeaseError::returned(code, reservation)),
        }
    }
}

#[test]
fn held_route_copies_once_preserves_raw_metadata_and_leaks_zero_slots() {
    let src = topic(0x10A);
    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    let in_handle = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let mut kernel = make_kernel(make_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        1,
        OverflowStrategy::Oldest,
    ));

    let raw_meta = b"\x08\x01\x12\x04meta-bytes-preserved";
    let payload = b"held-payload-bytes";
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 1),
            ttl_ms: 50,
            reserve_len: Some(payload.len()),
            payload: Some(payload),
            encoded_meta: Some(raw_meta),
        },
    );

    let binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in_handle,
        egress: out_handle,
        metadata: MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Claimed),
        native_representation: None,
    };

    let mark = ingress.drain_mark();
    let (payload_calls, copy_calls, step) = {
        let mut rx = CountingRx::new(&mut ingress, false);
        let mut driver = ForwardDriver::new(&mut kernel, &mut rx, &mut egress);
        let step = driver
            .forward_one(binding, mark, Some(WALL_MS))
            .expect("driver step");
        (rx.payload_calls.get(), rx.copy_calls.get(), step)
    };

    assert_eq!(payload_calls, 1, "Held route must read payload() once");
    assert_eq!(
        copy_calls, 0,
        "Held route uses direct payload() single copy"
    );
    assert!(matches!(
        step,
        ForwardStep::Forwarded {
            route: ROUTE_ID,
            ordinal: 0,
            attempts: 1,
            payload_bytes: Some(18),
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
            placement,
        } if placement.metadata == MetadataSource::Reused && placement.copies == 1
    ));

    // Read forwarded frame from egress and confirm exact bytes and raw metadata.
    let out_mark = egress.drain_mark();
    let rx_lease = egress
        .poll(out_handle, out_mark)
        .expect("egress poll")
        .expect("forwarded frame ready");
    assert_eq!(egress.payload(&rx_lease), Ok(Some(&payload[..])));
    assert_eq!(egress.metadata_bytes(&rx_lease), Ok(Some(&raw_meta[..])));
    assert_eq!(
        egress.release(rx_lease),
        Ok(ReleaseOutcome::ExclusiveScrubbed)
    );

    assert_no_slot_leaks(&ingress, &egress, &kernel);
}

#[test]
fn source_access_route_uses_copy_payload_into_and_never_calls_payload() {
    let src = topic(0x10B);
    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    let in_handle = setup_bus_route(
        &mut ingress,
        &src,
        AdmissionPath::SnapshotUntrustedWriter,
        64,
    );
    let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let mut kernel = make_kernel(make_descriptor(
        src.clone(),
        LoanAccess::SourceAccess,
        64,
        1,
        OverflowStrategy::Oldest,
    ));

    let raw_meta = b"source-access-raw-meta";
    let payload = b"source-access-payload!";
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 2),
            ttl_ms: 50,
            reserve_len: Some(payload.len()),
            payload: Some(payload),
            encoded_meta: Some(raw_meta),
        },
    );

    let binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in_handle,
        egress: out_handle,
        metadata: MetadataEvidence::reused(
            0,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: Some(42),
    };

    let mark = ingress.drain_mark();
    let (payload_calls, copy_calls, step) = {
        let mut rx = CountingRx::new(&mut ingress, true);
        let mut driver = ForwardDriver::new(&mut kernel, &mut rx, &mut egress);
        let step = driver
            .forward_one(binding, mark, Some(WALL_MS))
            .expect("driver step");
        (rx.payload_calls.get(), rx.copy_calls.get(), step)
    };

    assert_eq!(payload_calls, 0, "payload() must never run on SourceAccess");
    assert_eq!(
        copy_calls, 1,
        "copy_payload_into() must run exactly once on SourceAccess"
    );
    assert!(matches!(
        step,
        ForwardStep::Forwarded {
            route: ROUTE_ID,
            ordinal: 0,
            attempts: 1,
            payload_bytes: Some(22),
            placement,
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
        } if placement.read_access == Some(LoanAccess::SourceAccess) && placement.copies == 1
    ));

    let out_mark = egress.drain_mark();
    let rx_lease = egress
        .poll(out_handle, out_mark)
        .expect("egress poll")
        .expect("forwarded frame ready");
    assert_eq!(egress.payload(&rx_lease), Ok(Some(&payload[..])));
    assert_eq!(egress.metadata_bytes(&rx_lease), Ok(Some(&raw_meta[..])));
    let _ = egress.release(rx_lease).expect("release egress");

    assert_no_slot_leaks(&ingress, &egress, &kernel);
}

#[test]
fn forwarded_len_strictly_separated_from_larger_loan_capacity() {
    let src = topic(0x10C);
    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    // Ingress allows 64 B reservations; egress & route enforce max_payload = 16 B.
    let in_handle = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 16);
    let mut kernel = make_kernel(make_descriptor(
        src.clone(),
        LoanAccess::Held,
        16,
        1,
        OverflowStrategy::Oldest,
    ));

    let payload = b"exact-12byte";
    assert_eq!(payload.len(), 12);
    // Reserve 64 B backing loan capacity, but commit only 12 B -> extent=64, meta.payload_len=12.
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 3),
            ttl_ms: 50,
            reserve_len: Some(64),
            payload: Some(payload),
            encoded_meta: Some(b"hdr-12"),
        },
    );

    let binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in_handle,
        egress: out_handle,
        metadata: MetadataEvidence::reused(
            0,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: Some(42),
    };

    // Case 1: real loopback `extent=64, initialized_len=12, meta.payload_len()=Some(12)`.
    let mark = ingress.drain_mark();
    let (reserved_len, committed_len, step) = {
        let mut tx = FaultTx::new(&mut egress, CommitBehavior::PassThrough);
        let mut driver = ForwardDriver::new(&mut kernel, &mut ingress, &mut tx);
        let step = driver
            .forward_one(binding, mark, Some(WALL_MS))
            .expect("driver step");
        (tx.last_reserved_len, tx.last_committed_len, step)
    };
    assert_eq!(
        reserved_len,
        Some(Some(12)),
        "egress must reserve exact meta.payload_len() (12), never LeaseEvidence.extent (64)"
    );
    assert_eq!(committed_len, Some(Some(12)));
    assert!(matches!(
        step,
        ForwardStep::Forwarded {
            payload_bytes: Some(12),
            ..
        }
    ));

    let out_mark = egress.drain_mark();
    let rx_lease = egress
        .poll(out_handle, out_mark)
        .expect("egress poll")
        .expect("ready");
    assert_eq!(egress.payload(&rx_lease), Ok(Some(&payload[..])));
    let _ = egress.release(rx_lease).expect("release");

    // Case 2: even when `initialized_len == extent == 64` while `meta.payload_len() == Some(12)`,
    // the driver must still forward only 12 bytes and reserve 12 bytes on egress.
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 4),
            ttl_ms: 50,
            reserve_len: Some(64),
            payload: Some(payload),
            encoded_meta: Some(b"hdr-12-b"),
        },
    );
    let mark2 = ingress.drain_mark();
    let (reserved_len2, step2) = {
        let mut rx = CountingRx::new(&mut ingress, false);
        rx.override_initialized = Some(64);
        let mut tx = FaultTx::new(&mut egress, CommitBehavior::PassThrough);
        let mut driver = ForwardDriver::new(&mut kernel, &mut rx, &mut tx);
        let step = driver
            .forward_one(binding, mark2, Some(WALL_MS))
            .expect("driver step 2");
        (tx.last_reserved_len, step)
    };
    assert_eq!(reserved_len2, Some(Some(12)));
    assert!(matches!(
        step2,
        ForwardStep::Forwarded {
            payload_bytes: Some(12),
            ..
        }
    ));
    let out_mark2 = egress.drain_mark();
    let rx_lease2 = egress
        .poll(out_handle, out_mark2)
        .expect("egress poll 2")
        .expect("ready 2");
    assert_eq!(egress.payload(&rx_lease2), Ok(Some(&payload[..])));
    let _ = egress.release(rx_lease2).expect("release 2");

    assert_no_slot_leaks(&ingress, &egress, &kernel);
}

#[test]
fn uncertain_commit_exposure_never_retries_even_on_retryable_raw_code() {
    let src = topic(0x10D);
    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    let in_handle = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let mut kernel = make_kernel(make_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        2,
        OverflowStrategy::Oldest,
    ));

    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 5),
            ttl_ms: 50,
            reserve_len: Some(5),
            payload: Some(b"hello"),
            encoded_meta: Some(b"meta"),
        },
    );

    let binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in_handle,
        egress: out_handle,
        metadata: MetadataEvidence::reused(
            0,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: None,
    };

    let mark = ingress.drain_mark();
    let (commit_calls, reserve_calls, step) = {
        // Raw transport status is `UNAVAILABLE` (normally retryable), but
        // exposure is `CommitExposure::Uncertain` -> MUST NOT retry!
        let mut tx = FaultTx::new(
            &mut egress,
            CommitBehavior::UncertainOnce(UStatusCode::UNAVAILABLE),
        );
        let mut driver = ForwardDriver::new(&mut kernel, &mut ingress, &mut tx);
        let step = driver
            .forward_one(binding, mark, Some(WALL_MS))
            .expect("driver step");
        (tx.commit_calls, tx.reserve_calls, step)
    };

    assert_eq!(commit_calls, 1, "Uncertain commit MUST NEVER trigger retry");
    assert_eq!(reserve_calls, 1, "Uncertain commit MUST NOT re-reserve");
    assert_eq!(
        step,
        ForwardStep::UncertainCommit {
            route: ROUTE_ID,
            ordinal: 0,
            attempts: 1,
            cause: ForwardError::Failed {
                status: RefusalCode::UNKNOWN,
            },
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
        }
    );
    assert_eq!(
        kernel
            .losses(ROUTE_ID)
            .expect("losses")
            .count(ForwardError::Failed {
                status: RefusalCode::UNKNOWN,
            }),
        1
    );
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    // Defense-in-depth: even if a route explicitly misconfigures `Unknown` as
    // retryable, `CommitExposure::Uncertain` still never triggers re-send.
    let mut misconfigured = make_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        2,
        OverflowStrategy::Oldest,
    );
    misconfigured.retry.transient = misconfigured.retry.transient.including(UCode::Unknown);
    misconfigured.retry.eligible = misconfigured.retry.eligible.including(UCode::Unknown);
    let mut kernel2 = make_kernel(misconfigured);
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 6),
            ttl_ms: 50,
            reserve_len: Some(5),
            payload: Some(b"hello"),
            encoded_meta: Some(b"meta"),
        },
    );
    let mark2 = ingress.drain_mark();
    let (commit_calls2, step2) = {
        let mut tx = FaultTx::new(
            &mut egress,
            CommitBehavior::UncertainOnce(UStatusCode::UNKNOWN),
        );
        let mut driver = ForwardDriver::new(&mut kernel2, &mut ingress, &mut tx);
        let step = driver
            .forward_one(binding, mark2, Some(WALL_MS))
            .expect("driver step 2");
        (tx.commit_calls, step)
    };
    assert_eq!(commit_calls2, 1);
    assert!(matches!(
        step2,
        ForwardStep::UncertainCommit { attempts: 1, .. }
    ));
    assert_no_slot_leaks(&ingress, &egress, &kernel2);
}

#[test]
fn not_exposed_transient_failure_retries_cleanly_and_leaks_zero_slots() {
    let src = topic(0x10E);
    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    let in_handle = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let mut kernel = make_kernel(make_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        1,
        OverflowStrategy::Oldest,
    ));

    let payload = b"retry-recovers";
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 7),
            ttl_ms: 50,
            reserve_len: Some(payload.len()),
            payload: Some(payload),
            encoded_meta: Some(b"retry-meta"),
        },
    );

    let binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in_handle,
        egress: out_handle,
        metadata: MetadataEvidence::reused(
            0,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: None,
    };

    // First attempt fails NotExposed(Unavailable), second attempt succeeds.
    let mark = ingress.drain_mark();
    let (commit_calls, step) = {
        let mut tx = FaultTx::new(
            &mut egress,
            CommitBehavior::FailNotExposedFirstN {
                remaining: 1,
                code: UStatusCode::UNAVAILABLE,
            },
        );
        let mut driver = ForwardDriver::new(&mut kernel, &mut ingress, &mut tx);
        let step = driver
            .forward_one(binding, mark, Some(WALL_MS))
            .expect("driver step");
        (tx.commit_calls, step)
    };
    assert_eq!(commit_calls, 2);
    assert!(matches!(
        step,
        ForwardStep::Forwarded {
            attempts: 2,
            payload_bytes: Some(14),
            ..
        }
    ));
    let out_mark = egress.drain_mark();
    let rx_lease = egress
        .poll(out_handle, out_mark)
        .expect("egress poll")
        .expect("ready");
    assert_eq!(egress.payload(&rx_lease), Ok(Some(&payload[..])));
    let _ = egress.release(rx_lease).expect("release");
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    // When all attempts fail NotExposed(Unavailable), frame is discarded and released cleanly.
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 8),
            ttl_ms: 50,
            reserve_len: Some(payload.len()),
            payload: Some(payload),
            encoded_meta: Some(b"retry-meta-2"),
        },
    );
    let mark2 = ingress.drain_mark();
    let (commit_calls2, step2) = {
        let mut tx = FaultTx::new(
            &mut egress,
            CommitBehavior::FailNotExposedFirstN {
                remaining: 5,
                code: UStatusCode::UNAVAILABLE,
            },
        );
        let mut driver = ForwardDriver::new(&mut kernel, &mut ingress, &mut tx);
        let step = driver
            .forward_one(binding, mark2, Some(WALL_MS))
            .expect("driver step 2");
        (tx.commit_calls, step)
    };
    assert_eq!(commit_calls2, 2);
    assert_eq!(
        step2,
        ForwardStep::Discarded {
            route: ROUTE_ID,
            ordinal: 1,
            attempts: 2,
            cause: ForwardError::Failed {
                status: RefusalCode::UNAVAILABLE,
            },
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
        }
    );
    assert_no_slot_leaks(&ingress, &egress, &kernel);
}

#[test]
fn oldest_overflow_cannot_evict_inflight_submit_and_all_exit_paths_release_leases() {
    let src = topic(0x10F);
    let other_src = topic(0x110);
    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    let in_handle = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let wrong_in = setup_bus_route(
        &mut ingress,
        &other_src,
        AdmissionPath::DirectTrustedSealed,
        64,
    );
    let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);

    let mut desc = make_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        1,
        OverflowStrategy::Oldest,
    );
    desc.queue.retention = 1;
    desc.queue.capacity = 2;
    let mut kernel = make_kernel(desc);

    // 1. Verify Oldest overflow cannot evict an in-flight submit in kernel custody.
    let attrs =
        UAttributesRef::publish(uuid_at(CREATED_MS, 9), TopicAddress::new(&src).expect("t"))
            .expect("id");
    let absent_lease = LeaseEvidence {
        payload_base: 0,
        payload_align: 64,
        extent: 0,
        initialized_len: 0,
        generation: 0,
        access_class: LoanAccessClass::Held,
    };
    let meta_ev =
        MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed);
    let carrier = OpaqueCarrier::from_ingress(&attrs, &src, None, None, absent_lease, meta_ev)
        .expect("carrier");
    assert!(matches!(
        kernel.ingest(&carrier, QueueCapacity::Full, Some(WALL_MS)),
        RouteAdmission::Parked { ordinal: 0, .. }
    ));
    assert!(matches!(
        kernel.start_submit(ROUTE_ID, 0, &carrier, Some(WALL_MS)),
        Ok(SubmitStart::Invoked { attempt: 0, .. })
    ));
    // Interleaved Full arrival must refuse ordinal 1 rather than evicting in-flight ordinal 0.
    assert_eq!(
        kernel.ingest(&carrier, QueueCapacity::Full, Some(WALL_MS)),
        RouteAdmission::Refused {
            route: ROUTE_ID,
            ordinal: 1,
            cause: ForwardError::Full,
        }
    );
    assert_eq!(
        kernel.finish_submit(ROUTE_ID, 0, &carrier, ForwardReport::Success, Some(WALL_MS)),
        Ok(SubmitFinish::Forwarded)
    );
    assert_eq!(kernel.release(ROUTE_ID, 1), Ok(()));
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    // 2. Absent vs empty payload + zero-copy skip on absent.
    let binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in_handle,
        egress: out_handle,
        metadata: meta_ev,
        native_representation: None,
    };
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 10),
            ttl_ms: 50,
            reserve_len: None,
            payload: None,
            encoded_meta: Some(b"absent-meta"),
        },
    );
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 11),
            ttl_ms: 50,
            reserve_len: Some(0),
            payload: Some(b""),
            encoded_meta: Some(b"empty-meta"),
        },
    );
    let mark = ingress.drain_mark();
    let summary = {
        let mut driver = ForwardDriver::new(&mut kernel, &mut ingress, &mut egress);
        driver
            .drain(binding, mark, 4, Some(WALL_MS))
            .expect("drain")
    };
    assert_eq!(summary.processed, 2);
    assert_eq!(summary.forwarded, 2);
    assert_eq!(summary.uncertain_commits, 0);
    assert_eq!(summary.not_forwarded, 0);

    let out_mark = egress.drain_mark();
    let l1 = egress.poll(out_handle, out_mark).expect("poll").expect("1");
    assert_eq!(egress.payload(&l1), Ok(None));
    assert_eq!(egress.metadata_bytes(&l1), Ok(Some(&b"absent-meta"[..])));
    let _ = egress.release(l1).expect("rel 1");
    let l2 = egress.poll(out_handle, out_mark).expect("poll").expect("2");
    assert_eq!(egress.payload(&l2), Ok(Some(&b""[..])));
    assert_eq!(egress.metadata_bytes(&l2), Ok(Some(&b"empty-meta"[..])));
    let _ = egress.release(l2).expect("rel 2");
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    // 3. Ingress rejection paths (wrong source URI, null payload_base) release ingress lease.
    enqueue_on_ingress(
        &mut ingress,
        wrong_in,
        IngressFrame {
            source: &other_src,
            id: uuid_at(CREATED_MS, 12),
            ttl_ms: 50,
            reserve_len: None,
            payload: None,
            encoded_meta: None,
        },
    );
    let wrong_binding = ForwardingBinding {
        ingress: wrong_in,
        ..binding
    };
    let mark_wrong = ingress.drain_mark();
    let step_wrong = ForwardDriver::new(&mut kernel, &mut ingress, &mut egress)
        .forward_one(wrong_binding, mark_wrong, Some(WALL_MS))
        .expect("wrong source step");
    assert_eq!(
        step_wrong,
        ForwardStep::RejectedAtIngress {
            cause: ForwardError::Unreserved,
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
        }
    );
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 13),
            ttl_ms: 50,
            reserve_len: Some(4),
            payload: Some(b"abcd"),
            encoded_meta: None,
        },
    );
    let mark_null = ingress.drain_mark();
    let step_null = {
        let mut rx = CountingRx::new(&mut ingress, false);
        rx.override_payload_base = Some(0);
        ForwardDriver::new(&mut kernel, &mut rx, &mut egress)
            .forward_one(binding, mark_null, Some(WALL_MS))
            .expect("null base step")
    };
    assert_eq!(
        step_null,
        ForwardStep::RejectedAtIngress {
            cause: ForwardError::LoanRejected,
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
        }
    );
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    // 4. Kernel refusal paths (expired, closed gate) release both kernel slot and ingress lease.
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 14),
            ttl_ms: 10,
            reserve_len: Some(4),
            payload: Some(b"late"),
            encoded_meta: None,
        },
    );
    let mark_exp = ingress.drain_mark();
    let step_exp = ForwardDriver::new(&mut kernel, &mut ingress, &mut egress)
        .forward_one(binding, mark_exp, Some(CREATED_MS.saturating_add(11)))
        .expect("expired step");
    assert!(matches!(
        step_exp,
        ForwardStep::Refused {
            cause: ForwardError::Expired,
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
            ..
        }
    ));
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    assert_eq!(
        kernel.close(ROUTE_ID, RouteClosure::Disabled),
        Ok(RouteClosure::Disabled)
    );
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 15),
            ttl_ms: 50,
            reserve_len: None,
            payload: None,
            encoded_meta: None,
        },
    );
    let mark_gated = ingress.drain_mark();
    let step_gated = ForwardDriver::new(&mut kernel, &mut ingress, &mut egress)
        .forward_one(binding, mark_gated, Some(WALL_MS))
        .expect("gated step");
    assert!(matches!(
        step_gated,
        ForwardStep::Refused {
            cause: ForwardError::Gated,
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
            ..
        }
    ));
    assert_no_slot_leaks(&ingress, &egress, &kernel);
}

#[test]
fn failing_ingress_release_preserves_forwarded_uncertain_rejected_and_refused_outcomes() {
    let src = topic(0x111);
    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    let in_handle = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let mut kernel = make_kernel(make_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        2,
        OverflowStrategy::Oldest,
    ));

    let binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in_handle,
        egress: out_handle,
        metadata: MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Claimed),
        native_representation: None,
    };

    // 1. Forwarded path: release failure MUST preserve committed ordinal & payload length
    //    and MUST NOT leave the frame retained for retry.
    let payload = b"committed-15byt";
    let raw_meta = b"rel-fail-meta";
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 20),
            ttl_ms: 50,
            reserve_len: Some(payload.len()),
            payload: Some(payload),
            encoded_meta: Some(raw_meta),
        },
    );
    let mark1 = ingress.drain_mark();
    let err1 = {
        let mut rx = CountingRx::new(&mut ingress, false);
        rx.release_behavior = ReleaseBehavior::FailConsumed {
            skip: 0,
            code: UStatusCode::INTERNAL,
            release_inner: true,
        };
        ForwardDriver::new(&mut kernel, &mut rx, &mut egress)
            .forward_one(binding, mark1, Some(WALL_MS))
            .expect_err("release failure must surface as Err")
    };
    assert!(matches!(
        err1,
        DriverError::IngressRelease {
            step: Ok(StepOutcome::Forwarded {
                route: ROUTE_ID,
                ordinal: 0,
                attempts: 1,
                payload_bytes: Some(15),
                placement,
            }),
            release: ReleaseFailure {
                status,
                exposure: CommitExposure::NotExposed,
                returned_foreign_token: false,
            },
        } if status == UStatusCode::INTERNAL
            && placement.metadata == MetadataSource::Reused
            && placement.copies == 1
    ));
    // Verify committed frame arrived on egress and kernel did NOT retain ordinal 0 for retry.
    assert_eq!(kernel.occupied(ROUTE_ID), Ok(0));
    assert_eq!(kernel.retained(ROUTE_ID), Ok(0));
    assert_eq!(kernel.awaiting_release(ROUTE_ID), Ok(0));
    let out_mark = egress.drain_mark();
    let rx_lease = egress
        .poll(out_handle, out_mark)
        .expect("egress poll")
        .expect("committed frame must exist on egress");
    assert_eq!(egress.payload(&rx_lease), Ok(Some(&payload[..])));
    assert_eq!(egress.metadata_bytes(&rx_lease), Ok(Some(&raw_meta[..])));
    let _ = egress.release(rx_lease).expect("egress release");
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    // 2. Uncertain commit path: release failure preserves UncertainCommit outcome.
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 21),
            ttl_ms: 50,
            reserve_len: Some(4),
            payload: Some(b"unc!"),
            encoded_meta: Some(b"unc-meta"),
        },
    );
    let mark2 = ingress.drain_mark();
    let (reserve_calls, commit_calls, err2) = {
        let mut rx = CountingRx::new(&mut ingress, false);
        rx.release_behavior = ReleaseBehavior::FailConsumed {
            skip: 0,
            code: UStatusCode::DATA_LOSS,
            release_inner: true,
        };
        let mut tx = FaultTx::new(
            &mut egress,
            CommitBehavior::UncertainOnce(UStatusCode::UNAVAILABLE),
        );
        let err = ForwardDriver::new(&mut kernel, &mut rx, &mut tx)
            .forward_one(binding, mark2, Some(WALL_MS))
            .expect_err("release failure after uncertain commit");
        (tx.reserve_calls, tx.commit_calls, err)
    };
    assert_eq!(reserve_calls, 1);
    assert_eq!(commit_calls, 1);
    assert_eq!(
        err2,
        DriverError::IngressRelease {
            step: Ok(StepOutcome::UncertainCommit {
                route: ROUTE_ID,
                ordinal: 1,
                attempts: 1,
                cause: ForwardError::Failed {
                    status: RefusalCode::UNKNOWN,
                },
            }),
            release: ReleaseFailure {
                status: UStatusCode::DATA_LOSS,
                exposure: CommitExposure::NotExposed,
                returned_foreign_token: false,
            },
        }
    );
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    // 3. Ingress-rejected path: release failure preserves RejectedAtIngress outcome.
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 22),
            ttl_ms: 50,
            reserve_len: Some(4),
            payload: Some(b"bad0"),
            encoded_meta: None,
        },
    );
    let mark3 = ingress.drain_mark();
    let (reserve_calls3, err3) = {
        let mut rx = CountingRx::new(&mut ingress, false);
        rx.override_payload_base = Some(0);
        rx.release_behavior = ReleaseBehavior::FailConsumed {
            skip: 0,
            code: UStatusCode::INTERNAL,
            release_inner: true,
        };
        let mut tx = FaultTx::new(&mut egress, CommitBehavior::PassThrough);
        let err = ForwardDriver::new(&mut kernel, &mut rx, &mut tx)
            .forward_one(binding, mark3, Some(WALL_MS))
            .expect_err("release failure after ingress reject");
        (tx.reserve_calls, err)
    };
    assert_eq!(reserve_calls3, 0);
    assert_eq!(
        err3,
        DriverError::IngressRelease {
            step: Ok(StepOutcome::RejectedAtIngress {
                cause: ForwardError::LoanRejected,
            }),
            release: ReleaseFailure {
                status: UStatusCode::INTERNAL,
                exposure: CommitExposure::NotExposed,
                returned_foreign_token: false,
            },
        }
    );
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    // 4. Kernel-refused path (expired): release failure preserves Refused outcome & releases kernel slot.
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 23),
            ttl_ms: 10,
            reserve_len: Some(4),
            payload: Some(b"late"),
            encoded_meta: None,
        },
    );
    let mark4 = ingress.drain_mark();
    let err4 = {
        let mut rx = CountingRx::new(&mut ingress, false);
        rx.release_behavior = ReleaseBehavior::FailConsumed {
            skip: 0,
            code: UStatusCode::INTERNAL,
            release_inner: true,
        };
        ForwardDriver::new(&mut kernel, &mut rx, &mut egress)
            .forward_one(binding, mark4, Some(CREATED_MS.saturating_add(11)))
            .expect_err("release failure after kernel refusal")
    };
    assert_eq!(
        err4,
        DriverError::IngressRelease {
            step: Ok(StepOutcome::Refused {
                route: ROUTE_ID,
                ordinal: 2,
                cause: ForwardError::Expired,
            }),
            release: ReleaseFailure {
                status: UStatusCode::INTERNAL,
                exposure: CommitExposure::NotExposed,
                returned_foreign_token: false,
            },
        }
    );
    assert_no_slot_leaks(&ingress, &egress, &kernel);
}

#[test]
fn failing_egress_abort_after_copy_failure_stops_without_second_reserve() {
    // Part A: NotExposed abort failure (even with normally retryable status UNAVAILABLE
    // and retries=2) MUST NOT issue a second reserve and MUST differ from all-success.
    let src = topic(0x112);
    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    let in_handle = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let mut kernel = make_kernel(make_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        2,
        OverflowStrategy::Oldest,
    ));
    let binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in_handle,
        egress: out_handle,
        metadata: MetadataEvidence::reused(
            0,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: None,
    };

    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 30),
            ttl_ms: 50,
            reserve_len: Some(6),
            payload: Some(b"abort!"),
            encoded_meta: None,
        },
    );
    let mark = ingress.drain_mark();
    let (reserve_calls, abort_calls, commit_calls, drain_err) = {
        let mut rx = CountingRx::new(&mut ingress, false);
        rx.fail_payload = Some(UStatusCode::UNAVAILABLE);
        let mut tx = FaultTx::new(&mut egress, CommitBehavior::PassThrough);
        tx.abort_behavior = AbortBehavior::FailConsumed {
            code: UStatusCode::UNAVAILABLE,
            abort_inner: false,
        };
        let err = ForwardDriver::new(&mut kernel, &mut rx, &mut tx)
            .drain(binding, mark, 4, Some(WALL_MS))
            .expect_err("failed abort must stop drain with error");
        (tx.reserve_calls, tx.abort_calls, tx.commit_calls, err)
    };

    assert_eq!(
        reserve_calls, 1,
        "MUST NOT issue a second reserve after failed abort"
    );
    assert_eq!(abort_calls, 1);
    assert_eq!(commit_calls, 0);
    assert_eq!(
        drain_err,
        DrainError {
            summary: DrainSummary {
                processed: 1,
                forwarded: 0,
                uncertain_commits: 0,
                deferred_lost: 0,
                not_forwarded: 1,
            },
            error: DriverError::Step(StepFault::EgressAbort {
                route: ROUTE_ID,
                ordinal: 0,
                attempts: 1,
                status: UStatusCode::UNAVAILABLE,
                exposure: CommitExposure::NotExposed,
            }),
        }
    );
    // Ingress lease and kernel slot are completely released; exactly 1 egress slot
    // reflects the unresolved failed abort (never 2!).
    assert_eq!(ingress.free_slots(), SLOTS);
    assert!(ingress.verify_free_slots_wiped());
    assert_eq!(egress.free_slots(), SLOTS.saturating_sub(1));
    assert_eq!(kernel.occupied(ROUTE_ID), Ok(0));
    assert_eq!(kernel.awaiting_release(ROUTE_ID), Ok(0));
    assert_eq!(kernel.retained(ROUTE_ID), Ok(0));
    assert_eq!(kernel.has_internal_fault(ROUTE_ID), Ok(false));

    // Part B: Uncertain abort failure on SourceAccess route settles fail-closed as Uncertain
    // (never downgraded to NotExposed retryable, never issues a second reserve).
    let src2 = topic(0x113);
    let mut ingress2 = Bus::new(TransportOrigin(3));
    let mut egress2 = Bus::new(TransportOrigin(4));
    let in2 = setup_bus_route(
        &mut ingress2,
        &src2,
        AdmissionPath::SnapshotUntrustedWriter,
        64,
    );
    let out2 = setup_bus_route(&mut egress2, &src2, AdmissionPath::DirectTrustedSealed, 64);
    let mut kernel2 = make_kernel(make_descriptor(
        src2.clone(),
        LoanAccess::SourceAccess,
        64,
        2,
        OverflowStrategy::Oldest,
    ));
    let binding2 = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in2,
        egress: out2,
        metadata: MetadataEvidence::reused(
            0,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: Some(42),
    };
    enqueue_on_ingress(
        &mut ingress2,
        in2,
        IngressFrame {
            source: &src2,
            id: uuid_at(CREATED_MS, 31),
            ttl_ms: 50,
            reserve_len: Some(6),
            payload: Some(b"ab-unc"),
            encoded_meta: None,
        },
    );
    let mark2 = ingress2.drain_mark();
    let (reserve2, abort2, drain_err2) = {
        let mut rx = CountingRx::new(&mut ingress2, true);
        rx.fail_copy = Some(UStatusCode::UNAVAILABLE);
        let mut tx = FaultTx::new(&mut egress2, CommitBehavior::PassThrough);
        tx.abort_behavior = AbortBehavior::FailUncertain {
            code: UStatusCode::UNAVAILABLE,
            abort_inner: true,
        };
        let err = ForwardDriver::new(&mut kernel2, &mut rx, &mut tx)
            .drain(binding2, mark2, 4, Some(WALL_MS))
            .expect_err("uncertain abort must fail closed");
        (tx.reserve_calls, tx.abort_calls, err)
    };
    assert_eq!(reserve2, 1);
    assert_eq!(abort2, 1);
    assert_eq!(
        drain_err2,
        DrainError {
            summary: DrainSummary {
                processed: 1,
                forwarded: 0,
                uncertain_commits: 1,
                deferred_lost: 0,
                not_forwarded: 0,
            },
            error: DriverError::Step(StepFault::EgressAbort {
                route: ROUTE_ID,
                ordinal: 0,
                attempts: 1,
                status: UStatusCode::UNKNOWN,
                exposure: CommitExposure::Uncertain,
            }),
        }
    );
    assert_eq!(
        kernel2
            .losses(ROUTE_ID)
            .expect("losses")
            .count(ForwardError::Failed {
                status: RefusalCode::UNKNOWN,
            }),
        1
    );
    assert_no_slot_leaks(&ingress2, &egress2, &kernel2);
}

#[test]
fn returned_foreign_token_triggers_internal_fault_and_stops_drain() {
    let src = topic(0x114);
    let binding_meta =
        MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed);

    // 1. Rx::release returns a foreign token after forwarding frame 1 of 2 -> drain stops
    //    immediately without polling frame 2, preserving frame 1 in DrainSummary.
    {
        let mut ingress = Bus::new(TransportOrigin(1));
        let mut egress = Bus::new(TransportOrigin(2));
        let in_h = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let out_h = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut kernel = make_kernel(make_descriptor(
            src.clone(),
            LoanAccess::Held,
            64,
            2,
            OverflowStrategy::Oldest,
        ));
        let binding = ForwardingBinding {
            route_id: ROUTE_ID,
            ingress: in_h,
            egress: out_h,
            metadata: binding_meta,
            native_representation: None,
        };
        for seq in 40..42 {
            enqueue_on_ingress(
                &mut ingress,
                in_h,
                IngressFrame {
                    source: &src,
                    id: uuid_at(CREATED_MS, seq),
                    ttl_ms: 50,
                    reserve_len: Some(6),
                    payload: Some(b"tok-rx"),
                    encoded_meta: None,
                },
            );
        }
        let mark = ingress.drain_mark();
        let (poll_calls, err) = {
            let mut rx = CountingRx::new(&mut ingress, false);
            rx.release_behavior = ReleaseBehavior::ReturnForeignToken {
                code: UStatusCode::FAILED_PRECONDITION,
            };
            let err = ForwardDriver::new(&mut kernel, &mut rx, &mut egress)
                .drain(binding, mark, 4, Some(WALL_MS))
                .expect_err("foreign token on ingress release must halt drain");
            (rx.poll_calls, err)
        };
        assert_eq!(poll_calls, 1, "drain must stop after foreign token fault");
        assert_eq!(
            err.summary,
            DrainSummary {
                processed: 1,
                forwarded: 1,
                uncertain_commits: 0,
                deferred_lost: 0,
                not_forwarded: 0,
            }
        );
        assert!(matches!(
            err.error,
            DriverError::IngressRelease {
                step: Ok(StepOutcome::Forwarded {
                    route: ROUTE_ID,
                    ordinal: 0,
                    payload_bytes: Some(6),
                    ..
                }),
                release: ReleaseFailure {
                    status,
                    exposure: CommitExposure::NotExposed,
                    returned_foreign_token: true,
                },
            } if status == UStatusCode::FAILED_PRECONDITION
        ));
        assert_eq!(kernel.occupied(ROUTE_ID), Ok(0));
        assert_eq!(kernel.awaiting_release(ROUTE_ID), Ok(0));
    }

    // 2. Tx::commit returns a foreign token on frame 1 of 2 (with retries=2) ->
    //    NO retry, drain stops immediately, kernel slots cleaned, ingress lease released.
    {
        let mut ingress = Bus::new(TransportOrigin(3));
        let mut egress = Bus::new(TransportOrigin(4));
        let in_h = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let out_h = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut kernel = make_kernel(make_descriptor(
            src.clone(),
            LoanAccess::Held,
            64,
            2,
            OverflowStrategy::Oldest,
        ));
        let binding = ForwardingBinding {
            route_id: ROUTE_ID,
            ingress: in_h,
            egress: out_h,
            metadata: binding_meta,
            native_representation: None,
        };
        for seq in 42..44 {
            enqueue_on_ingress(
                &mut ingress,
                in_h,
                IngressFrame {
                    source: &src,
                    id: uuid_at(CREATED_MS, seq),
                    ttl_ms: 50,
                    reserve_len: Some(6),
                    payload: Some(b"tok-tx"),
                    encoded_meta: None,
                },
            );
        }
        let mark = ingress.drain_mark();
        let (poll_calls, reserve_calls, err) = {
            let mut rx = CountingRx::new(&mut ingress, false);
            let mut tx = FaultTx::new(
                &mut egress,
                CommitBehavior::ReturnForeignToken(UStatusCode::UNAVAILABLE),
            );
            let err = ForwardDriver::new(&mut kernel, &mut rx, &mut tx)
                .drain(binding, mark, 4, Some(WALL_MS))
                .expect_err("foreign token on egress commit must halt drain");
            (rx.poll_calls, tx.reserve_calls, err)
        };
        assert_eq!(poll_calls, 1);
        assert_eq!(
            reserve_calls, 1,
            "foreign token on commit must NEVER trigger retry"
        );
        assert_eq!(
            err,
            DrainError {
                summary: DrainSummary {
                    processed: 1,
                    forwarded: 0,
                    uncertain_commits: 0,
                    deferred_lost: 0,
                    not_forwarded: 1,
                },
                error: DriverError::Step(StepFault::ForeignToken {
                    op: LeaseOp::EgressCommit,
                    status: UStatusCode::UNAVAILABLE,
                    exposure: CommitExposure::NotExposed,
                }),
            }
        );
        assert_eq!(kernel.occupied(ROUTE_ID), Ok(0));
        assert_eq!(kernel.awaiting_release(ROUTE_ID), Ok(0));
        // Frame 1's ingress lease was released; frame 2 remains queued in ingress.
        assert_eq!(ingress.free_slots(), SLOTS.saturating_sub(1));
    }

    // 3. Tx::abort returns a foreign token after copy failure -> NO retry, drain stops.
    {
        let mut ingress = Bus::new(TransportOrigin(5));
        let mut egress = Bus::new(TransportOrigin(6));
        let in_h = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let out_h = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut kernel = make_kernel(make_descriptor(
            src.clone(),
            LoanAccess::Held,
            64,
            2,
            OverflowStrategy::Oldest,
        ));
        let binding = ForwardingBinding {
            route_id: ROUTE_ID,
            ingress: in_h,
            egress: out_h,
            metadata: binding_meta,
            native_representation: None,
        };
        enqueue_on_ingress(
            &mut ingress,
            in_h,
            IngressFrame {
                source: &src,
                id: uuid_at(CREATED_MS, 44),
                ttl_ms: 50,
                reserve_len: Some(6),
                payload: Some(b"tok-ab"),
                encoded_meta: None,
            },
        );
        let mark = ingress.drain_mark();
        let (reserve_calls, abort_calls, err) = {
            let mut rx = CountingRx::new(&mut ingress, false);
            rx.fail_payload = Some(UStatusCode::UNAVAILABLE);
            let mut tx = FaultTx::new(&mut egress, CommitBehavior::PassThrough);
            tx.abort_behavior = AbortBehavior::ReturnForeignToken(UStatusCode::FAILED_PRECONDITION);
            let err = ForwardDriver::new(&mut kernel, &mut rx, &mut tx)
                .drain(binding, mark, 4, Some(WALL_MS))
                .expect_err("foreign token on egress abort must halt drain");
            (tx.reserve_calls, tx.abort_calls, err)
        };
        assert_eq!(reserve_calls, 1);
        assert_eq!(abort_calls, 1);
        assert_eq!(
            err,
            DrainError {
                summary: DrainSummary {
                    processed: 1,
                    forwarded: 0,
                    uncertain_commits: 0,
                    deferred_lost: 0,
                    not_forwarded: 1,
                },
                error: DriverError::Step(StepFault::ForeignToken {
                    op: LeaseOp::EgressAbort,
                    status: UStatusCode::FAILED_PRECONDITION,
                    exposure: CommitExposure::NotExposed,
                }),
            }
        );
        assert_eq!(ingress.free_slots(), SLOTS);
        assert_eq!(kernel.occupied(ROUTE_ID), Ok(0));
        assert_eq!(kernel.awaiting_release(ROUTE_ID), Ok(0));
    }
}

#[test]
fn two_route_mismatch_rejects_topic_b_on_binding_a_with_zero_egress_leakage() {
    let topic_a = topic(0x201);
    let topic_b = topic(0x202);

    let mut desc_a = make_descriptor(
        topic_a.clone(),
        LoanAccess::Held,
        64,
        1,
        OverflowStrategy::Oldest,
    );
    desc_a.id = 1;
    let mut desc_b = make_descriptor(
        topic_b.clone(),
        LoanAccess::Held,
        64,
        1,
        OverflowStrategy::Oldest,
    );
    desc_b.id = 2;

    let mut cfg = Config::new();
    cfg.add_route(desc_a).expect("route A");
    cfg.add_route(desc_b).expect("route B");
    let mut kernel = UStreamerKernel::new(cfg);

    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    let in_a = setup_bus_route(
        &mut ingress,
        &topic_a,
        AdmissionPath::DirectTrustedSealed,
        64,
    );
    let in_b = setup_bus_route(
        &mut ingress,
        &topic_b,
        AdmissionPath::DirectTrustedSealed,
        64,
    );
    let out_a = setup_bus_route(
        &mut egress,
        &topic_a,
        AdmissionPath::DirectTrustedSealed,
        64,
    );
    let out_b = setup_bus_route(
        &mut egress,
        &topic_b,
        AdmissionPath::DirectTrustedSealed,
        64,
    );

    let meta_ev =
        MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed);
    let binding_a = ForwardingBinding {
        route_id: 1,
        ingress: in_a,
        egress: out_a,
        metadata: meta_ev,
        native_representation: None,
    };
    let binding_b = ForwardingBinding {
        route_id: 2,
        ingress: in_b,
        egress: out_b,
        metadata: meta_ev,
        native_representation: None,
    };

    // Frame for topic B arrives on binding A (route_id=1, egress=out_a):
    // MUST be rejected without writing to out_a or out_b.
    enqueue_on_ingress(
        &mut ingress,
        in_b,
        IngressFrame {
            source: &topic_b,
            id: uuid_at(CREATED_MS, 50),
            ttl_ms: 50,
            reserve_len: Some(7),
            payload: Some(b"topic-b"),
            encoded_meta: Some(b"meta-b"),
        },
    );
    let mismatched_binding_a = ForwardingBinding {
        ingress: in_b,
        ..binding_a
    };
    let mark_mis = ingress.drain_mark();
    let step_mis = ForwardDriver::new(&mut kernel, &mut ingress, &mut egress)
        .forward_one(mismatched_binding_a, mark_mis, Some(WALL_MS))
        .expect("mismatch step");
    assert_eq!(
        step_mis,
        ForwardStep::RejectedAtIngress {
            cause: ForwardError::Unreserved,
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
        }
    );
    let egress_mark_empty = egress.drain_mark();
    assert_eq!(egress.poll(out_a, egress_mark_empty), Ok(None));
    assert_eq!(egress.poll(out_b, egress_mark_empty), Ok(None));
    assert_eq!(kernel.occupied(1), Ok(0));
    assert_eq!(kernel.occupied(2), Ok(0));
    assert_eq!(ingress.free_slots(), SLOTS);
    assert_eq!(egress.free_slots(), SLOTS);

    // Properly paired bindings forward topic A -> out_a and topic B -> out_b with no cross-talk.
    enqueue_on_ingress(
        &mut ingress,
        in_a,
        IngressFrame {
            source: &topic_a,
            id: uuid_at(CREATED_MS, 51),
            ttl_ms: 50,
            reserve_len: Some(6),
            payload: Some(b"only-a"),
            encoded_meta: Some(b"ma"),
        },
    );
    enqueue_on_ingress(
        &mut ingress,
        in_b,
        IngressFrame {
            source: &topic_b,
            id: uuid_at(CREATED_MS, 52),
            ttl_ms: 50,
            reserve_len: Some(6),
            payload: Some(b"only-b"),
            encoded_meta: Some(b"mb"),
        },
    );
    let mark_ok = ingress.drain_mark();
    {
        let mut driver = ForwardDriver::new(&mut kernel, &mut ingress, &mut egress);
        let sa = driver
            .forward_one(binding_a, mark_ok, Some(WALL_MS))
            .expect("route A step");
        assert!(matches!(
            sa,
            ForwardStep::Forwarded {
                route: 1,
                payload_bytes: Some(6),
                ..
            }
        ));
        let sb = driver
            .forward_one(binding_b, mark_ok, Some(WALL_MS))
            .expect("route B step");
        assert!(matches!(
            sb,
            ForwardStep::Forwarded {
                route: 2,
                payload_bytes: Some(6),
                ..
            }
        ));
    }
    let out_mark = egress.drain_mark();
    let la = egress
        .poll(out_a, out_mark)
        .expect("poll out_a")
        .expect("A ready");
    assert_eq!(egress.payload(&la), Ok(Some(&b"only-a"[..])));
    let _ = egress.release(la).expect("release A");
    let lb = egress
        .poll(out_b, out_mark)
        .expect("poll out_b")
        .expect("B ready");
    assert_eq!(egress.payload(&lb), Ok(Some(&b"only-b"[..])));
    let _ = egress.release(lb).expect("release B");
    assert_eq!(kernel.occupied(1), Ok(0));
    assert_eq!(kernel.occupied(2), Ok(0));
    assert_no_slot_leaks(&ingress, &egress, &kernel);
}

#[test]
fn drain_preserves_partial_summary_and_accounts_deferred_capacity_loss() {
    let src = topic(0x203);
    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    let in_handle = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);

    let mut desc = make_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        1,
        OverflowStrategy::Oldest,
    );
    desc.queue.retention = 1;
    desc.queue.capacity = 2;
    let mut kernel = make_kernel(desc);
    let binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in_handle,
        egress: out_handle,
        metadata: MetadataEvidence::reused(
            0,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: None,
    };

    // 1. Frame 1 forwards cleanly; frame 2 fails poll -> partial DrainSummary preserves frame 1.
    for seq in 60..62 {
        enqueue_on_ingress(
            &mut ingress,
            in_handle,
            IngressFrame {
                source: &src,
                id: uuid_at(CREATED_MS, seq),
                ttl_ms: 50,
                reserve_len: Some(4),
                payload: Some(b"part"),
                encoded_meta: None,
            },
        );
    }
    let mark1 = ingress.drain_mark();
    let err1 = {
        let mut rx = CountingRx::new(&mut ingress, false);
        rx.fail_poll_after = Some((1, UStatusCode::UNAVAILABLE));
        ForwardDriver::new(&mut kernel, &mut rx, &mut egress)
            .drain(binding, mark1, 4, Some(WALL_MS))
            .expect_err("second poll fails")
    };
    assert_eq!(
        err1,
        DrainError {
            summary: DrainSummary {
                processed: 1,
                forwarded: 1,
                uncertain_commits: 0,
                deferred_lost: 0,
                not_forwarded: 0,
            },
            error: DriverError::Step(StepFault::IngressPoll(UStatusCode::UNAVAILABLE)),
        }
    );
    // Drain the remaining frame 2 cleanly and release egress.
    let mark1b = ingress.drain_mark();
    let sum1b = ForwardDriver::new(&mut kernel, &mut ingress, &mut egress)
        .drain(binding, mark1b, 4, Some(WALL_MS))
        .expect("drain remaining");
    assert_eq!(sum1b.forwarded, 1);
    let out_mark = egress.drain_mark();
    while let Some(l) = egress.poll(out_handle, out_mark).expect("egress poll") {
        let _ = egress.release(l).expect("egress release");
    }
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    // 2. Frame 1 forwards cleanly; frame 2 forwards AND fails ingress release ->
    //    partial summary counts BOTH committed frames alongside the stop error.
    for seq in 62..64 {
        enqueue_on_ingress(
            &mut ingress,
            in_handle,
            IngressFrame {
                source: &src,
                id: uuid_at(CREATED_MS, seq),
                ttl_ms: 50,
                reserve_len: Some(4),
                payload: Some(b"both"),
                encoded_meta: None,
            },
        );
    }
    let mark2 = ingress.drain_mark();
    let err2 = {
        let mut rx = CountingRx::new(&mut ingress, false);
        rx.release_behavior = ReleaseBehavior::FailConsumed {
            skip: 1,
            code: UStatusCode::INTERNAL,
            release_inner: true,
        };
        ForwardDriver::new(&mut kernel, &mut rx, &mut egress)
            .drain(binding, mark2, 4, Some(WALL_MS))
            .expect_err("second release fails")
    };
    assert_eq!(
        err2.summary,
        DrainSummary {
            processed: 2,
            forwarded: 2,
            uncertain_commits: 0,
            deferred_lost: 0,
            not_forwarded: 0,
        }
    );
    assert!(matches!(
        err2.error,
        DriverError::IngressRelease {
            step: Ok(StepOutcome::Forwarded {
                route: ROUTE_ID,
                ordinal: 3,
                payload_bytes: Some(4),
                ..
            }),
            release: ReleaseFailure {
                status,
                exposure: CommitExposure::NotExposed,
                returned_foreign_token: false,
            },
        } if status == UStatusCode::INTERNAL
    ));
    let out_mark2 = egress.drain_mark();
    while let Some(l) = egress.poll(out_handle, out_mark2).expect("egress poll") {
        let _ = egress.release(l).expect("egress release");
    }
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    // 3. Kernel route at capacity (2/2 occupied): destructive dequeue surfaces as DeferredLost
    //    and increments DrainSummary::deferred_lost explicitly.
    let attrs = UAttributesRef::publish(
        uuid_at(CREATED_MS, 70),
        TopicAddress::new(&src).expect("topic"),
    )
    .expect("id");
    let absent_lease = LeaseEvidence {
        payload_base: 0,
        payload_align: 64,
        extent: 0,
        initialized_len: 0,
        generation: 0,
        access_class: LoanAccessClass::Held,
    };
    let carrier =
        OpaqueCarrier::from_ingress(&attrs, &src, None, None, absent_lease, binding.metadata)
            .expect("carrier");
    let ord_a = match kernel.ingest(&carrier, QueueCapacity::Available, Some(WALL_MS)) {
        RouteAdmission::Admitted { ordinal, .. } => ordinal,
        other => panic!("expected Admitted, got {other:?}"),
    };
    let ord_b = match kernel.ingest(&carrier, QueueCapacity::Available, Some(WALL_MS)) {
        RouteAdmission::Admitted { ordinal, .. } => ordinal,
        other => panic!("expected Admitted, got {other:?}"),
    };
    assert_eq!(kernel.occupied(ROUTE_ID), Ok(2));

    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 71),
            ttl_ms: 50,
            reserve_len: Some(4),
            payload: Some(b"drop"),
            encoded_meta: None,
        },
    );
    let mark3 = ingress.drain_mark();
    let sum3 = ForwardDriver::new(&mut kernel, &mut ingress, &mut egress)
        .drain(binding, mark3, 4, Some(WALL_MS))
        .expect("capacity loss drain");
    assert_eq!(
        sum3,
        DrainSummary {
            processed: 1,
            forwarded: 0,
            uncertain_commits: 0,
            deferred_lost: 1,
            not_forwarded: 0,
        }
    );
    // Single-step forward_one also surfaces DeferredLost directly.
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 72),
            ttl_ms: 50,
            reserve_len: Some(4),
            payload: Some(b"drp2"),
            encoded_meta: None,
        },
    );
    let mark4 = ingress.drain_mark();
    let step4 = ForwardDriver::new(&mut kernel, &mut ingress, &mut egress)
        .forward_one(binding, mark4, Some(WALL_MS))
        .expect("capacity loss step");
    assert_eq!(
        step4,
        ForwardStep::DeferredLost {
            route: ROUTE_ID,
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
        }
    );
    // Kernel loss counters do NOT record Deferred, proving the driver's DeferredLost
    // accounting is essential to avoid silent frame loss.
    assert_eq!(
        kernel
            .losses(ROUTE_ID)
            .expect("losses")
            .count(ForwardError::Full),
        0
    );
    assert_eq!(kernel.forwarded(ROUTE_ID, ord_a), Ok(()));
    assert_eq!(kernel.forwarded(ROUTE_ID, ord_b), Ok(()));
    assert_no_slot_leaks(&ingress, &egress, &kernel);
}

#[test]
fn late_inspection_fault_counts_settled_loss_while_pre_admission_and_poll_do_not() {
    let src = topic(0x210);
    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    let in_handle = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let mut kernel = make_kernel(make_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        1,
        OverflowStrategy::Oldest,
    ));
    let binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in_handle,
        egress: out_handle,
        metadata: MetadataEvidence::reused(
            0,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: None,
    };

    // Case 1: Frame 1 forwards cleanly; frame 2 fails `metadata_bytes` AFTER kernel
    // admission -> kernel discards & releases ordinal 1 (1 loss), and DrainSummary MUST
    // count the settled loss as `(processed=2, forwarded=1, not_forwarded=1)`.
    for seq in 0..2 {
        enqueue_on_ingress(
            &mut ingress,
            in_handle,
            IngressFrame {
                source: &src,
                id: uuid_at(CREATED_MS, seq),
                ttl_ms: 50,
                reserve_len: Some(4),
                payload: Some(b"late"),
                encoded_meta: Some(b"hdr"),
            },
        );
    }
    let mark = ingress.drain_mark();
    let (release_calls, err) = {
        let mut rx = CountingRx::new(&mut ingress, false);
        rx.fail_metadata_bytes_after = Some((1, UStatusCode::FAILED_PRECONDITION));
        let err = ForwardDriver::new(&mut kernel, &mut rx, &mut egress)
            .drain(binding, mark, 4, Some(WALL_MS))
            .expect_err("second frame metadata_bytes fails after admission");
        (rx.release_calls, err)
    };
    assert_eq!(release_calls, 2);
    assert_eq!(
        err,
        DrainError {
            summary: DrainSummary {
                processed: 2,
                forwarded: 1,
                uncertain_commits: 0,
                deferred_lost: 0,
                not_forwarded: 1,
            },
            error: DriverError::Step(StepFault::IngressInspectAfterAdmission {
                route: ROUTE_ID,
                ordinal: 1,
                attempts: 1,
                status: UStatusCode::FAILED_PRECONDITION,
            }),
        }
    );
    assert_eq!(
        kernel
            .losses(ROUTE_ID)
            .expect("losses")
            .count(ForwardError::Failed {
                status: RefusalCode::UNKNOWN,
            }),
        1
    );
    let out_mark = egress.drain_mark();
    let l = egress
        .poll(out_handle, out_mark)
        .expect("egress poll")
        .expect("frame 1 committed");
    let _ = egress.release(l).expect("release");
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    // Case 2: Pre-admission `meta` inspection fault on frame 2 does NOT admit a kernel
    // ordinal and is NOT counted as a settled frame in DrainSummary `(1, 1, 0)`.
    for seq in 10..12 {
        enqueue_on_ingress(
            &mut ingress,
            in_handle,
            IngressFrame {
                source: &src,
                id: uuid_at(CREATED_MS, seq),
                ttl_ms: 50,
                reserve_len: Some(4),
                payload: Some(b"pre!"),
                encoded_meta: Some(b"hdr"),
            },
        );
    }
    let mark2 = ingress.drain_mark();
    let err2 = {
        let mut rx = CountingRx::new(&mut ingress, false);
        // Frame 1 calls `meta()` twice (pre-admission + attempt_egress_send); fail on call 2
        // (frame 2 pre-admission).
        rx.fail_meta_after = Some((2, UStatusCode::FAILED_PRECONDITION));
        ForwardDriver::new(&mut kernel, &mut rx, &mut egress)
            .drain(binding, mark2, 4, Some(WALL_MS))
            .expect_err("frame 2 pre-admission meta fails")
    };
    assert_eq!(
        err2,
        DrainError {
            summary: DrainSummary {
                processed: 1,
                forwarded: 1,
                uncertain_commits: 0,
                deferred_lost: 0,
                not_forwarded: 0,
            },
            error: DriverError::Step(StepFault::IngressInspect(UStatusCode::FAILED_PRECONDITION)),
        }
    );
    // Kernel loss count stays at 1 (from Case 1); pre-admission fault added 0 kernel losses.
    assert_eq!(
        kernel
            .losses(ROUTE_ID)
            .expect("losses")
            .count(ForwardError::Failed {
                status: RefusalCode::UNKNOWN,
            }),
        1
    );
    let out_mark2 = egress.drain_mark();
    let l2 = egress
        .poll(out_handle, out_mark2)
        .expect("egress poll")
        .expect("frame 1 committed");
    let _ = egress.release(l2).expect("release");
    assert_no_slot_leaks(&ingress, &egress, &kernel);
}

#[test]
fn unknown_route_binding_rejected_before_destructive_poll() {
    let src = topic(0x211);
    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    let in_handle = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let mut kernel = make_kernel(make_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        1,
        OverflowStrategy::Oldest,
    ));

    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 1),
            ttl_ms: 50,
            reserve_len: Some(6),
            payload: Some(b"intact"),
            encoded_meta: Some(b"meta"),
        },
    );

    let unknown_binding = ForwardingBinding {
        route_id: 999,
        ingress: in_handle,
        egress: out_handle,
        metadata: MetadataEvidence::reused(
            0,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: None,
    };

    let mark = ingress.drain_mark();
    let (poll_calls, err_one, err_drain) = {
        let mut rx = CountingRx::new(&mut ingress, false);
        let mut driver = ForwardDriver::new(&mut kernel, &mut rx, &mut egress);
        let err_one = driver
            .forward_one(unknown_binding, mark, Some(WALL_MS))
            .expect_err("unknown route must fail");
        let err_drain = driver
            .drain(unknown_binding, mark, 4, Some(WALL_MS))
            .expect_err("unknown route drain must fail");
        (rx.poll_calls, err_one, err_drain)
    };
    assert_eq!(
        poll_calls, 0,
        "unknown route MUST NOT destructively poll ingress"
    );
    assert_eq!(
        err_one,
        DriverError::Step(StepFault::Kernel(
            up_streamer_core::RouteError::UnknownRoute
        ))
    );
    assert_eq!(err_drain.summary, DrainSummary::default());
    assert_eq!(err_drain.error, err_one);

    // Frame is still intact in ingress and forwards cleanly with the real binding.
    let valid_binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ..unknown_binding
    };
    let step = ForwardDriver::new(&mut kernel, &mut ingress, &mut egress)
        .forward_one(valid_binding, mark, Some(WALL_MS))
        .expect("valid binding forwards preserved frame");
    assert!(matches!(
        step,
        ForwardStep::Forwarded {
            payload_bytes: Some(6),
            ..
        }
    ));
    let out_mark = egress.drain_mark();
    let lease = egress
        .poll(out_handle, out_mark)
        .expect("poll")
        .expect("ready");
    assert_eq!(egress.payload(&lease), Ok(Some(&b"intact"[..])));
    let _ = egress.release(lease).expect("release");
    assert_no_slot_leaks(&ingress, &egress, &kernel);
}

#[test]
fn ingress_payload_read_and_copy_faults_preserve_origin_and_never_retry_egress() {
    // Part A: Held route (`Rx::payload` fails with normally-retryable UNAVAILABLE):
    // must abort egress once, NEVER retry egress, discard kernel slot, and report IngressRead.
    {
        let src = topic(0x212);
        let mut ingress = Bus::new(TransportOrigin(1));
        let mut egress = Bus::new(TransportOrigin(2));
        let in_handle = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut kernel = make_kernel(make_descriptor(
            src.clone(),
            LoanAccess::Held,
            64,
            2,
            OverflowStrategy::Oldest,
        ));
        let binding = ForwardingBinding {
            route_id: ROUTE_ID,
            ingress: in_handle,
            egress: out_handle,
            metadata: MetadataEvidence::reused(
                0,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        enqueue_on_ingress(
            &mut ingress,
            in_handle,
            IngressFrame {
                source: &src,
                id: uuid_at(CREATED_MS, 1),
                ttl_ms: 50,
                reserve_len: Some(4),
                payload: Some(b"read"),
                encoded_meta: None,
            },
        );
        let mark = ingress.drain_mark();
        let (reserve_calls, abort_calls, commit_calls, err) = {
            let mut rx = CountingRx::new(&mut ingress, false);
            rx.fail_payload = Some(UStatusCode::UNAVAILABLE);
            let mut tx = FaultTx::new(&mut egress, CommitBehavior::PassThrough);
            let err = ForwardDriver::new(&mut kernel, &mut rx, &mut tx)
                .drain(binding, mark, 4, Some(WALL_MS))
                .expect_err("ingress payload read fault must stop drain");
            (tx.reserve_calls, tx.abort_calls, tx.commit_calls, err)
        };
        assert_eq!(
            reserve_calls, 1,
            "ingress read fault must NOT retry egress reserve"
        );
        assert_eq!(abort_calls, 1);
        assert_eq!(commit_calls, 0);
        assert_eq!(
            err,
            DrainError {
                summary: DrainSummary {
                    processed: 1,
                    forwarded: 0,
                    uncertain_commits: 0,
                    deferred_lost: 0,
                    not_forwarded: 1,
                },
                error: DriverError::Step(StepFault::IngressRead {
                    route: ROUTE_ID,
                    ordinal: 0,
                    attempts: 1,
                    status: UStatusCode::UNAVAILABLE,
                }),
            }
        );
        assert_no_slot_leaks(&ingress, &egress, &kernel);
    }

    // Part B: SourceAccess route (`Rx::copy_payload_into` fails with FAILED_PRECONDITION):
    // must abort egress once, report IngressRead (preserving ingress origin), zero leaks.
    {
        let src = topic(0x213);
        let mut ingress = Bus::new(TransportOrigin(3));
        let mut egress = Bus::new(TransportOrigin(4));
        let in_handle = setup_bus_route(
            &mut ingress,
            &src,
            AdmissionPath::SnapshotUntrustedWriter,
            64,
        );
        let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut kernel = make_kernel(make_descriptor(
            src.clone(),
            LoanAccess::SourceAccess,
            64,
            2,
            OverflowStrategy::Oldest,
        ));
        let binding = ForwardingBinding {
            route_id: ROUTE_ID,
            ingress: in_handle,
            egress: out_handle,
            metadata: MetadataEvidence::reused(
                0,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: Some(42),
        };
        enqueue_on_ingress(
            &mut ingress,
            in_handle,
            IngressFrame {
                source: &src,
                id: uuid_at(CREATED_MS, 2),
                ttl_ms: 50,
                reserve_len: Some(4),
                payload: Some(b"copy"),
                encoded_meta: None,
            },
        );
        let mark = ingress.drain_mark();
        let (reserve_calls, abort_calls, commit_calls, err) = {
            let mut rx = CountingRx::new(&mut ingress, true);
            rx.fail_copy = Some(UStatusCode::FAILED_PRECONDITION);
            let mut tx = FaultTx::new(&mut egress, CommitBehavior::PassThrough);
            let err = ForwardDriver::new(&mut kernel, &mut rx, &mut tx)
                .forward_one(binding, mark, Some(WALL_MS))
                .expect_err("ingress copy fault must preserve ingress origin");
            (tx.reserve_calls, tx.abort_calls, tx.commit_calls, err)
        };
        assert_eq!(reserve_calls, 1);
        assert_eq!(abort_calls, 1);
        assert_eq!(commit_calls, 0);
        assert_eq!(
            err,
            DriverError::Step(StepFault::IngressRead {
                route: ROUTE_ID,
                ordinal: 0,
                attempts: 1,
                status: UStatusCode::FAILED_PRECONDITION,
            })
        );
        assert_no_slot_leaks(&ingress, &egress, &kernel);
    }
}

#[test]
fn metadata_evidence_validated_against_actual_wire_operation() {
    let src = topic(0x214);
    let mut ingress = Bus::new(TransportOrigin(1));
    let mut egress = Bus::new(TransportOrigin(2));
    let in_handle = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let out_handle = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let mut kernel = make_kernel(make_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        2,
        OverflowStrategy::Oldest,
    ));

    // Case 1: `Reused + Claimed` without raw metadata bytes MUST be refused before egress reserve.
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 1),
            ttl_ms: 50,
            reserve_len: Some(4),
            payload: Some(b"raw0"),
            encoded_meta: None,
        },
    );
    let claimed_binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in_handle,
        egress: out_handle,
        metadata: MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Claimed),
        native_representation: None,
    };
    let mark1 = ingress.drain_mark();
    let (reserves1, step1) = {
        let mut tx = FaultTx::new(&mut egress, CommitBehavior::PassThrough);
        let step = ForwardDriver::new(&mut kernel, &mut ingress, &mut tx)
            .forward_one(claimed_binding, mark1, Some(WALL_MS))
            .expect("missing raw metadata for Claimed must discard cleanly");
        (tx.reserve_calls, step)
    };
    assert_eq!(reserves1, 0, "must not reserve egress without raw metadata");
    assert_eq!(
        step1,
        ForwardStep::Discarded {
            route: ROUTE_ID,
            ordinal: 0,
            attempts: 1,
            cause: ForwardError::MetadataUnsupported,
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
        }
    );
    assert_eq!(
        kernel
            .losses(ROUTE_ID)
            .expect("losses")
            .count(ForwardError::MetadataUnsupported),
        1
    );
    assert_no_slot_leaks(&ingress, &egress, &kernel);

    // Case 2: `Converted` without converted bytes on opaque ForwardDriver MUST be refused
    // before any egress reserve.
    enqueue_on_ingress(
        &mut ingress,
        in_handle,
        IngressFrame {
            source: &src,
            id: uuid_at(CREATED_MS, 2),
            ttl_ms: 50,
            reserve_len: Some(4),
            payload: Some(b"conv"),
            encoded_meta: Some(b"orig-meta"),
        },
    );
    let converted_binding = ForwardingBinding {
        route_id: ROUTE_ID,
        ingress: in_handle,
        egress: out_handle,
        metadata: MetadataEvidence::converted(
            0,
            CoverageChange::Unchanged,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: None,
    };
    let mark2 = ingress.drain_mark();
    let (reserves2, step2) = {
        let mut tx = FaultTx::new(&mut egress, CommitBehavior::PassThrough);
        let step = ForwardDriver::new(&mut kernel, &mut ingress, &mut tx)
            .forward_one(converted_binding, mark2, Some(WALL_MS))
            .expect("Converted without converted bytes must discard cleanly");
        (tx.reserve_calls, step)
    };
    assert_eq!(
        reserves2, 0,
        "must not reserve egress for Converted without converted bytes"
    );
    assert_eq!(
        step2,
        ForwardStep::Discarded {
            route: ROUTE_ID,
            ordinal: 1,
            attempts: 0,
            cause: ForwardError::MetadataUnsupported,
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
        }
    );
    assert_eq!(
        kernel
            .losses(ROUTE_ID)
            .expect("losses")
            .count(ForwardError::MetadataUnsupported),
        2
    );
    assert_no_slot_leaks(&ingress, &egress, &kernel);
}
