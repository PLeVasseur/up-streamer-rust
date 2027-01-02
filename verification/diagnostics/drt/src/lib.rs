// SPDX-License-Identifier: Apache-2.0
//! Deterministic Rust-vs-Lean Differential Random Testing (DRT) harness for `up-streamer-core`.
//!
//! Generates 660 deterministic randomized and adversarial boundary vectors across carrier
//! screening (including non-v7 `OpaqueCarrier`), forwarding route matching and static/dynamic
//! limits, retry/failure/victim/attempt/counter transitions, bounded `ForwardQueue<4>` admission
//! and expiry, multi-route `UStreamerKernel<3, 6, 3, 2, 3>` + `ReverseReservation` traces, and
//! `WorkerWatchdog<4>` budget exhaustion/rearming, evaluating every vector through
//! `up-streamer-core` and cross-checking 100% verdict-for-verdict agreement against the compiled
//! Lean 4 `up-streamer-drt` oracle (`UPProtocol.Spec.Execution.{Wire,Carrier,Streamer}`).

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use up_core::{
    AuthorityName, EncodingId, EntityId, LeaseEvidence, LoanAccessClass, RefusalCode,
    UAttributesRef, UCode, UMessageType, UPriority, UStatusCode, UUID, UUri,
};
use up_streamer_core::{
    CarrierBody, CarrierLeg, CarrierPlacement, CoverageChange, EncodingFilter, FailedSubmit,
    ForwardAttempt, ForwardDisposition, ForwardError, ForwardQueue, ForwardReport, ForwardRoute,
    LoanAccess, LossCounters, MetadataEvidence, MetadataSource, NativeIdentity, OpaqueCarrier,
    OverflowStrategy, PayloadPolicy, ProtectionClaim, QueueCapacity, QueueError, QueuePolicy,
    ReservationError, RetryCodes, RetryPolicy, ReverseReservation, RouteAdmission, RouteClosure,
    RouteConfigError, RouteDescriptor, RouteError, RouteGate, RouteLimits, RoutePath,
    SettlementState, UStreamerKernel, ValidatedStreamerConfig, WatchdogError, WorkerWatchdog,
    failure_disposition, retry_disposition, victim_cause,
};

/// Fixed seed (`"UPSTRDRT"`) for reproducible deterministic DRT vector generation.
pub const DEFAULT_SEED: u64 = 0x5550_5354_5244_5254;

/// Total number of deterministic vectors enforced by the DRT harness (`>= 600`).
pub const TOTAL_VECTORS: usize = 660;

/// Number of perturbed-input live-oracle negative control probes (one per category).
pub const LIVE_NEGATIVE_CONTROLS: usize = 6;

const CARRIER_VECTORS: usize = 120;
const ROUTE_VECTORS: usize = 120;
const FORWARDING_VECTORS: usize = 100;
const QUEUE_VECTORS: usize = 100;
const KERNEL_VECTORS: usize = 140;
const WATCHDOG_VECTORS: usize = 80;

const MAX_TS_48: u64 = (1u64 << 48) - 1;
const FOREIGN_FILTER_ID: u32 = 99_999;

/// Single DRT vector paired with its wire input line and expected Rust verdict line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrtCase {
    /// Stable vector identifier (e.g. `carrier_000`).
    pub id: String,
    /// Input line sent to the Lean 4 oracle on stdin.
    pub input: String,
    /// Verdict line computed by `up-streamer-core`.
    pub rust_verdict: String,
}

/// One verdict mismatch between `up-streamer-core` and the Lean 4 oracle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Divergence {
    /// Zero-based index in the corpus.
    pub index: usize,
    /// Vector identifier.
    pub id: String,
    /// Exact input vector sent to the oracle.
    pub input: String,
    /// Verdict produced by `up-streamer-core`.
    pub rust_verdict: String,
    /// Verdict produced by the Lean 4 oracle.
    pub lean_verdict: String,
}

/// Summary of a differential cross-check run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrtReport {
    /// Total number of vectors evaluated.
    pub total: usize,
    /// Number of vectors with exact verdict-for-verdict agreement.
    pub matched: usize,
    /// All observed divergences (empty on pass).
    pub divergences: Vec<Divergence>,
}

/// Deterministic SplitMix64 PRNG (zero external dependencies).
#[derive(Debug, Clone)]
struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }

    fn range_u64(&mut self, bound: u64) -> u64 {
        if bound == 0 {
            return 0;
        }
        self.next_u64() % bound
    }

    fn range_usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        usize::try_from(self.next_u64() % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }

    fn pick_leg(&mut self) -> CarrierLeg {
        if self.next_bool() {
            CarrierLeg::Slot
        } else {
            CarrierLeg::Bytes
        }
    }

    fn pick_access(&mut self) -> LoanAccess {
        match self.range_u64(3) {
            0 => LoanAccess::Held,
            1 => LoanAccess::SourceAccess,
            _ => LoanAccess::Invalid,
        }
    }

    fn pick_overflow(&mut self) -> OverflowStrategy {
        match self.range_u64(3) {
            0 => OverflowStrategy::Newest,
            1 => OverflowStrategy::Oldest,
            _ => OverflowStrategy::Atomic,
        }
    }

    fn pick_gate(&mut self) -> RouteGate {
        if self.next_bool() {
            RouteGate::Closed
        } else {
            RouteGate::Open
        }
    }

    fn pick_capacity(&mut self) -> QueueCapacity {
        match self.range_u64(5) {
            0 => QueueCapacity::Leave,
            1..=2 => QueueCapacity::Full,
            _ => QueueCapacity::Available,
        }
    }

    fn pick_refusal_code(&mut self) -> Result<RefusalCode, String> {
        let idx = i32::try_from(self.range_u64(16) + 1).unwrap_or(2);
        let code = UCode::from_i32(idx).unwrap_or(UCode::Unknown);
        refusal_or_unknown(code)
    }

    fn pick_valid_v7_words(&mut self, ts_ms: u64) -> (u64, u64) {
        let ts = ts_ms & MAX_TS_48;
        let rand_a = self.next_u64() & 0x0fff;
        let rand_b = self.next_u64() & ((1u64 << 62) - 1);
        let hi = (ts << 16) | 0x7000 | rand_a;
        let lo = (2u64 << 62) | rand_b;
        (hi, lo)
    }

    fn pick_invalid_uuid_words(&mut self) -> (u64, u64) {
        let ts = self.range_u64(5_000);
        let rand_a = self.next_u64() & 0x0fff;
        let rand_b = self.next_u64() & ((1u64 << 62) - 1);
        match self.range_u64(8) {
            0 => (0, 0),
            1 => ((ts << 16) | 0x1000 | rand_a, (2u64 << 62) | rand_b),
            2 => ((ts << 16) | 0x4000 | rand_a, (2u64 << 62) | rand_b),
            3 => ((ts << 16) | 0x6000 | rand_a, (2u64 << 62) | rand_b),
            4 => ((ts << 16) | 0x8000 | rand_a, (2u64 << 62) | rand_b),
            5 => ((ts << 16) | 0x7000 | rand_a, rand_b),
            6 => ((ts << 16) | 0x7000 | rand_a, (1u64 << 62) | rand_b),
            _ => ((ts << 16) | 0x7000 | rand_a, (3u64 << 62) | rand_b),
        }
    }

    fn pick_ts_ms(&mut self) -> u64 {
        match self.range_u64(7) {
            0 => 0,
            1 => 1,
            2 => 1_000,
            3 => 5_000,
            4 => MAX_TS_48,
            _ => self.range_u64(10_000),
        }
    }

    fn pick_ttl_ms(&mut self, positive_only: bool) -> u32 {
        let raw = match self.range_u64(7) {
            0 => 0,
            1 => 1,
            2 => 50,
            3 => 250,
            4 => u32::MAX,
            _ => u32::try_from(self.range_u64(2_000)).unwrap_or(50),
        };
        if positive_only && raw == 0 { 1 } else { raw }
    }

    fn pick_wall(&mut self, created_ms: u64, ttl_ms: u32) -> Option<u64> {
        let deadline = created_ms.saturating_add(u64::from(ttl_ms));
        match self.range_u64(8) {
            0 => None,
            1 => Some(0),
            2 => Some(created_ms),
            3 => Some(deadline),
            4 => Some(deadline.saturating_add(1)),
            5 => Some(deadline.saturating_sub(1)),
            6 => Some(u64::MAX),
            _ => Some(created_ms.saturating_add(self.range_u64(3_000))),
        }
    }

    fn pick_body(&mut self, allow_short_init: bool) -> CarrierBody {
        match self.range_u64(4) {
            0 => CarrierBody::Absent,
            1..=2 => {
                let encoding = u16::try_from(self.range_u64(6) + 1).unwrap_or(1);
                let length = match self.range_u64(5) {
                    0 => 0,
                    1 => 1,
                    2 => 64,
                    3 => 65,
                    _ => self.range_u64(200),
                };
                CarrierBody::Serialized { encoding, length }
            }
            _ => {
                let representation = self.range_u64(3) + 100;
                let extent: u64 = match self.range_u64(5) {
                    0 => 0,
                    1 => 32,
                    2 => 64,
                    3 => 128,
                    _ => 256,
                };
                let initialized = if allow_short_init {
                    match self.range_u64(4) {
                        0 => extent,
                        1 => extent.saturating_add(8),
                        2 => extent.saturating_sub(1),
                        _ => 0,
                    }
                } else if self.next_bool() {
                    extent
                } else {
                    extent.saturating_add(8)
                };
                CarrierBody::Loaned {
                    representation,
                    extent,
                    initialized,
                }
            }
        }
    }

    fn pick_evidence(&mut self) -> EvidenceSpec {
        let layout = u32::try_from(self.range_u64(4)).unwrap_or(0);
        let claim = if self.next_bool() {
            ProtectionClaim::Claimed
        } else {
            ProtectionClaim::Unclaimed
        };
        match self.range_u64(3) {
            0 => EvidenceSpec::Reused {
                layout,
                raw_coverage: if self.next_bool() {
                    CoverageChange::Unchanged
                } else {
                    CoverageChange::Changed
                },
                claim,
            },
            1 => EvidenceSpec::Converted {
                layout,
                coverage: if self.next_bool() {
                    CoverageChange::Unchanged
                } else {
                    CoverageChange::Changed
                },
                declared_change: if self.next_bool() {
                    CoverageChange::Unchanged
                } else {
                    CoverageChange::Changed
                },
                claim,
            },
            _ => EvidenceSpec::Unsupported { layout },
        }
    }

    fn pick_frame_with(
        &mut self,
        source: u64,
        valid_uuid: bool,
        env_ok: bool,
        allow_short_init: bool,
    ) -> FrameSpec {
        let ts = self.pick_ts_ms();
        let (id_hi, id_lo) = if valid_uuid {
            self.pick_valid_v7_words(ts)
        } else {
            self.pick_invalid_uuid_words()
        };
        let body = self.pick_body(allow_short_init);
        let evidence = self.pick_evidence();
        let positive_ttl = env_ok && (source % 2 == 1);
        let ttl_ms = self.pick_ttl_ms(positive_ttl);
        let tok_len = if env_ok && source.is_multiple_of(2) {
            0
        } else {
            match self.range_u64(5) {
                0 => 0,
                1 => 1,
                2 => 8,
                3 => 9,
                _ => u32::try_from(self.range_u64(32)).unwrap_or(0),
            }
        };
        let extra_mask = if env_ok {
            u8::try_from(self.range_u64(4)).unwrap_or(0)
        } else {
            u8::try_from(self.range_u64(32)).unwrap_or(0)
        };
        FrameSpec {
            source,
            id_hi,
            id_lo,
            ttl_ms,
            env_ok,
            extra_mask,
            tok_len,
            body,
            evidence,
        }
    }

    fn pick_frame(&mut self, source: u64, valid_uuid: bool, env_ok: bool) -> FrameSpec {
        self.pick_frame_with(source, valid_uuid, env_ok, false)
    }

    fn pick_cause(&mut self, filter_id: Option<u32>) -> Result<ForwardError, String> {
        let status = self.pick_refusal_code()?;
        Ok(match self.range_u64(17) {
            0 => ForwardError::Malformed,
            1 => ForwardError::Expired,
            2 => ForwardError::ClockUnreadable,
            3 => ForwardError::Gated,
            4 => ForwardError::Unreserved,
            5 => ForwardError::LoanRejected,
            6 => ForwardError::MetadataUnsupported,
            7 => ForwardError::EncodingDenied {
                filter: filter_id.unwrap_or(6),
            },
            8 => ForwardError::EncodingDenied {
                filter: FOREIGN_FILTER_ID,
            },
            9 => ForwardError::PayloadTooLarge,
            10 => ForwardError::TokenTooLong,
            11 => ForwardError::EnvelopeUnrepresentable,
            12 => ForwardError::RouteUnauthorized,
            13 => ForwardError::Full,
            14 => ForwardError::Failed { status },
            15 => ForwardError::RetentionFull { status },
            _ => ForwardError::GatedFailed { status },
        })
    }
}

const VALID_TRACE: &[u8] = b"00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
const VALID_UUID: UUID = UUID::from_words(65_564_672, 0x8000_0000_0000_0000);
const TOKEN_BYTES: [u8; 256] = [1u8; 256];

fn uri_of_source(key: u64) -> UUri {
    let auth: AuthorityName = "veh".parse().unwrap_or_else(|_| AuthorityName::empty());
    let service = u16::try_from(key & 0xFFFF).unwrap_or(1);
    let resource = if key.is_multiple_of(2) { 0x8001 } else { 0 };
    UUri::new(auth, EntityId::from_parts(service, 1), 1, resource)
        .unwrap_or_else(|_| UUri::local(service, 1, 1, resource).unwrap_or_else(|_| UUri::any()))
}

fn auth_only_uri() -> UUri {
    let auth: AuthorityName = "dst".parse().unwrap_or_else(|_| AuthorityName::empty());
    UUri::for_authority(auth).unwrap_or_else(|_| UUri::any())
}

fn method_uri() -> UUri {
    let auth: AuthorityName = "dst".parse().unwrap_or_else(|_| AuthorityName::empty());
    UUri::new(auth, EntityId::from_parts(1, 1), 1, 1).unwrap_or_else(|_| UUri::any())
}

/// Checked metadata evidence spec serialized identically for Rust and Lean.
#[derive(Debug, Clone, Copy)]
enum EvidenceSpec {
    Reused {
        layout: u32,
        raw_coverage: CoverageChange,
        claim: ProtectionClaim,
    },
    Converted {
        layout: u32,
        coverage: CoverageChange,
        declared_change: CoverageChange,
        claim: ProtectionClaim,
    },
    Unsupported {
        layout: u32,
    },
}

