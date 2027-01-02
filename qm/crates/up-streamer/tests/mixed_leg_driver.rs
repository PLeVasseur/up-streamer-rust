// SPDX-License-Identifier: Apache-2.0
#![cfg(test)]

//! Integration tests for the QM generic mixed-leg forwarding driver
//! (`UNPROVED_IN_AENEAS`) over `up_core::loopback::Loopback` and
//! `up_transport_inmemory::InMemoryTransport`, exercising:
//! - SHM -> Classic (`Rx -> UTransport`) on both `Held` and `SourceAccess` legs,
//!   including explicit `!Send + !Sync` `Rx` (`PhantomData<Rc<()>>`) dropped
//!   BEFORE polling a `Send` `ForwardOneFuture` on another thread,
//! - strict SHM ingress lease release BEFORE returning `ForwardOneFuture` and
//!   BEFORE any `.await` (including across a `Poll::Pending` suspension),
//! - all 3 cancellation drop points on `ForwardOneFuture` (unpolled, pending
//!   before handoff, pending after handoff) plus teardown-time handoff and
//!   `drain` cancellation -> 0 stranded slots, 0 retries on `Uncertain`, next
//!   frame forwards cleanly,
//! - exact metadata round-trip preservation (`encode(decode(bytes)) == bytes`)
//!   rejecting unknown/unmapped wire fields and header mismatches, plus
//!   fail-closed normalization of bogus codec `Err(OK)` to `INTERNAL`,
//! - fail-closed post-acceptance / uncertain Classic send handling (never retry)
//!   vs pre-acceptance `NotExposed` retries,
//! - Classic -> SHM (`UListener -> Tx`) direct listener (with upfront binding
//!   validation in `ClassicToShmListener::new`) and bounded inbox paths over
//!   `InMemoryTransport` including `!Send + !Sync` `Tx` (`PhantomData<Rc<()>>`),
//!   rejecting `Reused` / `Claimed` placements without raw ingress bytes before
//!   encoding and before `Tx::reserve`,
//! - rejection of native-loan bindings/routes before ingress consumption and
//!   enforcement of serialized `encoding_filter` on both directions,
//! - advancing deterministic `WallClock` resampling at admission, every submit
//!   start, every retry, every failed disposition, and across drained frames
//!   while keeping late acks of on-time submits final,
//! - continuous unwind-safe custody of SHM leases, SHM transmit reservations,
//!   and kernel ordinals across caught panics in clocks, codecs, ingress/egress
//!   transports, send polling, and drop-time cancellation on both legs,
//! - `up_core::WireCodec` bridging via `CoreAttributesCodec` (including
//!   fallible scratch reservation for oversized configured buffer caps).

use std::cell::Cell;
use std::future::Future;
use std::marker::PhantomData;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};
use up_core::frame::{AdmissionPath, DrainMark, TransportOrigin};
use up_core::lease::{LeaseError, RxLease, TxReservation};
use up_core::loopback::Loopback;
use up_core::{
    DrainProfile, EncodingId, FrameMetaRef, LeaseEvidence, RefusalCode, ReleaseOutcome,
    RouteDirection, RouteHandle, RouteSetup, RouteSpec, Rx, TopicAddress, Tx, UAttributesRef,
    UCode, UMessageType, UPriority, UStatusCode, UUID, UUri, WireCodec, WireFormatId,
};
use up_rust::platform::{MonotonicClock, WallClock};
use up_rust::rt::block_on;
use up_rust::{
    BoxFuture, CommitError, Exposure, ListenerGuard, SendFuture, TransportId, TransportIdentity,
    UAttributes, UListener, UMessage, UStatus, UTransport, WireDecoder, WireEncoder,
};
use up_streamer::{
    ClassicInboxListener, ClassicToShmBinding, ClassicToShmDriver, ClassicToShmError,
    ClassicToShmListener, ClassicToShmStep, ClassicToShmSummary, CoreAttributesCodec,
    ForwardOneFuture, MetadataRejectReason, ShmPreSendOutcome, ShmToClassicBinding,
    ShmToClassicDrainError, ShmToClassicDrainSummary, ShmToClassicDriver, ShmToClassicError,
    ShmToClassicFault, ShmToClassicStep, StreamerConfig, StreamerEngine, decode_exact_roundtrip,
    encode_verified_metadata,
};
use up_streamer_core::{
    CarrierLeg, CarrierPlacement, CoverageChange, EncodingFilter, ForwardError, LoanAccess,
    MetadataEvidence, MetadataSource, NativeIdentity, OverflowStrategy, PayloadPolicy,
    ProtectionClaim, QueuePolicy, RetryCodes, RetryPolicy, RouteDescriptor, RouteError,
    RouteLimits, RoutePath, UStreamerKernel, ValidatedStreamerConfig,
};
use up_transport_inmemory::{InMemoryTransport, TransportConfig};

const SLOTS: usize = 4;
const MTU: usize = 64;
const TOKEN_CAP: usize = 32;
const TRACE_CAP: usize = 64;

type Bus = Loopback<SLOTS, MTU, TOKEN_CAP, TRACE_CAP>;
type Kernel = UStreamerKernel<2, 8, 4, 1, 2>;
type Config = ValidatedStreamerConfig<2, 8, 4, 1, 2>;

const ROUTE_ID: u32 = 1;
const CREATED_MS: u64 = 1_000;
const WALL_MS: u64 = 1_000;
const FIXED_WALL: FixedClock = FixedClock(WALL_MS);
const WIRE_FMT: WireFormatId = WireFormatId(1);

const TAG_KIND: u8 = 1;
const TAG_ID: u8 = 2;
const TAG_SOURCE: u8 = 3;
const TAG_PRIORITY: u8 = 4;
const TAG_TTL: u8 = 5;
const TAG_ENCODING: u8 = 6;
const TAG_UNKNOWN_EXT: u8 = 0xFE;

fn topic(service: u16) -> UUri {
    UUri::local(service, 1, 1, 0x8001).expect("concrete topic")
}

fn uuid_at(ms: u64, seq: u64) -> UUID {
    UUID::from_words((ms << 16) | 0x7000, (1u64 << 63) | seq)
}

#[derive(Debug)]
struct FixedClock(u64);

impl WallClock for FixedClock {
    fn now_ms(&self) -> Option<u64> {
        Some(self.0)
    }
}

impl MonotonicClock for FixedClock {
    fn tick_ms(&self) -> Option<u64> {
        Some(self.0)
    }
}

fn in_memory_at(ms: u64) -> Arc<InMemoryTransport> {
    Arc::new(InMemoryTransport::with_clocks(
        TransportConfig::default(),
        Arc::new(FixedClock(ms)),
        Arc::new(FixedClock(ms)),
    ))
}

fn make_shm_to_classic_descriptor(
    source: UUri,
    loan_access: LoanAccess,
    max_payload: u64,
    retries: u8,
) -> RouteDescriptor<1, 2> {
    let transient = RetryCodes::new().including(UCode::Unavailable);
    RouteDescriptor {
        id: ROUTE_ID,
        source,
        path: RoutePath {
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Bytes,
            ingress_native: None,
            egress_native: None,
            loan_access,
            output_layout: 0,
        },
        payload: PayloadPolicy {
            declared_native: None,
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
            overflow: OverflowStrategy::Oldest,
        },
        monitors: [Some(7)],
    }
}

fn make_classic_to_shm_descriptor(
    source: UUri,
    max_payload: u64,
    retries: u8,
) -> RouteDescriptor<1, 2> {
    let transient = RetryCodes::new().including(UCode::Unavailable);
    RouteDescriptor {
        id: ROUTE_ID,
        source,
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
            overflow: OverflowStrategy::Oldest,
        },
        monitors: [Some(7)],
    }
}

fn make_native_slot_descriptor(
    source: UUri,
    loan_access: LoanAccess,
    max_payload: u64,
    retries: u8,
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
            overflow: OverflowStrategy::Oldest,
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

struct ShmFrame<'a> {
    source: &'a UUri,
    id: UUID,
    ttl_ms: u32,
    payload: Option<&'a [u8]>,
    encoded_meta: Option<&'a [u8]>,
}

fn enqueue_shm(bus: &mut Bus, route: RouteHandle, frame: ShmFrame<'_>) {
    let mut attrs =
        UAttributesRef::publish(frame.id, TopicAddress::new(frame.source).expect("topic"))
            .expect("valid id")
            .with_ttl(frame.ttl_ms);
    if frame.payload.is_some() {
        attrs = attrs.with_encoding(EncodingId(1));
    }
    let meta =
        FrameMetaRef::for_len(&attrs, frame.payload.map(<[u8]>::len), WIRE_FMT).expect("meta");
    let tx = bus
        .reserve(route, &meta, frame.encoded_meta)
        .expect("reserve");
    let written = match frame.payload {
        None => None,
        Some(bytes) => {
            let slot = bus.slot_mut(&tx).expect("slot");
            slot[..bytes.len()].copy_from_slice(bytes);
            Some(u32::try_from(bytes.len()).expect("u32 len"))
        }
    };
    bus.commit(tx, written).expect("commit");
}

fn assert_bus_and_kernel_clean(bus: &Bus, kernel: &Kernel) {
    assert_eq!(bus.free_slots(), SLOTS, "SHM slots leaked");
    assert!(bus.verify_free_slots_wiped(), "SHM free slots not wiped");
    assert_eq!(kernel.occupied(ROUTE_ID), Ok(0), "kernel slot leaked");
    assert_eq!(
        kernel.awaiting_release(ROUTE_ID),
        Ok(0),
        "kernel slot awaiting release"
    );
    assert_eq!(
        kernel.has_internal_fault(ROUTE_ID),
        Ok(false),
        "kernel internal fault latched"
    );
}

fn assert_send_unpin<T: Send + Unpin>() {}

/// Deterministic test TLV header codec implementing `up_rust::AttributesCodec`.
///
/// Decoders silently skip unknown extension tag `0xFE` (modeling forward-compatible
/// wire schemas such as Protobuf), so any frame carrying `0xFE` fails the strict
/// `encode(decode(bytes)) == bytes` round-trip check.
#[derive(Default, Debug)]
struct MockAttributesCodec {
    fail_encode: Option<UCode>,
    fail_decode: Option<UCode>,
    lossy_zero_ttl_on_encode: bool,
}

fn encode_publish_tlv(value: &UAttributes, ttl: u32, out: &mut Vec<u8>) -> Result<(), UStatus> {
    if value.kind() != UMessageType::Publish {
        return Err(UStatus::fail(
            UCode::Unimplemented,
            "mock codec only encodes Publish",
        ));
    }
    let (hi, lo) = (value.id().msb(), value.id().lsb());
    let src_text = value.source().to_string();
    let src_bytes = src_text.as_bytes();
    let src_len = u8::try_from(src_bytes.len())
        .map_err(|_| UStatus::fail(UCode::OutOfRange, "source URI too long for mock TLV"))?;

    out.extend_from_slice(&[TAG_KIND, 1, 1]);
    out.extend_from_slice(&[TAG_ID, 16]);
    out.extend_from_slice(&hi.to_be_bytes());
    out.extend_from_slice(&lo.to_be_bytes());
    out.extend_from_slice(&[TAG_SOURCE, src_len]);
    out.extend_from_slice(src_bytes);
    out.extend_from_slice(&[TAG_PRIORITY, 4]);
    out.extend_from_slice(&value.priority().to_be_bytes());
    out.extend_from_slice(&[TAG_TTL, 4]);
    out.extend_from_slice(&ttl.to_be_bytes());
    if let Some(enc) = value.encoding() {
        out.extend_from_slice(&[TAG_ENCODING, 2]);
        out.extend_from_slice(&enc.0.to_be_bytes());
    }
    Ok(())
}

fn decode_publish_tlv(bytes: &[u8]) -> Result<UAttributes, UStatus> {
    let mut pos = 0usize;
    let mut kind_seen = false;
    let mut id: Option<UUID> = None;
    let mut source: Option<UUri> = None;
    let mut priority: Option<i32> = None;
    let mut ttl: Option<u32> = None;
    let mut encoding: Option<EncodingId> = None;

    while pos < bytes.len() {
        let Some(hdr_end) = pos.checked_add(2) else {
            return Err(UStatus::fail(UCode::InvalidArgument, "TLV offset overflow"));
        };
        if hdr_end > bytes.len() {
            return Err(UStatus::fail(UCode::InvalidArgument, "truncated TLV"));
        }
        let tag = bytes[pos];
        let len_pos = pos.saturating_add(1);
        let len = usize::from(bytes[len_pos]);
        pos = hdr_end;
        let Some(val_end) = pos.checked_add(len) else {
            return Err(UStatus::fail(UCode::InvalidArgument, "TLV len overflow"));
        };
        if val_end > bytes.len() {
            return Err(UStatus::fail(UCode::InvalidArgument, "truncated TLV value"));
        }
        let val = &bytes[pos..val_end];
        pos = val_end;

        match tag {
            TAG_KIND => {
                if val != [1] {
                    return Err(UStatus::fail(UCode::InvalidArgument, "unsupported kind"));
                }
                kind_seen = true;
            }
            TAG_ID => {
                if val.len() != 16 {
                    return Err(UStatus::fail(UCode::InvalidArgument, "bad uuid len"));
                }
                let hi = u64::from_be_bytes(val[0..8].try_into().expect("8 bytes"));
                let lo = u64::from_be_bytes(val[8..16].try_into().expect("8 bytes"));
                id = Some(UUID::from_words(hi, lo));
            }
            TAG_SOURCE => {
                let text = std::str::from_utf8(val)
                    .map_err(|_| UStatus::fail(UCode::InvalidArgument, "bad uri utf8"))?;
                let uri: UUri = text.parse().map_err(UStatus::from)?;
                source = Some(uri);
            }
            TAG_PRIORITY => {
                if val.len() != 4 {
                    return Err(UStatus::fail(UCode::InvalidArgument, "bad priority len"));
                }
                priority = Some(i32::from_be_bytes(val.try_into().expect("4 bytes")));
            }
            TAG_TTL => {
                if val.len() != 4 {
                    return Err(UStatus::fail(UCode::InvalidArgument, "bad ttl len"));
                }
                ttl = Some(u32::from_be_bytes(val.try_into().expect("4 bytes")));
            }
            TAG_ENCODING => {
                if val.len() != 2 {
                    return Err(UStatus::fail(UCode::InvalidArgument, "bad encoding len"));
                }
                encoding = Some(EncodingId(u16::from_be_bytes(
                    val.try_into().expect("2 bytes"),
                )));
            }
            TAG_UNKNOWN_EXT => {
                // Unknown extension field silently ignored by decoder -> caught by
                // strict `encode(decode(bytes)) == bytes` round-trip check.
            }
            _ => {
                return Err(UStatus::fail(UCode::InvalidArgument, "unexpected tag"));
            }
        }
    }

    if !kind_seen {
        return Err(UStatus::fail(UCode::InvalidArgument, "missing kind"));
    }
    let mut attrs = UAttributes::publish(
        id.ok_or_else(|| UStatus::fail(UCode::InvalidArgument, "missing id"))?,
        source.ok_or_else(|| UStatus::fail(UCode::InvalidArgument, "missing source"))?,
    )
    .map_err(UStatus::from)?;
    if let Some(p) = priority
        && let Some(prio) = UPriority::from_i32(p).map_err(UStatus::from)?
    {
        attrs = attrs.with_priority(prio);
    }
    if let Some(t) = ttl {
        attrs = attrs.with_ttl(t);
    }
    if let Some(enc) = encoding {
        attrs = attrs.with_encoding(enc);
    }
    Ok(attrs)
}

impl WireEncoder<UAttributes> for MockAttributesCodec {
    fn encode(&self, value: &UAttributes, out: &mut Vec<u8>) -> Result<(), UStatus> {
        if let Some(code) = self.fail_encode {
            return Err(UStatus::fail(code, "injected encode failure"));
        }
        let ttl = if self.lossy_zero_ttl_on_encode {
            0
        } else {
            value.ttl()
        };
        let mut tmp = Vec::new();
        encode_publish_tlv(value, ttl, &mut tmp)?;
        out.extend_from_slice(&tmp);
        Ok(())
    }
}

impl WireDecoder<UAttributes> for MockAttributesCodec {
    fn decode(&self, bytes: &[u8]) -> Result<UAttributes, UStatus> {
        if let Some(code) = self.fail_decode {
            return Err(UStatus::fail(code, "injected decode failure"));
        }
        decode_publish_tlv(bytes)
    }
}

#[derive(Default)]
struct CountingCodec(AtomicUsize);

impl WireEncoder<UAttributes> for CountingCodec {
    fn encode(&self, value: &UAttributes, out: &mut Vec<u8>) -> Result<(), UStatus> {
        self.0.fetch_add(1, Ordering::SeqCst);
        MockAttributesCodec::default().encode(value, out)
    }
}

impl WireDecoder<UAttributes> for CountingCodec {
    fn decode(&self, bytes: &[u8]) -> Result<UAttributes, UStatus> {
        MockAttributesCodec::default().decode(bytes)
    }
}

/// Test `up_core::WireCodec` implementing the same TLV format over fixed-capacity
/// `up_core::UAttributes<TOKEN_CAP, TRACE_CAP>`.
struct MockCoreWireCodec;

impl WireCodec for MockCoreWireCodec {
    type Message = up_core::UAttributes<TOKEN_CAP, TRACE_CAP>;

    fn wire_format(&self) -> WireFormatId {
        WIRE_FMT
    }

    fn encode(&self, msg: &Self::Message, out: &mut [u8]) -> Result<usize, UStatusCode> {
        let owned = UAttributes::try_from(msg).map_err(|_| UStatusCode::INVALID_ARGUMENT)?;
        let mut buf = Vec::new();
        MockAttributesCodec::default()
            .encode(&owned, &mut buf)
            .map_err(|s| s.code())?;
        if buf.len() > out.len() {
            return Err(UStatusCode::RESOURCE_EXHAUSTED);
        }
        out[..buf.len()].copy_from_slice(&buf);
        Ok(buf.len())
    }

    fn decode_into(&self, bytes: &[u8], out: &mut Self::Message) -> Result<(), UStatusCode> {
        let owned = MockAttributesCodec::default()
            .decode(bytes)
            .map_err(|s| s.code())?;
        let core = owned
            .to_core::<TOKEN_CAP, TRACE_CAP>()
            .map_err(|_| UStatusCode::RESOURCE_EXHAUSTED)?;
        *out = core;
        Ok(())
    }
}

/// Explicitly `!Send + !Sync` instrumented `Rx` wrapper (`PhantomData<Rc<()>>`)
/// tracking whether an SHM ingress lease is currently held, call counts, and
/// injectable faults.
struct LocalObservingRx<'a> {
    inner: &'a mut Bus,
    lease_held: Arc<AtomicBool>,
    forbid_payload: bool,
    poll_calls: usize,
    release_calls: Arc<AtomicUsize>,
    payload_calls: Cell<usize>,
    copy_calls: Cell<usize>,
    metadata_bytes_calls: Cell<usize>,
    fail_poll_after: Option<(usize, UStatusCode)>,
    fail_metadata_bytes_after: Option<(usize, UStatusCode)>,
    fail_copy: Option<UStatusCode>,
    fail_release: Option<UStatusCode>,
    _local_only: PhantomData<Rc<()>>,
}

impl<'a> LocalObservingRx<'a> {
    fn new(inner: &'a mut Bus, lease_held: Arc<AtomicBool>, forbid_payload: bool) -> Self {
        Self {
            inner,
            lease_held,
            forbid_payload,
            poll_calls: 0,
            release_calls: Arc::new(AtomicUsize::new(0)),
            payload_calls: Cell::new(0),
            copy_calls: Cell::new(0),
            metadata_bytes_calls: Cell::new(0),
            fail_poll_after: None,
            fail_metadata_bytes_after: None,
            fail_copy: None,
            fail_release: None,
            _local_only: PhantomData,
        }
    }
}

impl Rx for LocalObservingRx<'_> {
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
        if let Some((after, code)) = self.fail_poll_after
            && self.poll_calls >= after
        {
            self.poll_calls = self.poll_calls.saturating_add(1);
            return Err(code);
        }
        self.poll_calls = self.poll_calls.saturating_add(1);
        let polled = self.inner.poll(route, mark)?;
        if polled.is_some() {
            self.lease_held.store(true, Ordering::SeqCst);
        }
        Ok(polled)
    }

    fn meta(&self, lease: &RxLease) -> Result<FrameMetaRef<'_>, UStatusCode> {
        self.inner.meta(lease)
    }

    fn metadata_bytes(&self, lease: &RxLease) -> Result<Option<&[u8]>, UStatusCode> {
        let count = self.metadata_bytes_calls.get();
        self.metadata_bytes_calls.set(count.saturating_add(1));
        if let Some((after, code)) = self.fail_metadata_bytes_after
            && count >= after
        {
            return Err(code);
        }
        self.inner.metadata_bytes(lease)
    }

    fn lease_evidence(&self, lease: &RxLease) -> Result<LeaseEvidence, UStatusCode> {
        self.inner.lease_evidence(lease)
    }

    fn payload(&self, lease: &RxLease) -> Result<Option<&[u8]>, UStatusCode> {
        self.payload_calls
            .set(self.payload_calls.get().saturating_add(1));
        assert!(
            !self.forbid_payload,
            "Rx::payload() must NEVER be called on a SourceAccess route"
        );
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
        self.release_calls.fetch_add(1, Ordering::SeqCst);
        self.lease_held.store(false, Ordering::SeqCst);
        if let Some(code) = self.fail_release {
            let _ = self.inner.release(lease);
            return Err(LeaseError::consumed(code));
        }
        self.inner.release(lease)
    }
}

/// Explicitly `!Send + !Sync` SHM `Tx` wrapper (`PhantomData<Rc<()>>`) modeling
/// single-worker SHM egress transports drained via `ClassicInboxListener`.
struct LocalOnlyTx {
    inner: Bus,
    _local_only: PhantomData<Rc<()>>,
}

impl LocalOnlyTx {
    fn new(inner: Bus) -> Self {
        Self {
            inner,
            _local_only: PhantomData,
        }
    }
}

impl Tx for LocalOnlyTx {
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
        self.inner.commit(reservation, written)
    }

    fn abort(&mut self, reservation: TxReservation) -> Result<(), LeaseError<TxReservation>> {
        self.inner.abort(reservation)
    }
}

/// Future that yields `Poll::Pending` once (self-waking) and asserts that the
/// SHM ingress lease is NOT held on every single poll.
struct YieldAssertLeaseReleased {
    yielded: bool,
    lease_held: Arc<AtomicBool>,
    release_calls: Arc<AtomicUsize>,
    min_releases_seen: usize,
}

impl Future for YieldAssertLeaseReleased {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        assert!(
            !self.lease_held.load(Ordering::SeqCst),
            "SHM RxLease MUST be released BEFORE any .await point"
        );
        assert!(
            self.release_calls.load(Ordering::SeqCst) >= self.min_releases_seen,
            "SHM Rx::release must have completed before polling Classic UTransport::send"
        );
        if !self.yielded {
            self.yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    }
}

#[derive(Clone, Copy)]
enum ClassicSendFault {
    PassThrough,
    PostAcceptanceUncertain(UCode),
    PreAcceptanceNotExposedFirstN { remaining: usize, code: UCode },
}

/// Instrumented Classic `UTransport` over `InMemoryTransport` verifying
/// release-before-await ordering and injecting pre/post-acceptance send faults.
struct ObservingClassicTransport {
    inner: Arc<InMemoryTransport>,
    lease_held: Arc<AtomicBool>,
    release_calls: Arc<AtomicUsize>,
    send_calls: AtomicUsize,
    fault: std::sync::Mutex<ClassicSendFault>,
    yield_before_send: bool,
}

impl ObservingClassicTransport {
    fn new(
        inner: Arc<InMemoryTransport>,
        lease_held: Arc<AtomicBool>,
        release_calls: Arc<AtomicUsize>,
        fault: ClassicSendFault,
        yield_before_send: bool,
    ) -> Self {
        Self {
            inner,
            lease_held,
            release_calls,
            send_calls: AtomicUsize::new(0),
            fault: std::sync::Mutex::new(fault),
            yield_before_send,
        }
    }

    fn send_calls(&self) -> usize {
        self.send_calls.load(Ordering::SeqCst)
    }

    fn execute_send(&self, message: UMessage) -> SendFuture<'static> {
        let call_num = self
            .send_calls
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1);
        assert!(
            !self.lease_held.load(Ordering::SeqCst),
            "SHM RxLease MUST already be released before UTransport::send is called"
        );

        let action = {
            let mut fault = self.fault.lock().expect("fault lock");
            match &mut *fault {
                ClassicSendFault::PassThrough => None,
                ClassicSendFault::PostAcceptanceUncertain(code) => {
                    Some((Exposure::Uncertain, *code))
                }
                ClassicSendFault::PreAcceptanceNotExposedFirstN { remaining, code } => {
                    if *remaining > 0 {
                        *remaining = remaining.saturating_sub(1);
                        Some((Exposure::NotExposed, *code))
                    } else {
                        None
                    }
                }
            }
        };

        let inner = Arc::clone(&self.inner);
        let lease_held = Arc::clone(&self.lease_held);
        let release_calls = Arc::clone(&self.release_calls);
        let do_yield = self.yield_before_send;

        match action {
            Some((Exposure::NotExposed, code)) => SendFuture::not_exposed(Box::pin(async move {
                if do_yield {
                    YieldAssertLeaseReleased {
                        yielded: false,
                        lease_held,
                        release_calls,
                        min_releases_seen: 1,
                    }
                    .await;
                }
                Err(CommitError::not_exposed(UStatus::fail(
                    code,
                    "injected pre-acceptance NotExposed refusal",
                )))
            })),
            Some((Exposure::Uncertain, code)) => {
                let exposed = Arc::new(AtomicBool::new(true));
                SendFuture::new(
                    Box::pin(async move {
                        if do_yield {
                            YieldAssertLeaseReleased {
                                yielded: false,
                                lease_held,
                                release_calls,
                                min_releases_seen: 1,
                            }
                            .await;
                        }
                        let _ = inner.send(message).await;
                        let err = CommitError::try_new(
                            UStatus::fail(code, "injected post-acceptance uncertain error"),
                            Exposure::Uncertain,
                        )
                        .expect("non-ok CommitError");
                        Err(err)
                    }),
                    exposed,
                )
            }
            None => {
                let exposed = Arc::new(AtomicBool::new(false));
                let exposed_inner = Arc::clone(&exposed);
                SendFuture::new(
                    Box::pin(async move {
                        if do_yield {
                            YieldAssertLeaseReleased {
                                yielded: false,
                                lease_held,
                                release_calls,
                                min_releases_seen: call_num.min(1),
                            }
                            .await;
                        }
                        exposed_inner.store(true, Ordering::Release);
                        inner.send(message).await
                    }),
                    exposed,
                )
            }
        }
    }
}

impl TransportIdentity for ObservingClassicTransport {
    fn transport_id(&self) -> TransportId {
        self.inner.transport_id()
    }
}

impl UTransport for ObservingClassicTransport {
    fn send(&self, message: UMessage) -> SendFuture<'_> {
        self.execute_send(message)
    }

    fn send_owned(self: Arc<Self>, message: UMessage) -> SendFuture<'static> {
        self.execute_send(message)
    }

    fn register_listener<'a>(
        &'a self,
        source: &'a UUri,
        sink: Option<&'a UUri>,
        listener: Arc<dyn UListener>,
    ) -> BoxFuture<'a, Result<ListenerGuard, UStatus>> {
        UTransport::register_listener(self.inner.as_ref(), source, sink, listener)
    }
}

#[derive(Copy, Clone, Debug)]
enum TxCommitFault {
    PassThrough,
    FailNotExposedFirstN { remaining: usize, code: UStatusCode },
    UncertainOnce(UStatusCode),
}

#[derive(Debug)]
struct FaultShmTx {
    inner: Bus,
    commit_fault: TxCommitFault,
    fail_slot_mut_first_n: usize,
    reserve_calls: usize,
    commit_calls: usize,
    abort_calls: usize,
}

impl FaultShmTx {
    fn new(inner: Bus, commit_fault: TxCommitFault) -> Self {
        Self {
            inner,
            commit_fault,
            fail_slot_mut_first_n: 0,
            reserve_calls: 0,
            commit_calls: 0,
            abort_calls: 0,
        }
    }
}

impl Tx for FaultShmTx {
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
        self.inner.reserve(route, meta, encoded_meta)
    }

    fn slot_mut(&mut self, reservation: &TxReservation) -> Result<&mut [u8], UStatusCode> {
        if self.fail_slot_mut_first_n > 0 {
            self.fail_slot_mut_first_n = self.fail_slot_mut_first_n.saturating_sub(1);
            return Err(UStatusCode::UNAVAILABLE);
        }
        self.inner.slot_mut(reservation)
    }

    fn commit(
        &mut self,
        reservation: TxReservation,
        written: Option<u32>,
    ) -> Result<(), LeaseError<TxReservation>> {
        self.commit_calls = self.commit_calls.saturating_add(1);
        match self.commit_fault {
            TxCommitFault::PassThrough => self.inner.commit(reservation, written),
            TxCommitFault::FailNotExposedFirstN {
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
            TxCommitFault::UncertainOnce(code) => {
                let _ = self.inner.abort(reservation);
                Err(LeaseError::uncertain(code))
            }
        }
    }

    fn abort(&mut self, reservation: TxReservation) -> Result<(), LeaseError<TxReservation>> {
        self.abort_calls = self.abort_calls.saturating_add(1);
        self.inner.abort(reservation)
    }
}

fn single_slot_engine(src: &UUri) -> StreamerEngine {
    StreamerEngine::new(StreamerConfig {
        source: src.clone(),
        allowed_encoding: 1,
        max_payload: 64,
    })
    .expect("valid single-slot engine")
}

fn enqueue_single_shm_frame(src: &UUri, origin: u32, seq: u64) -> (Bus, ShmToClassicBinding) {
    let mut bus = Bus::new(TransportOrigin(origin));
    let route = setup_bus_route(&mut bus, src, AdmissionPath::DirectTrustedSealed, 64);
    let id = uuid_at(CREATED_MS, seq);
    let attrs = UAttributes::publish(id, src.clone())
        .expect("publish")
        .with_ttl(50)
        .with_encoding(EncodingId(1));
    let mut raw = Vec::new();
    MockAttributesCodec::default()
        .encode(&attrs, &mut raw)
        .expect("encode");
    enqueue_shm(
        &mut bus,
        route,
        ShmFrame {
            source: src,
            id,
            ttl_ms: 50,
            payload: Some(b"payload"),
            encoded_meta: Some(&raw),
        },
    );
    (
        bus,
        ShmToClassicBinding {
            route_id: ROUTE_ID,
            ingress: route,
            metadata: MetadataEvidence::reused(
                0,
                CoverageChange::Unchanged,
                ProtectionClaim::Claimed,
            ),
            native_representation: None,
            require_raw_metadata: true,
        },
    )
}

#[test]
fn shm_to_classic_held_and_source_access_release_local_rx_before_await() {
    // Structural guarantee: `ForwardOneFuture` is `Send + Unpin` and does NOT
    // borrow `Rx` or `AttributesCodec`.
    assert_send_unpin::<ForwardOneFuture<'_, InMemoryTransport, 2, 8, 4, 1, 2>>();
    assert_send_unpin::<ForwardOneFuture<'_, InMemoryTransport, 1, 1, 0, 0, 1>>();

    let codec = MockAttributesCodec::default();

    // Part A: `Held` route with explicitly `!Send + !Sync` `LocalObservingRx`:
    // drop `rx` BEFORE polling `ForwardOneFuture`, then poll the `Send` future on
    // a scoped worker thread!
    {
        let src = topic(0x301);
        let mut ingress = Bus::new(TransportOrigin(1));
        let in_h = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut kernel = make_kernel(make_shm_to_classic_descriptor(
            src.clone(),
            LoanAccess::Held,
            64,
            1,
        ));
        let classic = in_memory_at(WALL_MS);

        let id = uuid_at(CREATED_MS, 1);
        let attrs = UAttributes::publish(id, src.clone())
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
        let mut raw_meta = Vec::new();
        codec.encode(&attrs, &mut raw_meta).expect("encode");
        enqueue_shm(
            &mut ingress,
            in_h,
            ShmFrame {
                source: &src,
                id,
                ttl_ms: 50,
                payload: Some(b"held-to-classic"),
                encoded_meta: Some(&raw_meta),
            },
        );

        let lease_held = Arc::new(AtomicBool::new(false));
        let release_calls = Arc::new(AtomicUsize::new(0));
        let classic_wrap = ObservingClassicTransport::new(
            Arc::clone(&classic),
            Arc::clone(&lease_held),
            Arc::clone(&release_calls),
            ClassicSendFault::PassThrough,
            true,
        );
        let binding = ShmToClassicBinding {
            route_id: ROUTE_ID,
            ingress: in_h,
            metadata: MetadataEvidence::reused(
                0,
                CoverageChange::Unchanged,
                ProtectionClaim::Claimed,
            ),
            native_representation: None,
            require_raw_metadata: true,
        };

        let mut driver = ShmToClassicDriver::new(&mut kernel, &classic_wrap, &codec);
        let fut = {
            let mut rx = LocalObservingRx::new(&mut ingress, Arc::clone(&lease_held), false);
            rx.release_calls = Arc::clone(&release_calls);
            let mark = rx.drain_mark();
            let fut = driver.forward_one(&mut rx, &binding, mark, Some(&FIXED_WALL));
            // SHM lease is ALREADY released synchronously BEFORE returning `fut`!
            assert!(!lease_held.load(Ordering::SeqCst));
            assert_eq!(rx.payload_calls.get(), 1);
            assert_eq!(rx.copy_calls.get(), 0);
            assert_eq!(release_calls.load(Ordering::SeqCst), 1);
            assert_eq!(classic_wrap.send_calls(), 0);
            fut
            // `!Send + !Sync` `rx` is DROPPED right here while `fut` is still unpolled!
        };
        assert_eq!(ingress.free_slots(), SLOTS);

        // Move `ForwardOneFuture` across a real OS thread boundary to prove `Send`!
        let step = std::thread::scope(|s| s.spawn(move || block_on(fut)).join().expect("join"))
            .expect("forward_one");

        assert_eq!(classic_wrap.send_calls(), 1);
        assert!(matches!(
            step,
            ShmToClassicStep::Forwarded {
                route: ROUTE_ID,
                ordinal: 0,
                attempts: 1,
                payload_bytes: Some(15),
                ingress_release: ReleaseOutcome::ExclusiveScrubbed,
                ..
            }
        ));

        let received = block_on(classic.receive(&src, None)).expect("classic receive");
        assert_eq!(received.attributes(), &attrs);
        assert_eq!(
            received.try_payload().expect("payload"),
            Some(&b"held-to-classic"[..])
        );
        drop(driver);
        assert_bus_and_kernel_clean(&ingress, &kernel);
    }

    // Part B: `SourceAccess` route (`copy_payload_into` only, NEVER `payload()`)
    // with `!Send + !Sync` `LocalObservingRx`.
    {
        let src = topic(0x302);
        let mut ingress = Bus::new(TransportOrigin(2));
        let in_h = setup_bus_route(
            &mut ingress,
            &src,
            AdmissionPath::SnapshotUntrustedWriter,
            64,
        );
        let mut kernel = make_kernel(make_shm_to_classic_descriptor(
            src.clone(),
            LoanAccess::SourceAccess,
            64,
            1,
        ));
        let classic = in_memory_at(WALL_MS);

        let id1 = uuid_at(CREATED_MS, 2);
        let attrs1 = UAttributes::publish(id1, src.clone())
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
        let mut raw1 = Vec::new();
        codec.encode(&attrs1, &mut raw1).expect("encode 1");
        enqueue_shm(
            &mut ingress,
            in_h,
            ShmFrame {
                source: &src,
                id: id1,
                ttl_ms: 50,
                payload: Some(b"source-access-copy"),
                encoded_meta: Some(&raw1),
            },
        );

        let lease_held = Arc::new(AtomicBool::new(false));
        let mut rx = LocalObservingRx::new(&mut ingress, Arc::clone(&lease_held), true);
        let release_calls = Arc::clone(&rx.release_calls);
        let classic_wrap = ObservingClassicTransport::new(
            Arc::clone(&classic),
            Arc::clone(&lease_held),
            Arc::clone(&release_calls),
            ClassicSendFault::PassThrough,
            true,
        );
        let binding = ShmToClassicBinding {
            route_id: ROUTE_ID,
            ingress: in_h,
            metadata: MetadataEvidence::reused(
                0,
                CoverageChange::Unchanged,
                ProtectionClaim::Claimed,
            ),
            native_representation: None,
            require_raw_metadata: true,
        };
        let mark = rx.drain_mark();

        let mut driver = ShmToClassicDriver::new(&mut kernel, &classic_wrap, &codec);
        let fut = driver.forward_one(&mut rx, &binding, mark, Some(&FIXED_WALL));
        assert!(!lease_held.load(Ordering::SeqCst));
        assert_eq!(release_calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            rx.payload_calls.get(),
            0,
            "payload() forbidden on SourceAccess"
        );
        assert_eq!(rx.copy_calls.get(), 1);

        let step = block_on(fut).expect("forward_one");
        assert!(matches!(
            step,
            ShmToClassicStep::Forwarded {
                route: ROUTE_ID,
                ordinal: 0,
                payload_bytes: Some(18),
                ingress_release: ReleaseOutcome::ExclusiveScrubbed,
                ..
            }
        ));

        let received = block_on(classic.receive(&src, None)).expect("classic receive");
        assert_eq!(received.attributes(), &attrs1);
        assert_eq!(
            received.try_payload().expect("payload"),
            Some(&b"source-access-copy"[..])
        );
        drop(driver);
        assert_bus_and_kernel_clean(&ingress, &kernel);
    }
}

#[test]
fn shm_to_classic_refuses_unknown_field_round_trip_mismatch_and_normalizes_ok_errors() {
    let src = topic(0x303);
    let codec = MockAttributesCodec::default();
    let mut ingress = Bus::new(TransportOrigin(1));
    let in_h = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let mut kernel = make_kernel(make_shm_to_classic_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        2,
    ));
    let classic = in_memory_at(WALL_MS);

    // 1. Append an unknown TLV extension tag (`0xFE`, len=3, b"xyz") to otherwise valid
    //    metadata bytes. `decode` succeeds by ignoring `0xFE`, but `encode(decode(bytes))`
    //    drops those 5 bytes -> MUST BE REFUSED with `RoundTripMismatch` and ZERO sends.
    let id1 = uuid_at(CREATED_MS, 10);
    let attrs1 = UAttributes::publish(id1, src.clone())
        .expect("publish")
        .with_ttl(50)
        .with_encoding(EncodingId(1));
    let mut bytes_with_unknown = Vec::new();
    codec
        .encode(&attrs1, &mut bytes_with_unknown)
        .expect("encode");
    bytes_with_unknown.extend_from_slice(&[TAG_UNKNOWN_EXT, 3, b'x', b'y', b'z']);
    assert_eq!(codec.decode(&bytes_with_unknown), Ok(attrs1.clone()));

    enqueue_shm(
        &mut ingress,
        in_h,
        ShmFrame {
            source: &src,
            id: id1,
            ttl_ms: 50,
            payload: Some(b"secret"),
            encoded_meta: Some(&bytes_with_unknown),
        },
    );

    let lease_held = Arc::new(AtomicBool::new(false));
    let mut rx = LocalObservingRx::new(&mut ingress, Arc::clone(&lease_held), false);
    let release_calls = Arc::clone(&rx.release_calls);
    let classic_wrap = ObservingClassicTransport::new(
        Arc::clone(&classic),
        lease_held,
        release_calls,
        ClassicSendFault::PassThrough,
        false,
    );
    let binding = ShmToClassicBinding {
        route_id: ROUTE_ID,
        ingress: in_h,
        metadata: MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Claimed),
        native_representation: None,
        require_raw_metadata: true,
    };

    let mark = rx.drain_mark();
    let step1 = block_on(
        ShmToClassicDriver::new(&mut kernel, &classic_wrap, &codec).forward_one(
            &mut rx,
            &binding,
            mark,
            Some(&FIXED_WALL),
        ),
    )
    .expect("round-trip mismatch refuses cleanly");
    assert_eq!(
        step1,
        ShmToClassicStep::MetadataRejected {
            route: ROUTE_ID,
            ordinal: 0,
            reason: MetadataRejectReason::RoundTripMismatch,
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
        }
    );
    assert_eq!(
        classic_wrap.send_calls(),
        0,
        "unknown-field frame MUST NOT be sent to Classic UTransport"
    );
    assert_eq!(
        kernel
            .losses(ROUTE_ID)
            .expect("losses")
            .count(ForwardError::MetadataUnsupported),
        1
    );

    // 2. Raw metadata bytes round-trip cleanly, but disagree with `Rx::meta()` (different TTL):
    //    MUST BE REFUSED with `HeaderMismatch` and zero sends.
    let id2 = uuid_at(CREATED_MS, 11);
    let attrs_mismatch = UAttributes::publish(id2, src.clone())
        .expect("publish")
        .with_ttl(999)
        .with_encoding(EncodingId(1));
    let mut mismatched_raw = Vec::new();
    codec
        .encode(&attrs_mismatch, &mut mismatched_raw)
        .expect("encode");
    enqueue_shm(
        &mut ingress,
        in_h,
        ShmFrame {
            source: &src,
            id: id2,
            ttl_ms: 50,
            payload: Some(b"hdr!"),
            encoded_meta: Some(&mismatched_raw),
        },
    );
    let mark2 = ingress.drain_mark();
    let step2 = block_on(
        ShmToClassicDriver::new(&mut kernel, &classic_wrap, &codec).forward_one(
            &mut ingress,
            &binding,
            mark2,
            Some(&FIXED_WALL),
        ),
    )
    .expect("header mismatch refuses cleanly");
    assert_eq!(
        step2,
        ShmToClassicStep::MetadataRejected {
            route: ROUTE_ID,
            ordinal: 1,
            reason: MetadataRejectReason::HeaderMismatch,
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
        }
    );
    assert_eq!(classic_wrap.send_calls(), 0);

    // 3. Missing raw metadata bytes when `require_raw_metadata` / `Claimed` is active -> refused.
    let id3 = uuid_at(CREATED_MS, 12);
    enqueue_shm(
        &mut ingress,
        in_h,
        ShmFrame {
            source: &src,
            id: id3,
            ttl_ms: 50,
            payload: Some(b"none"),
            encoded_meta: None,
        },
    );
    let mark3 = ingress.drain_mark();
    let step3 = block_on(
        ShmToClassicDriver::new(&mut kernel, &classic_wrap, &codec).forward_one(
            &mut ingress,
            &binding,
            mark3,
            Some(&FIXED_WALL),
        ),
    )
    .expect("missing raw metadata refuses cleanly");
    assert_eq!(
        step3,
        ShmToClassicStep::MetadataRejected {
            route: ROUTE_ID,
            ordinal: 2,
            reason: MetadataRejectReason::MissingRawBytes,
            ingress_release: ReleaseOutcome::ExclusiveScrubbed,
        }
    );
    assert_eq!(classic_wrap.send_calls(), 0);
    assert_bus_and_kernel_clean(&ingress, &kernel);

    // 4. Bogus codec `Err(OK)` from both `WireCodec` (via `CoreAttributesCodec`)
    //    and `AttributesCodec` (via `decode_exact_roundtrip` / `encode_verified_metadata`)
    //    is normalized fail-closed to `UCode::Internal`.
    struct BogusOkCoreCodec;
    impl WireCodec for BogusOkCoreCodec {
        type Message = up_core::UAttributes<TOKEN_CAP, TRACE_CAP>;
        fn wire_format(&self) -> WireFormatId {
            WIRE_FMT
        }
        fn encode(&self, _msg: &Self::Message, _out: &mut [u8]) -> Result<usize, UStatusCode> {
            Err(UStatusCode::OK)
        }
        fn decode_into(&self, _bytes: &[u8], _out: &mut Self::Message) -> Result<(), UStatusCode> {
            Err(UStatusCode::OK)
        }
    }

    let bridged =
        CoreAttributesCodec::<BogusOkCoreCodec, TOKEN_CAP, TRACE_CAP>::new(BogusOkCoreCodec, 128);
    assert_eq!(bridged.max_encoded_bytes(), 128);
    let _ = bridged.inner();
    let enc_err = bridged
        .encode(&attrs1, &mut Vec::new())
        .expect_err("bogus OK encode must fail");
    assert!(!enc_err.is_ok());
    assert_eq!(enc_err.canonical_code(), Some(UCode::Internal));
    let dec_err = bridged
        .decode(b"abc")
        .expect_err("bogus OK decode must fail");
    assert!(!dec_err.is_ok());
    assert_eq!(dec_err.canonical_code(), Some(UCode::Internal));

    struct BogusOkHostedCodec;
    impl WireEncoder<UAttributes> for BogusOkHostedCodec {
        fn encode(&self, _value: &UAttributes, _out: &mut Vec<u8>) -> Result<(), UStatus> {
            Err(UStatus::ok())
        }
    }
    impl WireDecoder<UAttributes> for BogusOkHostedCodec {
        fn decode(&self, _bytes: &[u8]) -> Result<UAttributes, UStatus> {
            Err(UStatus::ok())
        }
    }
    let rt_dec =
        decode_exact_roundtrip(&BogusOkHostedCodec, b"abc").expect_err("bogus OK decode refused");
    assert!(matches!(
        rt_dec,
        MetadataRejectReason::DecodeFailed(ref s)
            if !s.is_ok() && s.canonical_code() == Some(UCode::Internal)
    ));
    let rt_enc = encode_verified_metadata(&BogusOkHostedCodec, &attrs1)
        .expect_err("bogus OK encode refused");
    assert!(matches!(
        rt_enc,
        MetadataRejectReason::EncodeFailed(ref s)
            if !s.is_ok() && s.canonical_code() == Some(UCode::Internal)
    ));
}