impl EvidenceSpec {
    const fn to_evidence(self) -> MetadataEvidence {
        match self {
            EvidenceSpec::Reused {
                layout,
                raw_coverage,
                claim,
            } => MetadataEvidence::reused(layout, raw_coverage, claim),
            EvidenceSpec::Converted {
                layout,
                coverage,
                declared_change,
                claim,
            } => MetadataEvidence::converted(layout, coverage, declared_change, claim),
            EvidenceSpec::Unsupported { layout } => MetadataEvidence::unsupported(layout),
        }
    }

    fn wire_csv(self) -> String {
        match self {
            EvidenceSpec::Reused {
                layout,
                raw_coverage,
                claim,
            } => format!(
                "1,1,{},0,0,0,0,{},{layout}",
                b_str(matches!(raw_coverage, CoverageChange::Changed)),
                b_str(matches!(claim, ProtectionClaim::Claimed)),
            ),
            EvidenceSpec::Converted {
                layout,
                coverage,
                declared_change,
                claim,
            } => format!(
                "0,0,1,1,1,{},{},{},{layout}",
                b_str(matches!(coverage, CoverageChange::Changed)),
                b_str(matches!(declared_change, CoverageChange::Changed)),
                b_str(matches!(claim, ProtectionClaim::Claimed)),
            ),
            EvidenceSpec::Unsupported { layout } => format!("0,0,1,0,0,0,1,0,{layout}"),
        }
    }
}

/// Complete frame description serialized identically for both `up-streamer-core` and Lean `Frame`.
#[derive(Debug, Clone, Copy)]
struct FrameSpec {
    source: u64,
    id_hi: u64,
    id_lo: u64,
    ttl_ms: u32,
    env_ok: bool,
    extra_mask: u8,
    tok_len: u32,
    body: CarrierBody,
    evidence: EvidenceSpec,
}

impl FrameSpec {
    fn to_carrier_for_route(self, route_source_key: u64) -> Result<OpaqueCarrier, ForwardError> {
        let src_uri = uri_of_source(self.source);
        let route_uri = uri_of_source(route_source_key);
        let auth_sink = auth_only_uri();
        let meth_sink = method_uri();
        let tok_slice = usize::try_from(self.tok_len)
            .ok()
            .filter(|&n| n > 0)
            .and_then(|n| TOKEN_BYTES.get(..n));
        let id = Some(UUID::from_words(self.id_hi, self.id_lo));
        let (payload_len, native_repr, encoding, lease) = match self.body {
            CarrierBody::Absent => (
                None,
                None,
                None,
                LeaseEvidence {
                    payload_base: 0,
                    payload_align: 64,
                    extent: 0,
                    initialized_len: 0,
                    generation: 0,
                    access_class: LoanAccessClass::Held,
                },
            ),
            CarrierBody::Serialized { encoding, length } => {
                let len = u32::try_from(length).unwrap_or(u32::MAX);
                (
                    Some(len),
                    None,
                    Some(EncodingId(encoding)),
                    LeaseEvidence {
                        payload_base: 64,
                        payload_align: 64,
                        extent: len.saturating_add(16),
                        initialized_len: len,
                        generation: 1,
                        access_class: LoanAccessClass::Held,
                    },
                )
            }
            CarrierBody::Loaned {
                representation,
                extent,
                initialized,
            } => {
                let ext = u32::try_from(extent).unwrap_or(u32::MAX);
                let init = u32::try_from(initialized).unwrap_or(u32::MAX);
                (
                    Some(ext),
                    Some(representation),
                    None,
                    LeaseEvidence {
                        payload_base: 64,
                        payload_align: 64,
                        extent: init.max(ext).saturating_add(16),
                        initialized_len: init,
                        generation: 1,
                        access_class: LoanAccessClass::Held,
                    },
                )
            }
        };

        let attrs = if self.env_ok && self.source.is_multiple_of(2) {
            UAttributesRef {
                kind: Some(UMessageType::Publish),
                id,
                source: Some(&src_uri),
                sink: if (self.extra_mask & 1) != 0 {
                    Some(&auth_sink)
                } else {
                    None
                },
                priority: UPriority::CS4.to_i32(),
                ttl: self.ttl_ms,
                permission_level: None,
                token: tok_slice,
                request_id: None,
                commstatus: None,
                traceparent: if (self.extra_mask & 2) != 0 {
                    Some(VALID_TRACE)
                } else {
                    None
                },
                encoding,
            }
        } else if self.env_ok {
            UAttributesRef {
                kind: Some(UMessageType::Request),
                id,
                source: Some(&src_uri),
                sink: Some(&meth_sink),
                priority: UPriority::CS4.to_i32(),
                ttl: self.ttl_ms,
                permission_level: if (self.extra_mask & 1) != 0 {
                    Some(1)
                } else {
                    None
                },
                token: tok_slice,
                request_id: None,
                commstatus: None,
                traceparent: if (self.extra_mask & 2) != 0 {
                    Some(VALID_TRACE)
                } else {
                    None
                },
                encoding,
            }
        } else {
            UAttributesRef {
                kind: None,
                id,
                source: Some(&src_uri),
                sink: if (self.extra_mask & 1) != 0 {
                    Some(&auth_sink)
                } else {
                    None
                },
                priority: UPriority::CS4.to_i32(),
                ttl: self.ttl_ms,
                permission_level: if (self.extra_mask & 8) != 0 {
                    Some(1)
                } else {
                    None
                },
                token: tok_slice,
                request_id: if (self.extra_mask & 2) != 0 {
                    Some(VALID_UUID)
                } else {
                    None
                },
                commstatus: if (self.extra_mask & 4) != 0 {
                    Some(UStatusCode::CANCELLED)
                } else {
                    None
                },
                traceparent: if (self.extra_mask & 16) != 0 {
                    Some(b"bad")
                } else {
                    None
                },
                encoding,
            }
        };

        OpaqueCarrier::from_ingress(
            &attrs,
            &route_uri,
            payload_len,
            native_repr,
            lease,
            self.evidence.to_evidence(),
        )
    }

    fn to_carrier(self) -> Result<OpaqueCarrier, ForwardError> {
        self.to_carrier_for_route(self.source)
    }

    fn wire_token(&self) -> String {
        let body_csv = fmt_body_csv(&self.body);
        let ev_csv = self.evidence.wire_csv();
        format!(
            "{}:{}:{}:{}:{}:{}:{}:{body_csv}:{ev_csv}",
            self.source,
            self.id_hi,
            self.id_lo,
            self.ttl_ms,
            b_str(self.env_ok),
            self.extra_mask,
            self.tok_len
        )
    }
}

fn b_str(b: bool) -> &'static str {
    if b { "1" } else { "0" }
}

fn opt_u64_str(v: Option<u64>) -> String {
    match v {
        None => "-".to_owned(),
        Some(n) => n.to_string(),
    }
}

fn opt_u32_str(v: Option<u32>) -> String {
    match v {
        None => "-".to_owned(),
        Some(n) => n.to_string(),
    }
}

fn opt_u16_str(v: Option<u16>) -> String {
    match v {
        None => "-".to_owned(),
        Some(n) => n.to_string(),
    }
}

fn leg_code(leg: CarrierLeg) -> u8 {
    match leg {
        CarrierLeg::Bytes => 0,
        CarrierLeg::Slot => 1,
    }
}

fn leg_str(leg: CarrierLeg) -> &'static str {
    match leg {
        CarrierLeg::Bytes => "bytes",
        CarrierLeg::Slot => "slot",
    }
}

fn access_code(a: LoanAccess) -> u8 {
    match a {
        LoanAccess::Held => 0,
        LoanAccess::SourceAccess => 1,
        LoanAccess::Invalid => 2,
    }
}

fn access_str(a: LoanAccess) -> &'static str {
    match a {
        LoanAccess::Held => "held",
        LoanAccess::SourceAccess => "source_access",
        LoanAccess::Invalid => "invalid",
    }
}

fn opt_access_str(a: Option<LoanAccess>) -> &'static str {
    match a {
        None => "none",
        Some(x) => access_str(x),
    }
}

fn overflow_code(o: OverflowStrategy) -> u8 {
    match o {
        OverflowStrategy::Newest => 0,
        OverflowStrategy::Oldest => 1,
        OverflowStrategy::Atomic => 2,
    }
}

fn gate_code(g: RouteGate) -> u8 {
    match g {
        RouteGate::Open => 0,
        RouteGate::Closed => 1,
    }
}

fn gate_str(g: RouteGate) -> &'static str {
    match g {
        RouteGate::Open => "open",
        RouteGate::Closed => "closed",
    }
}

fn cap_code(c: QueueCapacity) -> u8 {
    match c {
        QueueCapacity::Leave => 0,
        QueueCapacity::Full => 1,
        QueueCapacity::Available => 2,
    }
}

fn stage_str(s: SettlementState) -> &'static str {
    match s {
        SettlementState::Preparing => "preparing",
        SettlementState::Invoked => "invoked",
        SettlementState::Parked => "parked",
    }
}

fn refusal_unknown() -> Result<RefusalCode, String> {
    RefusalCode::from_code(UCode::Unknown)
        .ok_or_else(|| "UCode::Unknown unexpectedly refused by RefusalCode::from_code".to_owned())
}

fn refusal_or_unknown(code: UCode) -> Result<RefusalCode, String> {
    match RefusalCode::from_code(code) {
        Some(rc) => Ok(rc),
        None => refusal_unknown(),
    }
}

fn ucode_num(c: UCode) -> i32 {
    c.to_i32()
}

fn retry_codes_from_mask(mask: u32) -> RetryCodes {
    let mut rc = RetryCodes::new();
    for i in 0..=16 {
        if ((mask >> i) & 1) == 1
            && let Some(code) = UCode::from_i32(i)
        {
            rc = rc.including(code);
        }
    }
    rc
}

fn retry_codes_to_mask(rc: &RetryCodes) -> u32 {
    let mut mask = 0u32;
    for i in 0..=16 {
        if let Some(code) = UCode::from_i32(i)
            && rc.contains(code)
        {
            mask |= 1u32 << i;
        }
    }
    mask
}

fn fmt_body_csv(body: &CarrierBody) -> String {
    match body {
        CarrierBody::Absent => "absent".to_owned(),
        CarrierBody::Serialized { encoding, length } => format!("ser,{encoding},{length}"),
        CarrierBody::Loaned {
            representation,
            extent,
            initialized,
        } => format!("loan,{representation},{extent},{initialized}"),
    }
}

fn fmt_cause(cause: ForwardError) -> String {
    match cause {
        ForwardError::Malformed => "malformed".to_owned(),
        ForwardError::Expired => "expired".to_owned(),
        ForwardError::ClockUnreadable => "clock".to_owned(),
        ForwardError::Gated => "gated".to_owned(),
        ForwardError::Unreserved => "unreserved".to_owned(),
        ForwardError::LoanRejected => "loan".to_owned(),
        ForwardError::MetadataUnsupported => "metadata".to_owned(),
        ForwardError::EncodingDenied { filter } => format!("encoding:{filter}"),
        ForwardError::PayloadTooLarge => "payload".to_owned(),
        ForwardError::TokenTooLong => "token".to_owned(),
        ForwardError::EnvelopeUnrepresentable => "envelope".to_owned(),
        ForwardError::RouteUnauthorized => "unauthorized".to_owned(),
        ForwardError::Full => "full".to_owned(),
        ForwardError::Failed { status } => format!("failed:{}", ucode_num(status.code())),
        ForwardError::RetentionFull { status } => {
            format!("retention_full:{}", ucode_num(status.code()))
        }
        ForwardError::GatedFailed { status } => {
            format!("gated_failed:{}", ucode_num(status.code()))
        }
    }
}

fn fmt_placement(p: &CarrierPlacement) -> String {
    let md = match p.metadata {
        MetadataSource::Reused => "reused",
        MetadataSource::Converted => "converted",
    };
    let cl = match p.claim {
        ProtectionClaim::Claimed => "claimed",
        ProtectionClaim::Unclaimed => "unclaimed",
    };
    format!(
        "ok:{}:{md}:{}:{cl}:{}:{}:{}",
        p.layout,
        b_str(p.rebuilt),
        opt_access_str(p.read_access),
        leg_str(p.destination),
        p.copies
    )
}

fn fmt_closure(cl: RouteClosure) -> String {
    match cl {
        RouteClosure::Disabled => "disabled".to_owned(),
        RouteClosure::Tripped { monitor, condition } => format!("tripped:{monitor}:{condition}"),
    }
}

fn fmt_opt_closure(cl: Option<RouteClosure>) -> String {
    match cl {
        None => "-".to_owned(),
        Some(c) => fmt_closure(c),
    }
}

fn fmt_route_config_error(e: RouteConfigError) -> &'static str {
    match e {
        RouteConfigError::RetentionExceedsCapacity => "err:retention_exceeds_capacity",
        RouteConfigError::SparseMonitors => "err:sparse_monitors",
        RouteConfigError::InvalidSource => "err:invalid_source",
        RouteConfigError::RetentionExceedsStorage => "err:retention_exceeds_storage",
        RouteConfigError::CapacityExceedsStorage => "err:capacity_exceeds_storage",
        RouteConfigError::DuplicateId => "err:duplicate_id",
        RouteConfigError::DuplicateSource => "err:duplicate_source",
        RouteConfigError::DeploymentFull => "err:deployment_full",
    }
}

fn fmt_route_error(e: RouteError) -> &'static str {
    match e {
        RouteError::UnknownRoute => "err:unknown_route",
        RouteError::UndeclaredClosure => "err:undeclared_closure",
        RouteError::NotLive => "err:not_live",
        RouteError::NotAwaitingRelease => "err:not_awaiting_release",
        RouteError::ForeignCause => "err:foreign_cause",
        RouteError::AlreadyInvoked => "err:already_invoked",
        RouteError::NotInvoked => "err:not_invoked",
    }
}

fn fmt_opt_native(id: Option<NativeIdentity>) -> String {
    match id {
        None => "-".to_owned(),
        Some(n) => format!("{},{},{}", n.name, n.encoding, n.alignment),
    }
}

fn fmt_route_token(desc: &RouteDescriptor<2, 3>) -> String {
    let enc_str = match &desc.payload.encoding_filter {
        None => "-".to_owned(),
        Some(f) => format!(
            "{},{},{},{}",
            f.filter,
            opt_u16_str(f.accepted.first().copied().flatten()),
            opt_u16_str(f.accepted.get(1).copied().flatten()),
            opt_u16_str(f.accepted.get(2).copied().flatten()),
        ),
    };
    let mon0 = opt_u32_str(desc.monitors.first().copied().flatten());
    let mon1 = opt_u32_str(desc.monitors.get(1).copied().flatten());
    format!(
        "{}:{}:{}:{}:{}:{}:{}:{}:{}:{enc_str}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{mon0},{mon1}",
        desc.id,
        desc.source.uentity_type_id(),
        leg_code(desc.path.ingress),
        leg_code(desc.path.egress),
        fmt_opt_native(desc.path.ingress_native),
        fmt_opt_native(desc.path.egress_native),
        access_code(desc.path.loan_access),
        desc.path.output_layout,
        fmt_opt_native(desc.payload.declared_native),
        desc.limits.max_payload,
        desc.limits.max_token,
        desc.limits.envelope_fields,
        desc.retry.retries,
        retry_codes_to_mask(&desc.retry.transient),
        retry_codes_to_mask(&desc.retry.eligible),
        desc.queue.retention,
        desc.queue.capacity,
        overflow_code(desc.queue.overflow),
    )
}