#[test]
fn shm_to_classic_uncertain_send_never_retries_while_not_exposed_retries() {
    let src = topic(0x304);
    let codec = MockAttributesCodec::default();

    // Part A: Post-acceptance `Exposure::Uncertain` with raw diagnostic status `UNAVAILABLE`
    // and route `retries = 2` -> MUST NEVER RETRY (`send_calls == 1`), settles as `UncertainSend`
    // with `RefusalCode::UNKNOWN`.
    {
        let mut ingress = Bus::new(TransportOrigin(1));
        let in_h = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut kernel = make_kernel(make_shm_to_classic_descriptor(
            src.clone(),
            LoanAccess::Held,
            64,
            2,
        ));
        let classic = in_memory_at(WALL_MS);

        let id = uuid_at(CREATED_MS, 20);
        let attrs = UAttributes::publish(id, src.clone())
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
        let mut raw = Vec::new();
        codec.encode(&attrs, &mut raw).expect("encode");
        enqueue_shm(
            &mut ingress,
            in_h,
            ShmFrame {
                source: &src,
                id,
                ttl_ms: 50,
                payload: Some(b"once!"),
                encoded_meta: Some(&raw),
            },
        );

        let lease_held = Arc::new(AtomicBool::new(false));
        let mut rx = LocalObservingRx::new(&mut ingress, Arc::clone(&lease_held), false);
        let release_calls = Arc::clone(&rx.release_calls);
        let classic_wrap = ObservingClassicTransport::new(
            Arc::clone(&classic),
            lease_held,
            release_calls,
            ClassicSendFault::PostAcceptanceUncertain(UCode::Unavailable),
            true,
        );
        let binding = ShmToClassicBinding {
            route_id: ROUTE_ID,
            ingress: in_h,
            metadata: MetadataEvidence::reused(
                0,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
            require_raw_metadata: true,
        };
        let mark = rx.drain_mark();
        let step = block_on(
            ShmToClassicDriver::new(&mut kernel, &classic_wrap, &codec).forward_one(
                &mut rx,
                &binding,
                mark,
                Some(&FIXED_WALL),
            ),
        )
        .expect("uncertain send settles fail-closed");

        assert_eq!(
            classic_wrap.send_calls(),
            1,
            "post-acceptance uncertain send MUST NEVER retry"
        );
        assert_eq!(
            step,
            ShmToClassicStep::UncertainSend {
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
        assert_bus_and_kernel_clean(&ingress, &kernel);
    }

    // Part B: Defense-in-depth — even if a route misconfigures `UCode::Unknown` as retryable,
    // `Exposure::Uncertain` STILL never retries.
    {
        let mut ingress = Bus::new(TransportOrigin(2));
        let in_h = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut desc = make_shm_to_classic_descriptor(src.clone(), LoanAccess::Held, 64, 2);
        desc.retry.transient = desc.retry.transient.including(UCode::Unknown);
        desc.retry.eligible = desc.retry.eligible.including(UCode::Unknown);
        let mut kernel = make_kernel(desc);
        let classic = in_memory_at(WALL_MS);

        let id = uuid_at(CREATED_MS, 21);
        let attrs = UAttributes::publish(id, src.clone())
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
        let mut raw = Vec::new();
        codec.encode(&attrs, &mut raw).expect("encode");
        enqueue_shm(
            &mut ingress,
            in_h,
            ShmFrame {
                source: &src,
                id,
                ttl_ms: 50,
                payload: Some(b"unkn!"),
                encoded_meta: Some(&raw),
            },
        );

        let lease_held = Arc::new(AtomicBool::new(false));
        let mut rx = LocalObservingRx::new(&mut ingress, Arc::clone(&lease_held), false);
        let release_calls = Arc::clone(&rx.release_calls);
        let classic_wrap = ObservingClassicTransport::new(
            Arc::clone(&classic),
            lease_held,
            release_calls,
            ClassicSendFault::PostAcceptanceUncertain(UCode::Unknown),
            false,
        );
        let binding = ShmToClassicBinding {
            route_id: ROUTE_ID,
            ingress: in_h,
            metadata: MetadataEvidence::reused(
                0,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
            require_raw_metadata: true,
        };
        let mark = rx.drain_mark();
        let step = block_on(
            ShmToClassicDriver::new(&mut kernel, &classic_wrap, &codec).forward_one(
                &mut rx,
                &binding,
                mark,
                Some(&FIXED_WALL),
            ),
        )
        .expect("uncertain send fails closed even with Unknown retryable");
        assert_eq!(classic_wrap.send_calls(), 1);
        assert!(matches!(
            step,
            ShmToClassicStep::UncertainSend { attempts: 1, .. }
        ));
        assert_bus_and_kernel_clean(&ingress, &kernel);
    }

    // Part C: Pre-acceptance `Exposure::NotExposed` transient `UNAVAILABLE` retries cleanly
    // and succeeds on attempt 2.
    {
        let mut ingress = Bus::new(TransportOrigin(3));
        let in_h = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut kernel = make_kernel(make_shm_to_classic_descriptor(
            src.clone(),
            LoanAccess::Held,
            64,
            2,
        ));
        let classic = in_memory_at(WALL_MS);

        let id = uuid_at(CREATED_MS, 22);
        let attrs = UAttributes::publish(id, src.clone())
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
        let mut raw = Vec::new();
        codec.encode(&attrs, &mut raw).expect("encode");
        enqueue_shm(
            &mut ingress,
            in_h,
            ShmFrame {
                source: &src,
                id,
                ttl_ms: 50,
                payload: Some(b"retry"),
                encoded_meta: Some(&raw),
            },
        );

        let lease_held = Arc::new(AtomicBool::new(false));
        let mut rx = LocalObservingRx::new(&mut ingress, Arc::clone(&lease_held), false);
        let release_calls = Arc::clone(&rx.release_calls);
        let classic_wrap = ObservingClassicTransport::new(
            Arc::clone(&classic),
            lease_held,
            release_calls,
            ClassicSendFault::PreAcceptanceNotExposedFirstN {
                remaining: 1,
                code: UCode::Unavailable,
            },
            true,
        );
        let binding = ShmToClassicBinding {
            route_id: ROUTE_ID,
            ingress: in_h,
            metadata: MetadataEvidence::reused(
                0,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
            require_raw_metadata: true,
        };
        let mark = rx.drain_mark();
        let step = block_on(
            ShmToClassicDriver::new(&mut kernel, &classic_wrap, &codec).forward_one(
                &mut rx,
                &binding,
                mark,
                Some(&FIXED_WALL),
            ),
        )
        .expect("pre-acceptance failure retries cleanly");

        assert_eq!(classic_wrap.send_calls(), 2);
        assert!(matches!(
            step,
            ShmToClassicStep::Forwarded {
                attempts: 2,
                payload_bytes: Some(5),
                ..
            }
        ));
        let received = block_on(classic.receive(&src, None)).expect("delivered on retry");
        assert_eq!(
            received.try_payload().expect("payload"),
            Some(&b"retry"[..])
        );
        assert_bus_and_kernel_clean(&ingress, &kernel);
    }
}

#[test]
fn shm_to_classic_drain_accounts_late_inspection_unknown_route_and_release_faults() {
    let src = topic(0x305);
    let codec = MockAttributesCodec::default();
    let mut ingress = Bus::new(TransportOrigin(1));
    let in_h = setup_bus_route(&mut ingress, &src, AdmissionPath::DirectTrustedSealed, 64);
    let mut kernel = make_kernel(make_shm_to_classic_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        1,
    ));
    let classic = in_memory_at(WALL_MS);

    let id1 = uuid_at(CREATED_MS, 30);
    let id2 = uuid_at(CREATED_MS, 31);
    let attrs1 = UAttributes::publish(id1, src.clone())
        .expect("publish")
        .with_ttl(50)
        .with_encoding(EncodingId(1));
    let attrs2 = UAttributes::publish(id2, src.clone())
        .expect("publish")
        .with_ttl(50)
        .with_encoding(EncodingId(1));
    let mut raw1 = Vec::new();
    let mut raw2 = Vec::new();
    codec.encode(&attrs1, &mut raw1).expect("encode 1");
    codec.encode(&attrs2, &mut raw2).expect("encode 2");
    enqueue_shm(
        &mut ingress,
        in_h,
        ShmFrame {
            source: &src,
            id: id1,
            ttl_ms: 50,
            payload: Some(b"ok-1"),
            encoded_meta: Some(&raw1),
        },
    );
    enqueue_shm(
        &mut ingress,
        in_h,
        ShmFrame {
            source: &src,
            id: id2,
            ttl_ms: 50,
            payload: Some(b"fail"),
            encoded_meta: Some(&raw2),
        },
    );

    // 1. Unknown route binding MUST NOT destructively poll ingress.
    let lease_held = Arc::new(AtomicBool::new(false));
    let unknown_binding = ShmToClassicBinding {
        route_id: 777,
        ingress: in_h,
        metadata: MetadataEvidence::reused(
            0,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: None,
        require_raw_metadata: true,
    };
    {
        let mut rx = LocalObservingRx::new(&mut ingress, Arc::clone(&lease_held), false);
        let classic_wrap = ObservingClassicTransport::new(
            Arc::clone(&classic),
            Arc::clone(&lease_held),
            Arc::clone(&rx.release_calls),
            ClassicSendFault::PassThrough,
            false,
        );
        let mark = rx.drain_mark();
        let err = block_on(
            ShmToClassicDriver::new(&mut kernel, &classic_wrap, &codec).drain(
                &mut rx,
                &unknown_binding,
                mark,
                4,
                Some(&FIXED_WALL),
            ),
        )
        .expect_err("unknown route must fail");
        assert_eq!(rx.poll_calls, 0);
        assert_eq!(
            err,
            ShmToClassicDrainError {
                summary: ShmToClassicDrainSummary::default(),
                error: ShmToClassicError::Step(ShmToClassicFault::Kernel(RouteError::UnknownRoute)),
            }
        );
    }

    // 2. Late `metadata_bytes` inspection fault on frame 2 counts settled loss `(2, 1, 1)`.
    let valid_binding = ShmToClassicBinding {
        route_id: ROUTE_ID,
        ..unknown_binding
    };
    {
        let mut rx = LocalObservingRx::new(&mut ingress, Arc::clone(&lease_held), false);
        rx.fail_metadata_bytes_after = Some((1, UStatusCode::FAILED_PRECONDITION));
        let classic_wrap = ObservingClassicTransport::new(
            Arc::clone(&classic),
            Arc::clone(&lease_held),
            Arc::clone(&rx.release_calls),
            ClassicSendFault::PassThrough,
            false,
        );
        let mark = rx.drain_mark();
        let err = block_on(
            ShmToClassicDriver::new(&mut kernel, &classic_wrap, &codec).drain(
                &mut rx,
                &valid_binding,
                mark,
                4,
                Some(&FIXED_WALL),
            ),
        )
        .expect_err("late metadata_bytes fault stops drain");
        assert_eq!(
            err,
            ShmToClassicDrainError {
                summary: ShmToClassicDrainSummary {
                    processed: 2,
                    forwarded: 1,
                    uncertain_sends: 0,
                    metadata_rejected: 0,
                    deferred_lost: 0,
                    not_forwarded: 1,
                },
                error: ShmToClassicError::Step(ShmToClassicFault::IngressInspectAfterAdmission {
                    route: ROUTE_ID,
                    ordinal: 1,
                    status: UStatusCode::FAILED_PRECONDITION,
                }),
            }
        );
        assert_eq!(classic_wrap.send_calls(), 1);
    }
    let _ = block_on(classic.receive(&src, None)).expect("frame 1 delivered");
    assert_bus_and_kernel_clean(&ingress, &kernel);

    // 3. Failing `Rx::release` after staging discards kernel slot and sends ZERO frames to Classic.
    let id3 = uuid_at(CREATED_MS, 32);
    let attrs3 = UAttributes::publish(id3, src.clone())
        .expect("publish")
        .with_ttl(50)
        .with_encoding(EncodingId(1));
    let mut raw3 = Vec::new();
    codec.encode(&attrs3, &mut raw3).expect("encode 3");
    enqueue_shm(
        &mut ingress,
        in_h,
        ShmFrame {
            source: &src,
            id: id3,
            ttl_ms: 50,
            payload: Some(b"rel!"),
            encoded_meta: Some(&raw3),
        },
    );
    {
        let mut rx = LocalObservingRx::new(&mut ingress, Arc::clone(&lease_held), false);
        rx.fail_release = Some(UStatusCode::INTERNAL);
        let classic_wrap = ObservingClassicTransport::new(
            Arc::clone(&classic),
            Arc::clone(&lease_held),
            Arc::clone(&rx.release_calls),
            ClassicSendFault::PassThrough,
            false,
        );
        let mark = rx.drain_mark();
        let err = block_on(
            ShmToClassicDriver::new(&mut kernel, &classic_wrap, &codec).forward_one(
                &mut rx,
                &valid_binding,
                mark,
                Some(&FIXED_WALL),
            ),
        )
        .expect_err("release failure surfaces cleanly");
        assert_eq!(classic_wrap.send_calls(), 0);
        assert!(matches!(
            err,
            ShmToClassicError::IngressRelease {
                step: Ok(ShmPreSendOutcome::DiscardedBeforeSend {
                    route: ROUTE_ID,
                    ordinal: 2,
                    ..
                }),
                ..
            }
        ));
    }
    assert_bus_and_kernel_clean(&ingress, &kernel);
}

#[test]
fn classic_to_shm_listener_and_local_inbox_forward_and_handle_exposures_without_leaks() {
    let src = topic(0x306);
    let codec = Arc::new(MockAttributesCodec::default());

    // Part A: Direct `ClassicToShmListener` registered on `InMemoryTransport` forwards
    // present, empty, and absent payloads with encoded metadata verified on SHM `Loopback`.
    {
        let classic = in_memory_at(WALL_MS);
        let mut egress = Bus::new(TransportOrigin(10));
        let out_h = setup_bus_route(&mut egress, &src, AdmissionPath::DirectTrustedSealed, 64);
        let kernel = make_kernel(make_classic_to_shm_descriptor(src.clone(), 64, 1));
        let binding = ClassicToShmBinding {
            route_id: ROUTE_ID,
            egress: out_h,
            wire_format: WIRE_FMT,
            metadata: MetadataEvidence::converted(
                0,
                CoverageChange::Unchanged,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        let listener = Arc::new(
            ClassicToShmListener::new(
                kernel,
                egress,
                binding,
                Arc::clone(&codec),
                Some(Arc::new(FixedClock(WALL_MS))),
            )
            .expect("valid direct listener"),
        );
        let guard = block_on(UTransport::register_listener(
            classic.as_ref(),
            &src,
            None,
            Arc::clone(&listener) as Arc<dyn UListener>,
        ))
        .expect("register listener");

        let attrs_present = UAttributes::publish(uuid_at(CREATED_MS, 40), src.clone())
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
        let msg_present =
            UMessage::from_parts(attrs_present.clone(), Some(b"classic-to-shm".to_vec()))
                .expect("msg");

        let attrs_empty = UAttributes::publish(uuid_at(CREATED_MS, 41), src.clone())
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
        let msg_empty = UMessage::from_parts(attrs_empty.clone(), Some(Vec::new())).expect("msg");

        let attrs_absent = UAttributes::publish(uuid_at(CREATED_MS, 42), src.clone())
            .expect("publish")
            .with_ttl(50);
        let msg_absent = UMessage::from_parts(attrs_absent.clone(), None).expect("msg");

        block_on(classic.send(msg_present)).expect("send present");
        block_on(classic.send(msg_empty)).expect("send empty");
        block_on(classic.send(msg_absent)).expect("send absent");
        assert_eq!(listener.lock_faults(), 0);
        assert_eq!(listener.with_kernel(|k| k.occupied(ROUTE_ID)), Some(Ok(0)));
        block_on(guard.unregister()).expect("unregister");

        assert_eq!(
            listener.summary(),
            ClassicToShmSummary {
                processed: 3,
                forwarded: 3,
                uncertain_commits: 0,
                metadata_rejected: 0,
                deferred_lost: 0,
                not_forwarded: 0,
                faults: 0,
            }
        );

        let (kernel, mut egress) = Arc::try_unwrap(listener)
            .expect("single owner")
            .try_into_parts()
            .expect("parts");
        let mark = egress.drain_mark();

        let l1 = egress.poll(out_h, mark).expect("poll 1").expect("ready 1");
        assert_eq!(egress.payload(&l1), Ok(Some(&b"classic-to-shm"[..])));
        let m1 = egress
            .metadata_bytes(&l1)
            .expect("meta 1")
            .expect("encoded meta 1");
        assert_eq!(codec.decode(m1), Ok(attrs_present));
        let _ = egress.release(l1).expect("release 1");

        let l2 = egress.poll(out_h, mark).expect("poll 2").expect("ready 2");
        assert_eq!(egress.payload(&l2), Ok(Some(&[][..])));
        let m2 = egress
            .metadata_bytes(&l2)
            .expect("meta 2")
            .expect("encoded meta 2");
        assert_eq!(codec.decode(m2), Ok(attrs_empty));
        let _ = egress.release(l2).expect("release 2");

        let l3 = egress.poll(out_h, mark).expect("poll 3").expect("ready 3");
        assert_eq!(egress.payload(&l3), Ok(None));
        let m3 = egress
            .metadata_bytes(&l3)
            .expect("meta 3")
            .expect("encoded meta 3");
        assert_eq!(codec.decode(m3), Ok(attrs_absent));
        let _ = egress.release(l3).expect("release 3");

        assert_bus_and_kernel_clean(&egress, &kernel);
    }

    // Part B: `NotExposed` transient SHM commit error retries cleanly; `slot_mut` fault aborts
    // reservation without leaking slots.
    {
        let classic = in_memory_at(WALL_MS);
        let mut raw_bus = Bus::new(TransportOrigin(11));
        let out_h = setup_bus_route(&mut raw_bus, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut fault_tx = FaultShmTx::new(
            raw_bus,
            TxCommitFault::FailNotExposedFirstN {
                remaining: 1,
                code: UStatusCode::UNAVAILABLE,
            },
        );
        fault_tx.fail_slot_mut_first_n = 1;
        let kernel = make_kernel(make_classic_to_shm_descriptor(src.clone(), 64, 2));
        let binding = ClassicToShmBinding {
            route_id: ROUTE_ID,
            egress: out_h,
            wire_format: WIRE_FMT,
            metadata: MetadataEvidence::converted(
                0,
                CoverageChange::Unchanged,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        let listener = Arc::new(
            ClassicToShmListener::new(
                kernel,
                fault_tx,
                binding,
                Arc::clone(&codec),
                Some(Arc::new(FixedClock(WALL_MS))),
            )
            .expect("valid direct listener"),
        );
        let guard = block_on(UTransport::register_listener(
            classic.as_ref(),
            &src,
            None,
            Arc::clone(&listener) as Arc<dyn UListener>,
        ))
        .expect("register");

        let msg = UMessage::publish_with(
            uuid_at(CREATED_MS, 43),
            src.clone(),
            EncodingId(1),
            b"recover".to_vec(),
        )
        .expect("msg");
        block_on(classic.send(msg)).expect("send");
        block_on(guard.unregister()).expect("unregister");

        assert!(matches!(
            listener.last_result(),
            Some(Ok(ClassicToShmStep::Forwarded { attempts: 3, .. }))
        ));
        let (kernel, mut fault_tx) = Arc::try_unwrap(listener)
            .expect("single owner")
            .try_into_parts()
            .expect("parts");
        assert_eq!(fault_tx.reserve_calls, 3);
        assert_eq!(fault_tx.abort_calls, 1);
        assert_eq!(fault_tx.commit_calls, 2);

        let mark = fault_tx.inner.drain_mark();
        let lease = fault_tx
            .inner
            .poll(out_h, mark)
            .expect("poll")
            .expect("ready");
        assert_eq!(fault_tx.inner.payload(&lease), Ok(Some(&b"recover"[..])));
        let _ = fault_tx.inner.release(lease).expect("release");
        assert_bus_and_kernel_clean(&fault_tx.inner, &kernel);
    }

    // Part C: `Uncertain` SHM commit failure NEVER retries and leaks zero slots.
    {
        let classic = in_memory_at(WALL_MS);
        let mut raw_bus = Bus::new(TransportOrigin(12));
        let out_h = setup_bus_route(&mut raw_bus, &src, AdmissionPath::DirectTrustedSealed, 64);
        let fault_tx = FaultShmTx::new(
            raw_bus,
            TxCommitFault::UncertainOnce(UStatusCode::UNAVAILABLE),
        );
        let kernel = make_kernel(make_classic_to_shm_descriptor(src.clone(), 64, 2));
        let binding = ClassicToShmBinding {
            route_id: ROUTE_ID,
            egress: out_h,
            wire_format: WIRE_FMT,
            metadata: MetadataEvidence::converted(
                0,
                CoverageChange::Unchanged,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        let listener = Arc::new(
            ClassicToShmListener::new(
                kernel,
                fault_tx,
                binding,
                Arc::clone(&codec),
                Some(Arc::new(FixedClock(WALL_MS))),
            )
            .expect("valid direct listener"),
        );
        let guard = block_on(UTransport::register_listener(
            classic.as_ref(),
            &src,
            None,
            Arc::clone(&listener) as Arc<dyn UListener>,
        ))
        .expect("register");

        let msg = UMessage::publish_with(
            uuid_at(CREATED_MS, 44),
            src.clone(),
            EncodingId(1),
            b"uncertain".to_vec(),
        )
        .expect("msg");
        block_on(classic.send(msg)).expect("send");
        block_on(guard.unregister()).expect("unregister");

        assert_eq!(listener.summary().uncertain_commits, 1);
        assert_eq!(
            listener.last_result(),
            Some(Ok(ClassicToShmStep::UncertainCommit {
                route: ROUTE_ID,
                ordinal: 0,
                attempts: 1,
                cause: ForwardError::Failed {
                    status: RefusalCode::UNKNOWN,
                },
            }))
        );
        let (kernel, fault_tx) = Arc::try_unwrap(listener)
            .expect("single owner")
            .try_into_parts()
            .expect("parts");
        assert_eq!(fault_tx.reserve_calls, 1);
        assert_eq!(fault_tx.commit_calls, 1);
        assert_bus_and_kernel_clean(&fault_tx.inner, &kernel);
    }

    // Part D: Lossy codec on Classic->SHM rejects before `Tx::reserve` (zero slots touched).
    {
        let lossy_codec = Arc::new(MockAttributesCodec {
            lossy_zero_ttl_on_encode: true,
            ..MockAttributesCodec::default()
        });
        let mut raw_bus = Bus::new(TransportOrigin(13));
        let out_h = setup_bus_route(&mut raw_bus, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut fault_tx = FaultShmTx::new(raw_bus, TxCommitFault::PassThrough);
        let mut kernel = make_kernel(make_classic_to_shm_descriptor(src.clone(), 64, 1));
        let binding = ClassicToShmBinding {
            route_id: ROUTE_ID,
            egress: out_h,
            wire_format: WIRE_FMT,
            metadata: MetadataEvidence::converted(
                0,
                CoverageChange::Unchanged,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        let attrs = UAttributes::publish(uuid_at(CREATED_MS, 45), src.clone())
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
        let msg = UMessage::from_parts(attrs, Some(b"lossy".to_vec())).expect("msg");
        let step = ClassicToShmDriver::new(&mut kernel, &mut fault_tx)
            .forward_message(binding, lossy_codec.as_ref(), &msg, Some(&FIXED_WALL))
            .expect("lossy codec refuses cleanly");
        assert_eq!(
            step,
            ClassicToShmStep::MetadataRejected {
                route: ROUTE_ID,
                ordinal: 0,
                reason: MetadataRejectReason::RoundTripMismatch,
            }
        );
        assert_eq!(fault_tx.reserve_calls, 0);
        assert_bus_and_kernel_clean(&fault_tx.inner, &kernel);
    }

    // Part E: Bounded `ClassicInboxListener` fed from another OS thread +
    // `ClassicToShmDriver::drain_inbox` on an explicitly `!Send + !Sync` `LocalOnlyTx`.
    {
        let classic = in_memory_at(WALL_MS);
        let inbox = Arc::new(ClassicInboxListener::new(2));
        let guard = block_on(UTransport::register_listener(
            classic.as_ref(),
            &src,
            None,
            Arc::clone(&inbox) as Arc<dyn UListener>,
        ))
        .expect("register inbox");

        let producer_classic = Arc::clone(&classic);
        let producer_src = src.clone();
        std::thread::spawn(move || {
            for seq in 50..53 {
                let msg = UMessage::publish_with(
                    uuid_at(CREATED_MS, seq),
                    producer_src.clone(),
                    EncodingId(1),
                    format!("msg-{seq}").into_bytes(),
                )
                .expect("msg");
                block_on(producer_classic.send(msg)).expect("send");
            }
        })
        .join()
        .expect("producer thread");
        block_on(guard.unregister()).expect("unregister");
        assert_eq!(inbox.capacity(), 2);
        assert_eq!(inbox.queued_len(), 2);
        assert_eq!(inbox.dropped_full(), 1);

        let mut raw_egress = Bus::new(TransportOrigin(14));
        let out_h = setup_bus_route(
            &mut raw_egress,
            &src,
            AdmissionPath::DirectTrustedSealed,
            64,
        );
        let mut local_tx = LocalOnlyTx::new(raw_egress);
        let mut kernel = make_kernel(make_classic_to_shm_descriptor(src.clone(), 64, 1));
        let binding = ClassicToShmBinding {
            route_id: ROUTE_ID,
            egress: out_h,
            wire_format: WIRE_FMT,
            metadata: MetadataEvidence::converted(
                0,
                CoverageChange::Unchanged,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        let summary = ClassicToShmDriver::new(&mut kernel, &mut local_tx)
            .drain_inbox(binding, codec.as_ref(), &inbox, 4, Some(&FIXED_WALL))
            .expect("drain_inbox on !Send Tx");
        assert_eq!(summary.forwarded, 2);
        assert_eq!(inbox.queued_len(), 0);

        let mark = local_tx.inner.drain_mark();
        let l1 = local_tx
            .inner
            .poll(out_h, mark)
            .expect("poll 1")
            .expect("ready 1");
        assert_eq!(local_tx.inner.payload(&l1), Ok(Some(&b"msg-50"[..])));
        let _ = local_tx.inner.release(l1).expect("release 1");
        let l2 = local_tx
            .inner
            .poll(out_h, mark)
            .expect("poll 2")
            .expect("ready 2");
        assert_eq!(local_tx.inner.payload(&l2), Ok(Some(&b"msg-51"[..])));
        let _ = local_tx.inner.release(l2).expect("release 2");
        assert_bus_and_kernel_clean(&local_tx.inner, &kernel);
    }
}

#[test]
fn core_wire_codec_bridge_roundtrips_both_legs_end_to_end() {
    let src = topic(0x307);
    let core_codec = Arc::new(
        CoreAttributesCodec::<MockCoreWireCodec, TOKEN_CAP, TRACE_CAP>::new(MockCoreWireCodec, 128),
    );
    assert_eq!(core_codec.wire_format(), WIRE_FMT);

    let classic = in_memory_at(WALL_MS);

    let mut shm_egress = Bus::new(TransportOrigin(21));
    let out_h = setup_bus_route(
        &mut shm_egress,
        &src,
        AdmissionPath::DirectTrustedSealed,
        64,
    );
    let out_kernel = make_kernel(make_classic_to_shm_descriptor(src.clone(), 64, 1));
    let out_binding = ClassicToShmBinding {
        route_id: ROUTE_ID,
        egress: out_h,
        wire_format: core_codec.wire_format(),
        metadata: MetadataEvidence::converted(
            0,
            CoverageChange::Unchanged,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: None,
    };
    let listener = Arc::new(
        ClassicToShmListener::new(
            out_kernel,
            shm_egress,
            out_binding,
            Arc::clone(&core_codec),
            Some(Arc::new(FixedClock(WALL_MS))),
        )
        .expect("valid direct listener"),
    );
    let guard = block_on(UTransport::register_listener(
        classic.as_ref(),
        &src,
        None,
        Arc::clone(&listener) as Arc<dyn UListener>,
    ))
    .expect("register");

    let mut shm_ingress = Bus::new(TransportOrigin(20));
    let in_h = setup_bus_route(
        &mut shm_ingress,
        &src,
        AdmissionPath::DirectTrustedSealed,
        64,
    );
    let mut in_kernel = make_kernel(make_shm_to_classic_descriptor(
        src.clone(),
        LoanAccess::Held,
        64,
        1,
    ));
    let id = uuid_at(CREATED_MS, 99);
    let attrs = UAttributes::publish(id, src.clone())
        .expect("publish")
        .with_ttl(50)
        .with_encoding(EncodingId(1));
    let mut raw_meta = Vec::new();
    core_codec.encode(&attrs, &mut raw_meta).expect("encode");
    enqueue_shm(
        &mut shm_ingress,
        in_h,
        ShmFrame {
            source: &src,
            id,
            ttl_ms: 50,
            payload: Some(b"end-to-end"),
            encoded_meta: Some(&raw_meta),
        },
    );

    let in_binding = ShmToClassicBinding {
        route_id: ROUTE_ID,
        ingress: in_h,
        metadata: MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Claimed),
        native_representation: None,
        require_raw_metadata: true,
    };
    let in_mark = shm_ingress.drain_mark();
    let step =
        block_on(
            ShmToClassicDriver::new(&mut in_kernel, classic.as_ref(), core_codec.as_ref())
                .forward_one(&mut shm_ingress, &in_binding, in_mark, Some(&FIXED_WALL)),
        )
        .expect("SHM -> Classic");
    assert!(matches!(
        step,
        ShmToClassicStep::Forwarded {
            payload_bytes: Some(10),
            ..
        }
    ));
    block_on(guard.unregister()).expect("unregister");

    let (out_kernel, mut shm_egress) = Arc::try_unwrap(listener)
        .expect("single owner")
        .try_into_parts()
        .expect("parts");
    let out_mark = shm_egress.drain_mark();
    let lease = shm_egress
        .poll(out_h, out_mark)
        .expect("egress poll")
        .expect("ready");
    assert_eq!(shm_egress.payload(&lease), Ok(Some(&b"end-to-end"[..])));
    assert_eq!(
        shm_egress.metadata_bytes(&lease),
        Ok(Some(raw_meta.as_slice()))
    );
    let _ = shm_egress.release(lease).expect("release");

    assert_bus_and_kernel_clean(&shm_ingress, &in_kernel);
    assert_bus_and_kernel_clean(&shm_egress, &out_kernel);
}

/// Classic transport that delivers to `InMemoryTransport`, publishes
/// `Exposure::Uncertain`, and then stays pending indefinitely to test
/// post-handoff cancellation custody.
struct PendingAfterDelivery {
    inner: Arc<InMemoryTransport>,
    send_calls: AtomicUsize,
}

impl PendingAfterDelivery {
    fn new(inner: Arc<InMemoryTransport>) -> Self {
        Self {
            inner,
            send_calls: AtomicUsize::new(0),
        }
    }

    fn send_calls(&self) -> usize {
        self.send_calls.load(Ordering::SeqCst)
    }

    fn issue(&self, msg: UMessage) -> SendFuture<'static> {
        self.send_calls.fetch_add(1, Ordering::SeqCst);
        let tx = Arc::clone(&self.inner);
        let handoff = Arc::new(AtomicBool::new(false));
        let exposed = Arc::clone(&handoff);
        SendFuture::new(
            Box::pin(async move {
                tx.send(msg).await?;
                exposed.store(true, Ordering::Release);
                std::future::pending().await
            }),
            handoff,
        )
    }
}

impl TransportIdentity for PendingAfterDelivery {
    fn transport_id(&self) -> TransportId {
        self.inner.transport_id()
    }
}

impl UTransport for PendingAfterDelivery {
    fn send(&self, msg: UMessage) -> SendFuture<'_> {
        self.issue(msg)
    }

    fn send_owned(self: Arc<Self>, msg: UMessage) -> SendFuture<'static> {
        self.issue(msg)
    }

    fn register_listener<'a>(
        &'a self,
        src: &'a UUri,
        sink: Option<&'a UUri>,
        listener: Arc<dyn UListener>,
    ) -> BoxFuture<'a, Result<ListenerGuard, UStatus>> {
        UTransport::register_listener(self.inner.as_ref(), src, sink, listener)
    }
}

struct TeardownHandoffGuard {
    witness: Arc<AtomicBool>,
    clock: Arc<ProgressingClock>,
    drops: Arc<AtomicUsize>,
}

impl Drop for TeardownHandoffGuard {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
        self.witness.store(true, Ordering::Release);
        self.clock.set_ms(WALL_MS.saturating_add(51));
    }
}

struct TeardownHandoffTransport {
    tx: Arc<InMemoryTransport>,
    clock: Arc<ProgressingClock>,
    drops: Arc<AtomicUsize>,
    sends: AtomicUsize,
}

impl TransportIdentity for TeardownHandoffTransport {
    fn transport_id(&self) -> TransportId {
        self.tx.transport_id()
    }
}

impl TeardownHandoffTransport {
    fn issue(&self) -> SendFuture<'static> {
        self.sends.fetch_add(1, Ordering::SeqCst);
        let witness = Arc::new(AtomicBool::new(false));
        let guard = TeardownHandoffGuard {
            witness: Arc::clone(&witness),
            clock: Arc::clone(&self.clock),
            drops: Arc::clone(&self.drops),
        };
        SendFuture::new(
            Box::pin(async move {
                let _hold = guard;
                std::future::pending().await
            }),
            witness,
        )
    }
}

impl UTransport for TeardownHandoffTransport {
    fn send(&self, _message: UMessage) -> SendFuture<'_> {
        self.issue()
    }

    fn send_owned(self: Arc<Self>, _message: UMessage) -> SendFuture<'static> {
        self.issue()
    }

    fn register_listener<'a>(
        &'a self,
        source: &'a UUri,
        sink: Option<&'a UUri>,
        listener: Arc<dyn UListener>,
    ) -> BoxFuture<'a, Result<ListenerGuard, UStatus>> {
        UTransport::register_listener(self.tx.as_ref(), source, sink, listener)
    }
}

#[test]
fn shm_to_classic_forward_one_drop_custody_survives_all_cancellation_points() {
    let codec = MockAttributesCodec::default();

    // 1. Unpolled drop of `ForwardOneFuture`: synchronous preamble already released
    //    SHM lease and admitted ordinal 0; dropping unpolled settles `CANCELLED`,
    //    frees the sole kernel slot, sends 0 Classic messages, and lets ordinal 1 forward.
    {
        let src = topic(0x410);
        let mut engine = single_slot_engine(&src);
        let classic = in_memory_at(WALL_MS);
        let (mut bus1, b1) = enqueue_single_shm_frame(&src, 40, 1);
        let held = Arc::new(AtomicBool::new(false));
        let mut rx = LocalObservingRx::new(&mut bus1, Arc::clone(&held), false);
        let mark1 = rx.drain_mark();
        {
            let mut driver = engine.shm_to_classic(classic.as_ref(), &codec);
            let fut = driver.forward_one(&mut rx, &b1, mark1, Some(&FIXED_WALL));
            assert!(!held.load(Ordering::SeqCst));
            assert_eq!(rx.release_calls.load(Ordering::SeqCst), 1);
            drop(fut);
        }
        assert_eq!(bus1.free_slots(), SLOTS);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
        assert_eq!(
            engine
                .kernel()
                .losses(ROUTE_ID)
                .expect("losses")
                .count(ForwardError::Failed {
                    status: RefusalCode::CANCELLED,
                }),
            1
        );
        assert!(block_on(classic.receive(&src, None)).is_err());

        let (mut bus2, b2) = enqueue_single_shm_frame(&src, 41, 2);
        let mark2 = bus2.drain_mark();
        let follow = block_on(engine.shm_to_classic(classic.as_ref(), &codec).forward_one(
            &mut bus2,
            &b2,
            mark2,
            Some(&FIXED_WALL),
        ))
        .expect("follow-up after unpolled drop");
        assert!(matches!(
            follow,
            ShmToClassicStep::Forwarded { ordinal: 1, .. }
        ));
        let received = block_on(classic.receive(&src, None)).expect("delivered");
        assert_eq!(received.attributes().id(), uuid_at(CREATED_MS, 2));
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(bus2.free_slots(), SLOTS);
    }

    // 2. Drop while pending BEFORE handoff (`Exposure::NotExposed`) cancels the send,
    //    settles pre-exposure cancellation, frees the only kernel slot, and lets the
    //    next frame forward cleanly without `DeferredLost`.
    {
        let src = topic(0x411);
        let mut engine = single_slot_engine(&src);
        let (mut bus1, b1) = enqueue_single_shm_frame(&src, 42, 3);
        let held = Arc::new(AtomicBool::new(false));
        let mut rx = LocalObservingRx::new(&mut bus1, Arc::clone(&held), false);
        let inner_classic = in_memory_at(WALL_MS);
        let classic = ObservingClassicTransport::new(
            Arc::clone(&inner_classic),
            held,
            Arc::clone(&rx.release_calls),
            ClassicSendFault::PassThrough,
            true,
        );
        let mark1 = rx.drain_mark();
        {
            let mut driver = engine.shm_to_classic(&classic, &codec);
            let mut fut = driver.forward_one(&mut rx, &b1, mark1, Some(&FIXED_WALL));
            assert!(
                Pin::new(&mut fut)
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            drop(fut);
        }
        assert_eq!(classic.send_calls(), 1);
        assert_eq!(bus1.free_slots(), SLOTS);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
        assert_eq!(
            engine
                .kernel()
                .losses(ROUTE_ID)
                .expect("losses")
                .count(ForwardError::Failed {
                    status: RefusalCode::CANCELLED,
                }),
            1
        );
        assert!(
            block_on(inner_classic.receive(&src, None)).is_err(),
            "pre-handoff cancelled frame must not be delivered"
        );

        let (mut bus2, b2) = enqueue_single_shm_frame(&src, 43, 4);
        let mark2 = bus2.drain_mark();
        let follow = block_on(engine.shm_to_classic(&classic, &codec).forward_one(
            &mut bus2,
            &b2,
            mark2,
            Some(&FIXED_WALL),
        ))
        .expect("follow-up after pre-handoff cancel");
        assert!(matches!(
            follow,
            ShmToClassicStep::Forwarded { ordinal: 1, .. }
        ));
        assert_eq!(classic.send_calls(), 2);
        let received = block_on(inner_classic.receive(&src, None)).expect("delivered");
        assert_eq!(received.attributes().id(), uuid_at(CREATED_MS, 4));
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(bus2.free_slots(), SLOTS);
    }

    // 3. Drop while pending AFTER handoff (`Exposure::Uncertain`) settles via
    //    `ForwardReport::AckLost` (`RefusalCode::UNKNOWN`) with zero retry, frees the
    //    slot, and lets the next frame forward cleanly.
    {
        let src = topic(0x412);
        let mut engine = single_slot_engine(&src);
        let inner_classic = in_memory_at(WALL_MS);
        let sender = PendingAfterDelivery::new(Arc::clone(&inner_classic));
        let (mut bus1, b1) = enqueue_single_shm_frame(&src, 44, 5);
        let mark1 = bus1.drain_mark();
        {
            let mut driver = engine.shm_to_classic(&sender, &codec);
            let mut fut = driver.forward_one(&mut bus1, &b1, mark1, Some(&FIXED_WALL));
            assert!(
                Pin::new(&mut fut)
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            let delivered = block_on(inner_classic.receive(&src, None)).expect("handoff occurred");
            assert_eq!(delivered.attributes().id(), uuid_at(CREATED_MS, 5));
            drop(fut);
        }
        assert_eq!(sender.send_calls(), 1);
        assert_eq!(bus1.free_slots(), SLOTS);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
        assert_eq!(
            engine
                .kernel()
                .losses(ROUTE_ID)
                .expect("losses")
                .count(ForwardError::Failed {
                    status: RefusalCode::UNKNOWN,
                }),
            1
        );

        let (mut bus2, b2) = enqueue_single_shm_frame(&src, 45, 6);
        let mark2 = bus2.drain_mark();
        let follow = block_on(
            engine
                .shm_to_classic(inner_classic.as_ref(), &codec)
                .forward_one(&mut bus2, &b2, mark2, Some(&FIXED_WALL)),
        )
        .expect("follow-up after post-handoff cancel");
        assert!(matches!(
            follow,
            ShmToClassicStep::Forwarded { ordinal: 1, .. }
        ));
        let received = block_on(inner_classic.receive(&src, None)).expect("second delivered");
        assert_eq!(received.attributes().id(), uuid_at(CREATED_MS, 6));
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(bus2.free_slots(), SLOTS);
    }

    // 4. Inner send future publishes handoff AND advances clock only during `Drop`:
    //    `SendFuture::cancel()` runs BEFORE sampling witness and wall clock!
    {
        let src = topic(0x413);
        let mut engine = single_slot_engine(&src);
        let clock = Arc::new(ProgressingClock::new(WALL_MS));
        let tx = TeardownHandoffTransport {
            tx: in_memory_at(WALL_MS),
            clock: Arc::clone(&clock),
            drops: Arc::new(AtomicUsize::new(0)),
            sends: AtomicUsize::new(0),
        };
        let (mut bus, binding) = enqueue_single_shm_frame(&src, 46, 7);
        let mark = bus.drain_mark();
        {
            let mut driver = engine.shm_to_classic(&tx, &codec);
            let mut fut = Box::pin(driver.drain(&mut bus, &binding, mark, 2, Some(clock.as_ref())));
            assert!(
                fut.as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            assert_eq!(clock.now_ms(), Some(WALL_MS));
            drop(fut);
        }
        assert_eq!(tx.sends.load(Ordering::SeqCst), 1);
        assert_eq!(tx.drops.load(Ordering::SeqCst), 1);
        assert_eq!(clock.now_ms(), Some(WALL_MS.saturating_add(51)));
        assert_eq!(
            engine
                .kernel()
                .losses(ROUTE_ID)
                .expect("losses")
                .count(ForwardError::Expired),
            1
        );
        assert_eq!(bus.free_slots(), SLOTS);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));

        let (mut bus2, b2) = enqueue_single_shm_frame(&src, 47, 8);
        let mark2 = bus2.drain_mark();
        let follow = block_on(engine.shm_to_classic(tx.tx.as_ref(), &codec).forward_one(
            &mut bus2,
            &b2,
            mark2,
            Some(&FIXED_WALL),
        ))
        .expect("follow-up after teardown handoff cancel");
        assert!(matches!(
            follow,
            ShmToClassicStep::Forwarded { ordinal: 1, .. }
        ));
    }

    // 5. Drop-time cleanup on routes with retries + retention configured for BOTH
    //    `Cancelled` (pre-exposure) and `Unknown` (post-handoff uncertain) never leaks
    //    either forward slots or retained reservations.
    {
        let src = topic(0x415);
        let mut desc = make_shm_to_classic_descriptor(src.clone(), LoanAccess::Held, 64, 2);
        desc.retry.transient = desc
            .retry
            .transient
            .including(UCode::Cancelled)
            .including(UCode::Unknown);
        desc.retry.eligible = desc
            .retry
            .eligible
            .including(UCode::Cancelled)
            .including(UCode::Unknown);
        let mut kernel = make_kernel(desc);
        let inner_classic = in_memory_at(WALL_MS);

        let (mut bus1, b1) = enqueue_single_shm_frame(&src, 48, 9);
        let held = Arc::new(AtomicBool::new(false));
        let mut rx = LocalObservingRx::new(&mut bus1, Arc::clone(&held), false);
        let classic = ObservingClassicTransport::new(
            Arc::clone(&inner_classic),
            held,
            Arc::clone(&rx.release_calls),
            ClassicSendFault::PassThrough,
            true,
        );
        let mark1 = rx.drain_mark();
        {
            let mut driver = ShmToClassicDriver::new(&mut kernel, &classic, &codec);
            let mut fut = driver.forward_one(&mut rx, &b1, mark1, Some(&FIXED_WALL));
            assert!(
                Pin::new(&mut fut)
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            drop(fut);
        }
        assert_eq!(kernel.retained(ROUTE_ID), Ok(0));
        assert_bus_and_kernel_clean(&bus1, &kernel);

        let sender = PendingAfterDelivery::new(Arc::clone(&inner_classic));
        let (mut bus2, b2) = enqueue_single_shm_frame(&src, 49, 10);
        let mark2 = bus2.drain_mark();
        {
            let mut driver = ShmToClassicDriver::new(&mut kernel, &sender, &codec);
            let mut fut = driver.forward_one(&mut bus2, &b2, mark2, Some(&FIXED_WALL));
            assert!(
                Pin::new(&mut fut)
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            let _ = block_on(inner_classic.receive(&src, None)).expect("handoff occurred");
            drop(fut);
        }
        assert_eq!(sender.send_calls(), 1);
        assert_eq!(kernel.retained(ROUTE_ID), Ok(0));
        assert_bus_and_kernel_clean(&bus2, &kernel);
    }
}

#[test]
fn classic_to_shm_rejects_reused_or_claimed_metadata_without_raw_ingress_bytes() {
    let src = topic(0x430);
    let raw_codec = MockAttributesCodec::default();
    let attrs = UAttributes::publish(uuid_at(CREATED_MS, 20), src.clone())
        .expect("publish")
        .with_ttl(50)
        .with_encoding(EncodingId(1));

    // Construct a 60-byte wire header carrying a 5-byte unknown extension that the
    // codec strips on decode/re-encode (producing 55 bytes).
    let mut original = Vec::new();
    raw_codec.encode(&attrs, &mut original).expect("encode");
    original.extend_from_slice(&[TAG_UNKNOWN_EXT, 3, b'x', b'y', b'z']);
    let decoded = raw_codec
        .decode(&original)
        .expect("decode ignores unknown ext");
    assert_eq!(decoded, attrs);
    let mut reencoded = Vec::new();
    raw_codec
        .encode(&decoded, &mut reencoded)
        .expect("reencode");
    assert_ne!(reencoded, original);

    let message = UMessage::from_parts(decoded, Some(b"payload".to_vec())).expect("message");
    let mut engine = single_slot_engine(&src);
    let mut raw_bus = Bus::new(TransportOrigin(60));
    let route = setup_bus_route(&mut raw_bus, &src, AdmissionPath::DirectTrustedSealed, 64);
    let mut egress = FaultShmTx::new(raw_bus, TxCommitFault::PassThrough);
    let counting_codec = CountingCodec::default();

    let base_binding = ClassicToShmBinding {
        route_id: ROUTE_ID,
        egress: route,
        wire_format: WIRE_FMT,
        metadata: MetadataEvidence::converted(
            0,
            CoverageChange::Unchanged,
            CoverageChange::Unchanged,
            ProtectionClaim::Unclaimed,
        ),
        native_representation: None,
    };

    // All 3 unsupported placements MUST be rejected BEFORE codec encode and BEFORE `Tx::reserve`.
    for (idx, evidence) in [
        MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Claimed),
        MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed),
        MetadataEvidence::converted(
            0,
            CoverageChange::Unchanged,
            CoverageChange::Unchanged,
            ProtectionClaim::Claimed,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let binding = ClassicToShmBinding {
            metadata: evidence,
            ..base_binding
        };
        let step = engine
            .classic_to_shm(&mut egress)
            .forward_message(binding, &counting_codec, &message, Some(&FIXED_WALL))
            .expect("unsupported placement rejected cleanly");
        assert_eq!(
            step,
            ClassicToShmStep::MetadataRejected {
                route: ROUTE_ID,
                ordinal: u64::try_from(idx).expect("idx"),
                reason: MetadataRejectReason::MissingRawBytes,
            }
        );
        assert_eq!(counting_codec.0.load(Ordering::SeqCst), 0);
        assert_eq!(egress.reserve_calls, 0);
        assert_eq!(egress.commit_calls, 0);
        assert_eq!(egress.inner.free_slots(), SLOTS);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
    }
    assert_eq!(
        engine
            .kernel()
            .losses(ROUTE_ID)
            .expect("losses")
            .count(ForwardError::MetadataUnsupported),
        3
    );

    // Explicit `Converted + Unclaimed` succeeds and reports `Converted + Unclaimed`.
    let step4 = engine
        .classic_to_shm(&mut egress)
        .forward_message(base_binding, &counting_codec, &message, Some(&FIXED_WALL))
        .expect("converted + unclaimed forwards");
    assert!(matches!(
        step4,
        ClassicToShmStep::Forwarded {
            placement: CarrierPlacement {
                metadata: MetadataSource::Converted,
                claim: ProtectionClaim::Unclaimed,
                ..
            },
            ..
        }
    ));
    assert_eq!(counting_codec.0.load(Ordering::SeqCst), 1);
    assert_eq!(egress.reserve_calls, 1);
    assert_eq!(egress.commit_calls, 1);
    let lease = egress
        .inner
        .poll(route, egress.inner.drain_mark())
        .expect("poll")
        .expect("ready");
    let wire = egress
        .inner
        .metadata_bytes(&lease)
        .expect("meta")
        .expect("encoded bytes");
    assert_eq!((original.len(), wire.len()), (60, 55));
    let _ = egress.inner.release(lease).expect("release");
    assert_eq!(egress.inner.free_slots(), SLOTS);
    assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
}

#[test]
fn mixed_leg_drivers_reject_native_bindings_upfront_and_enforce_encoding_filter() {
    let codec = Arc::new(CountingCodec::default());

    // Part A: Classic -> SHM enforces encoding filter and rejects ALL 3 synthetic native
    // combinations BEFORE consuming ingress (inbox), BEFORE listener registration
    // (`ClassicToShmListener::new`), and BEFORE encoding/reserving SHM slots.
    {
        let src = topic(0x440);
        let mut raw_bus = Bus::new(TransportOrigin(70));
        let out = setup_bus_route(&mut raw_bus, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut egress = FaultShmTx::new(raw_bus, TxCommitFault::PassThrough);
        let mut binding = ClassicToShmBinding {
            route_id: ROUTE_ID,
            egress: out,
            wire_format: WIRE_FMT,
            metadata: MetadataEvidence::converted(
                0,
                CoverageChange::Unchanged,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        let attrs = UAttributes::publish(uuid_at(CREATED_MS, 30), src.clone())
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(2));
        let msg = UMessage::from_parts(attrs, Some(b"payload".to_vec())).expect("msg");

        for native in [true, false] {
            let mut route = if native {
                make_native_slot_descriptor(src.clone(), LoanAccess::Held, 64, 0)
            } else {
                make_classic_to_shm_descriptor(src.clone(), 64, 0)
            };
            route.payload.encoding_filter = Some(EncodingFilter {
                filter: 7,
                accepted: [Some(1), None],
            });
            let mut kernel = make_kernel(route.clone());
            let inbox = ClassicInboxListener::new(2);
            assert!(inbox.try_on_receive(msg.clone()).is_ok());

            for marker in [Some(42), None] {
                binding.native_representation = marker;
                let mut driver = ClassicToShmDriver::new(&mut kernel, &mut egress);
                let result =
                    driver.forward_message(binding, codec.as_ref(), &msg, Some(&FIXED_WALL));
                if native || marker.is_some() {
                    assert_eq!(result, Err(ClassicToShmError::UnsupportedNativeBinding));
                    let drain_err = driver
                        .drain_inbox(binding, codec.as_ref(), &inbox, 2, Some(&FIXED_WALL))
                        .expect_err("drain_inbox rejects native binding before popping");
                    assert_eq!(drain_err.error, ClassicToShmError::UnsupportedNativeBinding);
                    assert_eq!(inbox.queued_len(), 1);

                    // `ClassicToShmListener::new` also rejects upfront before registration!
                    let fresh_kernel = make_kernel(route.clone());
                    let fresh_bus = Bus::new(TransportOrigin(75));
                    let listener_err = ClassicToShmListener::new(
                        fresh_kernel,
                        fresh_bus,
                        binding,
                        Arc::clone(&codec),
                        Some(Arc::new(FixedClock(WALL_MS))),
                    )
                    .expect_err("ClassicToShmListener::new must reject native binding upfront");
                    assert_eq!(listener_err, ClassicToShmError::UnsupportedNativeBinding);
                } else {
                    assert!(matches!(
                        result,
                        Ok(ClassicToShmStep::Refused {
                            cause: ForwardError::EncodingDenied { filter: 7 },
                            ..
                        })
                    ));
                }
                assert_eq!(codec.0.load(Ordering::SeqCst), 0);
                assert_eq!(egress.reserve_calls, 0);
                assert_eq!(egress.commit_calls, 0);
                assert_bus_and_kernel_clean(&egress.inner, &kernel);
            }
        }

        // `ClassicToShmListener::new` also rejects an unknown route upfront.
        let unknown_binding = ClassicToShmBinding {
            route_id: 999,
            native_representation: None,
            ..binding
        };
        let err = ClassicToShmListener::new(
            make_kernel(make_classic_to_shm_descriptor(src, 64, 0)),
            Bus::new(TransportOrigin(76)),
            unknown_binding,
            Arc::clone(&codec),
            None,
        )
        .expect_err("unknown route rejected upfront");
        assert_eq!(err, ClassicToShmError::Kernel(RouteError::UnknownRoute));
    }

    // Part B: SHM -> Classic enforces encoding filter and rejects ALL 3 synthetic native
    // combinations BEFORE calling `Rx::poll` (0 polls, 0 releases, 0 Classic sends).
    {
        let src = topic(0x441);
        let plain_codec = MockAttributesCodec::default();
        let classic = in_memory_at(WALL_MS);
        for native in [true, false] {
            let mut route = if native {
                make_native_slot_descriptor(src.clone(), LoanAccess::Held, 64, 0)
            } else {
                make_shm_to_classic_descriptor(src.clone(), LoanAccess::Held, 64, 0)
            };
            route.payload.encoding_filter = Some(EncodingFilter {
                filter: 7,
                accepted: [Some(2), None],
            });
            let mut kernel = make_kernel(route);
            let (mut bus, mut binding) = enqueue_single_shm_frame(&src, 72, 32);
            let held = Arc::new(AtomicBool::new(false));
            let mut rx = LocalObservingRx::new(&mut bus, held, false);
            for marker in [Some(42), None] {
                binding.native_representation = marker;
                let mark = rx.drain_mark();
                let mut driver =
                    ShmToClassicDriver::new(&mut kernel, classic.as_ref(), &plain_codec);
                let result =
                    block_on(driver.forward_one(&mut rx, &binding, mark, Some(&FIXED_WALL)));
                if native || marker.is_some() {
                    assert_eq!(
                        result,
                        Err(ShmToClassicError::Step(
                            ShmToClassicFault::UnsupportedNativeBinding
                        ))
                    );
                    let drain_err =
                        block_on(driver.drain(&mut rx, &binding, mark, 1, Some(&FIXED_WALL)))
                            .expect_err("drain rejects native binding before poll");
                    assert_eq!(
                        drain_err.error,
                        ShmToClassicError::Step(ShmToClassicFault::UnsupportedNativeBinding)
                    );
                    assert_eq!(rx.poll_calls, 0);
                    assert_eq!(rx.release_calls.load(Ordering::SeqCst), 0);
                } else {
                    assert!(matches!(
                        result,
                        Ok(ShmToClassicStep::Refused {
                            cause: ForwardError::EncodingDenied { filter: 7 },
                            ..
                        })
                    ));
                    assert_eq!(rx.poll_calls, 1);
                    assert_eq!(rx.release_calls.load(Ordering::SeqCst), 1);
                }
                assert!(block_on(classic.receive(&src, None)).is_err());
            }
            if native {
                let unpolled = bus
                    .poll(binding.ingress, bus.drain_mark())
                    .expect("poll")
                    .expect("frame remained queued");
                assert_eq!(bus.payload(&unpolled), Ok(Some(&b"payload"[..])));
                let _ = bus.release(unpolled).expect("release");
            }
            assert_bus_and_kernel_clean(&bus, &kernel);
        }
    }
}

#[derive(Debug)]
struct ProgressingClock(AtomicU64);

impl ProgressingClock {
    fn new(initial_ms: u64) -> Self {
        Self(AtomicU64::new(initial_ms))
    }

    fn set_ms(&self, ms: u64) {
        self.0.store(ms, Ordering::SeqCst);
    }
}

impl WallClock for ProgressingClock {
    fn now_ms(&self) -> Option<u64> {
        Some(self.0.load(Ordering::SeqCst))
    }
}

#[derive(Debug)]
struct StepExpiryClock {
    reads: AtomicUsize,
    expired_at: usize,
}

impl StepExpiryClock {
    fn new(expired_at: usize) -> Self {
        Self {
            reads: AtomicUsize::new(0),
            expired_at,
        }
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl WallClock for StepExpiryClock {
    fn now_ms(&self) -> Option<u64> {
        let event = self.reads.fetch_add(1, Ordering::SeqCst).saturating_add(1);
        Some(if event >= self.expired_at {
            WALL_MS.saturating_add(51)
        } else {
            WALL_MS
        })
    }
}

struct AdvancingEncodeCodec {
    clock: Arc<ProgressingClock>,
    advance_to_ms: u64,
}

impl WireEncoder<UAttributes> for AdvancingEncodeCodec {
    fn encode(&self, value: &UAttributes, out: &mut Vec<u8>) -> Result<(), UStatus> {
        MockAttributesCodec::default().encode(value, out)?;
        self.clock.set_ms(self.advance_to_ms);
        Ok(())
    }
}

impl WireDecoder<UAttributes> for AdvancingEncodeCodec {
    fn decode(&self, bytes: &[u8]) -> Result<UAttributes, UStatus> {
        MockAttributesCodec::default().decode(bytes)
    }
}

struct AdvancingDecodeCodec {
    clock: Arc<ProgressingClock>,
    advance_to_ms: u64,
}

impl WireEncoder<UAttributes> for AdvancingDecodeCodec {
    fn encode(&self, value: &UAttributes, out: &mut Vec<u8>) -> Result<(), UStatus> {
        MockAttributesCodec::default().encode(value, out)
    }
}

impl WireDecoder<UAttributes> for AdvancingDecodeCodec {
    fn decode(&self, bytes: &[u8]) -> Result<UAttributes, UStatus> {
        let decoded = MockAttributesCodec::default().decode(bytes)?;
        self.clock.set_ms(self.advance_to_ms);
        Ok(decoded)
    }
}

/// SHM `Tx` wrapper that advances a `ProgressingClock` during `commit`.
#[derive(Debug)]
struct ClockAdvancingShmTx {
    inner: FaultShmTx,
    clock: Arc<ProgressingClock>,
    advance_to_ms: u64,
}

impl Tx for ClockAdvancingShmTx {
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
        self.clock.set_ms(self.advance_to_ms);
        self.inner.commit(reservation, written)
    }

    fn abort(&mut self, reservation: TxReservation) -> Result<(), LeaseError<TxReservation>> {
        self.inner.abort(reservation)
    }
}

/// Classic `UTransport` wrapper that advances a `ProgressingClock` across `.await`
/// before resolving either `Ok(())` or a retryable `NotExposed(Unavailable)`.
struct ClockAdvancingClassicTransport {
    inner: Arc<InMemoryTransport>,
    clock: Arc<ProgressingClock>,
    advance_to_ms: u64,
    fail_not_exposed: bool,
    send_calls: AtomicUsize,
}

impl ClockAdvancingClassicTransport {
    fn send_calls(&self) -> usize {
        self.send_calls.load(Ordering::SeqCst)
    }

    fn issue(&self, msg: UMessage) -> SendFuture<'static> {
        self.send_calls.fetch_add(1, Ordering::SeqCst);
        let inner = Arc::clone(&self.inner);
        let clock = Arc::clone(&self.clock);
        let advance_to_ms = self.advance_to_ms;
        if self.fail_not_exposed {
            SendFuture::not_exposed(Box::pin(async move {
                clock.set_ms(advance_to_ms);
                Err(CommitError::not_exposed(UStatus::fail(
                    UCode::Unavailable,
                    "retryable pre-exposure failure after clock advance",
                )))
            }))
        } else {
            let exposed = Arc::new(AtomicBool::new(false));
            let exposed_inner = Arc::clone(&exposed);
            SendFuture::new(
                Box::pin(async move {
                    clock.set_ms(advance_to_ms);
                    exposed_inner.store(true, Ordering::Release);
                    inner.send(msg).await
                }),
                exposed,
            )
        }
    }
}

impl TransportIdentity for ClockAdvancingClassicTransport {
    fn transport_id(&self) -> TransportId {
        self.inner.transport_id()
    }
}

impl UTransport for ClockAdvancingClassicTransport {
    fn send(&self, msg: UMessage) -> SendFuture<'_> {
        self.issue(msg)
    }

    fn send_owned(self: Arc<Self>, msg: UMessage) -> SendFuture<'static> {
        self.issue(msg)
    }

    fn register_listener<'a>(
        &'a self,
        src: &'a UUri,
        sink: Option<&'a UUri>,
        listener: Arc<dyn UListener>,
    ) -> BoxFuture<'a, Result<ListenerGuard, UStatus>> {
        UTransport::register_listener(self.inner.as_ref(), src, sink, listener)
    }
}

#[test]
fn mixed_leg_drivers_resample_wall_clock_at_submit_retries_failure_and_drain() {
    // Part A: Classic -> SHM listener advances from 1000 ms to 1051 ms during metadata
    // encoding (TTL 50 ms) -> rejected at `start_submit`, ZERO frames reach SHM.
    {
        let src = topic(0x450);
        let kernel = make_kernel(make_classic_to_shm_descriptor(src.clone(), 64, 1));
        let mut out = Bus::new(TransportOrigin(80));
        let route = setup_bus_route(&mut out, &src, AdmissionPath::DirectTrustedSealed, 64);
        let binding = ClassicToShmBinding {
            route_id: ROUTE_ID,
            egress: route,
            wire_format: WIRE_FMT,
            metadata: MetadataEvidence::converted(
                0,
                CoverageChange::Unchanged,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        let clock = Arc::new(ProgressingClock::new(WALL_MS));
        let listener = ClassicToShmListener::new(
            kernel,
            out,
            binding,
            Arc::new(AdvancingEncodeCodec {
                clock: Arc::clone(&clock),
                advance_to_ms: WALL_MS.saturating_add(51),
            }),
            Some(clock),
        )
        .expect("valid direct listener");
        let attrs = UAttributes::publish(uuid_at(CREATED_MS, 40), src)
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
        let msg = UMessage::from_parts(attrs, Some(b"payload".to_vec())).expect("msg");
        assert!(listener.try_on_receive(msg).is_ok());
        assert_eq!(
            listener.last_result(),
            Some(Ok(ClassicToShmStep::Discarded {
                route: ROUTE_ID,
                ordinal: 0,
                attempts: 0,
                cause: ForwardError::Expired,
            }))
        );
        let (kernel, mut bus) = listener.try_into_parts().expect("parts");
        assert!(bus.poll(route, bus.drain_mark()).expect("poll").is_none());
        assert_eq!(
            kernel
                .losses(ROUTE_ID)
                .expect("losses")
                .count(ForwardError::Expired),
            1
        );
        assert_bus_and_kernel_clean(&bus, &kernel);
    }

    // Part B: Exact event-by-event expiry on reads 3 (1st failure), 4 (1st retry start),
    // 5 (2nd failure), and 6 (2nd retry start) on BOTH directions!
    {
        let src = topic(0x454);
        let codec = MockAttributesCodec::default();
        let attrs = UAttributes::publish(uuid_at(CREATED_MS, 60), src.clone())
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
        let msg = UMessage::from_parts(attrs, Some(b"payload".to_vec())).expect("msg");

        for (read, expected_attempts) in [(3usize, 1u32), (4, 1), (5, 2), (6, 2)] {
            // Classic -> SHM
            let clock = StepExpiryClock::new(read);
            let mut raw_bus = Bus::new(TransportOrigin(81));
            let route = setup_bus_route(&mut raw_bus, &src, AdmissionPath::DirectTrustedSealed, 64);
            let mut tx = FaultShmTx::new(
                raw_bus,
                TxCommitFault::FailNotExposedFirstN {
                    remaining: 2,
                    code: UStatusCode::UNAVAILABLE,
                },
            );
            let binding = ClassicToShmBinding {
                route_id: ROUTE_ID,
                egress: route,
                wire_format: WIRE_FMT,
                metadata: MetadataEvidence::converted(
                    0,
                    CoverageChange::Unchanged,
                    CoverageChange::Unchanged,
                    ProtectionClaim::Unclaimed,
                ),
                native_representation: None,
            };
            let mut kernel = make_kernel(make_classic_to_shm_descriptor(src.clone(), 64, 2));
            let result = ClassicToShmDriver::new(&mut kernel, &mut tx)
                .forward_message(binding, &codec, &msg, Some(&clock))
                .expect("expired at chosen read");
            assert_eq!(
                result,
                ClassicToShmStep::Discarded {
                    route: ROUTE_ID,
                    ordinal: 0,
                    attempts: expected_attempts,
                    cause: ForwardError::Expired,
                }
            );
            let attempts_usize = usize::try_from(expected_attempts).expect("usize");
            assert_eq!(
                (clock.reads(), tx.reserve_calls, tx.commit_calls),
                (read, attempts_usize, attempts_usize)
            );
            assert_eq!(kernel.retained(ROUTE_ID), Ok(0));
            assert_bus_and_kernel_clean(&tx.inner, &kernel);

            // SHM -> Classic (with genuine `Poll::Pending` interval)
            let clock = StepExpiryClock::new(read);
            let mut kernel = make_kernel(make_shm_to_classic_descriptor(
                src.clone(),
                LoanAccess::Held,
                64,
                2,
            ));
            let (mut bus, shm_binding) = enqueue_single_shm_frame(&src, 82, 61);
            let held = Arc::new(AtomicBool::new(false));
            let mut rx = LocalObservingRx::new(&mut bus, Arc::clone(&held), false);
            let classic_tx = ObservingClassicTransport::new(
                in_memory_at(WALL_MS),
                held,
                Arc::clone(&rx.release_calls),
                ClassicSendFault::PreAcceptanceNotExposedFirstN {
                    remaining: 2,
                    code: UCode::Unavailable,
                },
                true,
            );
            let mark = rx.drain_mark();
            let mut driver = ShmToClassicDriver::new(&mut kernel, &classic_tx, &codec);
            let mut fut = driver.forward_one(&mut rx, &shm_binding, mark, Some(&clock));
            assert!(
                Pin::new(&mut fut)
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
            assert_eq!(clock.reads(), 2);
            let step = block_on(fut).expect("expired at chosen read");
            assert_eq!(
                step,
                ShmToClassicStep::Discarded {
                    route: ROUTE_ID,
                    ordinal: 0,
                    attempts: expected_attempts,
                    cause: ForwardError::Expired,
                    ingress_release: ReleaseOutcome::ExclusiveScrubbed,
                }
            );
            assert_eq!(
                (clock.reads(), classic_tx.send_calls()),
                (read, attempts_usize)
            );
            assert!(block_on(classic_tx.inner.receive(&src, None)).is_err());
            drop(driver);
            assert_eq!(kernel.retained(ROUTE_ID), Ok(0));
            assert_bus_and_kernel_clean(&bus, &kernel);
        }
    }

    // Part C: On-time submit whose commit succeeds while advancing clock stays final,
    // and the next drained frame resamples and expires cleanly (both directions).
    {
        let src = topic(0x451);
        let codec = MockAttributesCodec::default();
        let mut raw_bus = Bus::new(TransportOrigin(83));
        let route = setup_bus_route(&mut raw_bus, &src, AdmissionPath::DirectTrustedSealed, 64);
        let clock = Arc::new(ProgressingClock::new(WALL_MS));
        let mut tx = ClockAdvancingShmTx {
            inner: FaultShmTx::new(raw_bus, TxCommitFault::PassThrough),
            clock: Arc::clone(&clock),
            advance_to_ms: WALL_MS.saturating_add(51),
        };
        let mut kernel = make_kernel(make_classic_to_shm_descriptor(src.clone(), 64, 2));
        let binding = ClassicToShmBinding {
            route_id: ROUTE_ID,
            egress: route,
            wire_format: WIRE_FMT,
            metadata: MetadataEvidence::converted(
                0,
                CoverageChange::Unchanged,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        let inbox = ClassicInboxListener::new(2);
        for seq in [41u64, 42u64] {
            let attrs = UAttributes::publish(uuid_at(CREATED_MS, seq), src.clone())
                .expect("publish")
                .with_ttl(50)
                .with_encoding(EncodingId(1));
            let msg = UMessage::from_parts(attrs, Some(b"drain".to_vec())).expect("msg");
            assert!(inbox.try_on_receive(msg).is_ok());
        }
        let summary = ClassicToShmDriver::new(&mut kernel, &mut tx)
            .drain_inbox(binding, &codec, &inbox, 2, Some(clock.as_ref()))
            .expect("drain_inbox");
        assert_eq!(summary.forwarded, 1);
        assert_eq!(summary.not_forwarded, 1);
        assert_eq!(
            kernel
                .losses(ROUTE_ID)
                .expect("losses")
                .count(ForwardError::Expired),
            1
        );
        let mark = tx.inner.inner.drain_mark();
        let lease = tx
            .inner
            .inner
            .poll(route, mark)
            .expect("poll")
            .expect("first frame delivered");
        let _ = tx.inner.inner.release(lease).expect("release");
        assert!(tx.inner.inner.poll(route, mark).expect("poll 2").is_none());
        assert_bus_and_kernel_clean(&tx.inner.inner, &kernel);
    }

    // Part D: SHM -> Classic pre-submit expiry (during decode and between `forward_one`
    // preamble and first poll), async failure expiry, and `drain` resampling with late ack final.
    {
        let src = topic(0x452);
        let classic = in_memory_at(WALL_MS);
        let mut kernel = make_kernel(make_shm_to_classic_descriptor(
            src.clone(),
            LoanAccess::Held,
            64,
            2,
        ));

        // 1. Pre-submit expiry during metadata decode inside `forward_one` preamble.
        let clock = Arc::new(ProgressingClock::new(WALL_MS));
        let adv_codec = AdvancingDecodeCodec {
            clock: Arc::clone(&clock),
            advance_to_ms: WALL_MS.saturating_add(51),
        };
        let (mut bus1, bind1) = enqueue_single_shm_frame(&src, 84, 43);
        let mark1 = bus1.drain_mark();
        let step1 = block_on(
            ShmToClassicDriver::new(&mut kernel, classic.as_ref(), &adv_codec).forward_one(
                &mut bus1,
                &bind1,
                mark1,
                Some(clock.as_ref()),
            ),
        )
        .expect("expired before submit");
        assert_eq!(
            step1,
            ShmToClassicStep::Discarded {
                route: ROUTE_ID,
                ordinal: 0,
                attempts: 0,
                cause: ForwardError::Expired,
                ingress_release: ReleaseOutcome::ExclusiveScrubbed,
            }
        );
        assert!(block_on(classic.receive(&src, None)).is_err());
        assert_bus_and_kernel_clean(&bus1, &kernel);

        // 2. Pre-submit expiry between `forward_one` preamble (1000) and first poll (1051).
        clock.set_ms(WALL_MS);
        let plain_codec = MockAttributesCodec::default();
        let (mut bus2, bind2) = enqueue_single_shm_frame(&src, 85, 44);
        let mark2 = bus2.drain_mark();
        let mut driver = ShmToClassicDriver::new(&mut kernel, classic.as_ref(), &plain_codec);
        let fut2 = driver.forward_one(&mut bus2, &bind2, mark2, Some(clock.as_ref()));
        clock.set_ms(WALL_MS.saturating_add(51));
        let step2 = block_on(fut2).expect("first poll sees expiry");
        assert_eq!(
            step2,
            ShmToClassicStep::Discarded {
                route: ROUTE_ID,
                ordinal: 1,
                attempts: 0,
                cause: ForwardError::Expired,
                ingress_release: ReleaseOutcome::ExclusiveScrubbed,
            }
        );
        drop(driver);
        assert!(block_on(classic.receive(&src, None)).is_err());
        assert_bus_and_kernel_clean(&bus2, &kernel);

        // 3. Async `NotExposed(Unavailable)` advancing clock to 1051 across `.await`
        //    settles `Expired` with ZERO retry (`send_calls == 1`).
        clock.set_ms(WALL_MS);
        let failing_tx = ClockAdvancingClassicTransport {
            inner: Arc::clone(&classic),
            clock: Arc::clone(&clock),
            advance_to_ms: WALL_MS.saturating_add(51),
            fail_not_exposed: true,
            send_calls: AtomicUsize::new(0),
        };
        let (mut bus3, bind3) = enqueue_single_shm_frame(&src, 86, 45);
        let mark3 = bus3.drain_mark();
        let step3 = block_on(
            ShmToClassicDriver::new(&mut kernel, &failing_tx, &plain_codec).forward_one(
                &mut bus3,
                &bind3,
                mark3,
                Some(clock.as_ref()),
            ),
        )
        .expect("async failure disposition sees expiry");
        assert_eq!(
            step3,
            ShmToClassicStep::Discarded {
                route: ROUTE_ID,
                ordinal: 2,
                attempts: 1,
                cause: ForwardError::Expired,
                ingress_release: ReleaseOutcome::ExclusiveScrubbed,
            }
        );
        assert_eq!(failing_tx.send_calls(), 1, "must not retry after expiry");
        assert_bus_and_kernel_clean(&bus3, &kernel);

        // 4. `drain` across two frames where frame 1's async send advances clock from 1000
        //    to 1051: frame 1 stays `Forwarded` (on-time submit), frame 2 is refused `Expired`.
        clock.set_ms(WALL_MS);
        let succeeding_tx = ClockAdvancingClassicTransport {
            inner: Arc::clone(&classic),
            clock: Arc::clone(&clock),
            advance_to_ms: WALL_MS.saturating_add(51),
            fail_not_exposed: false,
            send_calls: AtomicUsize::new(0),
        };
        let mut bus4 = Bus::new(TransportOrigin(87));
        let in_h = setup_bus_route(&mut bus4, &src, AdmissionPath::DirectTrustedSealed, 64);
        for seq in [46u64, 47u64] {
            let id = uuid_at(CREATED_MS, seq);
            let attrs = UAttributes::publish(id, src.clone())
                .expect("publish")
                .with_ttl(50)
                .with_encoding(EncodingId(1));
            let mut raw = Vec::new();
            plain_codec.encode(&attrs, &mut raw).expect("encode");
            enqueue_shm(
                &mut bus4,
                in_h,
                ShmFrame {
                    source: &src,
                    id,
                    ttl_ms: 50,
                    payload: Some(b"drain"),
                    encoded_meta: Some(&raw),
                },
            );
        }
        let bind4 = ShmToClassicBinding {
            route_id: ROUTE_ID,
            ingress: in_h,
            metadata: MetadataEvidence::reused(
                0,
                CoverageChange::Unchanged,
                ProtectionClaim::Claimed,
            ),
            native_representation: None,
            require_raw_metadata: true,
        };
        let mark4 = bus4.drain_mark();
        let summary = block_on(
            ShmToClassicDriver::new(&mut kernel, &succeeding_tx, &plain_codec).drain(
                &mut bus4,
                &bind4,
                mark4,
                4,
                Some(clock.as_ref()),
            ),
        )
        .expect("drain resamples per frame");
        assert_eq!(summary.forwarded, 1);
        assert_eq!(summary.not_forwarded, 1);
        assert_eq!(succeeding_tx.send_calls(), 1);
        let got = block_on(classic.receive(&src, None)).expect("frame 1 delivered");
        assert_eq!(got.attributes().id(), uuid_at(CREATED_MS, 46));
        assert!(block_on(classic.receive(&src, None)).is_err());
        assert_bus_and_kernel_clean(&bus4, &kernel);
    }

    // Part E: Exact clock-read count across 2-frame drains on both directions
    // (Read 1: frame 1 admit = 1000, Read 2: frame 1 submit = 1000 -> Forwarded,
    //  Read 3: frame 2 admit = 1051 -> Refused Expired; total = 3 reads).
    {
        let src = topic(0x455);
        let codec = MockAttributesCodec::default();

        // Classic -> SHM drain_inbox
        let clock = StepExpiryClock::new(3);
        let mut raw_bus = Bus::new(TransportOrigin(88));
        let route = setup_bus_route(&mut raw_bus, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut out = FaultShmTx::new(raw_bus, TxCommitFault::PassThrough);
        let binding = ClassicToShmBinding {
            route_id: ROUTE_ID,
            egress: route,
            wire_format: WIRE_FMT,
            metadata: MetadataEvidence::converted(
                0,
                CoverageChange::Unchanged,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        let inbox = ClassicInboxListener::new(2);
        for seq in [62u64, 63u64] {
            let attrs = UAttributes::publish(uuid_at(CREATED_MS, seq), src.clone())
                .expect("publish")
                .with_ttl(50)
                .with_encoding(EncodingId(1));
            let msg = UMessage::from_parts(attrs, Some(b"payload".to_vec())).expect("msg");
            assert!(inbox.try_on_receive(msg).is_ok());
        }
        let mut kernel = make_kernel(make_classic_to_shm_descriptor(src.clone(), 64, 2));
        let summary = ClassicToShmDriver::new(&mut kernel, &mut out)
            .drain_inbox(binding, &codec, &inbox, 2, Some(&clock))
            .expect("drain_inbox exact clock reads");
        assert_eq!(
            (
                clock.reads(),
                summary.forwarded,
                summary.not_forwarded,
                out.reserve_calls,
                inbox.queued_len(),
            ),
            (3, 1, 1, 1, 0)
        );
        assert_eq!(
            kernel
                .losses(ROUTE_ID)
                .expect("losses")
                .count(ForwardError::Expired),
            1
        );
        let lease = out
            .inner
            .poll(route, out.inner.drain_mark())
            .expect("poll")
            .expect("ready");
        assert_eq!(
            out.inner.meta(&lease).expect("meta").attributes().id,
            Some(uuid_at(CREATED_MS, 62))
        );
        let _ = out.inner.release(lease).expect("release");
        assert_bus_and_kernel_clean(&out.inner, &kernel);

        // SHM -> Classic drain
        let clock = StepExpiryClock::new(3);
        let (mut bus, shm_binding) = enqueue_single_shm_frame(&src, 89, 64);
        let attrs2 = UAttributes::publish(uuid_at(CREATED_MS, 65), src.clone())
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
        let mut raw2 = Vec::new();
        codec.encode(&attrs2, &mut raw2).expect("encode");
        enqueue_shm(
            &mut bus,
            shm_binding.ingress,
            ShmFrame {
                source: &src,
                id: uuid_at(CREATED_MS, 65),
                ttl_ms: 50,
                payload: Some(b"payload"),
                encoded_meta: Some(&raw2),
            },
        );
        let mut kernel = make_kernel(make_shm_to_classic_descriptor(
            src.clone(),
            LoanAccess::Held,
            64,
            2,
        ));
        let classic = in_memory_at(WALL_MS);
        let tx = ObservingClassicTransport::new(
            Arc::clone(&classic),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicUsize::new(0)),
            ClassicSendFault::PassThrough,
            false,
        );
        let mark = bus.drain_mark();
        let summary = block_on(ShmToClassicDriver::new(&mut kernel, &tx, &codec).drain(
            &mut bus,
            &shm_binding,
            mark,
            2,
            Some(&clock),
        ))
        .expect("drain exact clock reads");
        assert_eq!(
            (
                clock.reads(),
                summary.forwarded,
                summary.not_forwarded,
                tx.send_calls(),
            ),
            (3, 1, 1, 1)
        );
        assert_eq!(
            kernel
                .losses(ROUTE_ID)
                .expect("losses")
                .count(ForwardError::Expired),
            1
        );
        assert_eq!(
            block_on(classic.receive(&src, None))
                .expect("delivered")
                .attributes()
                .id(),
            uuid_at(CREATED_MS, 64)
        );
        assert_bus_and_kernel_clean(&bus, &kernel);
    }
}

struct PanicOnReadClock {
    panic_on_read: usize,
    reads: AtomicUsize,
}

impl PanicOnReadClock {
    fn new(panic_on_read: usize) -> Self {
        Self {
            panic_on_read,
            reads: AtomicUsize::new(0),
        }
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }
}

impl WallClock for PanicOnReadClock {
    fn now_ms(&self) -> Option<u64> {
        let n = self.reads.fetch_add(1, Ordering::SeqCst).saturating_add(1);
        if self.panic_on_read != 0 && n == self.panic_on_read {
            panic!("injected wall clock panic on read {n}");
        }
        Some(WALL_MS)
    }
}

struct PanickingAttributesCodec;

impl WireEncoder<UAttributes> for PanickingAttributesCodec {
    fn encode(&self, _value: &UAttributes, _out: &mut Vec<u8>) -> Result<(), UStatus> {
        panic!("injected attributes codec encode panic");
    }
}

impl WireDecoder<UAttributes> for PanickingAttributesCodec {
    fn decode(&self, _bytes: &[u8]) -> Result<UAttributes, UStatus> {
        panic!("injected attributes codec decode panic");
    }
}

struct PanickingWireCodec;

impl WireCodec for PanickingWireCodec {
    type Message = up_core::UAttributes<TOKEN_CAP, TRACE_CAP>;

    fn wire_format(&self) -> WireFormatId {
        WIRE_FMT
    }

    fn encode(&self, _msg: &Self::Message, _dst: &mut [u8]) -> Result<usize, UStatusCode> {
        panic!("injected wire codec encode panic");
    }

    fn decode_into(&self, _bytes: &[u8], _dst: &mut Self::Message) -> Result<(), UStatusCode> {
        panic!("injected wire codec decode panic");
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum RxPanicPoint {
    None,
    Meta,
    MetadataBytes,
    Payload,
    CopyPayloadInto,
    AfterRelease,
}

struct UnwindFaultRx {
    inner: Bus,
    panic_point: RxPanicPoint,
    source_access: bool,
    release_calls: usize,
}

impl UnwindFaultRx {
    fn new(inner: Bus, panic_point: RxPanicPoint, source_access: bool) -> Self {
        Self {
            inner,
            panic_point,
            source_access,
            release_calls: 0,
        }
    }
}

impl Rx for UnwindFaultRx {
    fn prepare_rx(
        &mut self,
        spec: RouteSpec<'_>,
        setup: RouteSetup,
    ) -> Result<RouteHandle, UStatusCode> {
        self.inner.prepare_rx(spec, setup)
    }

    fn retire_rx(&mut self, handle: RouteHandle) -> Result<(), UStatusCode> {
        self.inner.retire_rx(handle)
    }

    fn drain_profile(&self, handle: RouteHandle) -> Result<DrainProfile, UStatusCode> {
        self.inner.drain_profile(handle)
    }

    fn drain_mark(&self) -> DrainMark {
        self.inner.drain_mark()
    }

    fn poll(
        &mut self,
        handle: RouteHandle,
        mark: DrainMark,
    ) -> Result<Option<RxLease>, UStatusCode> {
        self.inner.poll(handle, mark)
    }

    fn meta(&self, lease: &RxLease) -> Result<FrameMetaRef<'_>, UStatusCode> {
        if self.panic_point == RxPanicPoint::Meta {
            panic!("injected rx meta panic");
        }
        self.inner.meta(lease)
    }

    fn metadata_bytes(&self, lease: &RxLease) -> Result<Option<&[u8]>, UStatusCode> {
        if self.panic_point == RxPanicPoint::MetadataBytes {
            panic!("injected rx metadata_bytes panic");
        }
        self.inner.metadata_bytes(lease)
    }

    fn lease_evidence(&self, lease: &RxLease) -> Result<LeaseEvidence, UStatusCode> {
        let mut ev = self.inner.lease_evidence(lease)?;
        if self.source_access {
            ev.access_class = up_core::LoanAccessClass::SourceAccess;
        }
        Ok(ev)
    }

    fn payload(&self, lease: &RxLease) -> Result<Option<&[u8]>, UStatusCode> {
        if self.panic_point == RxPanicPoint::Payload {
            panic!("injected rx payload panic");
        }
        self.inner.payload(lease)
    }

    fn copy_payload_into(
        &self,
        lease: &RxLease,
        dst: &mut [u8],
    ) -> Result<Option<usize>, UStatusCode> {
        if self.panic_point == RxPanicPoint::CopyPayloadInto {
            panic!("injected rx copy_payload_into panic");
        }
        self.inner.copy_payload_into(lease, dst)
    }

    fn release(&mut self, lease: RxLease) -> Result<ReleaseOutcome, LeaseError<RxLease>> {
        self.release_calls = self.release_calls.saturating_add(1);
        let res = self.inner.release(lease);
        if self.panic_point == RxPanicPoint::AfterRelease {
            panic!("injected rx panic after releasing physical slot");
        }
        res
    }
}

struct CancelPanicBomb;

impl Drop for CancelPanicBomb {
    fn drop(&mut self) {
        panic!("injected send future cancel panic");
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum ClassicUnwindMode {
    PassThrough,
    PanicInConstructor,
    PanicInPoll,
    PanicInDropAfterReady,
    PanicInCancel,
    PendingForever,
    ReadyNotExposedFail,
}

struct UnwindFaultClassicTx {
    inner: Arc<InMemoryTransport>,
    mode: ClassicUnwindMode,
    send_calls: AtomicUsize,
}

impl UnwindFaultClassicTx {
    fn new(inner: Arc<InMemoryTransport>, mode: ClassicUnwindMode) -> Self {
        Self {
            inner,
            mode,
            send_calls: AtomicUsize::new(0),
        }
    }

    fn send_calls(&self) -> usize {
        self.send_calls.load(Ordering::SeqCst)
    }

    fn start_send(&self) -> SendFuture<'static> {
        self.send_calls.fetch_add(1, Ordering::SeqCst);
        match self.mode {
            ClassicUnwindMode::PassThrough => SendFuture::from_ready(Ok(())),
            ClassicUnwindMode::PanicInConstructor => panic!("injected classic send panic"),
            ClassicUnwindMode::PanicInPoll => SendFuture::not_exposed(Box::pin(async {
                panic!("injected classic send poll panic")
            })),
            ClassicUnwindMode::PanicInDropAfterReady => SendFuture::not_exposed(Box::pin(async {
                let _bomb = CancelPanicBomb;
                Ok(())
            })),
            ClassicUnwindMode::PanicInCancel => SendFuture::not_exposed(Box::pin(async {
                let _bomb = CancelPanicBomb;
                std::future::pending().await
            })),
            ClassicUnwindMode::PendingForever => {
                SendFuture::not_exposed(Box::pin(std::future::pending()))
            }
            ClassicUnwindMode::ReadyNotExposedFail => SendFuture::from_ready(Err(
                CommitError::not_exposed(UStatus::fail(UCode::Unavailable, "pre-handoff")),
            )),
        }
    }
}

impl TransportIdentity for UnwindFaultClassicTx {
    fn transport_id(&self) -> TransportId {
        self.inner.transport_id()
    }
}

impl UTransport for UnwindFaultClassicTx {
    fn send(&self, _message: UMessage) -> SendFuture<'_> {
        self.start_send()
    }

    fn send_owned(self: Arc<Self>, _message: UMessage) -> SendFuture<'static> {
        self.start_send()
    }

    fn register_listener<'a>(
        &'a self,
        source_filter: &'a UUri,
        sink_filter: Option<&'a UUri>,
        listener: Arc<dyn UListener>,
    ) -> BoxFuture<'a, Result<ListenerGuard, UStatus>> {
        UTransport::register_listener(self.inner.as_ref(), source_filter, sink_filter, listener)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum TxPanicPoint {
    None,
    BeforeReserve,
    InSlotMut,
    AfterCommit,
    AfterAbort,
}

struct UnwindFaultShmTx {
    inner: Bus,
    panic_point: TxPanicPoint,
    fail_commit_not_exposed_first_n: usize,
    reserve_calls: usize,
    commit_calls: usize,
    abort_calls: usize,
}

impl UnwindFaultShmTx {
    fn new(inner: Bus, panic_point: TxPanicPoint, fail_commit_not_exposed_first_n: usize) -> Self {
        Self {
            inner,
            panic_point,
            fail_commit_not_exposed_first_n,
            reserve_calls: 0,
            commit_calls: 0,
            abort_calls: 0,
        }
    }
}

impl Tx for UnwindFaultShmTx {
    fn prepare_tx(
        &mut self,
        spec: RouteSpec<'_>,
        setup: RouteSetup,
    ) -> Result<RouteHandle, UStatusCode> {
        self.inner.prepare_tx(spec, setup)
    }

    fn retire_tx(&mut self, handle: RouteHandle) -> Result<(), UStatusCode> {
        self.inner.retire_tx(handle)
    }

    fn reserve(
        &mut self,
        handle: RouteHandle,
        meta: &FrameMetaRef<'_>,
        metadata_bytes: Option<&[u8]>,
    ) -> Result<TxReservation, UStatusCode> {
        self.reserve_calls = self.reserve_calls.saturating_add(1);
        if self.panic_point == TxPanicPoint::BeforeReserve {
            panic!("injected tx reserve panic");
        }
        self.inner.reserve(handle, meta, metadata_bytes)
    }

    fn slot_mut(&mut self, reservation: &TxReservation) -> Result<&mut [u8], UStatusCode> {
        if self.panic_point == TxPanicPoint::InSlotMut {
            panic!("injected tx slot_mut panic after reserve");
        }
        if self.panic_point == TxPanicPoint::AfterAbort {
            return Err(UStatusCode::INTERNAL);
        }
        self.inner.slot_mut(reservation)
    }

    fn commit(
        &mut self,
        reservation: TxReservation,
        written: Option<u32>,
    ) -> Result<(), LeaseError<TxReservation>> {
        self.commit_calls = self.commit_calls.saturating_add(1);
        if self.fail_commit_not_exposed_first_n > 0 {
            self.fail_commit_not_exposed_first_n =
                self.fail_commit_not_exposed_first_n.saturating_sub(1);
            let _ = self.inner.abort(reservation);
            return Err(LeaseError::consumed(UStatusCode::UNAVAILABLE));
        }
        let res = self.inner.commit(reservation, written);
        if self.panic_point == TxPanicPoint::AfterCommit {
            panic!("injected tx panic after commit succeeded");
        }
        res
    }

    fn abort(&mut self, reservation: TxReservation) -> Result<(), LeaseError<TxReservation>> {
        self.abort_calls = self.abort_calls.saturating_add(1);
        let res = self.inner.abort(reservation);
        if self.panic_point == TxPanicPoint::AfterAbort {
            panic!("injected tx panic after abort succeeded");
        }
        res
    }
}

fn assert_single_slot_engine_clean(engine: &StreamerEngine, label: &str) {
    assert_eq!(
        engine.kernel().occupied(ROUTE_ID),
        Ok(0),
        "{label}: kernel slot leaked"
    );
    assert_eq!(
        engine.kernel().awaiting_release(ROUTE_ID),
        Ok(0),
        "{label}: kernel slot awaiting release"
    );
    assert_eq!(
        engine.kernel().retained(ROUTE_ID),
        Ok(0),
        "{label}: kernel retention leaked"
    );
    assert_eq!(
        engine.kernel().has_internal_fault(ROUTE_ID),
        Ok(false),
        "{label}: kernel internal fault latched"
    );
}

#[test]
fn shm_to_classic_unwind_custody_recovers_leases_and_slots() {
    struct ShmCase {
        name: &'static str,
        rx_panic: RxPanicPoint,
        source_access: bool,
        clock_panic_on_read: usize,
        tx_mode: ClassicUnwindMode,
        codec_kind: &'static str,
        expected_clock_reads: usize,
        expected_send_calls: usize,
    }

    let cases = [
        ShmCase {
            name: "admit_clock",
            rx_panic: RxPanicPoint::None,
            source_access: false,
            clock_panic_on_read: 1,
            tx_mode: ClassicUnwindMode::PassThrough,
            codec_kind: "normal",
            expected_clock_reads: 1,
            expected_send_calls: 0,
        },
        ShmCase {
            name: "rx_meta",
            rx_panic: RxPanicPoint::Meta,
            source_access: false,
            clock_panic_on_read: 0,
            tx_mode: ClassicUnwindMode::PassThrough,
            codec_kind: "normal",
            expected_clock_reads: 0,
            expected_send_calls: 0,
        },
        ShmCase {
            name: "metadata_bytes",
            rx_panic: RxPanicPoint::MetadataBytes,
            source_access: false,
            clock_panic_on_read: 0,
            tx_mode: ClassicUnwindMode::PassThrough,
            codec_kind: "normal",
            expected_clock_reads: 1,
            expected_send_calls: 0,
        },
        ShmCase {
            name: "held_payload",
            rx_panic: RxPanicPoint::Payload,
            source_access: false,
            clock_panic_on_read: 0,
            tx_mode: ClassicUnwindMode::PassThrough,
            codec_kind: "normal",
            expected_clock_reads: 1,
            expected_send_calls: 0,
        },
        ShmCase {
            name: "source_access_copy_payload_into",
            rx_panic: RxPanicPoint::CopyPayloadInto,
            source_access: true,
            clock_panic_on_read: 0,
            tx_mode: ClassicUnwindMode::PassThrough,
            codec_kind: "normal",
            expected_clock_reads: 1,
            expected_send_calls: 0,
        },
        ShmCase {
            name: "rx_release",
            rx_panic: RxPanicPoint::AfterRelease,
            source_access: false,
            clock_panic_on_read: 0,
            tx_mode: ClassicUnwindMode::PassThrough,
            codec_kind: "normal",
            expected_clock_reads: 1,
            expected_send_calls: 0,
        },
        ShmCase {
            name: "attributes_codec",
            rx_panic: RxPanicPoint::None,
            source_access: false,
            clock_panic_on_read: 0,
            tx_mode: ClassicUnwindMode::PassThrough,
            codec_kind: "attributes",
            expected_clock_reads: 1,
            expected_send_calls: 0,
        },
        ShmCase {
            name: "wire_codec",
            rx_panic: RxPanicPoint::None,
            source_access: false,
            clock_panic_on_read: 0,
            tx_mode: ClassicUnwindMode::PassThrough,
            codec_kind: "wire",
            expected_clock_reads: 1,
            expected_send_calls: 0,
        },
        ShmCase {
            name: "submit_clock",
            rx_panic: RxPanicPoint::None,
            source_access: false,
            clock_panic_on_read: 2,
            tx_mode: ClassicUnwindMode::PassThrough,
            codec_kind: "normal",
            expected_clock_reads: 2,
            expected_send_calls: 0,
        },
        ShmCase {
            name: "failed_disposition_clock",
            rx_panic: RxPanicPoint::None,
            source_access: false,
            clock_panic_on_read: 3,
            tx_mode: ClassicUnwindMode::ReadyNotExposedFail,
            codec_kind: "normal",
            expected_clock_reads: 3,
            expected_send_calls: 1,
        },
        ShmCase {
            name: "send_constructor",
            rx_panic: RxPanicPoint::None,
            source_access: false,
            clock_panic_on_read: 0,
            tx_mode: ClassicUnwindMode::PanicInConstructor,
            codec_kind: "normal",
            expected_clock_reads: 2,
            expected_send_calls: 1,
        },
        ShmCase {
            name: "send_poll",
            rx_panic: RxPanicPoint::None,
            source_access: false,
            clock_panic_on_read: 0,
            tx_mode: ClassicUnwindMode::PanicInPoll,
            codec_kind: "normal",
            expected_clock_reads: 2,
            expected_send_calls: 1,
        },
        ShmCase {
            name: "send_drop_after_ready",
            rx_panic: RxPanicPoint::None,
            source_access: false,
            clock_panic_on_read: 0,
            tx_mode: ClassicUnwindMode::PanicInDropAfterReady,
            codec_kind: "normal",
            expected_clock_reads: 2,
            expected_send_calls: 1,
        },
        ShmCase {
            name: "send_cancel",
            rx_panic: RxPanicPoint::None,
            source_access: false,
            clock_panic_on_read: 0,
            tx_mode: ClassicUnwindMode::PanicInCancel,
            codec_kind: "normal",
            expected_clock_reads: 2,
            expected_send_calls: 1,
        },
        // Ordinary non-panicking cancellation resamples WallClock on read 3;
        // `DropSettleGuard` catches that drop-time clock panic and settles with `wall = None`.
        ShmCase {
            name: "cancel_clock",
            rx_panic: RxPanicPoint::None,
            source_access: false,
            clock_panic_on_read: 3,
            tx_mode: ClassicUnwindMode::PendingForever,
            codec_kind: "normal",
            expected_clock_reads: 3,
            expected_send_calls: 1,
        },
    ];

    let normal_codec = MockAttributesCodec::default();
    let wire_panic_codec =
        CoreAttributesCodec::<_, TOKEN_CAP, TRACE_CAP>::new(PanickingWireCodec, 128);

    for (idx, case) in cases.iter().enumerate() {
        let svc = u16::try_from(idx)
            .expect("small case index")
            .saturating_add(0x500);
        let src = topic(svc);
        let mut engine = single_slot_engine(&src);
        let first_seq = u64::try_from(idx)
            .expect("small case index")
            .saturating_mul(10)
            .saturating_add(1);
        let next_seq = first_seq.saturating_add(1);
        let origin_first = u32::try_from(idx)
            .expect("small case index")
            .saturating_mul(2)
            .saturating_add(200);
        let origin_next = origin_first.saturating_add(1);

        let (bus1, bind1) = enqueue_single_shm_frame(&src, origin_first, first_seq);
        let mut rx1 = UnwindFaultRx::new(bus1, case.rx_panic, case.source_access);
        let mark1 = rx1.drain_mark();
        let clock = PanicOnReadClock::new(case.clock_panic_on_read);
        let classic = in_memory_at(WALL_MS);
        let fault_tx = UnwindFaultClassicTx::new(Arc::clone(&classic), case.tx_mode);
        let codec: &dyn up_rust::AttributesCodec = match case.codec_kind {
            "attributes" => &PanickingAttributesCodec,
            "wire" => &wire_panic_codec,
            _ => &normal_codec,
        };

        let caught = catch_unwind(AssertUnwindSafe(|| {
            let mut driver = engine.shm_to_classic(&fault_tx, codec);
            let mut fut = driver.forward_one(&mut rx1, &bind1, mark1, Some(&clock));
            let _ = Pin::new(&mut fut).poll(&mut Context::from_waker(Waker::noop()));
            drop(fut);
        }));
        assert!(caught.is_err(), "{}: expected injected panic", case.name);

        // Physical SHM receive slot released exactly once and wiped; kernel slot completely free;
        // panicking clock never re-invoked; zero retries.
        assert_eq!(
            rx1.release_calls, 1,
            "{}: Rx::release must run exactly once",
            case.name
        );
        assert_eq!(
            rx1.inner.free_slots(),
            SLOTS,
            "{}: physical SHM receive slots leaked",
            case.name
        );
        assert!(
            rx1.inner.verify_free_slots_wiped(),
            "{}: physical SHM receive slots not wiped",
            case.name
        );
        assert_eq!(
            clock.reads(),
            case.expected_clock_reads,
            "{}: unexpected wall clock read count (must not re-call panicking clock)",
            case.name
        );
        assert_eq!(
            fault_tx.send_calls(),
            case.expected_send_calls,
            "{}: unexpected Classic send call count",
            case.name
        );
        assert_single_slot_engine_clean(&engine, case.name);

        // Subsequent valid frame with a new distinct UUID must forward end-to-end.
        let (mut bus2, bind2) = enqueue_single_shm_frame(&src, origin_next, next_seq);
        let mark2 = bus2.drain_mark();
        let next_step = block_on(
            engine
                .shm_to_classic(classic.as_ref(), &normal_codec)
                .forward_one(&mut bus2, &bind2, mark2, Some(&FIXED_WALL)),
        )
        .expect("follow-up forward_one succeeds");
        assert!(
            matches!(
                next_step,
                ShmToClassicStep::Forwarded {
                    route: ROUTE_ID,
                    attempts: 1,
                    payload_bytes: Some(7),
                    ingress_release: ReleaseOutcome::ExclusiveScrubbed,
                    ..
                }
            ),
            "{}: follow-up frame not forwarded cleanly: {next_step:?}",
            case.name
        );
        let delivered = block_on(classic.receive(&src, None)).expect("follow-up delivered");
        assert_eq!(
            delivered.attributes().id(),
            uuid_at(CREATED_MS, next_seq),
            "{}: follow-up UUID mismatch",
            case.name
        );
        assert_eq!(
            delivered.try_payload().expect("payload"),
            Some(&b"payload"[..])
        );
        assert!(block_on(classic.receive(&src, None)).is_err());
        assert_eq!(bus2.free_slots(), SLOTS);
        assert!(bus2.verify_free_slots_wiped());
        assert_single_slot_engine_clean(&engine, case.name);
    }

    // Repolling a future whose `SendFuture::poll` previously panicked returns
    // `UnexpectedKernelState` without re-polling the panicked inner future, and
    // dropping it afterwards neither double-settles nor strands capacity.
    {
        let src = topic(0x520);
        let mut engine = single_slot_engine(&src);
        let (mut bus1, bind1) = enqueue_single_shm_frame(&src, 260, 701);
        let mark1 = bus1.drain_mark();
        let classic = in_memory_at(WALL_MS);
        let fault_tx =
            UnwindFaultClassicTx::new(Arc::clone(&classic), ClassicUnwindMode::PanicInPoll);
        {
            let mut driver = engine.shm_to_classic(&fault_tx, &normal_codec);
            let mut fut = driver.forward_one(&mut bus1, &bind1, mark1, Some(&FIXED_WALL));
            let first = catch_unwind(AssertUnwindSafe(|| {
                Pin::new(&mut fut).poll(&mut Context::from_waker(Waker::noop()))
            }));
            assert!(first.is_err(), "first poll must panic inside SendFuture");
            let repoll = Pin::new(&mut fut).poll(&mut Context::from_waker(Waker::noop()));
            assert_eq!(
                repoll,
                Poll::Ready(Err(ShmToClassicError::Step(
                    ShmToClassicFault::UnexpectedKernelState
                )))
            );
            drop(fut);
        }
        assert_eq!(fault_tx.send_calls(), 1);
        assert_eq!(bus1.free_slots(), SLOTS);
        assert_single_slot_engine_clean(&engine, "send_poll_repoll");

        let (mut bus2, bind2) = enqueue_single_shm_frame(&src, 261, 702);
        let mark2 = bus2.drain_mark();
        let next = block_on(
            engine
                .shm_to_classic(classic.as_ref(), &normal_codec)
                .forward_one(&mut bus2, &bind2, mark2, Some(&FIXED_WALL)),
        )
        .expect("follow-up after repoll");
        assert!(matches!(next, ShmToClassicStep::Forwarded { .. }));
        assert_eq!(
            block_on(classic.receive(&src, None))
                .expect("delivered")
                .attributes()
                .id(),
            uuid_at(CREATED_MS, 702)
        );
        assert_single_slot_engine_clean(&engine, "send_poll_repoll_next");
    }
}

#[test]
fn shm_to_classic_unwind_custody_clears_retention_under_retries() {
    let normal_codec = MockAttributesCodec::default();
    for (idx, (name, mode, panic_on_read, expected_reads, expected_sends)) in [
        (
            "send_cancel_retry_route",
            ClassicUnwindMode::PanicInCancel,
            0usize,
            2usize,
            1usize,
        ),
        (
            "cancel_clock_retry_route",
            ClassicUnwindMode::PendingForever,
            3,
            3,
            1,
        ),
        (
            "failed_clock_retry_route",
            ClassicUnwindMode::ReadyNotExposedFail,
            3,
            3,
            1,
        ),
        (
            "retry_submit_clock_parked",
            ClassicUnwindMode::ReadyNotExposedFail,
            4,
            4,
            1,
        ),
    ]
    .iter()
    .enumerate()
    {
        let svc = u16::try_from(idx).expect("small idx").saturating_add(0x530);
        let src = topic(svc);
        let mut kernel = make_kernel(make_shm_to_classic_descriptor(
            src.clone(),
            LoanAccess::Held,
            64,
            2,
        ));
        let origin1 = u32::try_from(idx)
            .expect("small idx")
            .saturating_mul(2)
            .saturating_add(270);
        let seq1 = u64::try_from(idx)
            .expect("small idx")
            .saturating_mul(10)
            .saturating_add(801);
        let seq2 = seq1.saturating_add(1);
        let (bus1, bind1) = enqueue_single_shm_frame(&src, origin1, seq1);
        let mut rx1 = UnwindFaultRx::new(bus1, RxPanicPoint::None, false);
        let mark1 = rx1.drain_mark();
        let clock = PanicOnReadClock::new(*panic_on_read);
        let classic = in_memory_at(WALL_MS);
        let fault_tx = UnwindFaultClassicTx::new(Arc::clone(&classic), *mode);

        let caught = catch_unwind(AssertUnwindSafe(|| {
            let mut driver = ShmToClassicDriver::new(&mut kernel, &fault_tx, &normal_codec);
            let mut fut = driver.forward_one(&mut rx1, &bind1, mark1, Some(&clock));
            let _ = Pin::new(&mut fut).poll(&mut Context::from_waker(Waker::noop()));
            drop(fut);
        }));
        assert!(caught.is_err(), "{name}: expected injected panic");
        assert_eq!(rx1.release_calls, 1, "{name}: release count");
        assert_eq!(clock.reads(), *expected_reads, "{name}: clock reads");
        assert_eq!(fault_tx.send_calls(), *expected_sends, "{name}: send calls");
        assert_eq!(kernel.retained(ROUTE_ID), Ok(0), "{name}: retained leaked");
        assert_bus_and_kernel_clean(&rx1.inner, &kernel);

        let (mut bus2, bind2) = enqueue_single_shm_frame(&src, origin1.saturating_add(1), seq2);
        let mark2 = bus2.drain_mark();
        let next = block_on(
            ShmToClassicDriver::new(&mut kernel, classic.as_ref(), &normal_codec).forward_one(
                &mut bus2,
                &bind2,
                mark2,
                Some(&FIXED_WALL),
            ),
        )
        .expect("follow-up on retry route");
        assert!(matches!(next, ShmToClassicStep::Forwarded { .. }));
        assert_eq!(
            block_on(classic.receive(&src, None))
                .expect("delivered")
                .attributes()
                .id(),
            uuid_at(CREATED_MS, seq2)
        );
        assert_eq!(kernel.retained(ROUTE_ID), Ok(0));
        assert_bus_and_kernel_clean(&bus2, &kernel);
    }
}

fn make_classic_test_message(src: &UUri, seq: u64, payload: &[u8]) -> UMessage {
    let attrs = UAttributes::publish(uuid_at(CREATED_MS, seq), src.clone())
        .expect("publish")
        .with_ttl(50)
        .with_encoding(EncodingId(1));
    UMessage::from_parts(attrs, Some(payload.to_vec())).expect("message")
}

#[test]
fn classic_to_shm_unwind_custody_recovers_reservations_and_slots() {
    let normal_codec = MockAttributesCodec::default();
    let wire_panic_codec =
        CoreAttributesCodec::<_, TOKEN_CAP, TRACE_CAP>::new(PanickingWireCodec, 128);
    let oversized_codec =
        CoreAttributesCodec::<_, TOKEN_CAP, TRACE_CAP>::new(MockCoreWireCodec, usize::MAX);

    // 1. Oversized encoded-buffer cap (`usize::MAX`) returns a clean
    //    `MetadataRejected(EncodeFailed)` error with ZERO panic, ZERO reserve
    //    calls, ZERO leaked slots, and immediate delivery of the next UUID on
    //    both direct `forward_message` and `drain_inbox`.
    for via_inbox in [false, true] {
        let src = topic(if via_inbox { 0x541 } else { 0x540 });
        let mut engine = single_slot_engine(&src);
        let mut raw_bus = Bus::new(TransportOrigin(if via_inbox { 301 } else { 300 }));
        let route = setup_bus_route(&mut raw_bus, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut tx = UnwindFaultShmTx::new(raw_bus, TxPanicPoint::None, 0);
        let binding = ClassicToShmBinding {
            route_id: ROUTE_ID,
            egress: route,
            wire_format: WIRE_FMT,
            metadata: MetadataEvidence::converted(
                0,
                CoverageChange::Unchanged,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        let first_msg = make_classic_test_message(&src, 901, b"first");
        let next_msg = make_classic_test_message(&src, 902, b"second");

        if via_inbox {
            let inbox = ClassicInboxListener::new(2);
            assert!(inbox.try_on_receive(first_msg).is_ok());
            assert!(inbox.try_on_receive(next_msg).is_ok());
            let summary1 = engine
                .classic_to_shm(&mut tx)
                .drain_inbox(binding, &oversized_codec, &inbox, 1, Some(&FIXED_WALL))
                .expect("oversized cap must not panic");
            assert_eq!(summary1.processed, 1);
            assert_eq!(summary1.metadata_rejected, 1);
            assert_eq!(tx.reserve_calls, 0);
            assert_eq!(tx.abort_calls, 0);
            assert_eq!(tx.inner.free_slots(), SLOTS);
            assert_single_slot_engine_clean(&engine, "oversized_inbox_1");

            let summary2 = engine
                .classic_to_shm(&mut tx)
                .drain_inbox(binding, &normal_codec, &inbox, 1, Some(&FIXED_WALL))
                .expect("follow-up inbox drain");
            assert_eq!(summary2.forwarded, 1);
            assert_eq!(summary2.deferred_lost, 0);
            assert_eq!(inbox.queued_len(), 0);
        } else {
            let step1 = engine
                .classic_to_shm(&mut tx)
                .forward_message(binding, &oversized_codec, &first_msg, Some(&FIXED_WALL))
                .expect("oversized cap must not panic");
            assert!(matches!(
                step1,
                ClassicToShmStep::MetadataRejected {
                    route: ROUTE_ID,
                    ordinal: 0,
                    reason: MetadataRejectReason::EncodeFailed(_),
                }
            ));
            assert_eq!(tx.reserve_calls, 0);
            assert_eq!(tx.abort_calls, 0);
            assert_eq!(tx.inner.free_slots(), SLOTS);
            assert_single_slot_engine_clean(&engine, "oversized_direct_1");

            let step2 = engine
                .classic_to_shm(&mut tx)
                .forward_message(binding, &normal_codec, &next_msg, Some(&FIXED_WALL))
                .expect("follow-up direct forward");
            assert!(matches!(
                step2,
                ClassicToShmStep::Forwarded {
                    route: ROUTE_ID,
                    ordinal: 1,
                    ..
                }
            ));
        }

        let lease = tx
            .inner
            .poll(route, tx.inner.drain_mark())
            .expect("poll")
            .expect("follow-up delivered");
        assert_eq!(
            tx.inner.meta(&lease).expect("meta").attributes().id,
            Some(uuid_at(CREATED_MS, 902))
        );
        assert_eq!(tx.inner.payload(&lease), Ok(Some(&b"second"[..])));
        let _ = tx.inner.release(lease).expect("release");
        assert_eq!(tx.inner.free_slots(), SLOTS);
        assert!(tx.inner.verify_free_slots_wiped());
        assert_single_slot_engine_clean(&engine, "oversized_final");
    }

    // 2. Caught panics across every external callback on BOTH direct
    //    `forward_message` AND `drain_inbox`.
    struct ClassicCase {
        name: &'static str,
        codec_kind: &'static str,
        clock_panic_on_read: usize,
        tx_panic: TxPanicPoint,
        fail_commit_not_exposed_first_n: usize,
        expected_first_delivered: usize,
        expected_aborts: usize,
        expected_commits: usize,
        expected_clock_reads: usize,
    }

    let cases = [
        ClassicCase {
            name: "attributes_codec",
            codec_kind: "attributes",
            clock_panic_on_read: 0,
            tx_panic: TxPanicPoint::None,
            fail_commit_not_exposed_first_n: 0,
            expected_first_delivered: 0,
            expected_aborts: 0,
            expected_commits: 0,
            expected_clock_reads: 1,
        },
        ClassicCase {
            name: "wire_codec",
            codec_kind: "wire",
            clock_panic_on_read: 0,
            tx_panic: TxPanicPoint::None,
            fail_commit_not_exposed_first_n: 0,
            expected_first_delivered: 0,
            expected_aborts: 0,
            expected_commits: 0,
            expected_clock_reads: 1,
        },
        ClassicCase {
            name: "admit_clock",
            codec_kind: "normal",
            clock_panic_on_read: 1,
            tx_panic: TxPanicPoint::None,
            fail_commit_not_exposed_first_n: 0,
            expected_first_delivered: 0,
            expected_aborts: 0,
            expected_commits: 0,
            expected_clock_reads: 1,
        },
        ClassicCase {
            name: "submit_clock",
            codec_kind: "normal",
            clock_panic_on_read: 2,
            tx_panic: TxPanicPoint::None,
            fail_commit_not_exposed_first_n: 0,
            expected_first_delivered: 0,
            expected_aborts: 0,
            expected_commits: 0,
            expected_clock_reads: 2,
        },
        ClassicCase {
            name: "failed_disposition_clock",
            codec_kind: "normal",
            clock_panic_on_read: 3,
            tx_panic: TxPanicPoint::None,
            fail_commit_not_exposed_first_n: 1,
            expected_first_delivered: 0,
            expected_aborts: 0,
            expected_commits: 1,
            expected_clock_reads: 3,
        },
        ClassicCase {
            name: "tx_reserve",
            codec_kind: "normal",
            clock_panic_on_read: 0,
            tx_panic: TxPanicPoint::BeforeReserve,
            fail_commit_not_exposed_first_n: 0,
            expected_first_delivered: 0,
            expected_aborts: 0,
            expected_commits: 0,
            expected_clock_reads: 2,
        },
        ClassicCase {
            name: "tx_slot_mut",
            codec_kind: "normal",
            clock_panic_on_read: 0,
            tx_panic: TxPanicPoint::InSlotMut,
            fail_commit_not_exposed_first_n: 0,
            expected_first_delivered: 0,
            expected_aborts: 1,
            expected_commits: 0,
            expected_clock_reads: 2,
        },
        ClassicCase {
            name: "tx_commit",
            codec_kind: "normal",
            clock_panic_on_read: 0,
            tx_panic: TxPanicPoint::AfterCommit,
            fail_commit_not_exposed_first_n: 0,
            expected_first_delivered: 1,
            expected_aborts: 0,
            expected_commits: 1,
            expected_clock_reads: 2,
        },
        ClassicCase {
            name: "tx_abort",
            codec_kind: "normal",
            clock_panic_on_read: 0,
            tx_panic: TxPanicPoint::AfterAbort,
            fail_commit_not_exposed_first_n: 0,
            expected_first_delivered: 0,
            expected_aborts: 1,
            expected_commits: 0,
            expected_clock_reads: 2,
        },
    ];

    for via_inbox in [false, true] {
        for (idx, case) in cases.iter().enumerate() {
            let mode_label = if via_inbox { "inbox" } else { "direct" };
            let svc = u16::try_from(idx)
                .expect("small idx")
                .saturating_add(if via_inbox { 0x570 } else { 0x550 });
            let src = topic(svc);
            let mut engine = single_slot_engine(&src);
            let origin = u32::try_from(idx)
                .expect("small idx")
                .saturating_add(if via_inbox { 350 } else { 310 });
            let mut raw_bus = Bus::new(TransportOrigin(origin));
            let route = setup_bus_route(&mut raw_bus, &src, AdmissionPath::DirectTrustedSealed, 64);
            let mut tx =
                UnwindFaultShmTx::new(raw_bus, case.tx_panic, case.fail_commit_not_exposed_first_n);
            let binding = ClassicToShmBinding {
                route_id: ROUTE_ID,
                egress: route,
                wire_format: WIRE_FMT,
                metadata: MetadataEvidence::converted(
                    0,
                    CoverageChange::Unchanged,
                    CoverageChange::Unchanged,
                    ProtectionClaim::Unclaimed,
                ),
                native_representation: None,
            };
            let seq1 = u64::try_from(idx)
                .expect("small idx")
                .saturating_mul(10)
                .saturating_add(1_001);
            let seq2 = seq1.saturating_add(1);
            let msg1 = make_classic_test_message(&src, seq1, b"first");
            let msg2 = make_classic_test_message(&src, seq2, b"second");
            let clock = PanicOnReadClock::new(case.clock_panic_on_read);
            let codec: &dyn up_rust::AttributesCodec = match case.codec_kind {
                "attributes" => &PanickingAttributesCodec,
                "wire" => &wire_panic_codec,
                _ => &normal_codec,
            };

            let inbox = ClassicInboxListener::new(2);
            if via_inbox {
                assert!(inbox.try_on_receive(msg1.clone()).is_ok());
                assert!(inbox.try_on_receive(msg2.clone()).is_ok());
            }

            let caught = catch_unwind(AssertUnwindSafe(|| {
                if via_inbox {
                    let _ = engine.classic_to_shm(&mut tx).drain_inbox(
                        binding,
                        codec,
                        &inbox,
                        1,
                        Some(&clock),
                    );
                } else {
                    let _ = engine.classic_to_shm(&mut tx).forward_message(
                        binding,
                        codec,
                        &msg1,
                        Some(&clock),
                    );
                }
            }));
            assert!(
                caught.is_err(),
                "{mode_label}/{}: expected injected panic",
                case.name
            );

            // Inspect any first-message delivery (only expected when `Tx::commit`
            // panicked AFTER physically committing to the bus).
            let mut first_delivered = 0usize;
            if let Some(lease) = tx
                .inner
                .poll(route, tx.inner.drain_mark())
                .expect("poll first")
            {
                assert_eq!(
                    tx.inner.meta(&lease).expect("meta").attributes().id,
                    Some(uuid_at(CREATED_MS, seq1))
                );
                assert_eq!(tx.inner.payload(&lease), Ok(Some(&b"first"[..])));
                first_delivered = first_delivered.saturating_add(1);
                let _ = tx.inner.release(lease).expect("release first");
            }

            assert_eq!(
                first_delivered, case.expected_first_delivered,
                "{mode_label}/{}: first delivery count mismatch",
                case.name
            );
            assert_eq!(
                tx.abort_calls, case.expected_aborts,
                "{mode_label}/{}: abort count mismatch",
                case.name
            );
            assert_eq!(
                tx.commit_calls, case.expected_commits,
                "{mode_label}/{}: commit count mismatch (zero retries)",
                case.name
            );
            assert_eq!(
                clock.reads(),
                case.expected_clock_reads,
                "{mode_label}/{}: wall clock read count mismatch",
                case.name
            );
            assert_eq!(
                tx.inner.free_slots(),
                SLOTS,
                "{mode_label}/{}: physical SHM slots leaked",
                case.name
            );
            assert!(
                tx.inner.verify_free_slots_wiped(),
                "{mode_label}/{}: physical SHM slots not wiped",
                case.name
            );
            assert_single_slot_engine_clean(&engine, case.name);

            // Clear injected fault and verify the next distinct valid UUID forwards cleanly.
            tx.panic_point = TxPanicPoint::None;
            tx.fail_commit_not_exposed_first_n = 0;

            if via_inbox {
                assert_eq!(inbox.queued_len(), 1);
                let summary = engine
                    .classic_to_shm(&mut tx)
                    .drain_inbox(binding, &normal_codec, &inbox, 1, Some(&FIXED_WALL))
                    .expect("follow-up drain_inbox succeeds");
                assert_eq!(
                    summary.forwarded, 1,
                    "{mode_label}/{}: follow-up not forwarded",
                    case.name
                );
                assert_eq!(
                    summary.deferred_lost, 0,
                    "{mode_label}/{}: follow-up lost to deferred slot leak",
                    case.name
                );
                assert_eq!(inbox.queued_len(), 0);
            } else {
                let step = engine
                    .classic_to_shm(&mut tx)
                    .forward_message(binding, &normal_codec, &msg2, Some(&FIXED_WALL))
                    .expect("follow-up forward_message succeeds");
                assert!(
                    matches!(
                        step,
                        ClassicToShmStep::Forwarded {
                            route: ROUTE_ID,
                            attempts: 1,
                            payload_bytes: Some(6),
                            ..
                        }
                    ),
                    "{mode_label}/{}: follow-up not forwarded: {step:?}",
                    case.name
                );
            }

            let lease = tx
                .inner
                .poll(route, tx.inner.drain_mark())
                .expect("poll next")
                .expect("next distinct UUID must be delivered");
            assert_eq!(
                tx.inner.meta(&lease).expect("meta").attributes().id,
                Some(uuid_at(CREATED_MS, seq2)),
                "{mode_label}/{}: follow-up UUID mismatch",
                case.name
            );
            assert_eq!(tx.inner.payload(&lease), Ok(Some(&b"second"[..])));
            let _ = tx.inner.release(lease).expect("release next");
            assert!(
                tx.inner
                    .poll(route, tx.inner.drain_mark())
                    .expect("poll empty")
                    .is_none()
            );
            assert_eq!(tx.inner.free_slots(), SLOTS);
            assert!(tx.inner.verify_free_slots_wiped());
            assert_single_slot_engine_clean(&engine, case.name);
        }
    }
}

#[test]
fn classic_to_shm_unwind_custody_clears_retention_and_prevents_commit_retry() {
    let normal_codec = MockAttributesCodec::default();

    // Case A: `Tx::commit` unwind on a retry-enabled route delivers once,
    // never retries, never aborts, clears retention and occupancy, and lets
    // the next UUID deliver cleanly.
    {
        let src = topic(0x590);
        let mut kernel = make_kernel(make_classic_to_shm_descriptor(src.clone(), 64, 2));
        let mut raw_bus = Bus::new(TransportOrigin(390));
        let route = setup_bus_route(&mut raw_bus, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut tx = UnwindFaultShmTx::new(raw_bus, TxPanicPoint::AfterCommit, 0);
        let binding = ClassicToShmBinding {
            route_id: ROUTE_ID,
            egress: route,
            wire_format: WIRE_FMT,
            metadata: MetadataEvidence::converted(
                0,
                CoverageChange::Unchanged,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        let msg1 = make_classic_test_message(&src, 1_201, b"first");
        let msg2 = make_classic_test_message(&src, 1_202, b"second");

        let caught = catch_unwind(AssertUnwindSafe(|| {
            let _ = ClassicToShmDriver::new(&mut kernel, &mut tx).forward_message(
                binding,
                &normal_codec,
                &msg1,
                Some(&FIXED_WALL),
            );
        }));
        assert!(caught.is_err());
        assert_eq!(tx.commit_calls, 1, "uncertain commit unwind must not retry");
        assert_eq!(tx.abort_calls, 0, "consumed commit token must not abort");
        assert_eq!(kernel.retained(ROUTE_ID), Ok(0));
        let l1 = tx
            .inner
            .poll(route, tx.inner.drain_mark())
            .expect("poll")
            .expect("first committed");
        assert_eq!(
            tx.inner.meta(&l1).expect("meta").attributes().id,
            Some(uuid_at(CREATED_MS, 1_201))
        );
        let _ = tx.inner.release(l1).expect("release");
        assert_bus_and_kernel_clean(&tx.inner, &kernel);

        tx.panic_point = TxPanicPoint::None;
        let step2 = ClassicToShmDriver::new(&mut kernel, &mut tx)
            .forward_message(binding, &normal_codec, &msg2, Some(&FIXED_WALL))
            .expect("follow-up forwards");
        assert!(matches!(step2, ClassicToShmStep::Forwarded { .. }));
        let l2 = tx
            .inner
            .poll(route, tx.inner.drain_mark())
            .expect("poll")
            .expect("second committed");
        assert_eq!(
            tx.inner.meta(&l2).expect("meta").attributes().id,
            Some(uuid_at(CREATED_MS, 1_202))
        );
        let _ = tx.inner.release(l2).expect("release");
        assert_bus_and_kernel_clean(&tx.inner, &kernel);
    }

    // Case B: Retry-attempt submit-clock panic AFTER attempt 1 parked the
    // ordinal in kernel retention clears both `occupied` and `retained` cleanly
    // without re-invoking the panicking clock.
    {
        let src = topic(0x591);
        let mut kernel = make_kernel(make_classic_to_shm_descriptor(src.clone(), 64, 2));
        let mut raw_bus = Bus::new(TransportOrigin(391));
        let route = setup_bus_route(&mut raw_bus, &src, AdmissionPath::DirectTrustedSealed, 64);
        let mut tx = UnwindFaultShmTx::new(raw_bus, TxPanicPoint::None, 1);
        let binding = ClassicToShmBinding {
            route_id: ROUTE_ID,
            egress: route,
            wire_format: WIRE_FMT,
            metadata: MetadataEvidence::converted(
                0,
                CoverageChange::Unchanged,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };
        let msg1 = make_classic_test_message(&src, 1_203, b"first");
        let msg2 = make_classic_test_message(&src, 1_204, b"second");
        // Read 1: admit, Read 2: submit1, Read 3: fail1 (retained/parked), Read 4: submit2 -> PANIC!
        let clock = PanicOnReadClock::new(4);

        let caught = catch_unwind(AssertUnwindSafe(|| {
            let _ = ClassicToShmDriver::new(&mut kernel, &mut tx).forward_message(
                binding,
                &normal_codec,
                &msg1,
                Some(&clock),
            );
        }));
        assert!(caught.is_err());
        assert_eq!(clock.reads(), 4, "must not re-invoke panicking clock");
        assert_eq!(tx.commit_calls, 1);
        assert_eq!(kernel.retained(ROUTE_ID), Ok(0), "parked retention leaked");
        assert_bus_and_kernel_clean(&tx.inner, &kernel);

        let step2 = ClassicToShmDriver::new(&mut kernel, &mut tx)
            .forward_message(binding, &normal_codec, &msg2, Some(&FIXED_WALL))
            .expect("follow-up forwards");
        assert!(matches!(step2, ClassicToShmStep::Forwarded { .. }));
        let l2 = tx
            .inner
            .poll(route, tx.inner.drain_mark())
            .expect("poll")
            .expect("second committed");
        assert_eq!(
            tx.inner.meta(&l2).expect("meta").attributes().id,
            Some(uuid_at(CREATED_MS, 1_204))
        );
        let _ = tx.inner.release(l2).expect("release");
        assert_bus_and_kernel_clean(&tx.inner, &kernel);
    }
}

#[test]
fn shm_to_classic_missing_raw_metadata_four_way_policy_matrix() {
    let codec = MockAttributesCodec::default();

    let cases = [
        (
            "require_false_claimed",
            false,
            ProtectionClaim::Claimed,
            false,
        ),
        (
            "require_true_unclaimed",
            true,
            ProtectionClaim::Unclaimed,
            false,
        ),
        (
            "require_true_claimed",
            true,
            ProtectionClaim::Claimed,
            false,
        ),
        (
            "require_false_unclaimed",
            false,
            ProtectionClaim::Unclaimed,
            true,
        ),
    ];

    for (idx, (label, require_raw_metadata, claim, should_forward)) in cases.iter().enumerate() {
        let svc = u16::try_from(idx).expect("small idx").saturating_add(0x5A0);
        let src = topic(svc);
        let mut engine = single_slot_engine(&src);
        let origin = u32::try_from(idx).expect("small idx").saturating_add(400);
        let seq = u64::try_from(idx).expect("small idx").saturating_add(1_301);
        let mut bus = Bus::new(TransportOrigin(origin));
        let in_h = setup_bus_route(&mut bus, &src, AdmissionPath::DirectTrustedSealed, 64);
        enqueue_shm(
            &mut bus,
            in_h,
            ShmFrame {
                source: &src,
                id: uuid_at(CREATED_MS, seq),
                ttl_ms: 50,
                payload: Some(b"payload"),
                encoded_meta: None,
            },
        );

        let classic = in_memory_at(WALL_MS);
        let binding = ShmToClassicBinding {
            route_id: ROUTE_ID,
            ingress: in_h,
            metadata: MetadataEvidence::reused(0, CoverageChange::Unchanged, *claim),
            native_representation: None,
            require_raw_metadata: *require_raw_metadata,
        };
        let mark = bus.drain_mark();
        let step = block_on(engine.shm_to_classic(classic.as_ref(), &codec).forward_one(
            &mut bus,
            &binding,
            mark,
            Some(&FIXED_WALL),
        ))
        .expect("policy step succeeds");

        if *should_forward {
            assert!(
                matches!(
                    step,
                    ShmToClassicStep::Forwarded {
                        route: ROUTE_ID,
                        ordinal: 0,
                        attempts: 1,
                        payload_bytes: Some(7),
                        ingress_release: ReleaseOutcome::ExclusiveScrubbed,
                        ..
                    }
                ),
                "{label}: expected forward via structured header, got {step:?}"
            );
            let delivered = block_on(classic.receive(&src, None)).expect("delivered");
            assert_eq!(delivered.attributes().id(), uuid_at(CREATED_MS, seq));
            assert_eq!(
                delivered.try_payload().expect("payload"),
                Some(&b"payload"[..])
            );
            assert!(block_on(classic.receive(&src, None)).is_err());
        } else {
            assert_eq!(
                step,
                ShmToClassicStep::MetadataRejected {
                    route: ROUTE_ID,
                    ordinal: 0,
                    reason: MetadataRejectReason::MissingRawBytes,
                    ingress_release: ReleaseOutcome::ExclusiveScrubbed,
                },
                "{label}: missing raw metadata must be refused"
            );
            assert!(
                block_on(classic.receive(&src, None)).is_err(),
                "{label}: refused frame must not reach Classic transport"
            );
            assert_eq!(
                engine
                    .kernel()
                    .losses(ROUTE_ID)
                    .expect("losses")
                    .count(ForwardError::MetadataUnsupported),
                1,
                "{label}: loss counter must record MetadataUnsupported"
            );
        }

        assert_eq!(bus.free_slots(), SLOTS, "{label}: SHM slots leaked");
        assert!(
            bus.verify_free_slots_wiped(),
            "{label}: SHM slots not wiped"
        );
        assert_single_slot_engine_clean(&engine, label);
    }
}

#[test]
fn shm_to_classic_poll_panic_defers_inner_drop_until_future_drop() {
    struct CleanupState {
        pending: std::sync::Mutex<bool>,
        sends: AtomicUsize,
        drops: AtomicUsize,
        drop_saw_panicking: AtomicBool,
        drop_saw_poisoned: AtomicBool,
    }

    struct SendOperation(Arc<CleanupState>);

    impl Future for SendOperation {
        type Output = Result<(), CommitError>;

        fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
            let mut pending = self.0.pending.lock().unwrap();
            *pending = true;
            panic!("injected transport poll failure with queue locked")
        }
    }

    impl Drop for SendOperation {
        fn drop(&mut self) {
            self.0.drops.fetch_add(1, Ordering::SeqCst);
            self.0
                .drop_saw_panicking
                .store(std::thread::panicking(), Ordering::SeqCst);
            self.0
                .drop_saw_poisoned
                .store(self.0.pending.is_poisoned(), Ordering::SeqCst);
            *self.0.pending.lock().unwrap() = false;
        }
    }

    struct QueueTransport(Arc<InMemoryTransport>, Arc<CleanupState>);

    impl TransportIdentity for QueueTransport {
        fn transport_id(&self) -> TransportId {
            self.0.transport_id()
        }
    }

    impl UTransport for QueueTransport {
        fn send(&self, _message: UMessage) -> SendFuture<'_> {
            self.1.sends.fetch_add(1, Ordering::SeqCst);
            SendFuture::not_exposed(Box::pin(SendOperation(Arc::clone(&self.1))))
        }

        fn send_owned(self: Arc<Self>, _message: UMessage) -> SendFuture<'static> {
            self.1.sends.fetch_add(1, Ordering::SeqCst);
            SendFuture::not_exposed(Box::pin(SendOperation(Arc::clone(&self.1))))
        }

        fn register_listener<'a>(
            &'a self,
            s: &'a UUri,
            d: Option<&'a UUri>,
            l: Arc<dyn UListener>,
        ) -> BoxFuture<'a, Result<ListenerGuard, UStatus>> {
            UTransport::register_listener(self.0.as_ref(), s, d, l)
        }
    }

    // Part A: Catch ONLY `Pin::new(&mut f).poll(...)` while `SendOperation::poll`
    // panics holding a mutex and `SendOperation::drop` calls `lock().unwrap()`.
    // Because `ForwardOneFuture` polls `send_fut` strictly in place without moving
    // it onto `poll()`'s stack, `SendOperation::drop` MUST NOT run during `poll()`'s
    // unwind (preventing SIGABRT). The caller repairs the poisoned mutex outside
    // unwind, drops `f`, and delivers the next UUID cleanly.
    {
        let src = topic(0x49b);
        let mut engine = single_slot_engine(&src);
        let (mut bus, b) = enqueue_single_shm_frame(&src, 221, 81);
        let mark = bus.drain_mark();
        let codec = MockAttributesCodec::default();
        let classic = in_memory_at(WALL_MS);
        let state = Arc::new(CleanupState {
            pending: std::sync::Mutex::new(false),
            sends: AtomicUsize::new(0),
            drops: AtomicUsize::new(0),
            drop_saw_panicking: AtomicBool::new(true),
            drop_saw_poisoned: AtomicBool::new(true),
        });
        let transport = QueueTransport(Arc::clone(&classic), Arc::clone(&state));
        {
            let mut driver = engine.shm_to_classic(&transport, &codec);
            let mut fut = driver.forward_one(&mut bus, &b, mark, Some(&FIXED_WALL));
            let caught = catch_unwind(AssertUnwindSafe(|| {
                Pin::new(&mut fut).poll(&mut Context::from_waker(Waker::noop()))
            }));
            assert!(caught.is_err(), "poll must propagate injected panic");
            assert_eq!(
                state.drops.load(Ordering::SeqCst),
                0,
                "inner SendFuture must not drop during poll() unwind"
            );
            for _ in 0..2 {
                assert_eq!(
                    Pin::new(&mut fut).poll(&mut Context::from_waker(Waker::noop())),
                    Poll::Ready(Err(ShmToClassicError::Step(
                        ShmToClassicFault::UnexpectedKernelState
                    )))
                );
            }
            assert_eq!(
                state.drops.load(Ordering::SeqCst),
                0,
                "repoll after panic must not touch or drop inner SendFuture"
            );

            let mut entry = state.pending.lock().unwrap_err().into_inner();
            assert!(*entry);
            *entry = false;
            state.pending.clear_poison();
            drop(entry);

            drop(fut);
        }

        assert_eq!(state.sends.load(Ordering::SeqCst), 1);
        assert_eq!(state.drops.load(Ordering::SeqCst), 1);
        assert!(!state.drop_saw_panicking.load(Ordering::SeqCst));
        assert!(!state.drop_saw_poisoned.load(Ordering::SeqCst));
        assert_eq!(bus.free_slots(), SLOTS);
        assert!(bus.verify_free_slots_wiped());
        assert_single_slot_engine_clean(&engine, "catch_only_the_poll");

        let (mut fresh, b2) = enqueue_single_shm_frame(&src, 222, 82);
        let m2 = fresh.drain_mark();
        let next = block_on(engine.shm_to_classic(classic.as_ref(), &codec).forward_one(
            &mut fresh,
            &b2,
            m2,
            Some(&FIXED_WALL),
        ))
        .expect("follow-up forward_one succeeds");
        assert!(matches!(
            next,
            ShmToClassicStep::Forwarded { attempts: 1, .. }
        ));
        let real = block_on(classic.receive(&src, None)).expect("UUID 82 delivered");
        assert_eq!(real.attributes().id(), uuid_at(CREATED_MS, 82));
        assert_eq!(real.try_payload().expect("payload"), Some(&b"payload"[..]));
        assert!(block_on(classic.receive(&src, None)).is_err());
        assert_eq!(fresh.free_slots(), SLOTS);
        assert_single_slot_engine_clean(&engine, "catch_only_the_poll_followup");
    }

    // Part B: On a retry-enabled route (with both `Unknown` and `Cancelled`
    // retryable) and a non-TTL frame, a poll panic inside a `SendFuture::not_exposed`
    // STILL settles conservatively as `AckLost` (`RefusalCode::UNKNOWN`), never
    // retries, clears retention, and delivers the next UUID cleanly.
    {
        let src = topic(0x49c);
        let mut desc = make_shm_to_classic_descriptor(src.clone(), LoanAccess::Held, 64, 2);
        desc.retry.transient = desc
            .retry
            .transient
            .including(UCode::Cancelled)
            .including(UCode::Unknown);
        desc.retry.eligible = desc
            .retry
            .eligible
            .including(UCode::Cancelled)
            .including(UCode::Unknown);
        let mut kernel = make_kernel(desc);
        let mut bus = Bus::new(TransportOrigin(223));
        let in_h = setup_bus_route(&mut bus, &src, AdmissionPath::DirectTrustedSealed, 64);

        let id1 = uuid_at(CREATED_MS, 83);
        let attrs1_ref = UAttributesRef::publish(id1, TopicAddress::new(&src).expect("topic"))
            .expect("valid id")
            .with_encoding(EncodingId(1));
        let meta1 = FrameMetaRef::for_len(&attrs1_ref, Some(7), WIRE_FMT).expect("meta");
        let tx1 = bus.reserve(in_h, &meta1, None).expect("reserve");
        bus.slot_mut(&tx1)
            .expect("slot")
            .copy_from_slice(b"payload");
        bus.commit(tx1, Some(7)).expect("commit");

        let binding = ShmToClassicBinding {
            route_id: ROUTE_ID,
            ingress: in_h,
            metadata: MetadataEvidence::reused(
                0,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
            require_raw_metadata: false,
        };
        let codec = MockAttributesCodec::default();
        let classic = in_memory_at(WALL_MS);
        let state = Arc::new(CleanupState {
            pending: std::sync::Mutex::new(false),
            sends: AtomicUsize::new(0),
            drops: AtomicUsize::new(0),
            drop_saw_panicking: AtomicBool::new(true),
            drop_saw_poisoned: AtomicBool::new(true),
        });
        let transport = QueueTransport(Arc::clone(&classic), Arc::clone(&state));
        let mark1 = bus.drain_mark();
        {
            let mut driver = ShmToClassicDriver::new(&mut kernel, &transport, &codec);
            let mut fut = driver.forward_one(&mut bus, &binding, mark1, None);
            let caught = catch_unwind(AssertUnwindSafe(|| {
                Pin::new(&mut fut).poll(&mut Context::from_waker(Waker::noop()))
            }));
            assert!(caught.is_err());
            assert_eq!(state.drops.load(Ordering::SeqCst), 0);

            let mut entry = state.pending.lock().unwrap_err().into_inner();
            assert!(*entry);
            *entry = false;
            state.pending.clear_poison();
            drop(entry);

            drop(fut);
        }

        assert_eq!(state.sends.load(Ordering::SeqCst), 1);
        assert_eq!(state.drops.load(Ordering::SeqCst), 1);
        assert_eq!(kernel.retained(ROUTE_ID), Ok(0));
        assert_eq!(
            kernel
                .losses(ROUTE_ID)
                .expect("losses")
                .count(ForwardError::Failed {
                    status: RefusalCode::UNKNOWN,
                }),
            1,
            "poll panic must settle conservatively via send-failure loss bucket"
        );
        assert_eq!(
            kernel
                .losses(ROUTE_ID)
                .expect("losses")
                .count(ForwardError::ClockUnreadable),
            0
        );
        assert_eq!(
            kernel
                .losses(ROUTE_ID)
                .expect("losses")
                .count(ForwardError::Expired),
            0
        );
        assert_bus_and_kernel_clean(&bus, &kernel);

        let id2 = uuid_at(CREATED_MS, 84);
        let attrs2_ref = UAttributesRef::publish(id2, TopicAddress::new(&src).expect("topic"))
            .expect("valid id")
            .with_encoding(EncodingId(1));
        let meta2 = FrameMetaRef::for_len(&attrs2_ref, Some(7), WIRE_FMT).expect("meta");
        let tx2 = bus.reserve(in_h, &meta2, None).expect("reserve");
        bus.slot_mut(&tx2)
            .expect("slot")
            .copy_from_slice(b"payload");
        bus.commit(tx2, Some(7)).expect("commit");
        let mark2 = bus.drain_mark();
        let next = block_on(
            ShmToClassicDriver::new(&mut kernel, classic.as_ref(), &codec)
                .forward_one(&mut bus, &binding, mark2, None),
        )
        .expect("follow-up forwards");
        assert!(matches!(
            next,
            ShmToClassicStep::Forwarded { attempts: 1, .. }
        ));
        let real = block_on(classic.receive(&src, None)).expect("UUID 84 delivered");
        assert_eq!(real.attributes().id(), uuid_at(CREATED_MS, 84));
        assert_bus_and_kernel_clean(&bus, &kernel);
    }

    // Part C: Even if the caller catches `poll()`, does NOT clear the poisoned
    // mutex, and then drops `f` outside unwind so `SendOperation::drop` panics
    // inside `ForwardOneFuture::drop`, `DropSettleGuard` STILL settles the
    // kernel slot conservatively (`AckLost`) and restores full capacity!
    {
        let src = topic(0x49d);
        let mut engine = single_slot_engine(&src);
        let (mut bus, b) = enqueue_single_shm_frame(&src, 224, 85);
        let mark = bus.drain_mark();
        let codec = MockAttributesCodec::default();
        let classic = in_memory_at(WALL_MS);
        let state = Arc::new(CleanupState {
            pending: std::sync::Mutex::new(false),
            sends: AtomicUsize::new(0),
            drops: AtomicUsize::new(0),
            drop_saw_panicking: AtomicBool::new(true),
            drop_saw_poisoned: AtomicBool::new(false),
        });
        let transport = QueueTransport(Arc::clone(&classic), Arc::clone(&state));
        {
            let mut driver = engine.shm_to_classic(&transport, &codec);
            let mut fut = driver.forward_one(&mut bus, &b, mark, Some(&FIXED_WALL));
            let poll_caught = catch_unwind(AssertUnwindSafe(|| {
                Pin::new(&mut fut).poll(&mut Context::from_waker(Waker::noop()))
            }));
            assert!(poll_caught.is_err());
            assert_eq!(state.drops.load(Ordering::SeqCst), 0);

            // Drop `fut` outside unwind WITHOUT clearing poison -> `SendOperation::drop`
            // panics inside `ForwardOneFuture::drop`, caught here while `DropSettleGuard`
            // settles the kernel ordinal cleanly!
            let drop_caught = catch_unwind(AssertUnwindSafe(move || {
                drop(fut);
            }));
            assert!(drop_caught.is_err());
        }

        assert_eq!(state.drops.load(Ordering::SeqCst), 1);
        assert!(!state.drop_saw_panicking.load(Ordering::SeqCst));
        assert!(state.drop_saw_poisoned.load(Ordering::SeqCst));
        assert_eq!(bus.free_slots(), SLOTS);
        assert_single_slot_engine_clean(&engine, "unrepaired_drop_panic_recovery");

        let (mut fresh, b2) = enqueue_single_shm_frame(&src, 225, 86);
        let m2 = fresh.drain_mark();
        let next = block_on(engine.shm_to_classic(classic.as_ref(), &codec).forward_one(
            &mut fresh,
            &b2,
            m2,
            Some(&FIXED_WALL),
        ))
        .expect("follow-up succeeds after unrepaired drop panic");
        assert!(matches!(
            next,
            ShmToClassicStep::Forwarded { attempts: 1, .. }
        ));
        let real = block_on(classic.receive(&src, None)).expect("UUID 86 delivered");
        assert_eq!(real.attributes().id(), uuid_at(CREATED_MS, 86));
        assert_single_slot_engine_clean(&engine, "unrepaired_drop_panic_recovery_followup");
    }
}

#[test]
fn shm_to_classic_drain_borrowed_poll_unwind_and_cancellation() {
    use std::marker::PhantomData;
    use std::rc::Rc;

    #[derive(Copy, Clone, Debug, PartialEq, Eq)]
    enum DrainSendBehavior {
        PanicImmediate,
        PendingThenPanic,
        RetryNotExposedThenPanic,
        ForwardFirstThenPanicSecond,
    }

    struct DrainQueueState {
        pending: std::sync::Mutex<bool>,
        sends: AtomicUsize,
        panic_op_drops: AtomicUsize,
        drop_saw_panicking: AtomicBool,
        drop_saw_poisoned: AtomicBool,
        behavior: DrainSendBehavior,
    }

    struct DrainSendOp {
        state: Arc<DrainQueueState>,
        yielded_once: bool,
    }

    impl Future for DrainSendOp {
        type Output = Result<(), CommitError>;

        fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
            if self.state.behavior == DrainSendBehavior::PendingThenPanic && !self.yielded_once {
                self.yielded_once = true;
                return Poll::Pending;
            }
            let mut pending = self.state.pending.lock().unwrap();
            *pending = true;
            panic!("injected drain transport poll failure with queue locked")
        }
    }

    impl Drop for DrainSendOp {
        fn drop(&mut self) {
            self.state.panic_op_drops.fetch_add(1, Ordering::SeqCst);
            self.state
                .drop_saw_panicking
                .store(std::thread::panicking(), Ordering::SeqCst);
            self.state
                .drop_saw_poisoned
                .store(self.state.pending.is_poisoned(), Ordering::SeqCst);
            *self.state.pending.lock().unwrap() = false;
        }
    }

    struct DrainQueueTransport {
        inner: Arc<InMemoryTransport>,
        state: Arc<DrainQueueState>,
    }

    impl DrainQueueTransport {
        fn new(inner: Arc<InMemoryTransport>, behavior: DrainSendBehavior) -> Self {
            Self {
                inner,
                state: Arc::new(DrainQueueState {
                    pending: std::sync::Mutex::new(false),
                    sends: AtomicUsize::new(0),
                    panic_op_drops: AtomicUsize::new(0),
                    drop_saw_panicking: AtomicBool::new(true),
                    drop_saw_poisoned: AtomicBool::new(true),
                    behavior,
                }),
            }
        }

        fn make_send(&self, message: UMessage) -> SendFuture<'_> {
            let call = self.state.sends.fetch_add(1, Ordering::SeqCst);
            match self.state.behavior {
                DrainSendBehavior::PanicImmediate | DrainSendBehavior::PendingThenPanic => {
                    SendFuture::not_exposed(Box::pin(DrainSendOp {
                        state: Arc::clone(&self.state),
                        yielded_once: false,
                    }))
                }
                DrainSendBehavior::RetryNotExposedThenPanic => {
                    if call == 0 {
                        SendFuture::from_ready(Err(CommitError::not_exposed(UStatus::fail(
                            UCode::Unavailable,
                            "retryable pre-exposure failure",
                        ))))
                    } else {
                        SendFuture::not_exposed(Box::pin(DrainSendOp {
                            state: Arc::clone(&self.state),
                            yielded_once: false,
                        }))
                    }
                }
                DrainSendBehavior::ForwardFirstThenPanicSecond => {
                    if call == 0 {
                        UTransport::send(self.inner.as_ref(), message)
                    } else {
                        SendFuture::not_exposed(Box::pin(DrainSendOp {
                            state: Arc::clone(&self.state),
                            yielded_once: false,
                        }))
                    }
                }
            }
        }
    }

    impl TransportIdentity for DrainQueueTransport {
        fn transport_id(&self) -> TransportId {
            self.inner.transport_id()
        }
    }

    impl UTransport for DrainQueueTransport {
        fn send(&self, message: UMessage) -> SendFuture<'_> {
            self.make_send(message)
        }

        fn send_owned(self: Arc<Self>, message: UMessage) -> SendFuture<'static> {
            let call = self.state.sends.fetch_add(1, Ordering::SeqCst);
            if self.state.behavior == DrainSendBehavior::ForwardFirstThenPanicSecond && call == 0 {
                UTransport::send_owned(Arc::clone(&self.inner), message)
            } else {
                SendFuture::not_exposed(Box::pin(DrainSendOp {
                    state: Arc::clone(&self.state),
                    yielded_once: false,
                }))
            }
        }

        fn register_listener<'a>(
            &'a self,
            s: &'a UUri,
            d: Option<&'a UUri>,
            l: Arc<dyn UListener>,
        ) -> BoxFuture<'a, Result<ListenerGuard, UStatus>> {
            UTransport::register_listener(self.inner.as_ref(), s, d, l)
        }
    }

    fn assert_send_future<F: Future + Send>(f: F) -> F {
        f
    }

    struct NotSendRx {
        inner: Bus,
        _not_send: PhantomData<Rc<()>>,
    }

    impl Rx for NotSendRx {
        fn prepare_rx(
            &mut self,
            spec: RouteSpec<'_>,
            setup: RouteSetup,
        ) -> Result<RouteHandle, UStatusCode> {
            self.inner.prepare_rx(spec, setup)
        }

        fn retire_rx(&mut self, handle: RouteHandle) -> Result<(), UStatusCode> {
            self.inner.retire_rx(handle)
        }

        fn drain_profile(&self, handle: RouteHandle) -> Result<DrainProfile, UStatusCode> {
            self.inner.drain_profile(handle)
        }

        fn drain_mark(&self) -> DrainMark {
            self.inner.drain_mark()
        }

        fn poll(
            &mut self,
            handle: RouteHandle,
            mark: DrainMark,
        ) -> Result<Option<RxLease>, UStatusCode> {
            self.inner.poll(handle, mark)
        }

        fn meta(&self, lease: &RxLease) -> Result<FrameMetaRef<'_>, UStatusCode> {
            self.inner.meta(lease)
        }

        fn metadata_bytes(&self, lease: &RxLease) -> Result<Option<&[u8]>, UStatusCode> {
            self.inner.metadata_bytes(lease)
        }

        fn lease_evidence(&self, lease: &RxLease) -> Result<LeaseEvidence, UStatusCode> {
            self.inner.lease_evidence(lease)
        }

        fn payload(&self, lease: &RxLease) -> Result<Option<&[u8]>, UStatusCode> {
            self.inner.payload(lease)
        }

        fn copy_payload_into(
            &self,
            lease: &RxLease,
            dst: &mut [u8],
        ) -> Result<Option<usize>, UStatusCode> {
            self.inner.copy_payload_into(lease, dst)
        }

        fn release(&mut self, lease: RxLease) -> Result<ReleaseOutcome, LeaseError<RxLease>> {
            self.inner.release(lease)
        }
    }

    let codec = MockAttributesCodec::default();

    // 1. Initial poll panic in `drain` with poisoned mutex:
    //    caller catches ONLY `poll()`, repairs poison, drops once outside unwind,
    //    slots clean, next UUID delivers with zero retry/double release.
    {
        let src = topic(0x611);
        let mut engine = single_slot_engine(&src);
        let (mut bus, b) = enqueue_single_shm_frame(&src, 611, 911);
        let mark = bus.drain_mark();
        let classic = in_memory_at(WALL_MS);
        let transport =
            DrainQueueTransport::new(Arc::clone(&classic), DrainSendBehavior::PanicImmediate);
        let state = Arc::clone(&transport.state);
        {
            let mut driver = engine.shm_to_classic(&transport, &codec);
            let mut fut = Box::pin(driver.drain(&mut bus, &b, mark, 1, Some(&FIXED_WALL)));
            let caught = catch_unwind(AssertUnwindSafe(|| {
                fut.as_mut().poll(&mut Context::from_waker(Waker::noop()))
            }));
            assert!(caught.is_err(), "drain poll must propagate injected panic");
            assert_eq!(
                state.panic_op_drops.load(Ordering::SeqCst),
                0,
                "drain must not drop in-flight SendFuture during poll() unwind"
            );

            for _ in 0..2 {
                assert_eq!(
                    fut.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                    Poll::Ready(Err(ShmToClassicDrainError {
                        summary: ShmToClassicDrainSummary::default(),
                        error: ShmToClassicError::Step(ShmToClassicFault::UnexpectedKernelState),
                    }))
                );
            }
            assert_eq!(state.sends.load(Ordering::SeqCst), 1);
            assert_eq!(state.panic_op_drops.load(Ordering::SeqCst), 0);

            let mut entry = state.pending.lock().unwrap_err().into_inner();
            assert!(*entry);
            *entry = false;
            state.pending.clear_poison();
            drop(entry);

            drop(fut);
        }

        assert_eq!(state.sends.load(Ordering::SeqCst), 1);
        assert_eq!(state.panic_op_drops.load(Ordering::SeqCst), 1);
        assert!(!state.drop_saw_panicking.load(Ordering::SeqCst));
        assert!(!state.drop_saw_poisoned.load(Ordering::SeqCst));
        assert_eq!(bus.free_slots(), SLOTS);
        assert!(bus.verify_free_slots_wiped());
        assert_single_slot_engine_clean(&engine, "drain_initial_poll_panic");

        let (mut fresh, b2) = enqueue_single_shm_frame(&src, 612, 912);
        let m2 = fresh.drain_mark();
        let next = block_on(engine.shm_to_classic(classic.as_ref(), &codec).forward_one(
            &mut fresh,
            &b2,
            m2,
            Some(&FIXED_WALL),
        ))
        .expect("follow-up succeeds");
        assert!(matches!(
            next,
            ShmToClassicStep::Forwarded { attempts: 1, .. }
        ));
        let delivered = block_on(classic.receive(&src, None)).expect("next UUID delivered");
        assert_eq!(delivered.attributes().id(), uuid_at(CREATED_MS, 912));
        assert!(block_on(classic.receive(&src, None)).is_err());
        assert_single_slot_engine_clean(&engine, "drain_initial_poll_panic_next");
    }

    // 1b. Auto-trait preservation (`Send` when `I: Send, E: Sync, C: Sync`),
    //     `!Send` Rx support, and lazy `validate_binding` even when `max_frames == 0`.
    {
        let src = topic(0x610);
        let mut engine = single_slot_engine(&src);
        let classic = in_memory_at(WALL_MS);
        let (mut bus, binding) = enqueue_single_shm_frame(&src, 610, 901);
        let mark = bus.drain_mark();

        // Unknown route with `max_frames == 0` fails lazily on first poll and never polls ingress.
        let invalid_binding = ShmToClassicBinding {
            route_id: 999,
            ..binding
        };
        {
            let mut driver = engine.shm_to_classic(classic.as_ref(), &codec);
            let fut = assert_send_future(driver.drain(
                &mut bus,
                &invalid_binding,
                mark,
                0,
                Some(&FIXED_WALL),
            ));
            let err = block_on(fut).expect_err("max_frames=0 must still validate binding lazily");
            assert_eq!(
                err,
                ShmToClassicDrainError {
                    summary: ShmToClassicDrainSummary::default(),
                    error: ShmToClassicError::Step(ShmToClassicFault::Kernel(
                        RouteError::UnknownRoute
                    )),
                }
            );
        }

        // Valid binding with `max_frames == 0` returns Ok(default) and leaves frame queued.
        {
            let mut driver = engine.shm_to_classic(classic.as_ref(), &codec);
            let mut fut = Box::pin(assert_send_future(driver.drain(
                &mut bus,
                &binding,
                mark,
                0,
                Some(&FIXED_WALL),
            )));
            assert_eq!(
                fut.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                Poll::Ready(Ok(ShmToClassicDrainSummary::default()))
            );
            assert_eq!(
                fut.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                Poll::Ready(Err(ShmToClassicDrainError {
                    summary: ShmToClassicDrainSummary::default(),
                    error: ShmToClassicError::Step(ShmToClassicFault::UnexpectedKernelState),
                }))
            );
        }

        // `!Send` Rx still drains the queued frame cleanly.
        let mut local_rx = NotSendRx {
            inner: bus,
            _not_send: PhantomData,
        };
        let summary = block_on(engine.shm_to_classic(classic.as_ref(), &codec).drain(
            &mut local_rx,
            &binding,
            mark,
            1,
            Some(&FIXED_WALL),
        ))
        .expect("!Send Rx drains cleanly");
        assert_eq!(summary.forwarded, 1);
        assert_eq!(
            block_on(classic.receive(&src, None))
                .expect("delivered")
                .attributes()
                .id(),
            uuid_at(CREATED_MS, 901)
        );
        assert_eq!(local_rx.inner.free_slots(), SLOTS);
        assert_single_slot_engine_clean(&engine, "drain_lazy_and_not_send");
    }

    // 2. Resumed poll panic after `Pending` in `drain`.
    {
        let src = topic(0x612);
        let mut engine = single_slot_engine(&src);
        let (mut bus, b) = enqueue_single_shm_frame(&src, 613, 921);
        let mark = bus.drain_mark();
        let classic = in_memory_at(WALL_MS);
        let transport =
            DrainQueueTransport::new(Arc::clone(&classic), DrainSendBehavior::PendingThenPanic);
        let state = Arc::clone(&transport.state);
        {
            let mut driver = engine.shm_to_classic(&transport, &codec);
            let mut fut = Box::pin(driver.drain(&mut bus, &b, mark, 1, Some(&FIXED_WALL)));
            assert!(
                fut.as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending(),
                "first poll must return Pending"
            );
            assert_eq!(state.sends.load(Ordering::SeqCst), 1);
            assert_eq!(state.panic_op_drops.load(Ordering::SeqCst), 0);

            let caught = catch_unwind(AssertUnwindSafe(|| {
                fut.as_mut().poll(&mut Context::from_waker(Waker::noop()))
            }));
            assert!(caught.is_err(), "resumed poll must propagate panic");
            assert_eq!(state.panic_op_drops.load(Ordering::SeqCst), 0);
            assert_eq!(
                fut.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                Poll::Ready(Err(ShmToClassicDrainError {
                    summary: ShmToClassicDrainSummary::default(),
                    error: ShmToClassicError::Step(ShmToClassicFault::UnexpectedKernelState),
                }))
            );
            assert_eq!(state.panic_op_drops.load(Ordering::SeqCst), 0);

            let mut entry = state.pending.lock().unwrap_err().into_inner();
            assert!(*entry);
            *entry = false;
            state.pending.clear_poison();
            drop(entry);

            drop(fut);
        }

        assert_eq!(state.sends.load(Ordering::SeqCst), 1);
        assert_eq!(state.panic_op_drops.load(Ordering::SeqCst), 1);
        assert!(!state.drop_saw_panicking.load(Ordering::SeqCst));
        assert!(!state.drop_saw_poisoned.load(Ordering::SeqCst));
        assert_eq!(bus.free_slots(), SLOTS);
        assert_single_slot_engine_clean(&engine, "drain_resumed_poll_panic");

        let (mut fresh, b2) = enqueue_single_shm_frame(&src, 614, 922);
        let m2 = fresh.drain_mark();
        let summary = block_on(engine.shm_to_classic(classic.as_ref(), &codec).drain(
            &mut fresh,
            &b2,
            m2,
            1,
            Some(&FIXED_WALL),
        ))
        .expect("follow-up drain succeeds");
        assert_eq!(summary.forwarded, 1);
        assert_eq!(
            block_on(classic.receive(&src, None))
                .expect("delivered")
                .attributes()
                .id(),
            uuid_at(CREATED_MS, 922)
        );
        assert_single_slot_engine_clean(&engine, "drain_resumed_poll_panic_next");
    }

    // 3. Retry poll panic after retryable `NotExposed` failure in `drain`:
    //    attempt 1 fails NotExposed(Unavailable) and is retained; attempt 2 panics
    //    on poll holding poisoned mutex -> deferred drop outside unwind, AckLost,
    //    zero attempt 3, retention cleared, next UUID delivers.
    {
        let src = topic(0x613);
        let mut desc = make_shm_to_classic_descriptor(src.clone(), LoanAccess::Held, 64, 2);
        desc.retry.transient = desc
            .retry
            .transient
            .including(UCode::Cancelled)
            .including(UCode::Unknown);
        desc.retry.eligible = desc
            .retry
            .eligible
            .including(UCode::Cancelled)
            .including(UCode::Unknown);
        let mut kernel = make_kernel(desc);
        let mut bus = Bus::new(TransportOrigin(615));
        let in_h = setup_bus_route(&mut bus, &src, AdmissionPath::DirectTrustedSealed, 64);

        let id1 = uuid_at(CREATED_MS, 931);
        let attrs1 = UAttributesRef::publish(id1, TopicAddress::new(&src).expect("topic"))
            .expect("valid id")
            .with_encoding(EncodingId(1));
        let meta1 = FrameMetaRef::for_len(&attrs1, Some(7), WIRE_FMT).expect("meta");
        let tx1 = bus.reserve(in_h, &meta1, None).expect("reserve");
        bus.slot_mut(&tx1)
            .expect("slot")
            .copy_from_slice(b"payload");
        bus.commit(tx1, Some(7)).expect("commit");
        let binding = ShmToClassicBinding {
            route_id: ROUTE_ID,
            ingress: in_h,
            metadata: MetadataEvidence::reused(
                0,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
            require_raw_metadata: false,
        };

        let classic = in_memory_at(WALL_MS);
        let transport = DrainQueueTransport::new(
            Arc::clone(&classic),
            DrainSendBehavior::RetryNotExposedThenPanic,
        );
        let state = Arc::clone(&transport.state);
        let mark1 = bus.drain_mark();
        {
            let mut driver = ShmToClassicDriver::new(&mut kernel, &transport, &codec);
            let mut fut = Box::pin(driver.drain(&mut bus, &binding, mark1, 2, None));
            let caught = catch_unwind(AssertUnwindSafe(|| {
                fut.as_mut().poll(&mut Context::from_waker(Waker::noop()))
            }));
            assert!(caught.is_err(), "retry attempt poll panic must propagate");
            assert_eq!(state.sends.load(Ordering::SeqCst), 2);
            assert_eq!(state.panic_op_drops.load(Ordering::SeqCst), 0);

            assert_eq!(
                fut.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                Poll::Ready(Err(ShmToClassicDrainError {
                    summary: ShmToClassicDrainSummary::default(),
                    error: ShmToClassicError::Step(ShmToClassicFault::UnexpectedKernelState),
                }))
            );
            assert_eq!(state.sends.load(Ordering::SeqCst), 2);
            assert_eq!(state.panic_op_drops.load(Ordering::SeqCst), 0);

            let mut entry = state.pending.lock().unwrap_err().into_inner();
            assert!(*entry);
            *entry = false;
            state.pending.clear_poison();
            drop(entry);

            drop(fut);
        }

        assert_eq!(state.sends.load(Ordering::SeqCst), 2);
        assert_eq!(state.panic_op_drops.load(Ordering::SeqCst), 1);
        assert!(!state.drop_saw_panicking.load(Ordering::SeqCst));
        assert!(!state.drop_saw_poisoned.load(Ordering::SeqCst));
        assert_eq!(kernel.retained(ROUTE_ID), Ok(0));
        assert_eq!(
            kernel
                .losses(ROUTE_ID)
                .expect("losses")
                .count(ForwardError::Failed {
                    status: RefusalCode::UNKNOWN,
                }),
            1,
            "retry poll panic must settle as AckLost (UNKNOWN) with zero retry"
        );
        assert_bus_and_kernel_clean(&bus, &kernel);

        let id2 = uuid_at(CREATED_MS, 932);
        let attrs2 = UAttributesRef::publish(id2, TopicAddress::new(&src).expect("topic"))
            .expect("valid id")
            .with_encoding(EncodingId(1));
        let meta2 = FrameMetaRef::for_len(&attrs2, Some(7), WIRE_FMT).expect("meta");
        let tx2 = bus.reserve(in_h, &meta2, None).expect("reserve");
        bus.slot_mut(&tx2)
            .expect("slot")
            .copy_from_slice(b"payload");
        bus.commit(tx2, Some(7)).expect("commit");
        let mark2 = bus.drain_mark();
        let summary = block_on(
            ShmToClassicDriver::new(&mut kernel, classic.as_ref(), &codec)
                .drain(&mut bus, &binding, mark2, 1, None),
        )
        .expect("follow-up drain succeeds");
        assert_eq!(summary.forwarded, 1);
        assert_eq!(
            block_on(classic.receive(&src, None))
                .expect("delivered")
                .attributes()
                .id(),
            uuid_at(CREATED_MS, 932)
        );
        assert_bus_and_kernel_clean(&bus, &kernel);
    }

    // 4. Multi-frame `drain` (`max_frames = 3`): frame 1 forwards cleanly,
    //    frame 2 panics on poll with poisoned mutex -> repoll preserves partial
    //    `summary` (`forwarded: 1`), caller repairs poison, drops once outside
    //    unwind, frame 3 delivers cleanly.
    {
        let src = topic(0x614);
        let mut engine = single_slot_engine(&src);
        let (mut bus, binding) = enqueue_single_shm_frame(&src, 616, 941);
        let attrs2 = UAttributes::publish(uuid_at(CREATED_MS, 942), src.clone())
            .expect("publish")
            .with_ttl(50)
            .with_encoding(EncodingId(1));
        let mut raw2 = Vec::new();
        codec.encode(&attrs2, &mut raw2).expect("encode");
        enqueue_shm(
            &mut bus,
            binding.ingress,
            ShmFrame {
                source: &src,
                id: uuid_at(CREATED_MS, 942),
                ttl_ms: 50,
                payload: Some(b"frame-2"),
                encoded_meta: Some(&raw2),
            },
        );
        let mark = bus.drain_mark();
        let classic = in_memory_at(WALL_MS);
        let transport = DrainQueueTransport::new(
            Arc::clone(&classic),
            DrainSendBehavior::ForwardFirstThenPanicSecond,
        );
        let state = Arc::clone(&transport.state);
        {
            let mut driver = engine.shm_to_classic(&transport, &codec);
            let mut fut = Box::pin(driver.drain(&mut bus, &binding, mark, 3, Some(&FIXED_WALL)));
            let caught = catch_unwind(AssertUnwindSafe(|| {
                fut.as_mut().poll(&mut Context::from_waker(Waker::noop()))
            }));
            assert!(caught.is_err(), "frame 2 poll panic must propagate");
            assert_eq!(state.sends.load(Ordering::SeqCst), 2);
            assert_eq!(state.panic_op_drops.load(Ordering::SeqCst), 0);

            // Repoll returns UnexpectedKernelState while preserving partial summary (1 forwarded).
            let repoll = fut.as_mut().poll(&mut Context::from_waker(Waker::noop()));
            assert_eq!(
                repoll,
                Poll::Ready(Err(ShmToClassicDrainError {
                    summary: ShmToClassicDrainSummary {
                        processed: 1,
                        forwarded: 1,
                        uncertain_sends: 0,
                        metadata_rejected: 0,
                        deferred_lost: 0,
                        not_forwarded: 0,
                    },
                    error: ShmToClassicError::Step(ShmToClassicFault::UnexpectedKernelState),
                }))
            );
            assert_eq!(state.sends.load(Ordering::SeqCst), 2);
            assert_eq!(state.panic_op_drops.load(Ordering::SeqCst), 0);

            let mut entry = state.pending.lock().unwrap_err().into_inner();
            assert!(*entry);
            *entry = false;
            state.pending.clear_poison();
            drop(entry);

            drop(fut);
        }

        assert_eq!(state.panic_op_drops.load(Ordering::SeqCst), 1);
        assert!(!state.drop_saw_panicking.load(Ordering::SeqCst));
        assert!(!state.drop_saw_poisoned.load(Ordering::SeqCst));
        assert_eq!(bus.free_slots(), SLOTS);
        assert_single_slot_engine_clean(&engine, "drain_multiframe_frame2_panic");

        let delivered1 = block_on(classic.receive(&src, None)).expect("frame 1 delivered");
        assert_eq!(delivered1.attributes().id(), uuid_at(CREATED_MS, 941));
        assert!(block_on(classic.receive(&src, None)).is_err());

        let (mut fresh, b3) = enqueue_single_shm_frame(&src, 617, 943);
        let m3 = fresh.drain_mark();
        let summary = block_on(engine.shm_to_classic(classic.as_ref(), &codec).drain(
            &mut fresh,
            &b3,
            m3,
            1,
            Some(&FIXED_WALL),
        ))
        .expect("frame 3 delivers cleanly");
        assert_eq!(summary.forwarded, 1);
        let delivered3 = block_on(classic.receive(&src, None)).expect("frame 3 delivered");
        assert_eq!(delivered3.attributes().id(), uuid_at(CREATED_MS, 943));
        assert_single_slot_engine_clean(&engine, "drain_multiframe_frame3_next");
    }

    // 5. Panic inside `prepare_forward_one` (`Rx::metadata_bytes`) on frame 1 latches
    //    `DrainFuture` terminal without re-invoking ingress/clock/codec on repoll.
    {
        let src = topic(0x615);
        let mut engine = single_slot_engine(&src);
        let (bus1, bind1) = enqueue_single_shm_frame(&src, 618, 951);
        let mut rx1 = UnwindFaultRx::new(bus1, RxPanicPoint::MetadataBytes, false);
        let mark1 = rx1.drain_mark();
        let clock = PanicOnReadClock::new(0);
        let classic = in_memory_at(WALL_MS);
        {
            let mut driver = engine.shm_to_classic(classic.as_ref(), &codec);
            let mut fut = Box::pin(driver.drain(&mut rx1, &bind1, mark1, 2, Some(&clock)));
            let caught = catch_unwind(AssertUnwindSafe(|| {
                fut.as_mut().poll(&mut Context::from_waker(Waker::noop()))
            }));
            assert!(caught.is_err());
            assert_eq!(clock.reads(), 1);
            assert_eq!(
                fut.as_mut().poll(&mut Context::from_waker(Waker::noop())),
                Poll::Ready(Err(ShmToClassicDrainError {
                    summary: ShmToClassicDrainSummary::default(),
                    error: ShmToClassicError::Step(ShmToClassicFault::UnexpectedKernelState),
                }))
            );
            assert_eq!(clock.reads(), 1);
            drop(fut);
        }
        assert_eq!(rx1.release_calls, 1);
        assert_eq!(rx1.inner.free_slots(), SLOTS);
        assert_single_slot_engine_clean(&engine, "drain_prepare_panic");
    }
}

#[test]
fn shm_to_classic_drop_skips_wall_clock_during_caller_unwind() {
    struct SharedLockClock {
        sample: std::sync::Mutex<u64>,
        reads: AtomicUsize,
        saw_panicking_read: AtomicBool,
    }

    impl SharedLockClock {
        fn new(ms: u64) -> Self {
            Self {
                sample: std::sync::Mutex::new(ms),
                reads: AtomicUsize::new(0),
                saw_panicking_read: AtomicBool::new(false),
            }
        }

        fn reads(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }
    }

    impl WallClock for SharedLockClock {
        fn now_ms(&self) -> Option<u64> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            if std::thread::panicking() {
                self.saw_panicking_read.store(true, Ordering::SeqCst);
            }
            Some(*self.sample.lock().unwrap())
        }
    }

    struct PendingWitnessOp {
        drops: Arc<AtomicUsize>,
    }

    impl Future for PendingWitnessOp {
        type Output = Result<(), CommitError>;

        fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
            Poll::Pending
        }
    }

    impl Drop for PendingWitnessOp {
        fn drop(&mut self) {
            self.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct PendingWitnessTransport {
        inner: Arc<InMemoryTransport>,
        uncertain: bool,
        sends: AtomicUsize,
        drops: Arc<AtomicUsize>,
    }

    impl PendingWitnessTransport {
        fn new(inner: Arc<InMemoryTransport>, uncertain: bool) -> Self {
            Self {
                inner,
                uncertain,
                sends: AtomicUsize::new(0),
                drops: Arc::new(AtomicUsize::new(0)),
            }
        }

        fn make_send(&self, message: UMessage) -> SendFuture<'static> {
            self.sends.fetch_add(1, Ordering::SeqCst);
            let exposed = Arc::new(AtomicBool::new(false));
            if self.uncertain {
                let _ = block_on(UTransport::send(self.inner.as_ref(), message));
                exposed.store(true, Ordering::Release);
            }
            SendFuture::new(
                Box::pin(PendingWitnessOp {
                    drops: Arc::clone(&self.drops),
                }),
                exposed,
            )
        }
    }

    impl TransportIdentity for PendingWitnessTransport {
        fn transport_id(&self) -> TransportId {
            self.inner.transport_id()
        }
    }

    impl UTransport for PendingWitnessTransport {
        fn send(&self, message: UMessage) -> SendFuture<'_> {
            self.make_send(message)
        }

        fn send_owned(self: Arc<Self>, message: UMessage) -> SendFuture<'static> {
            self.make_send(message)
        }

        fn register_listener<'a>(
            &'a self,
            s: &'a UUri,
            d: Option<&'a UUri>,
            l: Arc<dyn UListener>,
        ) -> BoxFuture<'a, Result<ListenerGuard, UStatus>> {
            UTransport::register_listener(self.inner.as_ref(), s, d, l)
        }
    }

    let codec = MockAttributesCodec::default();

    // Part A: Caller unwind while `ForwardOneFuture` or `drain` is `Pending`.
    // Exercises ALL 16 combinations of:
    //   use_drain in [false, true]
    //   shared_clock_lock in [false, true]
    //   uncertain_handoff in [false (NotExposed), true (Uncertain)]
    //   with_ttl in [false (exact CANCELLED/UNKNOWN witness check on retry route), true (TTL frame)]
    let mut case_idx: usize = 0;
    for use_drain in [false, true] {
        for shared_clock_lock in [false, true] {
            for uncertain_handoff in [false, true] {
                for with_ttl in [false, true] {
                    case_idx = case_idx.saturating_add(1);
                    let svc = u16::try_from(case_idx)
                        .expect("small idx")
                        .saturating_add(0x630);
                    let src = topic(svc);
                    let label = format!(
                        "drain={use_drain} shared={shared_clock_lock} uncertain={uncertain_handoff} ttl={with_ttl}"
                    );

                    // Configure a retry-enabled route with BOTH `Cancelled` and `Unknown`
                    // retryable so we also verify zero retries and zero retention leaks.
                    let mut desc =
                        make_shm_to_classic_descriptor(src.clone(), LoanAccess::Held, 64, 2);
                    desc.retry.transient = desc
                        .retry
                        .transient
                        .including(UCode::Cancelled)
                        .including(UCode::Unknown);
                    desc.retry.eligible = desc
                        .retry
                        .eligible
                        .including(UCode::Cancelled)
                        .including(UCode::Unknown);
                    let mut kernel = make_kernel(desc);

                    let origin1 = u32::try_from(case_idx)
                        .expect("small idx")
                        .saturating_mul(2)
                        .saturating_add(700);
                    let seq1 = u64::try_from(case_idx)
                        .expect("small idx")
                        .saturating_mul(10)
                        .saturating_add(1);
                    let seq2 = seq1.saturating_add(1);

                    let mut bus1 = Bus::new(TransportOrigin(origin1));
                    let in_h1 =
                        setup_bus_route(&mut bus1, &src, AdmissionPath::DirectTrustedSealed, 64);
                    let id1 = uuid_at(CREATED_MS, seq1);
                    let attrs1_base =
                        UAttributesRef::publish(id1, TopicAddress::new(&src).expect("topic"))
                            .expect("valid id")
                            .with_encoding(EncodingId(1));
                    let attrs1_ref = if with_ttl {
                        attrs1_base.with_ttl(50)
                    } else {
                        attrs1_base
                    };
                    let meta1 =
                        FrameMetaRef::for_len(&attrs1_ref, Some(7), WIRE_FMT).expect("meta");
                    let tx1 = bus1.reserve(in_h1, &meta1, None).expect("reserve");
                    bus1.slot_mut(&tx1)
                        .expect("slot")
                        .copy_from_slice(b"payload");
                    bus1.commit(tx1, Some(7)).expect("commit");

                    let bind1 = ShmToClassicBinding {
                        route_id: ROUTE_ID,
                        ingress: in_h1,
                        metadata: MetadataEvidence::reused(
                            0,
                            CoverageChange::Unchanged,
                            ProtectionClaim::Unclaimed,
                        ),
                        native_representation: None,
                        require_raw_metadata: false,
                    };
                    let mark1 = bus1.drain_mark();

                    let classic = in_memory_at(WALL_MS);
                    let tx = PendingWitnessTransport::new(Arc::clone(&classic), uncertain_handoff);
                    let clock = SharedLockClock::new(WALL_MS);
                    let unrelated = std::sync::Mutex::new(WALL_MS);
                    let update_lock = if shared_clock_lock {
                        &clock.sample
                    } else {
                        &unrelated
                    };

                    let caught = catch_unwind(AssertUnwindSafe(|| {
                        let mut driver = ShmToClassicDriver::new(&mut kernel, &tx, &codec);
                        if use_drain {
                            let mut fut =
                                Box::pin(driver.drain(&mut bus1, &bind1, mark1, 2, Some(&clock)));
                            assert!(
                                fut.as_mut()
                                    .poll(&mut Context::from_waker(Waker::noop()))
                                    .is_pending(),
                                "{label}: drain must return Pending"
                            );
                            assert_eq!(clock.reads(), 2, "{label}: expected 2 reads before unwind");
                            let _guard = update_lock.lock().unwrap();
                            panic!("caller failed during clock update");
                        } else {
                            let mut fut =
                                driver.forward_one(&mut bus1, &bind1, mark1, Some(&clock));
                            assert!(
                                Pin::new(&mut fut)
                                    .poll(&mut Context::from_waker(Waker::noop()))
                                    .is_pending(),
                                "{label}: forward_one must return Pending"
                            );
                            assert_eq!(clock.reads(), 2, "{label}: expected 2 reads before unwind");
                            let _guard = update_lock.lock().unwrap();
                            panic!("caller failed during clock update");
                        }
                    }));

                    let payload = caught.expect_err("caller panic must be caught without SIGABRT");
                    let msg = payload.downcast_ref::<&str>().copied().unwrap_or_default();
                    assert_eq!(msg, "caller failed during clock update", "{label}");
                    assert_eq!(
                        clock.reads(),
                        2,
                        "{label}: drop during caller unwind must perform ZERO third clock read"
                    );
                    assert!(
                        !clock.saw_panicking_read.load(Ordering::SeqCst),
                        "{label}: WallClock must never be invoked while thread::panicking()"
                    );
                    assert_eq!(tx.sends.load(Ordering::SeqCst), 1, "{label}: zero retries");
                    assert_eq!(
                        tx.drops.load(Ordering::SeqCst),
                        1,
                        "{label}: send_fut.cancel() must run exactly once"
                    );

                    if uncertain_handoff {
                        let delivered1 = block_on(classic.receive(&src, None))
                            .expect("uncertain handoff frame delivered");
                        assert_eq!(delivered1.attributes().id(), id1, "{label}");
                    } else {
                        assert!(
                            block_on(classic.receive(&src, None)).is_err(),
                            "{label}: NotExposed frame must not be delivered"
                        );
                    }

                    let losses = kernel.losses(ROUTE_ID).expect("losses");
                    if with_ttl {
                        // With `settle_wall = None` on a TTL frame during caller unwind,
                        // kernel records `ClockUnreadable` (confirming `wall = None` was passed).
                        assert_eq!(
                            losses.count(ForwardError::ClockUnreadable),
                            1,
                            "{label}: TTL caller-unwind drop with wall=None records ClockUnreadable"
                        );
                        assert_eq!(
                            losses.count(ForwardError::Failed {
                                status: RefusalCode::UNKNOWN,
                            }),
                            0,
                            "{label}"
                        );
                        assert_eq!(losses.count(ForwardError::Expired), 0, "{label}");
                    } else {
                        // Non-TTL frame settles via the send-failure loss bucket
                        // (`CANCELLED` for NotExposed, `AckLost`/`UNKNOWN` for Uncertain)
                        // with zero `ClockUnreadable` or `Expired` losses.
                        assert_eq!(
                            losses.count(ForwardError::Failed {
                                status: if uncertain_handoff {
                                    RefusalCode::UNKNOWN
                                } else {
                                    RefusalCode::CANCELLED
                                },
                            }),
                            1,
                            "{label}: non-TTL caller-unwind drop must settle in send-failure bucket"
                        );
                        assert_eq!(losses.count(ForwardError::ClockUnreadable), 0, "{label}");
                        assert_eq!(losses.count(ForwardError::Expired), 0, "{label}");
                    }

                    assert_eq!(kernel.retained(ROUTE_ID), Ok(0), "{label}: retention clean");
                    assert_bus_and_kernel_clean(&bus1, &kernel);

                    // Clear poisoned clock mutex and verify next UUID forwards cleanly.
                    clock.sample.clear_poison();
                    let (mut bus2, bind2) =
                        enqueue_single_shm_frame(&src, origin1.saturating_add(1), seq2);
                    let mark2 = bus2.drain_mark();
                    if use_drain {
                        let summary =
                            block_on(
                                ShmToClassicDriver::new(&mut kernel, classic.as_ref(), &codec)
                                    .drain(&mut bus2, &bind2, mark2, 1, Some(&clock)),
                            )
                            .expect("follow-up drain succeeds");
                        assert_eq!(summary.forwarded, 1, "{label}");
                    } else {
                        let step = block_on(
                            ShmToClassicDriver::new(&mut kernel, classic.as_ref(), &codec)
                                .forward_one(&mut bus2, &bind2, mark2, Some(&clock)),
                        )
                        .expect("follow-up forward_one succeeds");
                        assert!(
                            matches!(step, ShmToClassicStep::Forwarded { attempts: 1, .. }),
                            "{label}: {step:?}"
                        );
                    }
                    assert_eq!(
                        clock.reads(),
                        4,
                        "{label}: follow-up frame reads admit + submit (reads 3 and 4)"
                    );
                    let delivered2 =
                        block_on(classic.receive(&src, None)).expect("next UUID delivered");
                    assert_eq!(
                        delivered2.attributes().id(),
                        uuid_at(CREATED_MS, seq2),
                        "{label}"
                    );
                    assert_eq!(
                        delivered2.try_payload().expect("payload"),
                        Some(&b"payload"[..])
                    );
                    assert!(block_on(classic.receive(&src, None)).is_err());
                    assert_bus_and_kernel_clean(&bus2, &kernel);
                }
            }
        }
    }

    // Part B: Ordinary non-panicking cancellation control on BOTH `forward_one`
    // and `drain`, across BOTH `NotExposed` and `Uncertain`, verifies `WallClock`
    // IS still resampled on drop (3 reads total).
    for (idx, (use_drain, uncertain_handoff)) in
        [(false, false), (false, true), (true, false), (true, true)]
            .iter()
            .enumerate()
    {
        let svc = u16::try_from(idx).expect("small idx").saturating_add(0x660);
        let src = topic(svc);
        let label = format!("ordinary_cancel drain={use_drain} uncertain={uncertain_handoff}");
        let mut engine = single_slot_engine(&src);
        let origin = u32::try_from(idx)
            .expect("small idx")
            .saturating_mul(2)
            .saturating_add(760);
        let seq1 = u64::try_from(idx)
            .expect("small idx")
            .saturating_mul(10)
            .saturating_add(501);
        let seq2 = seq1.saturating_add(1);
        let (mut bus1, bind1) = enqueue_single_shm_frame(&src, origin, seq1);
        let mark1 = bus1.drain_mark();
        let classic = in_memory_at(WALL_MS);
        let tx = PendingWitnessTransport::new(Arc::clone(&classic), *uncertain_handoff);
        let clock = SharedLockClock::new(WALL_MS);

        {
            let mut driver = engine.shm_to_classic(&tx, &codec);
            if *use_drain {
                let mut fut = Box::pin(driver.drain(&mut bus1, &bind1, mark1, 2, Some(&clock)));
                assert!(
                    fut.as_mut()
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                assert_eq!(clock.reads(), 2, "{label}: reads before drop");
                drop(fut);
            } else {
                let mut fut = driver.forward_one(&mut bus1, &bind1, mark1, Some(&clock));
                assert!(
                    Pin::new(&mut fut)
                        .poll(&mut Context::from_waker(Waker::noop()))
                        .is_pending()
                );
                assert_eq!(clock.reads(), 2, "{label}: reads before drop");
                drop(fut);
            }
        }

        assert_eq!(
            clock.reads(),
            3,
            "{label}: ordinary non-panicking cancellation MUST still resample WallClock (read 3)"
        );
        assert!(!clock.saw_panicking_read.load(Ordering::SeqCst));
        assert_eq!(tx.sends.load(Ordering::SeqCst), 1);
        assert_eq!(tx.drops.load(Ordering::SeqCst), 1);
        assert_eq!(bus1.free_slots(), SLOTS);
        assert_single_slot_engine_clean(&engine, &label);

        if *uncertain_handoff {
            let _ = block_on(classic.receive(&src, None)).expect("uncertain handoff delivered");
            assert_eq!(
                engine
                    .kernel()
                    .losses(ROUTE_ID)
                    .expect("losses")
                    .count(ForwardError::Failed {
                        status: RefusalCode::UNKNOWN,
                    }),
                1,
                "{label}: Uncertain ordinary cancel records UNKNOWN"
            );
        } else {
            assert_eq!(
                engine
                    .kernel()
                    .losses(ROUTE_ID)
                    .expect("losses")
                    .count(ForwardError::Failed {
                        status: RefusalCode::CANCELLED,
                    }),
                1,
                "{label}: NotExposed ordinary cancel records CANCELLED"
            );
        }

        let (mut bus2, bind2) = enqueue_single_shm_frame(&src, origin.saturating_add(1), seq2);
        let mark2 = bus2.drain_mark();
        let next = block_on(engine.shm_to_classic(classic.as_ref(), &codec).forward_one(
            &mut bus2,
            &bind2,
            mark2,
            Some(&clock),
        ))
        .expect("follow-up forwards cleanly");
        assert!(matches!(
            next,
            ShmToClassicStep::Forwarded { attempts: 1, .. }
        ));
        assert_eq!(
            block_on(classic.receive(&src, None))
                .expect("delivered")
                .attributes()
                .id(),
            uuid_at(CREATED_MS, seq2)
        );
        assert_single_slot_engine_clean(&engine, &label);
    }
}