const fn valid_evidence(layout: u32) -> EvidenceSpec {
    EvidenceSpec::Reused {
        layout,
        raw_coverage: CoverageChange::Unchanged,
        claim: ProtectionClaim::Claimed,
    }
}

// ---------------------------------------------------------------------------
// Category 1: `carrier` (120 vectors)
// ---------------------------------------------------------------------------

fn eval_carrier_case(
    id: String,
    route_source_key: u64,
    frame: FrameSpec,
    wall: Option<u64>,
    egress: CarrierLeg,
    access: LoanAccess,
    out_layout: u32,
) -> Result<DrtCase, String> {
    let input = format!(
        "carrier {id} {route_source_key} {} {} {} {} {out_layout}",
        frame.wire_token(),
        opt_u64_str(wall),
        leg_code(egress),
        access_code(access),
    );
    let rust_verdict = match frame.to_carrier_for_route(route_source_key) {
        Err(ForwardError::Malformed) => format!("carrier {id} err:malformed"),
        Err(ForwardError::Unreserved) => format!("carrier {id} err:unreserved"),
        Err(ForwardError::LoanRejected) => format!("carrier {id} err:loan"),
        Err(other) => {
            return Err(format!(
                "unexpected OpaqueCarrier::from_ingress error for {id}: {other}"
            ));
        }
        Ok(carrier) => {
            let exp_str = match carrier.check_expiry(wall) {
                Ok(()) => "ok".to_owned(),
                Err(c) => fmt_cause(c),
            };
            let native = match carrier.body() {
                CarrierBody::Loaned { representation, .. } => Some(NativeIdentity {
                    name: representation,
                    encoding: 1,
                    alignment: 8,
                }),
                _ => None,
            };
            let perm_desc = RouteDescriptor::<0, 0> {
                id: 1,
                source: carrier.source().clone(),
                path: RoutePath {
                    ingress: CarrierLeg::Slot,
                    egress,
                    ingress_native: native,
                    egress_native: native,
                    loan_access: access,
                    output_layout: out_layout,
                },
                payload: PayloadPolicy {
                    declared_native: native,
                    encoding_filter: None,
                },
                limits: RouteLimits {
                    max_payload: u64::MAX,
                    max_token: u32::MAX,
                    envelope_fields: 12,
                },
                retry: RetryPolicy {
                    retries: 0,
                    transient: RetryCodes::new(),
                    eligible: RetryCodes::new(),
                },
                queue: QueuePolicy {
                    retention: 1,
                    capacity: 2,
                    overflow: OverflowStrategy::Newest,
                },
                monitors: [],
            };
            let route = ForwardRoute::new(perm_desc)
                .map_err(|e| format!("perm route construction failed: {e}"))?;
            let admit_str = match route.admit(&carrier, RouteGate::Open, Some(carrier.created_ms()))
            {
                Ok(p) => fmt_placement(&p),
                Err(c) => format!("err:{}", fmt_cause(c)),
            };
            format!(
                "carrier {id} ok {} {} {} {} {exp_str} {admit_str}",
                carrier.created_ms(),
                carrier.body().size(),
                b_str(carrier.body().is_present()),
                carrier.header_width(),
            )
        }
    };
    Ok(DrtCase {
        id,
        input,
        rust_verdict,
    })
}

fn generate_carrier_cases(rng: &mut Rng) -> Result<Vec<DrtCase>, String> {
    let mut out = Vec::with_capacity(CARRIER_VECTORS);
    // Boundary vectors first: non-v7 UUIDs, bad field counts, exact TTL boundaries, metadata matrix.
    let v7_1000 = ((1_000u64 << 16) | 0x7000, 2u64 << 62);
    let v7_max = ((MAX_TS_48 << 16) | 0x7fff, (2u64 << 62) | 0x1234);
    let v4 = ((1_000u64 << 16) | 0x4000, 2u64 << 62);
    let bad_var = ((1_000u64 << 16) | 0x7000, 3u64 << 62);
    let base_ev = valid_evidence(0);

    type CarrierBoundary = (u64, FrameSpec, Option<u64>, CarrierLeg, LoanAccess, u32);
    let boundaries: Vec<CarrierBoundary> = vec![
        // Non-v7 UUIDs (NIL, v4, bad variant)
        (
            2,
            FrameSpec {
                source: 2,
                id_hi: 0,
                id_lo: 0,
                ttl_ms: 50,
                env_ok: true,
                extra_mask: 0,
                tok_len: 0,
                body: CarrierBody::Absent,
                evidence: base_ev,
            },
            Some(1_000),
            CarrierLeg::Slot,
            LoanAccess::Held,
            0,
        ),
        (
            2,
            FrameSpec {
                source: 2,
                id_hi: v4.0,
                id_lo: v4.1,
                ttl_ms: 50,
                env_ok: true,
                extra_mask: 0,
                tok_len: 0,
                body: CarrierBody::Absent,
                evidence: base_ev,
            },
            Some(1_000),
            CarrierLeg::Slot,
            LoanAccess::Held,
            0,
        ),
        (
            2,
            FrameSpec {
                source: 2,
                id_hi: bad_var.0,
                id_lo: bad_var.1,
                ttl_ms: 50,
                env_ok: true,
                extra_mask: 0,
                tok_len: 0,
                body: CarrierBody::Absent,
                evidence: base_ev,
            },
            Some(1_000),
            CarrierLeg::Slot,
            LoanAccess::Held,
            0,
        ),
        // Source URI mismatch at from_ingress -> Unreserved
        (
            4,
            FrameSpec {
                source: 2,
                id_hi: v7_1000.0,
                id_lo: v7_1000.1,
                ttl_ms: 0,
                env_ok: true,
                extra_mask: 0,
                tok_len: 0,
                body: CarrierBody::Absent,
                evidence: base_ev,
            },
            None,
            CarrierLeg::Slot,
            LoanAccess::Held,
            0,
        ),
        // Insufficiently initialized loan at from_ingress -> LoanRejected
        (
            2,
            FrameSpec {
                source: 2,
                id_hi: v7_1000.0,
                id_lo: v7_1000.1,
                ttl_ms: 0,
                env_ok: true,
                extra_mask: 0,
                tok_len: 0,
                body: CarrierBody::Loaned {
                    representation: 100,
                    extent: 32,
                    initialized: 16,
                },
                evidence: base_ev,
            },
            None,
            CarrierLeg::Slot,
            LoanAccess::Held,
            0,
        ),
        // Loaned forwarded length < initialized length < loan capacity -> admitted with forwarded extent
        (
            2,
            FrameSpec {
                source: 2,
                id_hi: v7_1000.0,
                id_lo: v7_1000.1,
                ttl_ms: 0,
                env_ok: true,
                extra_mask: 0,
                tok_len: 0,
                body: CarrierBody::Loaned {
                    representation: 100,
                    extent: 16,
                    initialized: 32,
                },
                evidence: base_ev,
            },
            None,
            CarrierLeg::Slot,
            LoanAccess::Held,
            0,
        ),
        // Exact deadline: now == created + ttl (ok), now == created + ttl + 1 (expired), wall=None (clock), ttl=0 + wall=None (ok)
        (
            2,
            FrameSpec {
                source: 2,
                id_hi: v7_1000.0,
                id_lo: v7_1000.1,
                ttl_ms: 50,
                env_ok: true,
                extra_mask: 0,
                tok_len: 0,
                body: CarrierBody::Absent,
                evidence: base_ev,
            },
            Some(1_050),
            CarrierLeg::Slot,
            LoanAccess::Held,
            0,
        ),
        (
            2,
            FrameSpec {
                source: 2,
                id_hi: v7_1000.0,
                id_lo: v7_1000.1,
                ttl_ms: 50,
                env_ok: true,
                extra_mask: 0,
                tok_len: 0,
                body: CarrierBody::Absent,
                evidence: base_ev,
            },
            Some(1_051),
            CarrierLeg::Slot,
            LoanAccess::Held,
            0,
        ),
        (
            2,
            FrameSpec {
                source: 2,
                id_hi: v7_1000.0,
                id_lo: v7_1000.1,
                ttl_ms: 50,
                env_ok: true,
                extra_mask: 0,
                tok_len: 0,
                body: CarrierBody::Absent,
                evidence: base_ev,
            },
            None,
            CarrierLeg::Slot,
            LoanAccess::Held,
            0,
        ),
        (
            2,
            FrameSpec {
                source: 2,
                id_hi: v7_max.0,
                id_lo: v7_max.1,
                ttl_ms: u32::MAX,
                env_ok: true,
                extra_mask: 3,
                tok_len: 0,
                body: CarrierBody::Serialized {
                    encoding: 2,
                    length: 16,
                },
                evidence: base_ev,
            },
            Some(MAX_TS_48 + u64::from(u32::MAX)),
            CarrierLeg::Slot,
            LoanAccess::Held,
            1,
        ),
        (
            2,
            FrameSpec {
                source: 2,
                id_hi: v7_max.0,
                id_lo: v7_max.1,
                ttl_ms: u32::MAX,
                env_ok: true,
                extra_mask: 0,
                tok_len: 0,
                body: CarrierBody::Loaned {
                    representation: 100,
                    extent: 64,
                    initialized: 64,
                },
                evidence: EvidenceSpec::Converted {
                    layout: 0,
                    coverage: CoverageChange::Unchanged,
                    declared_change: CoverageChange::Unchanged,
                    claim: ProtectionClaim::Claimed,
                },
            },
            Some(MAX_TS_48 + u64::from(u32::MAX) + 1),
            CarrierLeg::Slot,
            LoanAccess::SourceAccess,
            1,
        ),
        // Metadata unsupported
        (
            2,
            FrameSpec {
                source: 2,
                id_hi: v7_1000.0,
                id_lo: v7_1000.1,
                ttl_ms: 0,
                env_ok: true,
                extra_mask: 0,
                tok_len: 0,
                body: CarrierBody::Absent,
                evidence: EvidenceSpec::Unsupported { layout: 0 },
            },
            None,
            CarrierLeg::Bytes,
            LoanAccess::Held,
            0,
        ),
        // Reused metadata with changed coverage -> reused with claim cleared
        (
            2,
            FrameSpec {
                source: 2,
                id_hi: v7_1000.0,
                id_lo: v7_1000.1,
                ttl_ms: 0,
                env_ok: true,
                extra_mask: 1,
                tok_len: 0,
                body: CarrierBody::Serialized {
                    encoding: 1,
                    length: 8,
                },
                evidence: EvidenceSpec::Reused {
                    layout: 2,
                    raw_coverage: CoverageChange::Changed,
                    claim: ProtectionClaim::Claimed,
                },
            },
            None,
            CarrierLeg::Bytes,
            LoanAccess::Held,
            2,
        ),
    ];

    for (idx, (route_src, frame, wall, egress, access, out_layout)) in
        boundaries.into_iter().enumerate()
    {
        out.push(eval_carrier_case(
            format!("carrier_{idx:03}"),
            route_src,
            frame,
            wall,
            egress,
            access,
            out_layout,
        )?);
    }

    while out.len() < CARRIER_VECTORS {
        let idx = out.len();
        let valid_uuid = rng.range_u64(5) != 0;
        let source = rng.range_u64(10) + 1;
        let route_source = if valid_uuid && rng.range_u64(8) == 0 {
            source + 1
        } else {
            source
        };
        let env_ok = rng.range_u64(5) != 0;
        let frame = rng.pick_frame_with(source, valid_uuid, env_ok, true);
        let created_ms = frame.id_hi >> 16;
        let wall = rng.pick_wall(created_ms, frame.ttl_ms);
        let egress = rng.pick_leg();
        let access = rng.pick_access();
        let out_layout = u32::try_from(rng.range_u64(4)).unwrap_or(0);
        out.push(eval_carrier_case(
            format!("carrier_{idx:03}"),
            route_source,
            frame,
            wall,
            egress,
            access,
            out_layout,
        )?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Category 2: `route` (120 vectors)
// ---------------------------------------------------------------------------

fn eval_route_case(
    id: String,
    desc: RouteDescriptor<2, 3>,
    frame: FrameSpec,
    gate: RouteGate,
    wall: Option<u64>,
    probe_enc: u16,
    probe_closure: RouteClosure,
) -> Result<DrtCase, String> {
    let input = format!(
        "route {id} {} {} {} {} {probe_enc} {}",
        fmt_route_token(&desc),
        frame.wire_token(),
        gate_code(gate),
        opt_u64_str(wall),
        fmt_closure(probe_closure),
    );
    let carrier = frame
        .to_carrier()
        .map_err(|e| format!("route {id} carrier invalid: {e}"))?;
    let enc_filter_clone = desc.payload.encoding_filter.clone();
    let rust_verdict = match ForwardRoute::new(desc) {
        Err(e) => format!("route {id} {}", fmt_route_config_error(e)),
        Ok(route) => {
            let resv = route.reserves(&carrier);
            let enc_acc = match enc_filter_clone {
                None => "-".to_owned(),
                Some(f) => b_str(f.accepts(probe_enc)).to_owned(),
            };
            let body_str = match route.check_body(&carrier.body()) {
                Ok(()) => "ok".to_owned(),
                Err(c) => format!("err:{}", fmt_cause(c)),
            };
            let lim_str = match route.check_limits(&carrier) {
                Ok(()) => "ok".to_owned(),
                Err(c) => format!("err:{}", fmt_cause(c)),
            };
            let frame_str = match route.check_frame(&carrier, gate, wall) {
                Ok(()) => "ok".to_owned(),
                Err(c) => format!("err:{}", fmt_cause(c)),
            };
            let admit_str = match route.admit(&carrier, gate, wall) {
                Ok(p) => fmt_placement(&p),
                Err(c) => format!("err:{}", fmt_cause(c)),
            };
            let decl = route.declares(probe_closure);
            format!(
                "route {id} ok {} {enc_acc} {body_str} {lim_str} {frame_str} {admit_str} {}",
                b_str(resv),
                b_str(decl),
            )
        }
    };
    Ok(DrtCase {
        id,
        input,
        rust_verdict,
    })
}

struct RouteSpec {
    id: u32,
    source: u64,
    ingress: CarrierLeg,
    egress: CarrierLeg,
    ingress_native: Option<NativeIdentity>,
    egress_native: Option<NativeIdentity>,
    loan_access: LoanAccess,
    output_layout: u32,
    declared_native: Option<NativeIdentity>,
    encoding_filter: Option<EncodingFilter<3>>,
    limits: RouteLimits,
    queue: QueuePolicy,
    monitors: [Option<u32>; 2],
}

fn make_route_desc(spec: RouteSpec) -> RouteDescriptor<2, 3> {
    RouteDescriptor {
        id: spec.id,
        source: uri_of_source(spec.source),
        path: RoutePath {
            ingress: spec.ingress,
            egress: spec.egress,
            ingress_native: spec.ingress_native,
            egress_native: spec.egress_native,
            loan_access: spec.loan_access,
            output_layout: spec.output_layout,
        },
        payload: PayloadPolicy {
            declared_native: spec.declared_native,
            encoding_filter: spec.encoding_filter,
        },
        limits: spec.limits,
        retry: RetryPolicy {
            retries: 1,
            transient: RetryCodes::new().including(UCode::Unavailable),
            eligible: RetryCodes::new().including(UCode::Unavailable),
        },
        queue: spec.queue,
        monitors: spec.monitors,
    }
}

fn generate_route_cases(rng: &mut Rng) -> Result<Vec<DrtCase>, String> {
    let mut out = Vec::with_capacity(ROUTE_VECTORS);
    let v7 = ((1_000u64 << 16) | 0x7000, 2u64 << 62);
    let base_ev = valid_evidence(0);
    let base_limits = RouteLimits {
        max_payload: 64,
        max_token: 8,
        envelope_fields: 10,
    };
    let base_queue = QueuePolicy {
        retention: 2,
        capacity: 4,
        overflow: OverflowStrategy::Oldest,
    };
    let base_frame = FrameSpec {
        source: 2,
        id_hi: v7.0,
        id_lo: v7.1,
        ttl_ms: 50,
        env_ok: true,
        extra_mask: 0,
        tok_len: 0,
        body: CarrierBody::Serialized {
            encoding: 2,
            length: 16,
        },
        evidence: base_ev,
    };

    let native_100 = Some(NativeIdentity {
        name: 100,
        encoding: 1,
        alignment: 8,
    });

    // Boundary 0: RetentionExceedsCapacity
    out.push(eval_route_case(
        "route_000".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: None,
            egress_native: None,
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: None,
            encoding_filter: None,
            limits: base_limits,
            queue: QueuePolicy {
                retention: 5,
                capacity: 4,
                overflow: OverflowStrategy::Newest,
            },
            monitors: [Some(7), None],
        }),
        base_frame,
        RouteGate::Open,
        Some(1_000),
        2,
        RouteClosure::Disabled,
    )?);

    // Boundary 1: SparseMonitors
    out.push(eval_route_case(
        "route_001".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: None,
            egress_native: None,
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: None,
            encoding_filter: None,
            limits: base_limits,
            queue: base_queue,
            monitors: [None, Some(7)],
        }),
        base_frame,
        RouteGate::Open,
        Some(1_000),
        2,
        RouteClosure::Disabled,
    )?);

    // Boundary 2: Loaned header_width > envelope_fields (fields=5, header_width=6, env=5 -> EnvelopeUnrepresentable)
    out.push(eval_route_case(
        "route_002".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: native_100,
            egress_native: native_100,
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: native_100,
            encoding_filter: None,
            limits: RouteLimits {
                max_payload: 64,
                max_token: 8,
                envelope_fields: 5,
            },
            queue: base_queue,
            monitors: [Some(7), Some(9)],
        }),
        FrameSpec {
            body: CarrierBody::Loaned {
                representation: 100,
                extent: 32,
                initialized: 32,
            },
            ..base_frame
        },
        RouteGate::Open,
        Some(1_000),
        2,
        RouteClosure::Tripped {
            monitor: 1,
            condition: 9,
        },
    )?);

    // Boundary 3: TokenTooLong on a valid request frame (odd source)
    out.push(eval_route_case(
        "route_003".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 3,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: None,
            egress_native: None,
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: None,
            encoding_filter: None,
            limits: RouteLimits {
                max_payload: 64,
                max_token: 4,
                envelope_fields: 10,
            },
            queue: base_queue,
            monitors: [Some(7), None],
        }),
        FrameSpec {
            source: 3,
            ttl_ms: 50,
            tok_len: 5,
            body: CarrierBody::Absent,
            ..base_frame
        },
        RouteGate::Open,
        Some(1_000),
        2,
        RouteClosure::Tripped {
            monitor: 0,
            condition: 8,
        },
    )?);

    // Boundary 4: PayloadTooLarge
    out.push(eval_route_case(
        "route_004".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: None,
            egress_native: None,
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: None,
            encoding_filter: None,
            limits: RouteLimits {
                max_payload: 15,
                max_token: 8,
                envelope_fields: 10,
            },
            queue: base_queue,
            monitors: [None, None],
        }),
        base_frame,
        RouteGate::Open,
        Some(1_000),
        2,
        RouteClosure::Tripped {
            monitor: 2,
            condition: 7,
        },
    )?);

    // Boundary 5: EncodingDenied
    out.push(eval_route_case(
        "route_005".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: None,
            egress_native: None,
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: None,
            encoding_filter: Some(EncodingFilter {
                filter: 11,
                accepted: [Some(1), Some(3), None],
            }),
            limits: base_limits,
            queue: base_queue,
            monitors: [Some(7), None],
        }),
        base_frame,
        RouteGate::Open,
        Some(1_000),
        3,
        RouteClosure::Tripped {
            monitor: 0,
            condition: 7,
        },
    )?);

    // Boundary 6: Unreserved
    out.push(eval_route_case(
        "route_006".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 4,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: None,
            egress_native: None,
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: None,
            encoding_filter: None,
            limits: base_limits,
            queue: base_queue,
            monitors: [None, None],
        }),
        base_frame,
        RouteGate::Open,
        Some(1_000),
        2,
        RouteClosure::Disabled,
    )?);

    // Boundary 7: Valid Loaned admitted on Slot->Slot with matching NativeIdentity
    out.push(eval_route_case(
        "route_007".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: native_100,
            egress_native: native_100,
            loan_access: LoanAccess::SourceAccess,
            output_layout: 1,
            declared_native: native_100,
            encoding_filter: Some(EncodingFilter {
                filter: 6,
                accepted: [Some(9), None, None],
            }),
            limits: base_limits,
            queue: base_queue,
            monitors: [Some(5), None],
        }),
        FrameSpec {
            body: CarrierBody::Loaned {
                representation: 100,
                extent: 64,
                initialized: 64,
            },
            ..base_frame
        },
        RouteGate::Open,
        Some(1_000),
        9,
        RouteClosure::Disabled,
    )?);

    // Boundary 8: NativeIdentity encoding mismatch across legs fails closed
    out.push(eval_route_case(
        "route_008".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: native_100,
            egress_native: Some(NativeIdentity {
                name: 100,
                encoding: 2,
                alignment: 8,
            }),
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: native_100,
            encoding_filter: None,
            limits: base_limits,
            queue: base_queue,
            monitors: [None, None],
        }),
        FrameSpec {
            body: CarrierBody::Loaned {
                representation: 100,
                extent: 32,
                initialized: 32,
            },
            ..base_frame
        },
        RouteGate::Open,
        Some(1_000),
        1,
        RouteClosure::Disabled,
    )?);

    // Boundary 9: NativeIdentity zero alignment fails closed
    let zero_align = Some(NativeIdentity {
        name: 100,
        encoding: 1,
        alignment: 0,
    });
    out.push(eval_route_case(
        "route_009".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: zero_align,
            egress_native: zero_align,
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: zero_align,
            encoding_filter: None,
            limits: base_limits,
            queue: base_queue,
            monitors: [None, None],
        }),
        FrameSpec {
            body: CarrierBody::Loaned {
                representation: 100,
                extent: 32,
                initialized: 32,
            },
            ..base_frame
        },
        RouteGate::Open,
        Some(1_000),
        1,
        RouteClosure::Disabled,
    )?);

    // Boundary 10: NativeIdentity unbound egress leg fails closed on loaned payload
    out.push(eval_route_case(
        "route_010".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: native_100,
            egress_native: None,
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: native_100,
            encoding_filter: None,
            limits: base_limits,
            queue: base_queue,
            monitors: [None, None],
        }),
        FrameSpec {
            body: CarrierBody::Loaned {
                representation: 100,
                extent: 32,
                initialized: 32,
            },
            ..base_frame
        },
        RouteGate::Open,
        Some(1_000),
        1,
        RouteClosure::Disabled,
    )?);

    // Boundary 11: Mismatched native declaration (`declared != ingress_id` despite
    // equal `ingress_id == egress_id`, matching name, and positive alignment) fails closed.
    let leg_enc2 = Some(NativeIdentity {
        name: 100,
        encoding: 2,
        alignment: 8,
    });
    out.push(eval_route_case(
        "route_011".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: leg_enc2,
            egress_native: leg_enc2,
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: native_100,
            encoding_filter: None,
            limits: base_limits,
            queue: base_queue,
            monitors: [None, None],
        }),
        FrameSpec {
            body: CarrierBody::Loaned {
                representation: 100,
                extent: 32,
                initialized: 32,
            },
            ..base_frame
        },
        RouteGate::Open,
        Some(1_000),
        1,
        RouteClosure::Disabled,
    )?);

    // Boundary 12: `LoanAccess::Invalid` fails closed even with matching native identities.
    out.push(eval_route_case(
        "route_012".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: native_100,
            egress_native: native_100,
            loan_access: LoanAccess::Invalid,
            output_layout: 0,
            declared_native: native_100,
            encoding_filter: None,
            limits: base_limits,
            queue: base_queue,
            monitors: [None, None],
        }),
        FrameSpec {
            body: CarrierBody::Loaned {
                representation: 100,
                extent: 32,
                initialized: 32,
            },
            ..base_frame
        },
        RouteGate::Open,
        Some(1_000),
        1,
        RouteClosure::Disabled,
    )?);

    // Boundary 13: Mismatched egress native `name` (same encoding & alignment) fails closed.
    out.push(eval_route_case(
        "route_013".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: native_100,
            egress_native: Some(NativeIdentity {
                name: 101,
                encoding: 1,
                alignment: 8,
            }),
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: native_100,
            encoding_filter: None,
            limits: base_limits,
            queue: base_queue,
            monitors: [None, None],
        }),
        FrameSpec {
            body: CarrierBody::Loaned {
                representation: 100,
                extent: 32,
                initialized: 32,
            },
            ..base_frame
        },
        RouteGate::Open,
        Some(1_000),
        1,
        RouteClosure::Disabled,
    )?);

    // Boundary 14: Unbound ingress native leg (while egress is bound) fails closed.
    out.push(eval_route_case(
        "route_014".to_owned(),
        make_route_desc(RouteSpec {
            id: 1,
            source: 2,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: None,
            egress_native: native_100,
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: native_100,
            encoding_filter: None,
            limits: base_limits,
            queue: base_queue,
            monitors: [None, None],
        }),
        FrameSpec {
            body: CarrierBody::Loaned {
                representation: 100,
                extent: 32,
                initialized: 32,
            },
            ..base_frame
        },
        RouteGate::Open,
        Some(1_000),
        1,
        RouteClosure::Disabled,
    )?);

    while out.len() < ROUTE_VECTORS {
        let idx = out.len();
        let route_source = rng.range_u64(4) + 1;
        let frame_source = if rng.range_u64(4) == 0 {
            rng.range_u64(4) + 1
        } else {
            route_source
        };
        let env_ok = rng.range_u64(6) != 0;
        let frame = rng.pick_frame(frame_source, true, env_ok);
        let created_ms = frame.id_hi >> 16;
        let wall = rng.pick_wall(created_ms, frame.ttl_ms);
        let gate = if rng.range_u64(4) == 0 {
            RouteGate::Closed
        } else {
            RouteGate::Open
        };
        let declared_native = match rng.range_u64(4) {
            0 => None,
            1 => Some(NativeIdentity {
                name: 100,
                encoding: 1,
                alignment: 8,
            }),
            2 => Some(NativeIdentity {
                name: 101,
                encoding: 2,
                alignment: 4,
            }),
            _ => Some(NativeIdentity {
                name: 102,
                encoding: 1,
                alignment: 0,
            }),
        };
        let (ingress_native, egress_native) = match (declared_native, rng.range_u64(5)) {
            (Some(id), 0..=2) => (Some(id), Some(id)),
            (Some(id), 3) => (
                Some(id),
                Some(NativeIdentity {
                    encoding: id.encoding.wrapping_add(1),
                    ..id
                }),
            ),
            (Some(id), _) => (Some(id), None),
            (None, _) => (None, None),
        };
        let enc_filter = if rng.next_bool() {
            Some(EncodingFilter {
                filter: u32::try_from(rng.range_u64(20) + 1).unwrap_or(1),
                accepted: [
                    if rng.next_bool() {
                        Some(u16::try_from(rng.range_u64(6) + 1).unwrap_or(1))
                    } else {
                        None
                    },
                    if rng.next_bool() {
                        Some(u16::try_from(rng.range_u64(6) + 1).unwrap_or(2))
                    } else {
                        None
                    },
                    if rng.next_bool() {
                        Some(u16::try_from(rng.range_u64(6) + 1).unwrap_or(3))
                    } else {
                        None
                    },
                ],
            })
        } else {
            None
        };
        let limits = RouteLimits {
            max_payload: match rng.range_u64(4) {
                0 => 0,
                1 => 32,
                2 => 64,
                _ => 256,
            },
            max_token: match rng.range_u64(4) {
                0 => 0,
                1 => 4,
                2 => 16,
                _ => 64,
            },
            envelope_fields: match rng.range_u64(5) {
                0 => 5,
                1 => 6,
                2 => 8,
                3 => 10,
                _ => 12,
            },
        };
        let (retention, capacity) = if rng.range_u64(15) == 0 {
            (4, 2)
        } else {
            let cap = rng.range_usize(6) + 1;
            let ret = rng.range_usize(cap + 1);
            (ret, cap)
        };
        let monitors = match rng.range_u64(12) {
            0 => [None, Some(7)],
            1..=3 => [None, None],
            4..=7 => [Some(u32::try_from(rng.range_u64(4) + 1).unwrap_or(1)), None],
            _ => [
                Some(u32::try_from(rng.range_u64(4) + 1).unwrap_or(1)),
                Some(u32::try_from(rng.range_u64(4) + 1).unwrap_or(2)),
            ],
        };
        let desc = make_route_desc(RouteSpec {
            id: u32::try_from(rng.range_u64(5) + 1).unwrap_or(1),
            source: route_source,
            ingress: rng.pick_leg(),
            egress: rng.pick_leg(),
            ingress_native,
            egress_native,
            loan_access: rng.pick_access(),
            output_layout: u32::try_from(rng.range_u64(4)).unwrap_or(0),
            declared_native,
            encoding_filter: enc_filter,
            limits,
            queue: QueuePolicy {
                retention,
                capacity,
                overflow: rng.pick_overflow(),
            },
            monitors,
        });
        let probe_enc = u16::try_from(rng.range_u64(7) + 1).unwrap_or(1);
        let probe_closure = match rng.range_u64(5) {
            0 => RouteClosure::Disabled,
            1 => RouteClosure::Tripped {
                monitor: 0,
                condition: u32::try_from(rng.range_u64(4) + 1).unwrap_or(1),
            },
            2 => RouteClosure::Tripped {
                monitor: 1,
                condition: u32::try_from(rng.range_u64(4) + 1).unwrap_or(1),
            },
            3 => RouteClosure::Tripped {
                monitor: 2,
                condition: 1,
            },
            _ => RouteClosure::Tripped {
                monitor: 0,
                condition: 99,
            },
        };
        out.push(eval_route_case(
            format!("route_{idx:03}"),
            desc,
            frame,
            gate,
            wall,
            probe_enc,
            probe_closure,
        )?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Category 3: `forwarding` (100 vectors)
// ---------------------------------------------------------------------------

struct ForwardingParams {
    route_id: u32,
    egress: CarrierLeg,
    filter: Option<u32>,
    transient_mask: u32,
    eligible_mask: u32,
    report: ForwardReport,
    status: RefusalCode,
    has_room: bool,
    fuel: u8,
    gate: RouteGate,
    wall: Option<u64>,
    frame: FrameSpec,
    ordinal: u64,
    attempt_num: u32,
    query_cause: ForwardError,
    losses: Vec<ForwardError>,
}

fn fmt_report_tok(rep: ForwardReport) -> String {
    match rep {
        ForwardReport::Success => "success".to_owned(),
        ForwardReport::Failure { status } => format!("failure:{}", ucode_num(status.code())),
        ForwardReport::AckLost => "ack_lost".to_owned(),
    }
}

fn fmt_disposition(d: ForwardDisposition) -> String {
    match d {
        ForwardDisposition::Retain => "retain".to_owned(),
        ForwardDisposition::Discard { cause } => format!("discard:{}", fmt_cause(cause)),
    }
}

fn eval_forwarding_case(id: String, p: &ForwardingParams) -> Result<DrtCase, String> {
    let mut input = format!(
        "forwarding {id} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
        p.route_id,
        leg_code(p.egress),
        opt_u32_str(p.filter),
        p.transient_mask,
        p.eligible_mask,
        fmt_report_tok(p.report),
        ucode_num(p.status.code()),
        b_str(p.has_room),
        p.fuel,
        gate_code(p.gate),
        opt_u64_str(p.wall),
        p.frame.wire_token(),
        p.ordinal,
        p.attempt_num,
        fmt_cause(p.query_cause),
        p.losses.len(),
    );
    for c in &p.losses {
        let _ = write!(input, " {}", fmt_cause(*c));
    }

    let carrier = p
        .frame
        .to_carrier()
        .map_err(|e| format!("forwarding {id} invalid carrier: {e}"))?;
    let desc = RouteDescriptor::<0, 0> {
        id: p.route_id,
        source: carrier.source().clone(),
        path: RoutePath {
            ingress: CarrierLeg::Slot,
            egress: p.egress,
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
            max_payload: u64::MAX,
            max_token: u32::MAX,
            envelope_fields: 12,
        },
        retry: RetryPolicy {
            retries: 1,
            transient: retry_codes_from_mask(p.transient_mask),
            eligible: retry_codes_from_mask(p.eligible_mask),
        },
        queue: QueuePolicy {
            retention: 1,
            capacity: 2,
            overflow: OverflowStrategy::Newest,
        },
        monitors: [],
    };
    let route = ForwardRoute::new(desc).map_err(|e| format!("forwarding {id} route: {e}"))?;

    let rep_status = match p.report.failure_status() {
        None => "none".to_owned(),
        Some(rc) => ucode_num(rc.code()).to_string(),
    };
    let submit = FailedSubmit {
        status: p.status,
        has_room: p.has_room,
        fuel: p.fuel,
    };
    let r_disp = retry_disposition(&route, submit);
    let f_disp = failure_disposition(&route, &carrier, p.gate, p.wall, submit);
    let v_cause = victim_cause(&carrier, p.gate, p.wall);
    let att = ForwardAttempt::plan(&route, p.ordinal, p.attempt_num, &carrier.body());
    let att_str = match att.loan {
        None => format!("none:{}", att.copies),
        Some(k) => format!(
            "some:{}:{}:{}:{}",
            k.route, k.ordinal, k.attempt, att.copies
        ),
    };
    let q_bucket = p.query_cause.bucket();
    let mut counters = LossCounters::new(p.filter);
    let q_covers = counters.covers(p.query_cause);
    let mut marks = String::new();
    for &c in &p.losses {
        marks.push_str(b_str(counters.record(c)));
    }
    if marks.is_empty() {
        marks.push('-');
    }
    let q_count = counters.count(p.query_cause);
    let q_overflow = counters.has_overflowed(p.query_cause);
    let sf_count = counters.count(ForwardError::Failed {
        status: refusal_unknown()?,
    });

    let rust_verdict = format!(
        "forwarding {id} {rep_status} {} {} {} {att_str} {} {} {marks} {q_count} {} {sf_count}",
        fmt_disposition(r_disp),
        fmt_disposition(f_disp),
        fmt_cause(v_cause),
        fmt_cause(q_bucket),
        b_str(q_covers),
        b_str(q_overflow),
    );
    Ok(DrtCase {
        id,
        input,
        rust_verdict,
    })
}

fn generate_forwarding_cases(rng: &mut Rng) -> Result<Vec<DrtCase>, String> {
    let mut out = Vec::with_capacity(FORWARDING_VECTORS);
    let v7 = ((1_000u64 << 16) | 0x7000, 2u64 << 62);
    let unavail = refusal_or_unknown(UCode::Unavailable)?;
    let internal = refusal_or_unknown(UCode::Internal)?;
    let unavail_bit = 1u32 << ucode_num(UCode::Unavailable);

    let frame_ttl = FrameSpec {
        source: 2,
        id_hi: v7.0,
        id_lo: v7.1,
        ttl_ms: 50,
        env_ok: true,
        extra_mask: 0,
        tok_len: 0,
        body: CarrierBody::Serialized {
            encoding: 1,
            length: 4,
        },
        evidence: valid_evidence(0),
    };

    // Boundary 0: retain, AckLost, shared send-failure bucket + foreign filter denial ignored
    out.push(eval_forwarding_case(
        "forwarding_000".to_owned(),
        &ForwardingParams {
            route_id: 7,
            egress: CarrierLeg::Slot,
            filter: Some(6),
            transient_mask: unavail_bit,
            eligible_mask: unavail_bit,
            report: ForwardReport::AckLost,
            status: unavail,
            has_room: true,
            fuel: 1,
            gate: RouteGate::Open,
            wall: Some(1_050),
            frame: frame_ttl,
            ordinal: 42,
            attempt_num: 0,
            query_cause: ForwardError::EncodingDenied {
                filter: FOREIGN_FILTER_ID,
            },
            losses: vec![
                ForwardError::Failed { status: unavail },
                ForwardError::RetentionFull { status: internal },
                ForwardError::GatedFailed { status: unavail },
                ForwardError::EncodingDenied { filter: 6 },
                ForwardError::EncodingDenied {
                    filter: FOREIGN_FILTER_ID,
                },
            ],
        },
    )?);

    // Boundary 1: RetentionFull when transient+eligible+fuel>0 but !has_room
    out.push(eval_forwarding_case(
        "forwarding_001".to_owned(),
        &ForwardingParams {
            route_id: 7,
            egress: CarrierLeg::Bytes,
            filter: Some(6),
            transient_mask: unavail_bit,
            eligible_mask: unavail_bit,
            report: ForwardReport::Success,
            status: unavail,
            has_room: false,
            fuel: 2,
            gate: RouteGate::Open,
            wall: Some(1_000),
            frame: frame_ttl,
            ordinal: 0,
            attempt_num: 1,
            query_cause: ForwardError::EncodingDenied { filter: 6 },
            losses: vec![
                ForwardError::EncodingDenied { filter: 6 },
                ForwardError::EncodingDenied { filter: 6 },
            ],
        },
    )?);

    // Boundary 2: GatedFailed when closed gate and not expired
    out.push(eval_forwarding_case(
        "forwarding_002".to_owned(),
        &ForwardingParams {
            route_id: 3,
            egress: CarrierLeg::Slot,
            filter: None,
            transient_mask: unavail_bit,
            eligible_mask: unavail_bit,
            report: ForwardReport::Failure { status: internal },
            status: internal,
            has_room: true,
            fuel: 3,
            gate: RouteGate::Closed,
            wall: Some(1_020),
            frame: FrameSpec {
                body: CarrierBody::Absent,
                ..frame_ttl
            },
            ordinal: u64::MAX,
            attempt_num: u32::MAX,
            query_cause: ForwardError::GatedFailed { status: internal },
            losses: vec![ForwardError::GatedFailed { status: internal }],
        },
    )?);

    // Boundary 3: Expired overrides closed gate; ClockUnreadable when wall=None
    out.push(eval_forwarding_case(
        "forwarding_003".to_owned(),
        &ForwardingParams {
            route_id: 1,
            egress: CarrierLeg::Slot,
            filter: None,
            transient_mask: 0x1_ffff,
            eligible_mask: 0x1_ffff,
            report: ForwardReport::Failure { status: unavail },
            status: unavail,
            has_room: true,
            fuel: 1,
            gate: RouteGate::Closed,
            wall: Some(1_051),
            frame: frame_ttl,
            ordinal: 9,
            attempt_num: 2,
            query_cause: ForwardError::Expired,
            losses: vec![ForwardError::Expired],
        },
    )?);

    out.push(eval_forwarding_case(
        "forwarding_004".to_owned(),
        &ForwardingParams {
            route_id: 1,
            egress: CarrierLeg::Slot,
            filter: None,
            transient_mask: 0,
            eligible_mask: 0,
            report: ForwardReport::AckLost,
            status: unavail,
            has_room: true,
            fuel: 0,
            gate: RouteGate::Closed,
            wall: None,
            frame: frame_ttl,
            ordinal: 1,
            attempt_num: 0,
            query_cause: ForwardError::ClockUnreadable,
            losses: vec![],
        },
    )?);

    // Boundary 5: Composed AckLost -> failure_status (Unknown) is non-retryable under Unavailable policy
    let ack_lost_status = ForwardReport::AckLost
        .failure_status()
        .ok_or_else(|| "AckLost must yield Unknown refusal status".to_owned())?;
    out.push(eval_forwarding_case(
        "forwarding_005".to_owned(),
        &ForwardingParams {
            route_id: 1,
            egress: CarrierLeg::Slot,
            filter: None,
            transient_mask: unavail_bit,
            eligible_mask: unavail_bit,
            report: ForwardReport::AckLost,
            status: ack_lost_status,
            has_room: true,
            fuel: 2,
            gate: RouteGate::Open,
            wall: Some(1_000),
            frame: frame_ttl,
            ordinal: 2,
            attempt_num: 0,
            query_cause: ForwardError::Failed {
                status: ack_lost_status,
            },
            losses: vec![ForwardError::Failed {
                status: ack_lost_status,
            }],
        },
    )?);

    while out.len() < FORWARDING_VECTORS {
        let idx = out.len();
        let source = rng.range_u64(6) + 1;
        let frame = rng.pick_frame(source, true, true);
        let created_ms = frame.id_hi >> 16;
        let wall = rng.pick_wall(created_ms, frame.ttl_ms);
        let filter = if rng.next_bool() {
            Some(u32::try_from(rng.range_u64(10) + 1).unwrap_or(1))
        } else {
            None
        };
        let status = rng.pick_refusal_code()?;
        let report = match rng.range_u64(3) {
            0 => ForwardReport::Success,
            1 => ForwardReport::AckLost,
            _ => ForwardReport::Failure {
                status: rng.pick_refusal_code()?,
            },
        };
        let n_losses = rng.range_usize(7);
        let mut losses = Vec::with_capacity(n_losses);
        for _ in 0..n_losses {
            losses.push(rng.pick_cause(filter)?);
        }
        let query_cause = rng.pick_cause(filter)?;
        let params = ForwardingParams {
            route_id: u32::try_from(rng.range_u64(16) + 1).unwrap_or(1),
            egress: rng.pick_leg(),
            filter,
            transient_mask: u32::try_from(rng.next_u64() & 0x1_ffff).unwrap_or(0),
            eligible_mask: u32::try_from(rng.next_u64() & 0x1_ffff).unwrap_or(0),
            report,
            status,
            has_room: rng.next_bool(),
            fuel: u8::try_from(rng.range_u64(4)).unwrap_or(0),
            gate: rng.pick_gate(),
            wall,
            frame,
            ordinal: rng.next_u64(),
            attempt_num: u32::try_from(rng.range_u64(10)).unwrap_or(0),
            query_cause,
            losses,
        };
        out.push(eval_forwarding_case(
            format!("forwarding_{idx:03}"),
            &params,
        )?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Category 4: `queue` (100 vectors)
// ---------------------------------------------------------------------------

enum QueueOp {
    Park(u64, FrameSpec),
    MarkInvoked(u64),
    Remove(u64),
    CheckExpiry(u64, Option<u64>),
}

impl QueueOp {
    fn wire_token(&self) -> String {
        match self {
            QueueOp::Park(ord, frame) => format!("p;{ord};{}", frame.wire_token()),
            QueueOp::MarkInvoked(ord) => format!("i;{ord}"),
            QueueOp::Remove(ord) => format!("r;{ord}"),
            QueueOp::CheckExpiry(ord, wall) => format!("e;{ord};{}", opt_u64_str(*wall)),
        }
    }
}

fn eval_queue_case(
    id: String,
    retention: usize,
    probe_ord: u64,
    wall: Option<u64>,
    ops: &[QueueOp],
) -> Result<DrtCase, String> {
    let mut input = format!(
        "queue {id} {retention} {probe_ord} {} {}",
        opt_u64_str(wall),
        ops.len()
    );
    for op in ops {
        let _ = write!(input, " {}", op.wire_token());
    }
    let rust_verdict = match ForwardQueue::<4>::new(retention) {
        Err(e) => format!("queue {id} {}", fmt_route_config_error(e)),
        Ok(mut q) => {
            let mut op_res = Vec::with_capacity(ops.len());
            for op in ops {
                let res = match op {
                    QueueOp::Park(ord, frame) => {
                        let c = frame
                            .to_carrier()
                            .map_err(|e| format!("queue {id} invalid carrier: {e}"))?;
                        match q.park(*ord, &c) {
                            Ok(()) => "ok".to_owned(),
                            Err(QueueError::Full) => "err:full".to_owned(),
                            Err(QueueError::NotRetained) => "err:not_retained".to_owned(),
                        }
                    }
                    QueueOp::MarkInvoked(ord) => match q.mark_invoked(*ord) {
                        Ok(()) => "ok".to_owned(),
                        Err(QueueError::NotRetained) => "err:not_retained".to_owned(),
                        Err(QueueError::Full) => "err:full".to_owned(),
                    },
                    QueueOp::Remove(ord) => match q.remove(*ord) {
                        Ok(()) => "ok".to_owned(),
                        Err(QueueError::NotRetained) => "err:not_retained".to_owned(),
                        Err(QueueError::Full) => "err:full".to_owned(),
                    },
                    QueueOp::CheckExpiry(ord, w) => match q.carrier(*ord) {
                        None => "-".to_owned(),
                        Some(c) => match c.check_expiry(*w) {
                            Ok(()) => "ok".to_owned(),
                            Err(e) => fmt_cause(e),
                        },
                    },
                };
                op_res.push(res);
            }
            let op_csv = if op_res.is_empty() {
                "-".to_owned()
            } else {
                op_res.join(",")
            };
            let oldest = opt_u64_str(q.oldest_parked());
            let has_rm = q.has_room(probe_ord);
            let cont = q.contains(probe_ord);
            let stg = match q.stage(probe_ord) {
                None => "-",
                Some(s) => stage_str(s),
            };
            let car_created = opt_u64_str(q.carrier(probe_ord).map(OpaqueCarrier::created_ms));
            let probe_exp = match q.carrier(probe_ord) {
                None => "-".to_owned(),
                Some(c) => match c.check_expiry(wall) {
                    Ok(()) => "ok".to_owned(),
                    Err(e) => fmt_cause(e),
                },
            };
            format!(
                "queue {id} ok {} {op_csv} {} {} {oldest} {} {} {stg} {car_created} {probe_exp}",
                q.retention(),
                q.len(),
                b_str(q.is_empty()),
                b_str(has_rm),
                b_str(cont),
            )
        }
    };
    Ok(DrtCase {
        id,
        input,
        rust_verdict,
    })
}

fn generate_queue_cases(rng: &mut Rng) -> Result<Vec<DrtCase>, String> {
    let mut out = Vec::with_capacity(QUEUE_VECTORS);
    let mk_frame = |ts_ms: u64, ttl_ms: u32| FrameSpec {
        source: 2,
        id_hi: ((ts_ms & MAX_TS_48) << 16) | 0x7000,
        id_lo: 2u64 << 62,
        ttl_ms,
        env_ok: true,
        extra_mask: 0,
        tok_len: 0,
        body: CarrierBody::Absent,
        evidence: valid_evidence(0),
    };

    // Boundary 0: retention > R (5 > 4 -> RetentionExceedsStorage)
    out.push(eval_queue_case(
        "queue_000".to_owned(),
        5,
        0,
        Some(1_000),
        &[],
    )?);

    // Boundary 1: retention == 0 -> park fails with Full
    out.push(eval_queue_case(
        "queue_001".to_owned(),
        0,
        0,
        Some(1_000),
        &[QueueOp::Park(0, mk_frame(1_000, 50))],
    )?);

    // Boundary 2: Full queue retry repark preserves ORIGINAL carrier/deadline & moves to tail; mark_invoked protects from oldest_parked
    out.push(eval_queue_case(
        "queue_002".to_owned(),
        2,
        0,
        Some(1_051),
        &[
            QueueOp::Park(0, mk_frame(1_000, 50)),
            QueueOp::Park(1, mk_frame(2_000, 50)),
            QueueOp::Park(2, mk_frame(3_000, 50)), // Full!
            QueueOp::MarkInvoked(0),
            QueueOp::Park(0, mk_frame(9_000, 500)), // Repark at full capacity, keeps ts=1000/ttl=50!
            QueueOp::CheckExpiry(0, Some(1_050)),
            QueueOp::CheckExpiry(0, Some(1_051)),
            QueueOp::MarkInvoked(1), // Now 1 is invoked, so oldest_parked must skip 1 and return 0!
        ],
    )?);

    // Boundary 3: All invoked -> oldest_parked is None; remove and re-park
    out.push(eval_queue_case(
        "queue_003".to_owned(),
        2,
        1,
        None,
        &[
            QueueOp::Park(0, mk_frame(1_000, 50)),
            QueueOp::Park(1, mk_frame(2_000, 50)),
            QueueOp::MarkInvoked(0),
            QueueOp::MarkInvoked(1),
            QueueOp::Remove(0),
            QueueOp::Remove(99),
            QueueOp::MarkInvoked(99),
        ],
    )?);

    while out.len() < QUEUE_VECTORS {
        let idx = out.len();
        let retention = if rng.range_u64(15) == 0 {
            5
        } else {
            rng.range_usize(5)
        };
        let n_ops = rng.range_usize(10) + 1;
        let mut ops = Vec::with_capacity(n_ops);
        for _ in 0..n_ops {
            let ord = rng.range_u64(6);
            match rng.range_u64(5) {
                0..=1 => {
                    let f = rng.pick_frame(2, true, true);
                    ops.push(QueueOp::Park(ord, f));
                }
                2 => ops.push(QueueOp::MarkInvoked(ord)),
                3 => ops.push(QueueOp::Remove(ord)),
                _ => {
                    let w = rng.pick_wall(1_000, 100);
                    ops.push(QueueOp::CheckExpiry(ord, w));
                }
            }
        }
        let probe_ord = rng.range_u64(6);
        let wall = rng.pick_wall(1_000, 100);
        out.push(eval_queue_case(
            format!("queue_{idx:03}"),
            retention,
            probe_ord,
            wall,
            &ops,
        )?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Category 5: `kernel` (140 vectors)
// ---------------------------------------------------------------------------

enum KernelOp {
    Ingest(FrameSpec, QueueCapacity, Option<u64>),
    Forwarded(u32, u64),
    Discard(u32, u64, ForwardError),
    Release(u32, u64),
    Close(u32, RouteClosure),
    RevClaim(u64),
    RevRelease(u64),
}

impl KernelOp {
    fn wire_token(&self) -> String {
        match self {
            KernelOp::Ingest(frame, cap, wall) => format!(
                "in;{};{};{}",
                frame.wire_token(),
                cap_code(*cap),
                opt_u64_str(*wall)
            ),
            KernelOp::Forwarded(rid, ord) => format!("fw;{rid};{ord}"),
            KernelOp::Discard(rid, ord, cause) => format!("ds;{rid};{ord};{}", fmt_cause(*cause)),
            KernelOp::Release(rid, ord) => format!("rl;{rid};{ord}"),
            KernelOp::Close(rid, cl) => format!("cl;{rid};{}", fmt_closure(*cl)),
            KernelOp::RevClaim(ord) => format!("rc;{ord}"),
            KernelOp::RevRelease(ord) => format!("rr;{ord}"),
        }
    }
}

fn fmt_admission(adm: &RouteAdmission) -> String {
    match adm {
        RouteAdmission::Unreserved => "unreserved".to_owned(),
        RouteAdmission::Deferred { route } => format!("deferred:{route}"),
        RouteAdmission::Refused {
            route,
            ordinal,
            cause,
        } => format!("refused:{route}:{ordinal}:{}", fmt_cause(*cause)),
        RouteAdmission::Admitted {
            route,
            ordinal,
            placement,
        } => format!("admitted:{route}:{ordinal}:{}", fmt_placement(placement)),
        RouteAdmission::Parked {
            route,
            ordinal,
            placement,
        } => format!("parked:{route}:{ordinal}:{}", fmt_placement(placement)),
        RouteAdmission::Evicted {
            route,
            ordinal,
            placement,
            victim,
            victim_cause,
        } => format!(
            "evicted:{route}:{ordinal}:{}:{victim}:{}",
            fmt_placement(placement),
            fmt_cause(*victim_cause)
        ),
    }
}

fn eval_kernel_case(
    id: String,
    probe_frame: FrameSpec,
    unknown_rid: u32,
    routes: &[RouteDescriptor<2, 3>],
    ops: &[KernelOp],
) -> Result<DrtCase, String> {
    let mut input = format!(
        "kernel {id} {} {unknown_rid} {}",
        probe_frame.wire_token(),
        routes.len()
    );
    for r in routes {
        let _ = write!(input, " {}", fmt_route_token(r));
    }
    let _ = write!(input, " {}", ops.len());
    for op in ops {
        let _ = write!(input, " {}", op.wire_token());
    }

    let mut cfg = ValidatedStreamerConfig::<3, 6, 3, 2, 3>::new();
    let mut deployed_meta: Vec<(u32, Option<u32>)> = Vec::new();
    let mut add_results = Vec::with_capacity(routes.len());
    for desc in routes {
        let rid = desc.id;
        let filter_id = desc.payload.encoding_filter.as_ref().map(|f| f.filter);
        match cfg.add_route(desc.clone()) {
            Ok(()) => {
                if cfg.route(rid).is_none() {
                    return Err(format!("kernel {id}: route {rid} missing after add_route"));
                }
                deployed_meta.push((rid, filter_id));
                add_results.push("ok");
            }
            Err(e) => add_results.push(fmt_route_config_error(e)),
        }
    }

    let mut kernel = UStreamerKernel::new(cfg);
    let mut reverse = ReverseReservation::vacant();
    let mut op_results = Vec::with_capacity(ops.len());
    for op in ops {
        let res = match op {
            KernelOp::Ingest(frame, cap, wall) => {
                let c = frame
                    .to_carrier()
                    .map_err(|e| format!("kernel {id} ingest carrier: {e}"))?;
                let adm = kernel.ingest(&c, *cap, *wall);
                fmt_admission(&adm)
            }
            KernelOp::Forwarded(rid, ord) => match kernel.forwarded(*rid, *ord) {
                Ok(()) => "ok".to_owned(),
                Err(e) => fmt_route_error(e).to_owned(),
            },
            KernelOp::Discard(rid, ord, cause) => match kernel.discard(*rid, *ord, *cause) {
                Ok(()) => "ok".to_owned(),
                Err(e) => fmt_route_error(e).to_owned(),
            },
            KernelOp::Release(rid, ord) => match kernel.release(*rid, *ord) {
                Ok(()) => "ok".to_owned(),
                Err(e) => fmt_route_error(e).to_owned(),
            },
            KernelOp::Close(rid, cl) => match kernel.close(*rid, *cl) {
                Ok(latched) => format!("ok:{}", fmt_closure(latched)),
                Err(e) => fmt_route_error(e).to_owned(),
            },
            KernelOp::RevClaim(ord) => match reverse.claim(*ord) {
                Ok(()) => "ok".to_owned(),
                Err(ReservationError::Occupied) => "err:occupied".to_owned(),
                Err(ReservationError::NotOwner) => "err:not_owner".to_owned(),
            },
            KernelOp::RevRelease(ord) => match reverse.release(*ord) {
                Ok(()) => "ok".to_owned(),
                Err(ReservationError::NotOwner) => "err:not_owner".to_owned(),
                Err(ReservationError::Occupied) => "err:occupied".to_owned(),
            },
        };
        op_results.push(res);
    }

    let probe_carrier = probe_frame
        .to_carrier()
        .map_err(|e| format!("kernel {id} probe carrier: {e}"))?;
    let route_for = opt_u32_str(kernel.route_for(&probe_carrier));
    let unknown_missing = kernel.occupied(unknown_rid) == Err(RouteError::UnknownRoute)
        && kernel.has_internal_fault(unknown_rid) == Err(RouteError::UnknownRoute);

    let mut summaries = Vec::with_capacity(deployed_meta.len());
    for (rid, filter_id) in deployed_meta {
        let occ = kernel
            .occupied(rid)
            .map_err(|e| format!("kernel {id} occupied({rid}): {e}"))?;
        let aw = kernel
            .awaiting_release(rid)
            .map_err(|e| format!("kernel {id} awaiting({rid}): {e}"))?;
        let ret = kernel
            .retained(rid)
            .map_err(|e| format!("kernel {id} retained({rid}): {e}"))?;
        let gate = kernel
            .gate(rid)
            .map_err(|e| format!("kernel {id} gate({rid}): {e}"))?;
        let closure = kernel
            .closure(rid)
            .map_err(|e| format!("kernel {id} closure({rid}): {e}"))?;
        let flt = kernel
            .has_internal_fault(rid)
            .map_err(|e| format!("kernel {id} fault({rid}): {e}"))?;
        let losses = kernel
            .losses(rid)
            .map_err(|e| format!("kernel {id} losses({rid}): {e}"))?;
        let enc_cnt = match filter_id {
            Some(fid) => losses.count(ForwardError::EncodingDenied { filter: fid }),
            None => 0,
        };
        let fenc_cnt = losses.count(ForwardError::EncodingDenied {
            filter: FOREIGN_FILTER_ID,
        });
        summaries.push(format!(
            "{rid}@occ={occ}/aw={aw}/ret={ret}/gate={}/cl={}/flt={}/exp={}/clk={}/gat={}/ful={}/fld={}/enc={enc_cnt}/fenc={fenc_cnt}",
            gate_str(gate),
            fmt_opt_closure(closure),
            b_str(flt),
            losses.count(ForwardError::Expired),
            losses.count(ForwardError::ClockUnreadable),
            losses.count(ForwardError::Gated),
            losses.count(ForwardError::Full),
            losses.count(ForwardError::Failed {
                status: refusal_unknown()?,
            }),
        ));
    }

    let add_csv = if add_results.is_empty() {
        "-".to_owned()
    } else {
        add_results.join(",")
    };
    let op_csv = if op_results.is_empty() {
        "-".to_owned()
    } else {
        op_results.join(",")
    };
    let sum_csv = if summaries.is_empty() {
        "-".to_owned()
    } else {
        summaries.join(",")
    };

    let rust_verdict = format!(
        "kernel {id} {add_csv} {op_csv} {route_for} {} {} {} {} {sum_csv}",
        kernel.unreserved(),
        b_str(kernel.unreserved_has_overflowed()),
        opt_u64_str(reverse.owner()),
        b_str(unknown_missing),
    );
    Ok(DrtCase {
        id,
        input,
        rust_verdict,
    })
}

fn generate_kernel_cases(rng: &mut Rng) -> Result<Vec<DrtCase>, String> {
    let mut out = Vec::with_capacity(KERNEL_VECTORS);
    let mk_frame = |source: u64, ts_ms: u64, ttl_ms: u32, body: CarrierBody| FrameSpec {
        source,
        id_hi: ((ts_ms & MAX_TS_48) << 16) | 0x7000,
        id_lo: 2u64 << 62,
        ttl_ms,
        env_ok: true,
        extra_mask: 0,
        tok_len: 0,
        body,
        evidence: valid_evidence(0),
    };
    let std_limits = RouteLimits {
        max_payload: 64,
        max_token: 8,
        envelope_fields: 12,
    };

    // Boundary 0: All setup errors (RetentionExceedsCapacity, SparseMonitors, DuplicateId, DuplicateSource, CapacityExceedsStorage, RetentionExceedsStorage, DeploymentFull)
    let r_valid = |id: u32, source: u64, ret: usize, cap: usize, ov: OverflowStrategy| {
        make_route_desc(RouteSpec {
            id,
            source,
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            ingress_native: None,
            egress_native: None,
            loan_access: LoanAccess::Held,
            output_layout: 0,
            declared_native: None,
            encoding_filter: Some(EncodingFilter {
                filter: 6,
                accepted: [Some(1), None, None],
            }),
            limits: std_limits,
            queue: QueuePolicy {
                retention: ret,
                capacity: cap,
                overflow: ov,
            },
            monitors: [Some(7), Some(9)],
        })
    };
    out.push(eval_kernel_case(
        "kernel_000".to_owned(),
        mk_frame(2, 1_000, 0, CarrierBody::Absent),
        999,
        &[
            r_valid(1, 2, 2, 4, OverflowStrategy::Oldest),
            r_valid(2, 4, 4, 3, OverflowStrategy::Oldest), // RetentionExceedsCapacity
            make_route_desc(RouteSpec {
                id: 2,
                source: 4,
                ingress: CarrierLeg::Slot,
                egress: CarrierLeg::Slot,
                ingress_native: None,
                egress_native: None,
                loan_access: LoanAccess::Held,
                output_layout: 0,
                declared_native: None,
                encoding_filter: None,
                limits: std_limits,
                queue: QueuePolicy {
                    retention: 1,
                    capacity: 2,
                    overflow: OverflowStrategy::Newest,
                },
                monitors: [None, Some(7)],
            }), // SparseMonitors
            r_valid(1, 4, 1, 2, OverflowStrategy::Oldest), // DuplicateId
            r_valid(2, 2, 1, 2, OverflowStrategy::Oldest), // DuplicateSource
            r_valid(2, 4, 2, 7, OverflowStrategy::Oldest), // CapacityExceedsStorage (>6)
            r_valid(2, 4, 4, 6, OverflowStrategy::Oldest), // RetentionExceedsStorage (>3)
            r_valid(2, 4, 1, 3, OverflowStrategy::Newest),
            r_valid(3, 6, 1, 3, OverflowStrategy::Atomic),
            r_valid(4, 8, 1, 3, OverflowStrategy::Oldest), // DeploymentFull (>3)
        ],
        &[],
    )?);

    // Boundary 1: Oldest eviction with victim_cause = Expired, Clock, Full; plus release, forwarded, discard (ForeignCause + Ok), close latching first closure, ReverseReservation claim/occupied/not_owner/release, Unreserved counter
    out.push(eval_kernel_case(
        "kernel_001".to_owned(),
        mk_frame(2, 1_000, 50, CarrierBody::Absent),
        999,
        &[r_valid(1, 2, 1, 4, OverflowStrategy::Oldest)],
        &[
            KernelOp::Ingest(
                mk_frame(99, 1_000, 0, CarrierBody::Absent),
                QueueCapacity::Available,
                Some(1_000),
            ), // Unreserved (count=1)
            KernelOp::Ingest(
                mk_frame(2, 1_000, 50, CarrierBody::Absent),
                QueueCapacity::Full,
                Some(1_000),
            ), // Parked ord=0
            KernelOp::Ingest(
                mk_frame(2, 2_000, 50, CarrierBody::Absent),
                QueueCapacity::Full,
                Some(2_000),
            ), // Evicts ord=0 (expired at 2000 > 1050!), parks ord=1
            KernelOp::Ingest(
                mk_frame(2, 2_010, 0, CarrierBody::Absent),
                QueueCapacity::Full,
                None,
            ), // Evicts ord=1 (clock unreadable because ord=1 has ttl=50 and wall=None!), parks ord=2
            KernelOp::Release(1, 0),
            KernelOp::Release(1, 0), // NotAwaitingRelease (already released!)
            KernelOp::Discard(
                1,
                2,
                ForwardError::EncodingDenied {
                    filter: FOREIGN_FILTER_ID,
                },
            ), // ForeignCause
            KernelOp::Discard(1, 2, ForwardError::EncodingDenied { filter: 6 }), // Ok!
            KernelOp::Close(
                1,
                RouteClosure::Tripped {
                    monitor: 0,
                    condition: 99,
                },
            ), // UndeclaredClosure
            KernelOp::Close(
                1,
                RouteClosure::Tripped {
                    monitor: 0,
                    condition: 7,
                },
            ), // Latches tripped:0:7
            KernelOp::Close(1, RouteClosure::Disabled), // Keeps tripped:0:7!
            KernelOp::RevClaim(1),
            KernelOp::RevClaim(2),   // Occupied
            KernelOp::RevRelease(2), // NotOwner
            KernelOp::RevRelease(1), // Ok
        ],
    )?);

    // Boundary 2: Capacity exhaustion -> Deferred; Newest overflow -> Refused(Full); Forwarded frees slot & reservation
    out.push(eval_kernel_case(
        "kernel_002".to_owned(),
        mk_frame(88, 1_000, 0, CarrierBody::Absent),
        999,
        &[r_valid(1, 2, 1, 2, OverflowStrategy::Newest)],
        &[
            KernelOp::Ingest(
                mk_frame(2, 1_000, 0, CarrierBody::Absent),
                QueueCapacity::Leave,
                Some(1_000),
            ), // Deferred (Leave)
            KernelOp::Ingest(
                mk_frame(2, 1_000, 0, CarrierBody::Absent),
                QueueCapacity::Full,
                Some(1_000),
            ), // Parked ord=0 (occ=1, ret=1)
            KernelOp::Ingest(
                mk_frame(2, 1_000, 0, CarrierBody::Absent),
                QueueCapacity::Full,
                Some(1_000),
            ), // Refused(Full) ord=1 (occ=2, aw=1)
            KernelOp::Ingest(
                mk_frame(2, 1_000, 0, CarrierBody::Absent),
                QueueCapacity::Available,
                Some(1_000),
            ), // Deferred (occ==cap==2)
            KernelOp::Forwarded(1, 0), // Ok (occ=1, ret=0)
            KernelOp::Forwarded(1, 0), // NotLive
            KernelOp::Release(1, 1),   // Ok (occ=0, aw=0)
        ],
    )?);

    while out.len() < KERNEL_VECTORS {
        let idx = out.len();
        let n_routes = rng.range_usize(4) + 1;
        let mut routes = Vec::with_capacity(n_routes);
        let mut used_ids: Vec<u32> = Vec::new();
        let mut used_sources: Vec<u64> = Vec::new();
        let mut route_filters: Vec<(u32, Option<u32>)> = Vec::new();

        for r_i in 0..n_routes {
            let rid = if rng.range_u64(8) == 0 && !used_ids.is_empty() {
                used_ids.first().copied().unwrap_or(1)
            } else {
                u32::try_from(r_i + 1).unwrap_or(1)
            };
            let src = if rng.range_u64(8) == 0 && !used_sources.is_empty() {
                used_sources.first().copied().unwrap_or(2)
            } else {
                u64::try_from((r_i + 1) * 2).unwrap_or(2)
            };
            let (ret, cap) = match rng.range_u64(12) {
                0 => (3, 2),
                1 => (2, 7),
                2 => (4, 6),
                _ => {
                    let c = rng.range_usize(5) + 2; // 2..=6
                    let r = rng.range_usize(c.min(3) + 1); // 0..=min(c, 3)
                    (r, c)
                }
            };
            let filter_id = if rng.next_bool() {
                Some(u32::try_from(rng.range_u64(5) + 1).unwrap_or(1))
            } else {
                None
            };
            let enc_filter = filter_id.map(|fid| EncodingFilter {
                filter: fid,
                accepted: [Some(1), Some(2), None],
            });
            let monitors = match rng.range_u64(10) {
                0 => [None, Some(7)],
                1..=3 => [Some(7), None],
                4..=7 => [Some(7), Some(9)],
                _ => [None, None],
            };
            let declared_native = if rng.next_bool() {
                Some(NativeIdentity {
                    name: 100,
                    encoding: 1,
                    alignment: 8,
                })
            } else {
                None
            };
            let (ingress_native, egress_native) = if let Some(id) = declared_native {
                if rng.range_u64(4) == 0 {
                    (
                        Some(id),
                        Some(NativeIdentity {
                            alignment: 16,
                            ..id
                        }),
                    )
                } else {
                    (Some(id), Some(id))
                }
            } else {
                (None, None)
            };
            let desc = make_route_desc(RouteSpec {
                id: rid,
                source: src,
                ingress: rng.pick_leg(),
                egress: rng.pick_leg(),
                ingress_native,
                egress_native,
                loan_access: rng.pick_access(),
                output_layout: u32::try_from(rng.range_u64(3)).unwrap_or(0),
                declared_native,
                encoding_filter: enc_filter,
                limits: RouteLimits {
                    max_payload: if rng.next_bool() { 64 } else { 128 },
                    max_token: 16,
                    envelope_fields: if rng.next_bool() { 10 } else { 12 },
                },
                queue: QueuePolicy {
                    retention: ret,
                    capacity: cap,
                    overflow: rng.pick_overflow(),
                },
                monitors,
            });
            used_ids.push(rid);
            used_sources.push(src);
            route_filters.push((rid, filter_id));
            routes.push(desc);
        }

        let n_ops = rng.range_usize(10) + 2;
        let mut ops = Vec::with_capacity(n_ops);
        for _ in 0..n_ops {
            match rng.range_u64(10) {
                0..=4 => {
                    let src = match rng.range_u64(5) {
                        0 => 99, // Unreserved
                        1 => 2,
                        2 => 4,
                        3 => 6,
                        _ => 2,
                    };
                    let env_ok = rng.range_u64(5) != 0;
                    let f = rng.pick_frame(src, true, env_ok);
                    let created_ms = f.id_hi >> 16;
                    let wall = rng.pick_wall(created_ms, f.ttl_ms);
                    ops.push(KernelOp::Ingest(f, rng.pick_capacity(), wall));
                }
                5 => {
                    let rid = u32::try_from(rng.range_u64(4) + 1).unwrap_or(1);
                    let ord = rng.range_u64(5);
                    ops.push(KernelOp::Forwarded(rid, ord));
                }
                6 => {
                    let rid = u32::try_from(rng.range_u64(4) + 1).unwrap_or(1);
                    let ord = rng.range_u64(5);
                    let fid = route_filters
                        .iter()
                        .find(|(r, _)| *r == rid)
                        .and_then(|(_, f)| *f);
                    let cause = rng.pick_cause(fid)?;
                    ops.push(KernelOp::Discard(rid, ord, cause));
                }
                7 => {
                    let rid = u32::try_from(rng.range_u64(4) + 1).unwrap_or(1);
                    let ord = rng.range_u64(5);
                    ops.push(KernelOp::Release(rid, ord));
                }
                8 => {
                    let rid = u32::try_from(rng.range_u64(4) + 1).unwrap_or(1);
                    let cl = match rng.range_u64(4) {
                        0 => RouteClosure::Disabled,
                        1 => RouteClosure::Tripped {
                            monitor: 0,
                            condition: 7,
                        },
                        2 => RouteClosure::Tripped {
                            monitor: 1,
                            condition: 9,
                        },
                        _ => RouteClosure::Tripped {
                            monitor: 0,
                            condition: 42,
                        },
                    };
                    ops.push(KernelOp::Close(rid, cl));
                }
                _ => {
                    let ord = rng.range_u64(4);
                    if rng.next_bool() {
                        ops.push(KernelOp::RevClaim(ord));
                    } else {
                        ops.push(KernelOp::RevRelease(ord));
                    }
                }
            }
        }

        let probe_src = if rng.next_bool() { 2 } else { 77 };
        let probe_frame = mk_frame(probe_src, 1_000, 0, CarrierBody::Absent);
        out.push(eval_kernel_case(
            format!("kernel_{idx:03}"),
            probe_frame,
            999,
            &routes,
            &ops,
        )?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Category 6: `watchdog` (80 vectors)
// ---------------------------------------------------------------------------

enum WatchdogOp {
    Charge(usize),
    Rearm,
}

impl WatchdogOp {
    fn wire_token(&self) -> String {
        match self {
            WatchdogOp::Charge(idx) => format!("c:{idx}"),
            WatchdogOp::Rearm => "rearm".to_owned(),
        }
    }
}

fn eval_watchdog_case(id: String, budgets: [u32; 4], ops: &[WatchdogOp]) -> DrtCase {
    let [b0, b1, b2, b3] = budgets;
    let mut input = format!("watchdog {id} {b0} {b1} {b2} {b3} {}", ops.len());
    for op in ops {
        let _ = write!(input, " {}", op.wire_token());
    }
    let mut wd = WorkerWatchdog::new(budgets);
    let init_exh = wd.is_exhausted();
    let mut op_res = Vec::with_capacity(ops.len());
    for op in ops {
        match op {
            WatchdogOp::Charge(share) => {
                let s = match wd.charge(*share) {
                    Ok(()) => "ok",
                    Err(WatchdogError::BudgetSpent) => "budget_spent",
                    Err(WatchdogError::UnknownShare) => "unknown_share",
                };
                op_res.push(s.to_owned());
            }
            WatchdogOp::Rearm => {
                wd.rearm();
                op_res.push(format!("rearmed:{}", b_str(wd.is_exhausted())));
            }
        }
    }
    let op_csv = if op_res.is_empty() {
        "-".to_owned()
    } else {
        op_res.join(",")
    };
    let final_exh = wd.is_exhausted();
    let spent_csv = format!(
        "{},{},{},{},{}",
        opt_u32_str(wd.spent(0)),
        opt_u32_str(wd.spent(1)),
        opt_u32_str(wd.spent(2)),
        opt_u32_str(wd.spent(3)),
        opt_u32_str(wd.spent(4)),
    );
    let rust_verdict = format!(
        "watchdog {id} {} {op_csv} {} {spent_csv}",
        b_str(init_exh),
        b_str(final_exh),
    );
    DrtCase {
        id,
        input,
        rust_verdict,
    }
}

fn generate_watchdog_cases(rng: &mut Rng) -> Vec<DrtCase> {
    let mut out = Vec::with_capacity(WATCHDOG_VECTORS);

    // Boundary 0: all-zero budgets immediately exhausted, stays exhausted after rearm
    out.push(eval_watchdog_case(
        "watchdog_000".to_owned(),
        [0, 0, 0, 0],
        &[
            WatchdogOp::Charge(0),
            WatchdogOp::Charge(4),
            WatchdogOp::Rearm,
        ],
    ));

    // Boundary 1: exact exhaustion across all 4 shares, over-charge refusal, rearm, recharge
    out.push(eval_watchdog_case(
        "watchdog_001".to_owned(),
        [1, 1, 2, 0],
        &[
            WatchdogOp::Charge(0),
            WatchdogOp::Charge(0),
            WatchdogOp::Charge(1),
            WatchdogOp::Charge(2),
            WatchdogOp::Charge(2),
            WatchdogOp::Charge(3),
            WatchdogOp::Charge(5),
            WatchdogOp::Rearm,
            WatchdogOp::Charge(0),
        ],
    ));

    // Boundary 2: huge u32::MAX budget stays non-exhausted
    out.push(eval_watchdog_case(
        "watchdog_002".to_owned(),
        [u32::MAX, 0, 1, 0],
        &[
            WatchdogOp::Charge(0),
            WatchdogOp::Charge(2),
            WatchdogOp::Charge(2),
        ],
    ));

    while out.len() < WATCHDOG_VECTORS {
        let idx = out.len();
        let mut budgets = [0u32; 4];
        for slot in &mut budgets {
            *slot = match rng.range_u64(6) {
                0 => 0,
                1 => 1,
                2 => 2,
                3 => 3,
                4 => 4,
                _ => u32::try_from(rng.range_u64(8)).unwrap_or(1),
            };
        }
        let n_ops = rng.range_usize(12) + 1;
        let mut ops = Vec::with_capacity(n_ops);
        for _ in 0..n_ops {
            if rng.range_u64(8) == 0 {
                ops.push(WatchdogOp::Rearm);
            } else {
                let share = match rng.range_u64(6) {
                    0 => 0,
                    1 => 1,
                    2 => 2,
                    3 => 3,
                    4 => 4,
                    _ => 99,
                };
                ops.push(WatchdogOp::Charge(share));
            }
        }
        out.push(eval_watchdog_case(
            format!("watchdog_{idx:03}"),
            budgets,
            &ops,
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// Corpus assembly, Lean oracle invocation, comparison, and negative controls
// ---------------------------------------------------------------------------

/// Generate the full deterministic 660-vector DRT corpus and compute every Rust verdict.
///
/// # Errors
///
/// Returns an error if internal vector generation encounters an inconsistent state.
pub fn generate_corpus(seed: u64) -> Result<Vec<DrtCase>, String> {
    let mut rng = Rng::new(seed);
    let mut corpus = Vec::with_capacity(TOTAL_VECTORS);
    corpus.extend(generate_carrier_cases(&mut rng)?);
    corpus.extend(generate_route_cases(&mut rng)?);
    corpus.extend(generate_forwarding_cases(&mut rng)?);
    corpus.extend(generate_queue_cases(&mut rng)?);
    corpus.extend(generate_kernel_cases(&mut rng)?);
    corpus.extend(generate_watchdog_cases(&mut rng));
    if corpus.len() != TOTAL_VECTORS {
        return Err(format!(
            "internal DRT corpus count mismatch: expected {TOTAL_VECTORS}, got {}",
            corpus.len()
        ));
    }
    Ok(corpus)
}

/// Invoke the compiled Lean 4 `up-streamer-drt` binary on the given input lines.
///
/// # Errors
///
/// Returns an error if the oracle fails to spawn, exits non-zero, or returns a mismatched line count.
pub fn invoke_lean_oracle(oracle_bin: &Path, inputs: &[&str]) -> Result<Vec<String>, String> {
    let mut child = Command::new(oracle_bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn Lean oracle {}: {e}", oracle_bin.display()))?;

    {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "failed to open Lean oracle stdin".to_owned())?;
        for line in inputs {
            writeln!(stdin, "{line}")
                .map_err(|e| format!("failed writing vector to Lean oracle stdin: {e}"))?;
        }
    }

    let output = child
        .wait_with_output()
        .map_err(|e| format!("failed waiting on Lean oracle: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "Lean oracle {} exited with {}: {}",
            oracle_bin.display(),
            output.status,
            stderr.trim()
        ));
    }

    let stdout = String::from_utf8(output.stdout)
        .map_err(|e| format!("Lean oracle stdout was not valid UTF-8: {e}"))?;
    let lines: Vec<String> = stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(ToOwned::to_owned)
        .collect();

    if lines.len() != inputs.len() {
        return Err(format!(
            "Lean oracle verdict count mismatch: sent {}, received {}",
            inputs.len(),
            lines.len()
        ));
    }
    Ok(lines)
}

/// Compare Rust verdicts against Lean oracle verdicts line-for-line.
///
/// # Errors
///
/// Returns an error if `cases.len() != lean_verdicts.len()`.
pub fn compare_verdicts(cases: &[DrtCase], lean_verdicts: &[String]) -> Result<DrtReport, String> {
    if cases.len() != lean_verdicts.len() {
        return Err(format!(
            "verdict slice length mismatch: rust={}, lean={}",
            cases.len(),
            lean_verdicts.len()
        ));
    }
    let mut matched = 0usize;
    let mut divergences = Vec::new();
    for (index, (case, lean)) in cases.iter().zip(lean_verdicts.iter()).enumerate() {
        if case.rust_verdict == *lean {
            matched += 1;
        } else {
            divergences.push(Divergence {
                index,
                id: case.id.clone(),
                input: case.input.clone(),
                rust_verdict: case.rust_verdict.clone(),
                lean_verdict: lean.clone(),
            });
        }
    }
    Ok(DrtReport {
        total: cases.len(),
        matched,
        divergences,
    })
}

/// Negative-control self-check #1: mutate a single Rust verdict and verify `compare_verdicts`
/// catches the exact divergence instead of silently passing.
///
/// # Errors
///
/// Returns an error if the comparator fails to detect the injected mutation.
pub fn verify_comparator_negative_control(cases: &[DrtCase]) -> Result<(), String> {
    if cases.is_empty() {
        return Err("negative control requires non-empty corpus".to_owned());
    }
    let baseline: Vec<String> = cases.iter().map(|c| c.rust_verdict.clone()).collect();
    let mut mutated = baseline;
    let target_idx = cases.len() / 2;
    let target_slot = mutated
        .get_mut(target_idx)
        .ok_or_else(|| "negative control target index out of bounds".to_owned())?;
    target_slot.push_str(" MUTATED_VERDICT");

    let report = compare_verdicts(cases, &mutated)?;
    if report.divergences.len() != 1 {
        return Err(format!(
            "comparator negative control expected 1 divergence, got {}",
            report.divergences.len()
        ));
    }
    let div = report
        .divergences
        .first()
        .ok_or_else(|| "missing divergence entry".to_owned())?;
    if div.index != target_idx {
        return Err(format!(
            "comparator negative control reported index {}, expected {target_idx}",
            div.index
        ));
    }
    Ok(())
}

/// Negative-control self-check #2: feed 6 deliberately perturbed adversarial inputs (one per
/// category) to the LIVE Lean oracle vs unperturbed Rust evaluations and verify all 6 diverge,
/// proving the live Lean oracle actively computes spec verdicts rather than rubber-stamping.
///
/// # Errors
///
/// Returns an error if the live Lean oracle fails to diverge on any of the 6 perturbed probes.
pub fn verify_live_oracle_negative_controls(oracle_bin: &Path) -> Result<usize, String> {
    let v7 = ((1_000u64 << 16) | 0x7000, 2u64 << 62);
    let v4 = ((1_000u64 << 16) | 0x4000, 2u64 << 62);
    let good_frame = FrameSpec {
        source: 2,
        id_hi: v7.0,
        id_lo: v7.1,
        ttl_ms: 50,
        env_ok: true,
        extra_mask: 0,
        tok_len: 0,
        body: CarrierBody::Absent,
        evidence: valid_evidence(0),
    };
    let bad_v4_frame = FrameSpec {
        id_hi: v4.0,
        id_lo: v4.1,
        ..good_frame
    };

    // 1. carrier: valid UUIDv7 in Rust vs non-v7 UUIDv4 in Lean.
    let c_carrier = eval_carrier_case(
        "neg_carrier".to_owned(),
        2,
        good_frame,
        Some(1_000),
        CarrierLeg::Slot,
        LoanAccess::Held,
        0,
    )?;
    let bad_carrier = format!(
        "carrier neg_carrier 2 {} 1000 1 0 0",
        bad_v4_frame.wire_token()
    );

    // 2. route: Open gate in Rust vs Closed gate in Lean.
    let route_desc = make_route_desc(RouteSpec {
        id: 1,
        source: 2,
        ingress: CarrierLeg::Slot,
        egress: CarrierLeg::Slot,
        ingress_native: None,
        egress_native: None,
        loan_access: LoanAccess::Held,
        output_layout: 0,
        declared_native: None,
        encoding_filter: None,
        limits: RouteLimits {
            max_payload: 64,
            max_token: 8,
            envelope_fields: 12,
        },
        queue: QueuePolicy {
            retention: 1,
            capacity: 2,
            overflow: OverflowStrategy::Newest,
        },
        monitors: [None, None],
    });
    let c_route = eval_route_case(
        "neg_route".to_owned(),
        route_desc.clone(),
        good_frame,
        RouteGate::Open,
        Some(1_000),
        1,
        RouteClosure::Disabled,
    )?;
    let bad_route = format!(
        "route neg_route {} {} 1 1000 1 disabled",
        fmt_route_token(&route_desc),
        good_frame.wire_token()
    );

    // 3. forwarding: fuel=1 (Retain) in Rust vs fuel=0 (Discard Failed) in Lean.
    let unavail = refusal_or_unknown(UCode::Unavailable)?;
    let unavail_bit = 1u32 << ucode_num(UCode::Unavailable);
    let c_forwarding = eval_forwarding_case(
        "neg_forwarding".to_owned(),
        &ForwardingParams {
            route_id: 1,
            egress: CarrierLeg::Slot,
            filter: None,
            transient_mask: unavail_bit,
            eligible_mask: unavail_bit,
            report: ForwardReport::AckLost,
            status: unavail,
            has_room: true,
            fuel: 1,
            gate: RouteGate::Open,
            wall: Some(1_000),
            frame: good_frame,
            ordinal: 0,
            attempt_num: 0,
            query_cause: ForwardError::Expired,
            losses: vec![],
        },
    )?;
    let bad_forwarding = format!(
        "forwarding neg_forwarding 1 1 - {unavail_bit} {unavail_bit} ack_lost 14 1 0 0 1000 {} 0 0 expired 0",
        good_frame.wire_token()
    );

    // 4. queue: retention=2 (Ok) in Rust vs retention=5 (RetentionExceedsStorage) in Lean.
    let c_queue = eval_queue_case("neg_queue".to_owned(), 2, 0, Some(1_000), &[])?;
    let bad_queue = "queue neg_queue 5 0 1000 0".to_owned();

    // 5. kernel: reserved source=2 (Admitted, unreserved=0) in Rust vs unreserved source=99 (Unreserved, unreserved=1) in Lean.
    let c_kernel = eval_kernel_case(
        "neg_kernel".to_owned(),
        good_frame,
        999,
        std::slice::from_ref(&route_desc),
        &[KernelOp::Ingest(
            good_frame,
            QueueCapacity::Available,
            Some(1_000),
        )],
    )?;
    let unres_frame = FrameSpec {
        source: 99,
        ttl_ms: 50,
        ..good_frame
    };
    let bad_kernel = format!(
        "kernel neg_kernel {} 999 1 {} 1 in;{};2;1000",
        good_frame.wire_token(),
        fmt_route_token(&route_desc),
        unres_frame.wire_token(),
    );

    // 6. watchdog: budget [1,0,0,0] (initExh=0, charge(0)=ok) in Rust vs [0,0,0,0] (initExh=1, charge(0)=budget_spent) in Lean.
    let c_watchdog = eval_watchdog_case(
        "neg_watchdog".to_owned(),
        [1, 0, 0, 0],
        &[WatchdogOp::Charge(0)],
    );
    let bad_watchdog = "watchdog neg_watchdog 0 0 0 0 1 c:0".to_owned();

    let rust_cases = [
        c_carrier,
        c_route,
        c_forwarding,
        c_queue,
        c_kernel,
        c_watchdog,
    ];
    let perturbed = [
        bad_carrier.as_str(),
        bad_route.as_str(),
        bad_forwarding.as_str(),
        bad_queue.as_str(),
        bad_kernel.as_str(),
        bad_watchdog.as_str(),
    ];
    let lean_out = invoke_lean_oracle(oracle_bin, &perturbed)?;
    let report = compare_verdicts(&rust_cases, &lean_out)?;
    if report.divergences.len() != rust_cases.len() {
        return Err(format!(
            "live oracle negative control expected {}/{} divergences, got {}",
            rust_cases.len(),
            rust_cases.len(),
            report.divergences.len()
        ));
    }
    Ok(report.divergences.len())
}

/// Resolve the default path to the compiled Lean oracle binary (`proofs/.lake/build/bin/up-streamer-drt`).
#[must_use]
pub fn default_oracle_path() -> PathBuf {
    if let Ok(from_env) = std::env::var("UP_STREAMER_DRT_BIN") {
        let trimmed = from_env.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../proofs/.lake/build/bin/up-streamer-drt")
}

/// Run the full 660-vector Rust-vs-Lean DRT cross-check plus both negative-control self-checks.
///
/// # Errors
///
/// Returns a detailed diagnostic error on any divergence, oracle error, or failed negative control.
pub fn run_full_drt(oracle_bin: &Path, seed: u64) -> Result<(DrtReport, usize), String> {
    let corpus = generate_corpus(seed)?;
    verify_comparator_negative_control(&corpus)?;
    let inputs: Vec<&str> = corpus.iter().map(|c| c.input.as_str()).collect();
    let lean_verdicts = invoke_lean_oracle(oracle_bin, &inputs)?;
    let report = compare_verdicts(&corpus, &lean_verdicts)?;
    if !report.divergences.is_empty() {
        let mut msg = format!(
            "DRT FAILED: {}/{} vectors diverged against Lean oracle {}",
            report.divergences.len(),
            report.total,
            oracle_bin.display()
        );
        for d in report.divergences.iter().take(5) {
            let _ = write!(
                msg,
                "\n  [{}] id={}\n    input: {}\n    rust : {}\n    lean : {}",
                d.index, d.id, d.input, d.rust_verdict, d.lean_verdict
            );
        }
        return Err(msg);
    }
    let live_neg = verify_live_oracle_negative_controls(oracle_bin)?;
    Ok((report, live_neg))
}
