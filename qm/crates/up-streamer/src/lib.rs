// SPDX-License-Identifier: Apache-2.0

//! Runnable QM streamer engine driving [`up_streamer_core::UStreamerKernel`]
//! over opaque binary IPC frames (`LOCAL_IPC_ONLY`) and transport-agnostic
//! [`up_core::UAttributes`] carriers.
//!
//! > `PRODUCTION = NO-GO` · `SILICON_QUALIFICATION = NO-GO` · `ASIL-B = NO-GO`
//! > `QEMU_EMULATED_ONLY` · `PRODUCT_QUALIFICATION_PASS = false`
//!
//! Scope and honesty boundary:
//! - This crate is an ISO 26262 Quality Management (`qm/`) Rust Edition 2024 `std`
//!   adapter outside formal Aeneas/Lean extraction (`UNPROVED_IN_AENEAS`). It makes
//!   no safety, SHM, network-delivery, E2E-protection, or zero-copy claim.
//! - The Unix IPC path ([`StreamerEngine::process_frame`] and
//!   [`StreamerEngine::pump_stream`]) describes each ingress [`wire_frame::IpcFrame`]
//!   to [`UStreamerKernel`] as a `Serialized` carrier on a `Bytes -> Bytes` route
//!   with 1 slot, 0 retention, and 0 retries. Wire metadata and payload bytes are
//!   never decoded or mutated. Envelope validity (`EnvelopeCheck::Valid`,
//!   `fields = 6`), synthetic UUIDv7 IDs anchored at `CREATED_BASE_MS`, and
//!   sender-declared `age_ms` (forwarded unchanged without reading a host wall
//!   clock) are nominal local-IPC inputs, not verified transport evidence.
//! - The transport-agnostic path ([`AttributesCarrierInput`] and
//!   [`StreamerEngine::forward_with_attributes`]) drives the same
//!   [`UStreamerKernel`] admission and custody lifecycle from real
//!   [`up_core::UAttributes`] / [`up_core::UAttributesRef`] headers (real UUIDv7
//!   creation timestamps evaluated against caller-supplied `now_ms`, real `ttl`,
//!   `encoding`, `token` length, explicit `Option<&[u8]>` payload presence, and
//!   fail-closed `validate(payload_bytes.is_some())` -> [`EnvelopeCheck`]) and
//!   invokes a caller-supplied egress sink closure with unchanged opaque
//!   `metadata_bytes` (`&[u8]`) and `payload_bytes` (`Option<&[u8]>`) without
//!   linking any transport or wire codec crate.
//! - On kernel admission, egress transmission runs before calling
//!   [`UStreamerKernel::forwarded`]. On a local `UnixStream`, `UnixStream::flush`
//!   is a no-op, so `forwarded` records only that the local OS kernel accepted
//!   the frame into the socket send buffer — not remote peer receipt or
//!   end-to-end acknowledgement. Any egress failure retires the egress stream,
//!   discards the occurrence with uncertain exposure (`ForwardReport::AckLost`),
//!   and releases its slot once.

#![forbid(unsafe_code)]

pub mod wire_frame;

use std::error::Error;
use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use up_core::{RefusalCode, UAttributes, UAttributesRef, UUID};
use up_streamer_core::{
    CarrierBody, CarrierHeader, CarrierLeg, CarrierPlacement, ConversionEvidence, CoverageChange,
    EgressDecoding, EncodingFilter, EnvelopeCheck, FailedSubmit, ForwardAttempt,
    ForwardDisposition, ForwardError, ForwardReport, ForwardRoute, LoanAccess, MetadataEvidence,
    MetadataReuse, MetadataSource, OpaqueCarrier, OverflowStrategy, PayloadPolicy, ProtectionClaim,
    QueueCapacity, QueuePolicy, RetryCodes, RetryPolicy, RouteAdmission, RouteConfigError,
    RouteDescriptor, RouteError, RouteLimits, RoutePath, UStreamerKernel, ValidatedStreamerConfig,
    failure_disposition,
};
use wire_frame::{
    FrameError, IngressFrame, IpcFrame, IpcFrameHeader, MAX_IPC_PAYLOAD_BYTES,
    read_frame_with_limit, validate_frame_limits, write_frame,
};

/// Static route identifier configured for the single exact-source IPC route.
pub const ROUTE_ID: u32 = 1;

/// Encoding filter identifier bound to [`ROUTE_ID`].
pub const ENCODING_FILTER_ID: u32 = 1;

/// Agreed opaque metadata layout identifier shared by ingress and egress IPC legs.
pub const IPC_METADATA_LAYOUT: u32 = 0;

/// Default maximum payload byte length admitted by the route.
pub const DEFAULT_MAX_PAYLOAD: u64 = 65_536;

/// Header field count described to `up-streamer-core` for local IPC frames (within `5..=12`).
pub const DEFAULT_HEADER_FIELDS: u8 = 6;

/// Maximum header field count accepted by the route envelope (`up_core::UAttributes`
/// carries 5 base fields plus up to 7 optional fields).
pub const MAX_HEADER_FIELDS: u8 = 12;

/// Deterministic UUIDv7 creation anchor (milliseconds) used to evaluate
/// sender-declared `age_ms` against `ttl_ms` without reading the host wall clock.
const CREATED_BASE_MS: u64 = 1_000;

/// Exact-source route configuration for a single-route IPC streamer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamerConfig {
    /// Exact reserved source address key routed from ingress to egress.
    pub source_key: u64,
    /// Sole serialized encoding identifier admitted by the kernel filter.
    pub allowed_encoding: u16,
    /// Maximum serialized payload byte length admitted by the kernel (must be
    /// `<= wire_frame::MAX_IPC_PAYLOAD_BYTES`).
    pub max_payload: u64,
}

/// Telemetry counters observed across frames processed by [`StreamerEngine`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamerStats {
    /// Total frames read from ingress.
    pub frames_read: u64,
    /// Frames admitted by the kernel, accepted by `write_frame` (`write_all` +
    /// `flush` into the local writer/socket send buffer), and settled via `forwarded`.
    pub frames_forwarded: u64,
    /// Total wire bytes written and flushed to egress for forwarded frames.
    pub bytes_forwarded: u64,
    /// Frames refused by the kernel on the configured route (zero egress bytes written).
    pub frames_refused_kernel: u64,
    /// Frames whose source matched no configured route (zero egress bytes written).
    pub frames_unreserved: u64,
    /// Frames deferred by the kernel due to route capacity (zero egress bytes written).
    pub frames_deferred: u64,
    /// Admitted frames whose egress write or flush failed (never marked `forwarded`).
    pub egress_failures: u64,
    /// Admitted frames settled as uncertain exposure (`ForwardReport::AckLost`).
    pub uncertain_exposures: u64,
}

/// Outcome of processing one ingress [`IpcFrame`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameOutcome {
    /// Admitted by the kernel, written+flushed into the egress writer, and settled via `forwarded`.
    Forwarded {
        /// Route identifier.
        route: u32,
        /// Settled occurrence ordinal.
        ordinal: u64,
        /// Wire bytes written to egress.
        bytes_written: usize,
        /// Attempt plan generated by `up-streamer-core`.
        attempt: ForwardAttempt,
        /// Checked egress placement from `up-streamer-core`.
        placement: CarrierPlacement,
    },
    /// Refused by the kernel on `route` (zero bytes written; ordinal released once).
    Refused {
        /// Route identifier.
        route: u32,
        /// Released occurrence ordinal.
        ordinal: u64,
        /// Selected refusal cause.
        cause: ForwardError,
    },
    /// No route reserved the frame's source key (zero bytes written).
    Unreserved,
    /// Route had no free capacity (zero bytes written).
    Deferred {
        /// Route identifier.
        route: u32,
    },
}

/// Transport-agnostic ingress carrier input paired with opaque metadata and
/// optional payload byte slices for [`StreamerEngine::forward_with_attributes`].
///
/// Unlike [`wire_frame::IpcFrame`], this input carries a real message [`UUID`],
/// a checked-use [`EnvelopeCheck`], credential token length, an explicit
/// [`CarrierBody`] (`Absent`, `Serialized`, or `Loaned`), and the caller's
/// wall-clock sample (`now_ms`) rather than synthetic timestamps or hard-coded
/// envelope validity.
///
/// Payload presence is preserved independently of byte length via
/// `payload_bytes: Option<&[u8]>`: `None` represents an absent payload
/// (`CarrierBody::Absent`), whereas `Some(&[])` represents a present empty
/// payload (`CarrierBody::Serialized { encoding, length: 0 }`).
///
/// The calling binding is responsible for mapping the complete ingress source
/// URI to the exact reserved `source_key` and supplying opaque `metadata_bytes`
/// that both ingress and egress legs decode identically (the adapter assumes
/// metadata reuse with no protection claim). [`fmt::Debug`] redacts raw
/// `metadata_bytes` and `payload_bytes` contents to byte lengths so credential
/// tokens and opaque payloads are not printed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct AttributesCarrierInput<'a> {
    /// Exact reserved-address key of the ingress source.
    pub source_key: u64,
    /// Real message identifier (must be an RFC 9562 uProtocol UUIDv7).
    pub id: UUID,
    /// Time to live in milliseconds (`0` disables expiry).
    pub ttl_ms: u32,
    /// Checked-use envelope validation outcome.
    pub envelope: EnvelopeCheck,
    /// Header field count described to `up-streamer-core` (`5..=12`).
    pub fields: u8,
    /// Credential token length in bytes.
    pub token_length: u32,
    /// Opaque payload descriptor (`Absent`, `Serialized`, or `Loaned`).
    pub body: CarrierBody,
    /// Caller wall-clock sample in Unix milliseconds (`None` if clock is unreadable).
    pub now_ms: Option<u64>,
    /// Opaque ingress metadata bytes forwarded unchanged on admission.
    pub metadata_bytes: &'a [u8],
    /// Optional opaque ingress payload bytes forwarded unchanged on admission
    /// (`None` = absent payload, `Some(&[])` = present empty payload).
    pub payload_bytes: Option<&'a [u8]>,
    /// Encoding declared by the source `UAttributes` header (retained privately
    /// so `forward_with_attributes` rejects mismatched serialized body overrides).
    attribute_encoding: Option<u16>,
}

impl fmt::Debug for AttributesCarrierInput<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AttributesCarrierInput")
            .field("source_key", &self.source_key)
            .field("id", &self.id)
            .field("ttl_ms", &self.ttl_ms)
            .field("envelope", &self.envelope)
            .field("fields", &self.fields)
            .field("token_length", &self.token_length)
            .field("body", &self.body)
            .field("now_ms", &self.now_ms)
            .field("metadata_bytes_len", &self.metadata_bytes.len())
            .field("payload_bytes_len", &self.payload_bytes.map(<[u8]>::len))
            .finish()
    }
}

impl<'a> AttributesCarrierInput<'a> {
    /// Build an [`AttributesCarrierInput`] directly from owned
    /// [`up_core::UAttributes`], validating the header via
    /// [`UAttributes::validate`] using `payload_bytes.is_some()` rather than
    /// assuming [`EnvelopeCheck::Valid`].
    ///
    /// Extracts real `id`, `ttl`, `encoding`, `token` length, and header field
    /// count from `attributes`. Absent or non-UUIDv7 message identifiers are
    /// preserved as invalid so kernel carrier construction fails closed with
    /// zero egress invocations.
    #[must_use]
    pub fn from_attributes<const TOKEN_CAP: usize, const TRACE_CAP: usize>(
        source_key: u64,
        attributes: &UAttributes<TOKEN_CAP, TRACE_CAP>,
        now_ms: u64,
        metadata_bytes: &'a [u8],
        payload_bytes: Option<&'a [u8]>,
    ) -> Self {
        Self::from_attributes_ref(
            source_key,
            &attributes.as_attributes_ref(),
            Some(now_ms),
            metadata_bytes,
            payload_bytes,
        )
    }

    /// Build an [`AttributesCarrierInput`] from a borrowed
    /// [`up_core::UAttributesRef`] with an optional wall-clock sample (`None`
    /// indicates an unreadable clock).
    ///
    /// Validates `attributes` with [`UAttributesRef::validate`] using
    /// `has_payload = payload_bytes.is_some()` (keeping `None` absent payloads
    /// distinct from `Some(&[])` present empty payloads) and maps any
    /// validation error to [`EnvelopeCheck::Invalid`].
    ///
    /// Derives [`CarrierBody`] from `(payload_bytes, attributes.encoding)`:
    /// - `(None, None)` -> [`CarrierBody::Absent`] (valid if `validate(false)` passes).
    /// - `(Some(bytes), Some(enc))` -> [`CarrierBody::Serialized`] with `encoding: enc.0`
    ///   and `length: bytes.len()` (including `Some(&[])` -> `length: 0`).
    /// - `(None, Some(_))` -> [`CarrierBody::Absent`] with [`EnvelopeCheck::Invalid`].
    /// - `(Some(bytes), None)` -> [`CarrierBody::Serialized`] (`encoding: 0`,
    ///   `length: bytes.len()`) with [`EnvelopeCheck::Invalid`].
    #[must_use]
    pub fn from_attributes_ref(
        source_key: u64,
        attributes: &UAttributesRef<'_>,
        now_ms: Option<u64>,
        metadata_bytes: &'a [u8],
        payload_bytes: Option<&'a [u8]>,
    ) -> Self {
        let has_payload = payload_bytes.is_some();
        let (token_length, token_len_fits) = match attributes.expose_token() {
            Some(token) => match u32::try_from(token.len()) {
                Ok(len) => (len, true),
                Err(_) => (u32::MAX, false),
            },
            None => (0, true),
        };
        let envelope = if token_len_fits && attributes.validate(has_payload).is_ok() {
            EnvelopeCheck::Valid
        } else {
            EnvelopeCheck::Invalid
        };
        let body = match (payload_bytes, attributes.encoding) {
            (None, None | Some(_)) => CarrierBody::Absent,
            (Some(bytes), Some(encoding)) => CarrierBody::Serialized {
                encoding: encoding.0,
                length: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            },
            (Some(bytes), None) => CarrierBody::Serialized {
                encoding: 0,
                length: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
            },
        };

        Self {
            source_key,
            id: attributes.id.unwrap_or(UUID::NIL),
            ttl_ms: attributes.ttl,
            envelope,
            fields: count_header_fields(attributes),
            token_length,
            body,
            now_ms,
            metadata_bytes,
            payload_bytes,
            attribute_encoding: attributes.encoding.map(|encoding| encoding.0),
        }
    }

    /// Override the wall-clock sample (`None` signals an unreadable clock).
    #[must_use]
    pub const fn with_wall_clock(mut self, now_ms: Option<u64>) -> Self {
        self.now_ms = now_ms;
        self
    }

    /// Override the opaque [`CarrierBody`] descriptor (for example, to submit a
    /// [`CarrierBody::Loaned`] payload description against a serialized route).
    ///
    /// [`StreamerEngine::forward_with_attributes`] rejects overrides that
    /// contradict `payload_bytes` presence/length or substitute a serialized
    /// encoding different from the source attributes' declared encoding.
    #[must_use]
    pub const fn with_body(mut self, body: CarrierBody) -> Self {
        self.body = body;
        self
    }
}

/// Count the uProtocol header fields carried by `attributes` (`5..=12`).
const fn count_header_fields(attributes: &UAttributesRef<'_>) -> u8 {
    let mut fields: u8 = 5;
    if attributes.sink.is_some() {
        fields = fields.saturating_add(1);
    }
    if attributes.permission_level.is_some() {
        fields = fields.saturating_add(1);
    }
    if attributes.token.is_some() {
        fields = fields.saturating_add(1);
    }
    if attributes.request_id.is_some() {
        fields = fields.saturating_add(1);
    }
    if attributes.commstatus.is_some() {
        fields = fields.saturating_add(1);
    }
    if attributes.traceparent.is_some() {
        fields = fields.saturating_add(1);
    }
    if attributes.encoding.is_some() {
        fields = fields.saturating_add(1);
    }
    fields
}

/// Errors produced by [`StreamerEngine::forward_with_attributes`].
#[derive(Debug)]
pub enum ForwardSinkError<E> {
    /// Engine, carrier, or kernel error unrelated to the caller's egress sink.
    Streamer(StreamerError),
    /// Caller-supplied egress sink returned an error after kernel admission; the
    /// egress stream was retired, the occurrence was discarded with uncertain
    /// exposure (`ForwardReport::AckLost`), its ordinal was released once, and
    /// [`UStreamerKernel::forwarded`] was never called.
    Egress {
        /// Route identifier.
        route: u32,
        /// Discarded and released occurrence ordinal.
        ordinal: u64,
        /// Transport report recording uncertain exposure.
        report: ForwardReport,
        /// Kernel failure cause recorded in loss counters.
        cause: ForwardError,
        /// Underlying error returned by the caller-supplied egress sink.
        error: E,
    },
}

impl<E: fmt::Display> fmt::Display for ForwardSinkError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Streamer(err) => fmt::Display::fmt(err, f),
            Self::Egress {
                route,
                ordinal,
                report,
                cause,
                error,
            } => write!(
                f,
                "egress sink failed on route {route} ordinal {ordinal} ({report:?}, {cause}): {error}"
            ),
        }
    }
}

impl<E: Error + 'static> Error for ForwardSinkError<E> {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Streamer(err) => Some(err),
            Self::Egress { error, .. } => Some(error),
        }
    }
}

impl<E> From<StreamerError> for ForwardSinkError<E> {
    fn from(err: StreamerError) -> Self {
        Self::Streamer(err)
    }
}

/// Errors produced by [`StreamerEngine`].
#[derive(Debug)]
pub enum StreamerError {
    /// Route configuration was rejected by `up-streamer-core`.
    RouteConfig(RouteConfigError),
    /// Configured `max_payload` exceeds the hard IPC framing cap [`MAX_IPC_PAYLOAD_BYTES`].
    MaxPayloadExceedsIpcCap {
        /// Requested route payload limit.
        requested: u64,
        /// Hard IPC framing cap.
        max: usize,
    },
    /// Kernel ordinal or route transition failed unexpectedly.
    RouteState(RouteError),
    /// Derived carrier description failed `OpaqueCarrier::new`.
    MalformedCarrier(ForwardError),
    /// Reading, framing, or pre-admission limit validation of an ingress frame failed.
    IngressFrame(FrameError),
    /// Kernel returned an unexpected placement for a `Bytes -> Bytes` IPC route.
    UnexpectedPlacement(CarrierPlacement),
    /// Egress write or flush failed after admission; egress stream was retired and
    /// the ordinal was discarded and released (never marked `forwarded`).
    EgressWrite {
        /// Route identifier.
        route: u32,
        /// Discarded and released occurrence ordinal.
        ordinal: u64,
        /// Transport report recording uncertain exposure.
        report: ForwardReport,
        /// Kernel failure cause recorded in loss counters.
        cause: ForwardError,
        /// Underlying I/O error.
        source: FrameError,
    },
    /// Subsequent frame processing was attempted after an earlier egress write/flush
    /// failure retired the potentially partially written egress stream.
    EgressRetired,
    /// Unexpected internal invariant violation.
    InternalInvariant(&'static str),
}

impl fmt::Display for StreamerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RouteConfig(err) => write!(f, "route configuration error: {err}"),
            Self::MaxPayloadExceedsIpcCap { requested, max } => {
                write!(
                    f,
                    "configured max_payload {requested} exceeds IPC cap {max}"
                )
            }
            Self::RouteState(err) => write!(f, "kernel route state error: {err}"),
            Self::MalformedCarrier(err) => write!(f, "malformed carrier description: {err}"),
            Self::IngressFrame(err) => write!(f, "ingress frame error: {err}"),
            Self::UnexpectedPlacement(placement) => {
                write!(f, "unexpected egress placement: {placement:?}")
            }
            Self::EgressWrite {
                route,
                ordinal,
                report,
                cause,
                source,
            } => write!(
                f,
                "egress write failed on route {route} ordinal {ordinal} ({report:?}, {cause}): {source}"
            ),
            Self::EgressRetired => {
                f.write_str("egress stream retired after prior write or flush failure")
            }
            Self::InternalInvariant(msg) => write!(f, "streamer internal invariant failed: {msg}"),
        }
    }
}

impl Error for StreamerError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::RouteConfig(err) => Some(err),
            Self::RouteState(err) => Some(err),
            Self::MalformedCarrier(err) => Some(err),
            Self::IngressFrame(err) => Some(err),
            Self::EgressWrite { source, .. } => Some(source),
            Self::MaxPayloadExceedsIpcCap { .. }
            | Self::UnexpectedPlacement(_)
            | Self::EgressRetired
            | Self::InternalInvariant(_) => None,
        }
    }
}

impl From<RouteConfigError> for StreamerError {
    fn from(err: RouteConfigError) -> Self {
        Self::RouteConfig(err)
    }
}

impl From<RouteError> for StreamerError {
    fn from(err: RouteError) -> Self {
        Self::RouteState(err)
    }
}

/// Stateful synchronous QM streamer engine wrapping one single-route, single-slot,
/// zero-retention [`UStreamerKernel`].
#[derive(Debug)]
pub struct StreamerEngine {
    kernel: UStreamerKernel<1, 1, 0, 0, 1>,
    route: ForwardRoute<0, 1>,
    max_payload: usize,
    next_seq: u64,
    egress_retired: bool,
    stats: StreamerStats,
}

impl StreamerEngine {
    /// Validate `config` and construct an active [`UStreamerKernel`] with a
    /// zero-byte token limit.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::MaxPayloadExceedsIpcCap`] if `config.max_payload`
    /// exceeds [`MAX_IPC_PAYLOAD_BYTES`], or [`StreamerError::RouteConfig`] if
    /// `up-streamer-core` rejects the route descriptor.
    pub fn new(config: StreamerConfig) -> Result<Self, StreamerError> {
        Self::with_max_token(config, 0)
    }

    /// Validate `config` and construct an active [`UStreamerKernel`] allowing
    /// credential tokens up to `max_token` bytes.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::MaxPayloadExceedsIpcCap`] if `config.max_payload`
    /// exceeds [`MAX_IPC_PAYLOAD_BYTES`], or [`StreamerError::RouteConfig`] if
    /// `up-streamer-core` rejects the route descriptor.
    pub fn with_max_token(config: StreamerConfig, max_token: u32) -> Result<Self, StreamerError> {
        let ipc_cap_u64 = u64::try_from(MAX_IPC_PAYLOAD_BYTES).unwrap_or(u64::MAX);
        if config.max_payload > ipc_cap_u64 {
            return Err(StreamerError::MaxPayloadExceedsIpcCap {
                requested: config.max_payload,
                max: MAX_IPC_PAYLOAD_BYTES,
            });
        }
        let max_payload = usize::try_from(config.max_payload).map_err(|_| {
            StreamerError::MaxPayloadExceedsIpcCap {
                requested: config.max_payload,
                max: MAX_IPC_PAYLOAD_BYTES,
            }
        })?;

        let mut validated = ValidatedStreamerConfig::<1, 1, 0, 0, 1>::new();
        validated.add_route(RouteDescriptor {
            id: ROUTE_ID,
            source: config.source_key,
            path: RoutePath {
                ingress: CarrierLeg::Bytes,
                egress: CarrierLeg::Bytes,
                loan_access: LoanAccess::Invalid,
                output_layout: IPC_METADATA_LAYOUT,
            },
            payload: PayloadPolicy {
                representation: None,
                encoding_filter: Some(EncodingFilter {
                    filter: ENCODING_FILTER_ID,
                    accepted: [Some(config.allowed_encoding)],
                }),
            },
            limits: RouteLimits {
                max_payload: config.max_payload,
                max_token,
                envelope_fields: MAX_HEADER_FIELDS,
            },
            retry: RetryPolicy {
                retries: 0,
                transient: RetryCodes::new(),
                eligible: RetryCodes::new(),
            },
            queue: QueuePolicy {
                retention: 0,
                capacity: 1,
                overflow: OverflowStrategy::Newest,
            },
            monitors: [],
        })?;

        let route = validated
            .route(ROUTE_ID)
            .cloned()
            .ok_or(StreamerError::InternalInvariant(
                "configured route missing from validated deployment",
            ))?;
        let kernel = UStreamerKernel::new(validated);

        Ok(Self {
            kernel,
            route,
            max_payload,
            next_seq: 0,
            egress_retired: false,
            stats: StreamerStats::default(),
        })
    }

    /// Borrow the underlying [`UStreamerKernel`] for inspection or telemetry.
    #[must_use]
    pub const fn kernel(&self) -> &UStreamerKernel<1, 1, 0, 0, 1> {
        &self.kernel
    }

    /// Current cumulative streamer statistics.
    #[must_use]
    pub const fn stats(&self) -> StreamerStats {
        self.stats
    }

    /// Whether the egress stream has been retired after a write or flush failure.
    #[must_use]
    pub const fn is_egress_retired(&self) -> bool {
        self.egress_retired
    }

    /// Derive an opaque [`OpaqueCarrier`] and evaluation timestamp from an
    /// ingress header without inspecting metadata or payload bytes.
    fn derive_carrier(
        &mut self,
        header: &IpcFrameHeader,
    ) -> Result<(OpaqueCarrier, u64), StreamerError> {
        let seq = self.next_seq;
        self.next_seq = seq.saturating_add(1);

        // Synthetic RFC 9562 UUIDv7 anchored at CREATED_BASE_MS: version 7 in
        // msb[12..16], variant 0b10 in lsb[62..64].
        let msb = (CREATED_BASE_MS << 16) | 0x7000;
        let lsb = (1_u64 << 63) | (seq & 0x3fff_ffff_ffff_ffff);
        let id = UUID::from_words(msb, lsb);

        let carrier_header = CarrierHeader {
            source: header.source_key,
            id,
            ttl_ms: header.ttl_ms,
            envelope: EnvelopeCheck::Valid,
            fields: DEFAULT_HEADER_FIELDS,
            token_length: 0,
        };
        let payload_len = u64::try_from(header.payload_len).unwrap_or(u64::MAX);
        let body = CarrierBody::Serialized {
            encoding: header.encoding_id,
            length: payload_len,
        };
        let evidence = MetadataEvidence {
            reuse: MetadataReuse::Eligible,
            raw_decoding: EgressDecoding::Exact,
            raw_coverage: CoverageChange::Unchanged,
            conversion: ConversionEvidence::Absent,
            declared_change: CoverageChange::Unchanged,
            claim: ProtectionClaim::Unclaimed,
            layout: IPC_METADATA_LAYOUT,
        };

        let carrier = OpaqueCarrier::new(carrier_header, body, evidence)
            .map_err(StreamerError::MalformedCarrier)?;
        let wall_ms = CREATED_BASE_MS.saturating_add(u64::from(header.age_ms));
        Ok((carrier, wall_ms))
    }

    /// Shared `UStreamerKernel` admission, egress invocation, and settlement
    /// custody lifecycle used by both local IPC and transport-agnostic
    /// attributes forwarding.
    fn execute_carrier<F, E>(
        &mut self,
        carrier: &OpaqueCarrier,
        wall_ms: Option<u64>,
        send_egress: F,
    ) -> Result<FrameOutcome, ForwardSinkError<E>>
    where
        F: FnOnce() -> Result<usize, E>,
    {
        match self
            .kernel
            .ingest(carrier, QueueCapacity::Available, wall_ms)
        {
            RouteAdmission::Unreserved => {
                self.stats.frames_unreserved = self.stats.frames_unreserved.saturating_add(1);
                Ok(FrameOutcome::Unreserved)
            }
            RouteAdmission::Deferred { route } => {
                self.stats.frames_deferred = self.stats.frames_deferred.saturating_add(1);
                Ok(FrameOutcome::Deferred { route })
            }
            RouteAdmission::Refused {
                route,
                ordinal,
                cause,
            } => {
                self.stats.frames_refused_kernel =
                    self.stats.frames_refused_kernel.saturating_add(1);
                self.kernel
                    .release(route, ordinal)
                    .map_err(StreamerError::from)?;
                Ok(FrameOutcome::Refused {
                    route,
                    ordinal,
                    cause,
                })
            }
            RouteAdmission::Admitted {
                route,
                ordinal,
                placement,
            } => {
                if placement.layout != IPC_METADATA_LAYOUT
                    || placement.metadata != MetadataSource::Reused
                    || placement.destination != CarrierLeg::Bytes
                {
                    self.kernel
                        .discard(route, ordinal, ForwardError::MetadataUnsupported)
                        .map_err(StreamerError::from)?;
                    self.kernel
                        .release(route, ordinal)
                        .map_err(StreamerError::from)?;
                    return Err(ForwardSinkError::Streamer(
                        StreamerError::UnexpectedPlacement(placement),
                    ));
                }

                let attempt = ForwardAttempt::plan(&self.route, ordinal, 0, &carrier.body());
                if attempt.loan.is_some() || attempt.copies != 0 {
                    self.kernel
                        .discard(route, ordinal, ForwardError::LoanRejected)
                        .map_err(StreamerError::from)?;
                    self.kernel
                        .release(route, ordinal)
                        .map_err(StreamerError::from)?;
                    return Err(ForwardSinkError::Streamer(
                        StreamerError::InternalInvariant(
                            "Bytes -> Bytes attempt planned a loan or payload copy",
                        ),
                    ));
                }

                // Invoke egress sink FIRST; settle `forwarded` ONLY on Ok.
                match send_egress() {
                    Ok(bytes_written) => {
                        self.kernel
                            .forwarded(route, ordinal)
                            .map_err(StreamerError::from)?;
                        self.stats.frames_forwarded = self.stats.frames_forwarded.saturating_add(1);
                        let bytes_u64 = u64::try_from(bytes_written).unwrap_or(u64::MAX);
                        self.stats.bytes_forwarded =
                            self.stats.bytes_forwarded.saturating_add(bytes_u64);
                        Ok(FrameOutcome::Forwarded {
                            route,
                            ordinal,
                            bytes_written,
                            attempt,
                            placement,
                        })
                    }
                    Err(error) => {
                        // Retire the egress stream, record uncertain exposure,
                        // discard via kernel disposition, and release once.
                        self.egress_retired = true;
                        let report = ForwardReport::AckLost;
                        let status = report.failure_status().unwrap_or(RefusalCode::UNAVAILABLE);
                        let gate = self.kernel.gate(route).map_err(StreamerError::from)?;
                        let disposition = failure_disposition(
                            &self.route,
                            carrier,
                            gate,
                            wall_ms,
                            FailedSubmit {
                                status,
                                has_room: false,
                                fuel: 0,
                            },
                        );
                        let cause = match disposition {
                            ForwardDisposition::Discard { cause } => cause,
                            ForwardDisposition::Retain => ForwardError::Failed { status },
                        };
                        self.kernel
                            .discard(route, ordinal, cause)
                            .map_err(StreamerError::from)?;
                        self.kernel
                            .release(route, ordinal)
                            .map_err(StreamerError::from)?;
                        self.stats.egress_failures = self.stats.egress_failures.saturating_add(1);
                        self.stats.uncertain_exposures =
                            self.stats.uncertain_exposures.saturating_add(1);
                        Err(ForwardSinkError::Egress {
                            route,
                            ordinal,
                            report,
                            cause,
                            error,
                        })
                    }
                }
            }
            RouteAdmission::Parked { route, ordinal, .. } => {
                self.kernel
                    .discard(route, ordinal, ForwardError::Full)
                    .map_err(StreamerError::from)?;
                self.kernel
                    .release(route, ordinal)
                    .map_err(StreamerError::from)?;
                Err(ForwardSinkError::Streamer(
                    StreamerError::InternalInvariant(
                        "kernel parked frame despite QueueCapacity::Available",
                    ),
                ))
            }
            RouteAdmission::Evicted {
                route,
                ordinal,
                victim,
                ..
            } => {
                self.kernel
                    .release(route, victim)
                    .map_err(StreamerError::from)?;
                self.kernel
                    .discard(route, ordinal, ForwardError::Full)
                    .map_err(StreamerError::from)?;
                self.kernel
                    .release(route, ordinal)
                    .map_err(StreamerError::from)?;
                Err(ForwardSinkError::Streamer(
                    StreamerError::InternalInvariant(
                        "kernel evicted frame despite QueueCapacity::Available",
                    ),
                ))
            }
        }
    }

    /// Admit, forward, and settle one transport-agnostic carrier described by
    /// real [`up_core::UAttributes`] facts, invoking `send_egress` with the
    /// unchanged opaque `metadata_bytes` (`&[u8]`) and optional `payload_bytes`
    /// (`Option<&[u8]>`) only on kernel admission.
    ///
    /// Uses the real UUIDv7 creation timestamp carried by `input.id` evaluated
    /// against `input.now_ms` without TTL restart, and enforces the caller's
    /// checked-use [`EnvelopeCheck`], encoding filter, serialized-leg loan
    /// refusal, token length limit, and payload length limit directly via
    /// [`UStreamerKernel`].
    ///
    /// On kernel refusal, unreserved source, deferral, or malformed carrier
    /// description, `send_egress` is called zero times and any refused ordinal
    /// is released once. On egress failure, the egress stream is retired, the
    /// occurrence is discarded as [`ForwardReport::AckLost`], its ordinal is
    /// released once, and [`UStreamerKernel::forwarded`] is never called.
    ///
    /// # Errors
    ///
    /// Returns [`ForwardSinkError::Streamer`] if the egress stream was already
    /// retired, the carrier description is malformed or inconsistent with
    /// `payload_bytes` or the source attributes' declared encoding, or a kernel
    /// transition fails; returns [`ForwardSinkError::Egress`] if `send_egress`
    /// returns `Err`.
    pub fn forward_with_attributes<F, E>(
        &mut self,
        input: &AttributesCarrierInput<'_>,
        send_egress: F,
    ) -> Result<FrameOutcome, ForwardSinkError<E>>
    where
        F: FnOnce(&[u8], Option<&[u8]>) -> Result<(), E>,
    {
        if self.egress_retired {
            return Err(ForwardSinkError::Streamer(StreamerError::EgressRetired));
        }

        let body_matches_payload = match input.body {
            CarrierBody::Absent => input.payload_bytes.is_none(),
            CarrierBody::Serialized { encoding, length } => {
                let length_matches = input
                    .payload_bytes
                    .is_some_and(|bytes| u64::try_from(bytes.len()).ok() == Some(length));
                let encoding_matches = match input.attribute_encoding {
                    Some(declared) => encoding == declared,
                    None => encoding == 0,
                };
                length_matches && encoding_matches
            }
            CarrierBody::Loaned { .. } => true,
        };
        if !body_matches_payload {
            return Err(ForwardSinkError::Streamer(StreamerError::MalformedCarrier(
                ForwardError::Malformed,
            )));
        }

        let carrier_header = CarrierHeader {
            source: input.source_key,
            id: input.id,
            ttl_ms: input.ttl_ms,
            envelope: input.envelope,
            fields: input.fields,
            token_length: input.token_length,
        };
        let evidence = MetadataEvidence {
            reuse: MetadataReuse::Eligible,
            raw_decoding: EgressDecoding::Exact,
            raw_coverage: CoverageChange::Unchanged,
            conversion: ConversionEvidence::Absent,
            declared_change: CoverageChange::Unchanged,
            claim: ProtectionClaim::Unclaimed,
            layout: IPC_METADATA_LAYOUT,
        };
        let carrier = OpaqueCarrier::new(carrier_header, input.body, evidence)
            .map_err(|err| ForwardSinkError::Streamer(StreamerError::MalformedCarrier(err)))?;

        self.stats.frames_read = self.stats.frames_read.saturating_add(1);

        let metadata_bytes = input.metadata_bytes;
        let payload_bytes = input.payload_bytes;
        let payload_len = payload_bytes.map_or(0, <[u8]>::len);
        self.execute_carrier(&carrier, input.now_ms, || {
            send_egress(metadata_bytes, payload_bytes)
                .map(|()| metadata_bytes.len().saturating_add(payload_len))
        })
    }

    /// Admit, forward, and settle one opaque [`IpcFrame`] directly to an `io::Write`
    /// egress stream.
    ///
    /// Framing bounds (`metadata.len() <= MAX_IPC_METADATA_BYTES` and
    /// `payload.len() <= MAX_IPC_PAYLOAD_BYTES`) are validated **before** kernel
    /// admission so oversized direct calls are rejected deterministically without
    /// writing bytes or reporting `ForwardReport::AckLost`.
    ///
    /// On kernel refusal, unreserved source, or deferral, **zero bytes** are written
    /// to `egress` and any refused ordinal is released exactly once.
    ///
    /// On admission, the opaque frame is written and flushed via [`write_frame`]
    /// **first**. [`UStreamerKernel::forwarded`] is called **only** after `write_all`
    /// and `flush` succeed with the exact expected byte length. On a local
    /// `UnixStream`, `flush` is a no-op, so this records kernel socket-buffer
    /// acceptance rather than remote peer acknowledgement. On any egress write or
    /// flush error, the egress stream is retired, the occurrence is discarded with
    /// uncertain exposure (`ForwardReport::AckLost`), its ordinal is released once,
    /// and [`UStreamerKernel::forwarded`] is never called.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError`] if the egress stream was already retired, pre-admission
    /// frame validation fails, carrier derivation or kernel settlement fails, or the
    /// egress write or flush fails.
    pub fn process_frame<W: Write>(
        &mut self,
        frame: &IpcFrame,
        egress: &mut W,
    ) -> Result<FrameOutcome, StreamerError> {
        if self.egress_retired {
            return Err(StreamerError::EgressRetired);
        }

        // Validate hard wire-framing bounds BEFORE kernel admission so direct calls
        // with >64 KiB metadata or >16 MiB payload fail deterministically without
        // recording AckLost / uncertain exposure.
        let expected_wire_bytes =
            validate_frame_limits(frame).map_err(StreamerError::IngressFrame)?;

        self.stats.frames_read = self.stats.frames_read.saturating_add(1);
        let header = frame.header();
        let (carrier, wall_ms) = self.derive_carrier(&header)?;

        self.execute_carrier(&carrier, Some(wall_ms), || {
            match write_frame(egress, frame) {
                Ok(bytes_written) if bytes_written == expected_wire_bytes => Ok(bytes_written),
                Ok(_) => Err(FrameError::Io(io::Error::new(
                    ErrorKind::WriteZero,
                    "egress write length did not match frame encoded length",
                ))),
                Err(source) => Err(source),
            }
        })
        .map_err(|err| match err {
            ForwardSinkError::Streamer(streamer_err) => streamer_err,
            ForwardSinkError::Egress {
                route,
                ordinal,
                report,
                cause,
                error,
            } => StreamerError::EgressWrite {
                route,
                ordinal,
                report,
                cause,
                source: error,
            },
        })
    }

    /// Account for a well-framed ingress message whose payload exceeded
    /// `self.max_payload` and was drained in bounded chunks without allocating a
    /// full payload buffer.
    fn process_oversized_header(
        &mut self,
        header: &IpcFrameHeader,
    ) -> Result<FrameOutcome, StreamerError> {
        if self.egress_retired {
            return Err(StreamerError::EgressRetired);
        }

        self.stats.frames_read = self.stats.frames_read.saturating_add(1);
        let (carrier, wall_ms) = self.derive_carrier(header)?;

        match self
            .kernel
            .ingest(&carrier, QueueCapacity::Available, Some(wall_ms))
        {
            RouteAdmission::Unreserved => {
                self.stats.frames_unreserved = self.stats.frames_unreserved.saturating_add(1);
                Ok(FrameOutcome::Unreserved)
            }
            RouteAdmission::Deferred { route } => {
                self.stats.frames_deferred = self.stats.frames_deferred.saturating_add(1);
                Ok(FrameOutcome::Deferred { route })
            }
            RouteAdmission::Refused {
                route,
                ordinal,
                cause,
            } => {
                self.stats.frames_refused_kernel =
                    self.stats.frames_refused_kernel.saturating_add(1);
                self.kernel.release(route, ordinal)?;
                Ok(FrameOutcome::Refused {
                    route,
                    ordinal,
                    cause,
                })
            }
            RouteAdmission::Admitted { route, ordinal, .. } => {
                self.kernel
                    .discard(route, ordinal, ForwardError::PayloadTooLarge)?;
                self.kernel.release(route, ordinal)?;
                Err(StreamerError::InternalInvariant(
                    "kernel admitted oversized payload exceeding configured max_payload",
                ))
            }
            RouteAdmission::Parked { route, ordinal, .. } => {
                self.kernel.discard(route, ordinal, ForwardError::Full)?;
                self.kernel.release(route, ordinal)?;
                Err(StreamerError::InternalInvariant(
                    "kernel parked oversized frame despite QueueCapacity::Available",
                ))
            }
            RouteAdmission::Evicted {
                route,
                ordinal,
                victim,
                ..
            } => {
                self.kernel.release(route, victim)?;
                self.kernel.discard(route, ordinal, ForwardError::Full)?;
                self.kernel.release(route, ordinal)?;
                Err(StreamerError::InternalInvariant(
                    "kernel evicted oversized frame despite QueueCapacity::Available",
                ))
            }
        }
    }

    /// Read frames from `ingress` until clean EOF, processing each through the
    /// kernel and writing admitted frames to `egress`.
    ///
    /// Well-framed bodies whose payload exceeds the route's `max_payload` (while
    /// staying within [`MAX_IPC_PAYLOAD_BYTES`]) are drained in bounded chunks
    /// without allocating a large payload buffer while preserving exact kernel
    /// refusal accounting.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError`] on framing error, kernel error, retired egress
    /// stream, or egress write/flush failure.
    pub fn pump_stream<R: Read, W: Write>(
        &mut self,
        ingress: &mut R,
        egress: &mut W,
    ) -> Result<StreamerStats, StreamerError> {
        while let Some(ingress_frame) =
            read_frame_with_limit(ingress, self.max_payload).map_err(StreamerError::IngressFrame)?
        {
            match ingress_frame {
                IngressFrame::Complete(frame) => {
                    let _outcome = self.process_frame(&frame, egress)?;
                }
                IngressFrame::OversizedPayload(header) => {
                    let _outcome = self.process_oversized_header(&header)?;
                }
            }
        }
        Ok(self.stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire_frame::{FRAME_HEADER_LEN, FRAME_MAGIC, MAX_IPC_METADATA_BYTES};

    struct FlushFailingWriter {
        written: Vec<u8>,
    }

    impl Write for FlushFailingWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(
                ErrorKind::BrokenPipe,
                "simulated flush failure",
            ))
        }
    }

    struct PartialPrefixWriter {
        remaining_ok: usize,
        written: Vec<u8>,
    }

    impl Write for PartialPrefixWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.remaining_ok == 0 {
                return Err(io::Error::new(
                    ErrorKind::WriteZero,
                    "simulated failure after partial prefix",
                ));
            }
            let n = buf.len().min(self.remaining_ok);
            self.written.extend_from_slice(&buf[..n]);
            self.remaining_ok = self.remaining_ok.saturating_sub(n);
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct StreamingOversizedThenValid {
        prefix: Vec<u8>,
        prefix_pos: usize,
        fill_remaining: usize,
        tail: Vec<u8>,
        tail_pos: usize,
    }

    impl Read for StreamingOversizedThenValid {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.prefix_pos < self.prefix.len() {
                let avail = self.prefix.len().saturating_sub(self.prefix_pos);
                let n = out.len().min(avail);
                let end = self.prefix_pos.saturating_add(n);
                out[..n].copy_from_slice(&self.prefix[self.prefix_pos..end]);
                self.prefix_pos = end;
                return Ok(n);
            }
            if self.fill_remaining > 0 {
                let n = out.len().min(self.fill_remaining);
                out[..n].fill(0x7e);
                self.fill_remaining = self.fill_remaining.saturating_sub(n);
                return Ok(n);
            }
            if self.tail_pos < self.tail.len() {
                let avail = self.tail.len().saturating_sub(self.tail_pos);
                let n = out.len().min(avail);
                let end = self.tail_pos.saturating_add(n);
                out[..n].copy_from_slice(&self.tail[self.tail_pos..end]);
                self.tail_pos = end;
                return Ok(n);
            }
            Ok(0)
        }
    }

    fn sample_frame(source_key: u64, encoding_id: u16, payload: Vec<u8>) -> IpcFrame {
        IpcFrame {
            source_key,
            encoding_id,
            age_ms: 5,
            ttl_ms: 100,
            metadata: vec![0xde, 0xad, 0xbe, 0xef],
            payload,
        }
    }

    #[test]
    fn kernel_refusals_past_capacity_write_zero_bytes_and_release_slots() {
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 100,
            allowed_encoding: 2,
            max_payload: 8,
        })
        .expect("valid config");
        let mut egress = Vec::new();

        // Repeat refusals well past the 1-slot capacity (12 kernel refusals + 4 unreserved).
        for _ in 0..4 {
            let bad_enc = sample_frame(100, 9, b"ok".to_vec());
            assert!(matches!(
                engine
                    .process_frame(&bad_enc, &mut egress)
                    .expect("handled"),
                FrameOutcome::Refused {
                    cause: ForwardError::EncodingDenied {
                        filter: ENCODING_FILTER_ID
                    },
                    ..
                }
            ));

            let bad_src = sample_frame(200, 2, b"ok".to_vec());
            assert_eq!(
                engine
                    .process_frame(&bad_src, &mut egress)
                    .expect("handled"),
                FrameOutcome::Unreserved
            );

            let expired = IpcFrame {
                age_ms: 101,
                ttl_ms: 100,
                ..sample_frame(100, 2, b"ok".to_vec())
            };
            assert!(matches!(
                engine
                    .process_frame(&expired, &mut egress)
                    .expect("handled"),
                FrameOutcome::Refused {
                    cause: ForwardError::Expired,
                    ..
                }
            ));

            let huge = sample_frame(100, 2, vec![7_u8; 9]);
            assert!(matches!(
                engine.process_frame(&huge, &mut egress).expect("handled"),
                FrameOutcome::Refused {
                    cause: ForwardError::PayloadTooLarge,
                    ..
                }
            ));
        }

        assert!(egress.is_empty());
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().has_internal_fault(ROUTE_ID), Ok(false));
        assert_eq!(engine.kernel().unreserved(), 4);
        assert_eq!(engine.stats().frames_refused_kernel, 12);
        assert_eq!(engine.stats().frames_unreserved, 4);
        assert_eq!(engine.stats().frames_forwarded, 0);

        // One valid frame after 12 consecutive refusals must still fit the single slot.
        let valid = sample_frame(100, 2, b"pass".to_vec());
        assert!(matches!(
            engine.process_frame(&valid, &mut egress).expect("forwards"),
            FrameOutcome::Forwarded {
                route: ROUTE_ID,
                ..
            }
        ));
        assert_eq!(engine.stats().frames_forwarded, 1);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
    }

    #[test]
    fn egress_flush_failure_never_marks_forwarded_retires_stream_and_releases_once() {
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 100,
            allowed_encoding: 2,
            max_payload: 64,
        })
        .expect("valid config");
        let mut failing = FlushFailingWriter {
            written: Vec::new(),
        };
        let frame = sample_frame(100, 2, b"payload".to_vec());

        let err = engine
            .process_frame(&frame, &mut failing)
            .expect_err("egress flush failure must surface");
        match err {
            StreamerError::EgressWrite {
                route,
                ordinal,
                report,
                cause,
                source,
            } => {
                assert_eq!(route, ROUTE_ID);
                assert_eq!(ordinal, 0);
                assert_eq!(report, ForwardReport::AckLost);
                assert_eq!(
                    cause,
                    ForwardError::Failed {
                        status: RefusalCode::UNAVAILABLE,
                    }
                );
                assert!(matches!(
                    source,
                    FrameError::Io(ref io_err) if io_err.kind() == ErrorKind::BrokenPipe
                ));
            }
            other => panic!("expected EgressWrite, got {other:?}"),
        }

        assert!(engine.is_egress_retired());
        assert_eq!(engine.stats().frames_forwarded, 0);
        assert_eq!(engine.stats().egress_failures, 1);
        assert_eq!(engine.stats().uncertain_exposures, 1);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
        let losses = engine.kernel().losses(ROUTE_ID).expect("route exists");
        assert_eq!(
            losses.count(ForwardError::Failed {
                status: RefusalCode::UNAVAILABLE,
            }),
            1
        );

        // Retired stream must refuse further frames without writing additional bytes.
        let bytes_before = failing.written.len();
        let retired_err = engine
            .process_frame(&frame, &mut failing)
            .expect_err("retired stream must fail closed");
        assert!(matches!(retired_err, StreamerError::EgressRetired));
        assert_eq!(failing.written.len(), bytes_before);
    }

    #[test]
    fn egress_partial_write_failure_retires_stream_and_never_marks_forwarded() {
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 100,
            allowed_encoding: 2,
            max_payload: 64,
        })
        .expect("valid config");
        let mut partial = PartialPrefixWriter {
            remaining_ok: 10,
            written: Vec::new(),
        };
        let frame = sample_frame(100, 2, b"payload".to_vec());

        let err = engine
            .process_frame(&frame, &mut partial)
            .expect_err("partial egress write must surface");
        match err {
            StreamerError::EgressWrite {
                route,
                ordinal,
                report,
                cause,
                source,
            } => {
                assert_eq!(route, ROUTE_ID);
                assert_eq!(ordinal, 0);
                assert_eq!(report, ForwardReport::AckLost);
                assert_eq!(
                    cause,
                    ForwardError::Failed {
                        status: RefusalCode::UNAVAILABLE,
                    }
                );
                assert!(matches!(
                    source,
                    FrameError::Io(ref io_err) if io_err.kind() == ErrorKind::WriteZero
                ));
            }
            other => panic!("expected EgressWrite, got {other:?}"),
        }

        assert_eq!(partial.written.len(), 10);
        assert!(engine.is_egress_retired());
        assert_eq!(engine.stats().frames_forwarded, 0);
        assert_eq!(engine.stats().egress_failures, 1);
        assert_eq!(engine.stats().uncertain_exposures, 1);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));

        // Follow-up frame on the same engine must be blocked without touching the stream.
        let retired = engine
            .process_frame(&frame, &mut partial)
            .expect_err("partially written stream must remain retired");
        assert!(matches!(retired, StreamerError::EgressRetired));
        assert_eq!(partial.written.len(), 10);
    }

    #[test]
    fn direct_process_frame_rejects_oversized_metadata_before_admission_without_ack_lost() {
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 100,
            allowed_encoding: 2,
            max_payload: 64,
        })
        .expect("valid config");
        let mut egress = Vec::new();

        let oversized_meta = IpcFrame {
            source_key: 100,
            encoding_id: 2,
            age_ms: 1,
            ttl_ms: 100,
            metadata: vec![0xaa; MAX_IPC_METADATA_BYTES.saturating_add(1)],
            payload: vec![0x01],
        };

        let err = engine
            .process_frame(&oversized_meta, &mut egress)
            .expect_err("metadata > 64 KiB must fail deterministically before admission");
        assert!(matches!(
            err,
            StreamerError::IngressFrame(FrameError::MetadataTooLarge { actual, max })
                if actual == MAX_IPC_METADATA_BYTES.saturating_add(1)
                    && max == MAX_IPC_METADATA_BYTES
        ));
        assert!(egress.is_empty());
        assert!(!engine.is_egress_retired());
        assert_eq!(engine.stats().frames_forwarded, 0);
        assert_eq!(engine.stats().egress_failures, 0);
        assert_eq!(engine.stats().uncertain_exposures, 0);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
        let losses = engine.kernel().losses(ROUTE_ID).expect("route exists");
        assert_eq!(
            losses.count(ForwardError::Failed {
                status: RefusalCode::UNAVAILABLE,
            }),
            0
        );

        // Stream is healthy and a subsequent valid frame forwards cleanly.
        let valid = sample_frame(100, 2, b"ok".to_vec());
        assert!(matches!(
            engine.process_frame(&valid, &mut egress).expect("forwards"),
            FrameOutcome::Forwarded { .. }
        ));
        assert_eq!(engine.stats().frames_forwarded, 1);
    }

    #[test]
    fn rejects_max_payload_above_ipc_cap() {
        let too_large = u64::try_from(MAX_IPC_PAYLOAD_BYTES)
            .expect("fits u64")
            .saturating_add(1);
        let err = StreamerEngine::new(StreamerConfig {
            source_key: 100,
            allowed_encoding: 2,
            max_payload: too_large,
        })
        .expect_err("max_payload above 16 MiB must be rejected");
        assert!(matches!(
            err,
            StreamerError::MaxPayloadExceedsIpcCap {
                requested,
                max: MAX_IPC_PAYLOAD_BYTES,
            } if requested == too_large
        ));
    }

    #[test]
    fn pump_stream_drains_oversized_payload_preserving_exact_refusal_accounting() {
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 100,
            allowed_encoding: 2,
            max_payload: 64,
        })
        .expect("valid config");

        let mut hdr = [0_u8; FRAME_HEADER_LEN];
        hdr[0..4].copy_from_slice(&FRAME_MAGIC);
        hdr[4..12].copy_from_slice(&100_u64.to_be_bytes());
        hdr[12..14].copy_from_slice(&2_u16.to_be_bytes());
        hdr[16..20].copy_from_slice(&1_u32.to_be_bytes());
        hdr[20..24].copy_from_slice(&100_u32.to_be_bytes());
        hdr[24..28].copy_from_slice(&4_u32.to_be_bytes());
        hdr[28..32].copy_from_slice(
            &u32::try_from(MAX_IPC_PAYLOAD_BYTES)
                .expect("fits u32")
                .to_be_bytes(),
        );

        let valid = sample_frame(100, 2, b"after-16mib-drain".to_vec());
        let mut valid_wire = Vec::new();
        let valid_len = write_frame(&mut valid_wire, &valid).expect("encode valid tail");

        let mut ingress = StreamingOversizedThenValid {
            prefix: hdr.to_vec(),
            prefix_pos: 0,
            fill_remaining: 4_usize.saturating_add(MAX_IPC_PAYLOAD_BYTES),
            tail: valid_wire.clone(),
            tail_pos: 0,
        };
        let mut egress = Vec::new();

        let stats = engine
            .pump_stream(&mut ingress, &mut egress)
            .expect("pump drains oversized payload and forwards tail frame");
        assert_eq!(stats.frames_read, 2);
        assert_eq!(stats.frames_refused_kernel, 1);
        assert_eq!(stats.frames_forwarded, 1);
        assert_eq!(
            stats.bytes_forwarded,
            u64::try_from(valid_len).expect("fits u64")
        );
        assert_eq!(egress, valid_wire);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
        let losses = engine.kernel().losses(ROUTE_ID).expect("route exists");
        assert_eq!(losses.count(ForwardError::PayloadTooLarge), 1);
    }

    fn real_uuid_v7(created_ms: u64, seq: u64) -> UUID {
        let msb = (created_ms << 16) | 0x7000;
        let lsb = (1_u64 << 63) | (seq & 0x3fff_ffff_ffff_ffff);
        let id = UUID::from_words(msb, lsb);
        assert!(id.is_uprotocol());
        assert_eq!(id.timestamp_ms(), created_ms);
        id
    }

    fn sample_publish_attributes(
        created_ms: u64,
        ttl_ms: u32,
        encoding: Option<up_core::EncodingId>,
    ) -> UAttributes<0, 0> {
        let topic: up_core::UUri = "//vehicle-1/10AB/1/1/8001"
            .parse()
            .expect("valid topic URI");
        let id = real_uuid_v7(created_ms, 42);
        let mut header = up_core::UAttributesRef::publish(
            id,
            up_core::TopicAddress::new(&topic).expect("valid topic"),
        )
        .expect("valid publish header")
        .with_ttl(ttl_ms);
        if let Some(enc) = encoding {
            header = header.with_encoding(enc);
        }
        UAttributes::<0, 0>::from_ref(&header).expect("fits compact profile")
    }

    #[test]
    fn attributes_valid_publish_forwards_opaque_bytes_unchanged() {
        let created_ms: u64 = 1_700_000_000_000;
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 0x10ab,
            allowed_encoding: 1,
            max_payload: 256,
        })
        .expect("valid config");

        let attrs = sample_publish_attributes(created_ms, 5_000, Some(up_core::EncodingId(1)));
        let metadata_bytes: Vec<u8> = vec![0x00, 0xde, 0xad, 0xbe, 0xef, 0xff, 0x80];
        let payload_bytes: Vec<u8> = vec![0x08, 0x2a, 0x00, 0xff, 0xfe, 0x7f, 0x13, 0x37];

        // Within TTL (T + 100 ms): admitted and forwarded byte-identically.
        let input = AttributesCarrierInput::from_attributes(
            0x10ab,
            &attrs,
            created_ms.saturating_add(100),
            &metadata_bytes,
            Some(&payload_bytes),
        );
        assert_eq!(input.envelope, EnvelopeCheck::Valid);
        assert_eq!(input.id.timestamp_ms(), created_ms);
        assert_eq!(input.ttl_ms, 5_000);

        let mut egress_calls: usize = 0;
        let mut captured_meta = Vec::new();
        let mut captured_payload: Option<Vec<u8>> = None;
        let outcome = engine
            .forward_with_attributes(&input, |meta, payload| -> Result<(), &'static str> {
                egress_calls = egress_calls.saturating_add(1);
                captured_meta.extend_from_slice(meta);
                captured_payload = payload.map(<[u8]>::to_vec);
                Ok(())
            })
            .expect("valid attributes must forward");

        let expected_bytes = metadata_bytes.len().saturating_add(payload_bytes.len());
        assert!(matches!(
            outcome,
            FrameOutcome::Forwarded {
                route: ROUTE_ID,
                ordinal: 0,
                bytes_written,
                ..
            } if bytes_written == expected_bytes
        ));
        assert_eq!(egress_calls, 1);
        assert_eq!(captured_meta, metadata_bytes);
        assert_eq!(captured_payload, Some(payload_bytes.clone()));
        assert_eq!(engine.stats().frames_forwarded, 1);
        assert_eq!(engine.stats().frames_refused_kernel, 0);
        assert_eq!(
            engine.stats().bytes_forwarded,
            u64::try_from(expected_bytes).expect("fits u64")
        );
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));

        // Exact inclusive deadline (now_ms == T + ttl_ms) remains live in up-streamer-core.
        let at_deadline = AttributesCarrierInput::from_attributes(
            0x10ab,
            &attrs,
            created_ms.saturating_add(5_000),
            &metadata_bytes,
            Some(&payload_bytes),
        );
        let mut deadline_calls: usize = 0;
        assert!(matches!(
            engine
                .forward_with_attributes(&at_deadline, |_, payload| -> Result<(), ()> {
                    deadline_calls = deadline_calls.saturating_add(1);
                    assert_eq!(payload, Some(payload_bytes.as_slice()));
                    Ok(())
                })
                .expect("inclusive deadline forwards"),
            FrameOutcome::Forwarded { ordinal: 1, .. }
        ));
        assert_eq!(deadline_calls, 1);

        // Absent payload with no encoding forwards cleanly with None payload.
        let no_payload_attrs = sample_publish_attributes(created_ms, 0, None);
        let no_payload_input = AttributesCarrierInput::from_attributes(
            0x10ab,
            &no_payload_attrs,
            created_ms.saturating_add(999_999),
            &metadata_bytes,
            None,
        );
        assert_eq!(no_payload_input.body, CarrierBody::Absent);
        assert_eq!(no_payload_input.envelope, EnvelopeCheck::Valid);
        let mut empty_calls: usize = 0;
        assert!(matches!(
            engine
                .forward_with_attributes(&no_payload_input, |meta, payload| -> Result<(), ()> {
                    empty_calls = empty_calls.saturating_add(1);
                    assert_eq!(meta, metadata_bytes.as_slice());
                    assert_eq!(payload, None);
                    Ok(())
                })
                .expect("absent payload forwards"),
            FrameOutcome::Forwarded {
                ordinal: 2,
                bytes_written,
                ..
            } if bytes_written == metadata_bytes.len()
        ));
        assert_eq!(empty_calls, 1);
        assert_eq!(engine.stats().frames_forwarded, 3);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
    }

    #[test]
    fn attributes_payload_presence_matrix_distinguishes_absent_from_empty() {
        let created_ms: u64 = 1_700_000_000_000;
        let now_ms = created_ms.saturating_add(50);
        let metadata = b"opaque-meta";
        let empty_slice: &[u8] = &[];

        let attrs_no_enc = sample_publish_attributes(created_ms, 5_000, None);
        let attrs_enc_1 =
            sample_publish_attributes(created_ms, 5_000, Some(up_core::EncodingId(1)));
        let ref_no_enc = attrs_no_enc.as_attributes_ref();
        let ref_enc_1 = attrs_enc_1.as_attributes_ref();

        let owned_cases = [
            AttributesCarrierInput::from_attributes(0x10ab, &attrs_no_enc, now_ms, metadata, None),
            AttributesCarrierInput::from_attributes(
                0x10ab,
                &attrs_enc_1,
                now_ms,
                metadata,
                Some(empty_slice),
            ),
            AttributesCarrierInput::from_attributes(0x10ab, &attrs_enc_1, now_ms, metadata, None),
            AttributesCarrierInput::from_attributes(
                0x10ab,
                &attrs_no_enc,
                now_ms,
                metadata,
                Some(empty_slice),
            ),
        ];
        let borrowed_cases = [
            AttributesCarrierInput::from_attributes_ref(
                0x10ab,
                &ref_no_enc,
                Some(now_ms),
                metadata,
                None,
            ),
            AttributesCarrierInput::from_attributes_ref(
                0x10ab,
                &ref_enc_1,
                Some(now_ms),
                metadata,
                Some(empty_slice),
            ),
            AttributesCarrierInput::from_attributes_ref(
                0x10ab,
                &ref_enc_1,
                Some(now_ms),
                metadata,
                None,
            ),
            AttributesCarrierInput::from_attributes_ref(
                0x10ab,
                &ref_no_enc,
                Some(now_ms),
                metadata,
                Some(empty_slice),
            ),
        ];

        for [absent_no_enc, empty_with_enc, absent_with_enc, empty_no_enc] in
            [owned_cases, borrowed_cases]
        {
            let mut engine = StreamerEngine::new(StreamerConfig {
                source_key: 0x10ab,
                allowed_encoding: 1,
                max_payload: 64,
            })
            .expect("valid config");

            // Row 1: payload = None, encoding = None -> forwarded once (CarrierBody::Absent), sink receives None.
            assert_eq!(absent_no_enc.envelope, EnvelopeCheck::Valid);
            assert_eq!(absent_no_enc.body, CarrierBody::Absent);
            assert_eq!(absent_no_enc.payload_bytes, None);
            let mut row1_calls: usize = 0;
            let mut row1_seen: Option<Option<Vec<u8>>> = None;
            assert!(matches!(
                engine
                    .forward_with_attributes(&absent_no_enc, |meta, payload| -> Result<(), ()> {
                        row1_calls = row1_calls.saturating_add(1);
                        assert_eq!(meta, metadata);
                        row1_seen = Some(payload.map(<[u8]>::to_vec));
                        Ok(())
                    })
                    .expect("absent payload without encoding must forward"),
                FrameOutcome::Forwarded {
                    route: ROUTE_ID,
                    ordinal: 0,
                    bytes_written,
                    ..
                } if bytes_written == metadata.len()
            ));
            assert_eq!(row1_calls, 1);
            assert_eq!(row1_seen, Some(None));

            // Row 2: payload = Some(&[]), encoding = Some(1) -> forwarded once (Serialized { encoding: 1, length: 0 }), sink receives Some(&[]).
            assert_eq!(empty_with_enc.envelope, EnvelopeCheck::Valid);
            assert_eq!(
                empty_with_enc.body,
                CarrierBody::Serialized {
                    encoding: 1,
                    length: 0,
                }
            );
            assert_eq!(empty_with_enc.payload_bytes, Some(empty_slice));
            let mut row2_calls: usize = 0;
            let mut row2_seen: Option<Option<Vec<u8>>> = None;
            assert!(matches!(
                engine
                    .forward_with_attributes(&empty_with_enc, |meta, payload| -> Result<(), ()> {
                        row2_calls = row2_calls.saturating_add(1);
                        assert_eq!(meta, metadata);
                        row2_seen = Some(payload.map(<[u8]>::to_vec));
                        Ok(())
                    })
                    .expect("present empty payload with encoding 1 must forward"),
                FrameOutcome::Forwarded {
                    route: ROUTE_ID,
                    ordinal: 1,
                    bytes_written,
                    ..
                } if bytes_written == metadata.len()
            ));
            assert_eq!(row2_calls, 1);
            assert_eq!(row2_seen, Some(Some(Vec::new())));

            // Row 3: payload = None, encoding = Some(1) -> refused fail-closed, 0 sink calls.
            assert_eq!(absent_with_enc.envelope, EnvelopeCheck::Invalid);
            assert_eq!(absent_with_enc.body, CarrierBody::Absent);
            assert_eq!(absent_with_enc.payload_bytes, None);
            let mut refused_calls: usize = 0;
            assert!(matches!(
                engine
                    .forward_with_attributes(&absent_with_enc, |_, _| -> Result<(), ()> {
                        refused_calls = refused_calls.saturating_add(1);
                        Ok(())
                    })
                    .expect("handled"),
                FrameOutcome::Refused {
                    route: ROUTE_ID,
                    cause: ForwardError::EnvelopeUnrepresentable,
                    ..
                }
            ));

            // Row 4: payload = Some(&[]), encoding = None -> refused fail-closed, 0 sink calls.
            assert_eq!(empty_no_enc.envelope, EnvelopeCheck::Invalid);
            assert_eq!(
                empty_no_enc.body,
                CarrierBody::Serialized {
                    encoding: 0,
                    length: 0,
                }
            );
            assert_eq!(empty_no_enc.payload_bytes, Some(empty_slice));
            assert!(matches!(
                engine
                    .forward_with_attributes(&empty_no_enc, |_, _| -> Result<(), ()> {
                        refused_calls = refused_calls.saturating_add(1);
                        Ok(())
                    })
                    .expect("handled"),
                FrameOutcome::Refused {
                    route: ROUTE_ID,
                    cause: ForwardError::EnvelopeUnrepresentable,
                    ..
                }
            ));

            assert_eq!(refused_calls, 0);
            assert!(!engine.is_egress_retired());
            assert_eq!(engine.stats().frames_read, 4);
            assert_eq!(engine.stats().frames_forwarded, 2);
            assert_eq!(engine.stats().frames_refused_kernel, 2);
            assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
            assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
            let losses = engine.kernel().losses(ROUTE_ID).expect("route exists");
            assert_eq!(losses.count(ForwardError::EnvelopeUnrepresentable), 2);
        }
    }

    #[test]
    fn attributes_debug_redacts_raw_metadata_and_payload_bytes() {
        let created_ms: u64 = 1_700_000_000_000;
        let now_ms = created_ms.saturating_add(50);
        let attrs = sample_publish_attributes(created_ms, 5_000, Some(up_core::EncodingId(1)));
        let secret_meta = b"bearer-secret-meta-token";
        let secret_payload = b"opaque-secret-payload";

        let with_payload = AttributesCarrierInput::from_attributes(
            0x10ab,
            &attrs,
            now_ms,
            secret_meta,
            Some(secret_payload),
        );
        let with_payload_dbg = format!("{with_payload:?}");
        assert!(with_payload_dbg.contains("metadata_bytes_len: 24"));
        assert!(with_payload_dbg.contains("payload_bytes_len: Some(21)"));
        assert!(!with_payload_dbg.contains("bearer-secret"));
        assert!(!with_payload_dbg.contains("opaque-secret"));
        // ASCII 'b', 'e', 'a' = [98, 101, 97] must not appear as raw byte arrays.
        assert!(!with_payload_dbg.contains("98, 101, 97"));
        assert!(!with_payload_dbg.contains("111, 112, 97"));

        let empty_payload =
            AttributesCarrierInput::from_attributes(0x10ab, &attrs, now_ms, secret_meta, Some(&[]));
        let empty_dbg = format!("{empty_payload:?}");
        assert!(empty_dbg.contains("metadata_bytes_len: 24"));
        assert!(empty_dbg.contains("payload_bytes_len: Some(0)"));

        let no_payload =
            AttributesCarrierInput::from_attributes(0x10ab, &attrs, now_ms, secret_meta, None);
        let no_payload_dbg = format!("{no_payload:?}");
        assert!(no_payload_dbg.contains("metadata_bytes_len: 24"));
        assert!(no_payload_dbg.contains("payload_bytes_len: None"));
    }

    #[test]
    fn attributes_expired_ttl_refused_without_ttl_restart_and_zero_egress() {
        let created_ms: u64 = 1_700_000_000_000;
        let ttl_ms: u32 = 5_000;
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 0x10ab,
            allowed_encoding: 1,
            max_payload: 256,
        })
        .expect("valid config");

        let attrs = sample_publish_attributes(created_ms, ttl_ms, Some(up_core::EncodingId(1)));
        let metadata = b"opaque-meta";
        let payload = b"opaque-payload";
        let mut egress_calls: usize = 0;

        // 1 ms past real UUIDv7 creation + ttl: refused without TTL restart.
        let just_expired = AttributesCarrierInput::from_attributes(
            0x10ab,
            &attrs,
            created_ms
                .saturating_add(u64::from(ttl_ms))
                .saturating_add(1),
            metadata,
            Some(payload),
        );
        let outcome = engine
            .forward_with_attributes(&just_expired, |_, _| -> Result<(), ()> {
                egress_calls = egress_calls.saturating_add(1);
                Ok(())
            })
            .expect("handled");
        assert!(matches!(
            outcome,
            FrameOutcome::Refused {
                route: ROUTE_ID,
                ordinal: 0,
                cause: ForwardError::Expired,
            }
        ));
        assert_eq!(egress_calls, 0);
        assert_eq!(engine.stats().frames_refused_kernel, 1);
        assert_eq!(engine.stats().frames_forwarded, 0);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
        let losses = engine.kernel().losses(ROUTE_ID).expect("route exists");
        assert_eq!(losses.count(ForwardError::Expired), 1);

        // Unreadable wall clock on positive TTL fails closed with ClockUnreadable.
        let no_clock = just_expired.with_wall_clock(None);
        let clock_outcome = engine
            .forward_with_attributes(&no_clock, |_, _| -> Result<(), ()> {
                egress_calls = egress_calls.saturating_add(1);
                Ok(())
            })
            .expect("handled");
        assert!(matches!(
            clock_outcome,
            FrameOutcome::Refused {
                route: ROUTE_ID,
                ordinal: 1,
                cause: ForwardError::ClockUnreadable,
            }
        ));
        assert_eq!(egress_calls, 0);
        assert_eq!(engine.stats().frames_refused_kernel, 2);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
    }

    #[test]
    fn attributes_disallowed_encoding_native_loan_oversized_and_unreserved_refused_zero_egress() {
        let created_ms: u64 = 1_700_000_000_000;
        let now_ms = created_ms.saturating_add(50);
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 0x10ab,
            allowed_encoding: 1,
            max_payload: 8,
        })
        .expect("valid config");

        let mut egress_calls: usize = 0;

        // Disallowed encoding (2 != allowed 1).
        let bad_enc_attrs =
            sample_publish_attributes(created_ms, 5_000, Some(up_core::EncodingId(2)));
        let bad_enc_input = AttributesCarrierInput::from_attributes(
            0x10ab,
            &bad_enc_attrs,
            now_ms,
            b"meta",
            Some(b"ok"),
        );
        assert!(matches!(
            engine
                .forward_with_attributes(&bad_enc_input, |_, _| -> Result<(), ()> {
                    egress_calls = egress_calls.saturating_add(1);
                    Ok(())
                })
                .expect("handled"),
            FrameOutcome::Refused {
                route: ROUTE_ID,
                cause: ForwardError::EncodingDenied {
                    filter: ENCODING_FILTER_ID
                },
                ..
            }
        ));

        // Native / loaned payload on a serialized Bytes -> Bytes leg must be refused.
        let valid_attrs =
            sample_publish_attributes(created_ms, 5_000, Some(up_core::EncodingId(1)));
        let loaned_input = AttributesCarrierInput::from_attributes(
            0x10ab,
            &valid_attrs,
            now_ms,
            b"meta",
            Some(b"ok"),
        )
        .with_body(CarrierBody::Loaned {
            representation: 1,
            extent: 4,
            initialized: 4,
        });
        assert!(matches!(
            engine
                .forward_with_attributes(&loaned_input, |_, _| -> Result<(), ()> {
                    egress_calls = egress_calls.saturating_add(1);
                    Ok(())
                })
                .expect("handled"),
            FrameOutcome::Refused {
                route: ROUTE_ID,
                cause: ForwardError::LoanRejected,
                ..
            }
        ));

        // Payload exceeding route max_payload (9 > 8).
        let huge_payload = [0xaa_u8; 9];
        let oversized_input = AttributesCarrierInput::from_attributes(
            0x10ab,
            &valid_attrs,
            now_ms,
            b"meta",
            Some(&huge_payload),
        );
        assert!(matches!(
            engine
                .forward_with_attributes(&oversized_input, |_, _| -> Result<(), ()> {
                    egress_calls = egress_calls.saturating_add(1);
                    Ok(())
                })
                .expect("handled"),
            FrameOutcome::Refused {
                route: ROUTE_ID,
                cause: ForwardError::PayloadTooLarge,
                ..
            }
        ));

        // Unreserved source key.
        let unreserved_input = AttributesCarrierInput::from_attributes(
            0x9999,
            &valid_attrs,
            now_ms,
            b"meta",
            Some(b"ok"),
        );
        assert_eq!(
            engine
                .forward_with_attributes(&unreserved_input, |_, _| -> Result<(), ()> {
                    egress_calls = egress_calls.saturating_add(1);
                    Ok(())
                })
                .expect("handled"),
            FrameOutcome::Unreserved
        );

        assert_eq!(egress_calls, 0);
        assert_eq!(engine.stats().frames_refused_kernel, 3);
        assert_eq!(engine.stats().frames_unreserved, 1);
        assert_eq!(engine.stats().frames_forwarded, 0);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
        let losses = engine.kernel().losses(ROUTE_ID).expect("route exists");
        assert_eq!(
            losses.count(ForwardError::EncodingDenied {
                filter: ENCODING_FILTER_ID
            }),
            1
        );
        assert_eq!(losses.count(ForwardError::LoanRejected), 1);
        assert_eq!(losses.count(ForwardError::PayloadTooLarge), 1);

        // Subsequent valid message still fits the single slot with zero slot debt.
        let valid_input = AttributesCarrierInput::from_attributes(
            0x10ab,
            &valid_attrs,
            now_ms,
            b"meta",
            Some(b"pass"),
        );
        assert!(matches!(
            engine
                .forward_with_attributes(&valid_input, |_, _| -> Result<(), ()> {
                    egress_calls = egress_calls.saturating_add(1);
                    Ok(())
                })
                .expect("valid follow-up forwards"),
            FrameOutcome::Forwarded {
                route: ROUTE_ID,
                ..
            }
        ));
        assert_eq!(egress_calls, 1);
        assert_eq!(engine.stats().frames_forwarded, 1);
    }

    #[test]
    fn attributes_invalid_envelope_and_malformed_id_fail_closed_zero_egress() {
        let created_ms: u64 = 1_700_000_000_000;
        let now_ms = created_ms.saturating_add(50);
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 0x10ab,
            allowed_encoding: 1,
            max_payload: 64,
        })
        .expect("valid config");

        let mut egress_calls: usize = 0;

        // 1. Valid UUIDv7, but Notification is missing required sink.
        let topic: up_core::UUri = "//vehicle-1/10AB/1/1/8001".parse().expect("valid topic");
        let missing_sink_ref = UAttributesRef {
            kind: Some(up_core::UMessageType::Notification),
            id: Some(real_uuid_v7(created_ms, 1)),
            source: Some(&topic),
            encoding: Some(up_core::EncodingId(1)),
            ..UAttributesRef::empty()
        };
        let missing_sink = UAttributes::<0, 0>::from_ref(&missing_sink_ref).expect("fits");
        let missing_sink_input = AttributesCarrierInput::from_attributes(
            0x10ab,
            &missing_sink,
            now_ms,
            b"meta",
            Some(b"payload"),
        );
        assert_eq!(missing_sink_input.envelope, EnvelopeCheck::Invalid);
        assert!(matches!(
            engine
                .forward_with_attributes(&missing_sink_input, |_, _| -> Result<(), ()> {
                    egress_calls = egress_calls.saturating_add(1);
                    Ok(())
                })
                .expect("handled"),
            FrameOutcome::Refused {
                route: ROUTE_ID,
                cause: ForwardError::EnvelopeUnrepresentable,
                ..
            }
        ));

        // 2. Valid UUIDv7 Publish carrying payload bytes with missing encoding.
        let no_enc = sample_publish_attributes(created_ms, 5_000, None);
        let missing_enc_input = AttributesCarrierInput::from_attributes(
            0x10ab,
            &no_enc,
            now_ms,
            b"meta",
            Some(b"payload"),
        );
        assert_eq!(missing_enc_input.envelope, EnvelopeCheck::Invalid);
        assert!(matches!(
            engine
                .forward_with_attributes(&missing_enc_input, |_, _| -> Result<(), ()> {
                    egress_calls = egress_calls.saturating_add(1);
                    Ok(())
                })
                .expect("handled"),
            FrameOutcome::Refused {
                route: ROUTE_ID,
                cause: ForwardError::EnvelopeUnrepresentable,
                ..
            }
        ));

        // 3. Valid UUIDv7 Publish declaring encoding with absent payload (None).
        let with_enc = sample_publish_attributes(created_ms, 5_000, Some(up_core::EncodingId(1)));
        let unexpected_enc_input =
            AttributesCarrierInput::from_attributes(0x10ab, &with_enc, now_ms, b"meta", None);
        assert_eq!(unexpected_enc_input.envelope, EnvelopeCheck::Invalid);
        assert!(matches!(
            engine
                .forward_with_attributes(&unexpected_enc_input, |_, _| -> Result<(), ()> {
                    egress_calls = egress_calls.saturating_add(1);
                    Ok(())
                })
                .expect("handled"),
            FrameOutcome::Refused {
                route: ROUTE_ID,
                cause: ForwardError::EnvelopeUnrepresentable,
                ..
            }
        ));

        // 4. Valid UUIDv7 Publish with out-of-range priority and invalid traceparent.
        let bad_priority_ref = UAttributesRef {
            kind: Some(up_core::UMessageType::Publish),
            id: Some(real_uuid_v7(created_ms, 2)),
            source: Some(&topic),
            priority: 99,
            encoding: Some(up_core::EncodingId(1)),
            ..UAttributesRef::empty()
        };
        let bad_priority_input = AttributesCarrierInput::from_attributes_ref(
            0x10ab,
            &bad_priority_ref,
            Some(now_ms),
            b"meta",
            Some(b"payload"),
        );
        assert_eq!(bad_priority_input.envelope, EnvelopeCheck::Invalid);
        assert!(matches!(
            engine
                .forward_with_attributes(&bad_priority_input, |_, _| -> Result<(), ()> {
                    egress_calls = egress_calls.saturating_add(1);
                    Ok(())
                })
                .expect("handled"),
            FrameOutcome::Refused {
                route: ROUTE_ID,
                cause: ForwardError::EnvelopeUnrepresentable,
                ..
            }
        ));

        let bad_trace_ref = UAttributesRef {
            kind: Some(up_core::UMessageType::Publish),
            id: Some(real_uuid_v7(created_ms, 3)),
            source: Some(&topic),
            traceparent: Some(b"not-a-valid-w3c-traceparent"),
            encoding: Some(up_core::EncodingId(1)),
            ..UAttributesRef::empty()
        };
        let bad_trace = UAttributes::<0, 64>::from_ref(&bad_trace_ref).expect("fits trace profile");
        let bad_trace_input = AttributesCarrierInput::from_attributes(
            0x10ab,
            &bad_trace,
            now_ms,
            b"meta",
            Some(b"payload"),
        );
        assert_eq!(bad_trace_input.envelope, EnvelopeCheck::Invalid);
        assert!(matches!(
            engine
                .forward_with_attributes(&bad_trace_input, |_, _| -> Result<(), ()> {
                    egress_calls = egress_calls.saturating_add(1);
                    Ok(())
                })
                .expect("handled"),
            FrameOutcome::Refused {
                route: ROUTE_ID,
                cause: ForwardError::EnvelopeUnrepresentable,
                ..
            }
        ));

        // 5. Empty attributes (missing UUIDv7) fails closed as MalformedCarrier.
        let empty_attrs = UAttributes::<0, 0>::EMPTY;
        let empty_input = AttributesCarrierInput::from_attributes(
            0x10ab,
            &empty_attrs,
            now_ms,
            b"meta",
            Some(b"payload"),
        );
        assert_eq!(empty_input.envelope, EnvelopeCheck::Invalid);
        assert!(matches!(
            engine.forward_with_attributes(&empty_input, |_, _| -> Result<(), ()> {
                egress_calls = egress_calls.saturating_add(1);
                Ok(())
            }),
            Err(ForwardSinkError::Streamer(StreamerError::MalformedCarrier(
                ForwardError::Malformed
            )))
        ));

        // 6. Non-UUIDv7 (UUIDv4) fails closed as MalformedCarrier without retiring egress.
        let uuid_v4 = UUID::from_words((created_ms << 16) | 0x4000, 1_u64 << 63);
        let bad_id_ref = UAttributesRef {
            kind: Some(up_core::UMessageType::Publish),
            id: Some(uuid_v4),
            source: Some(&topic),
            encoding: Some(up_core::EncodingId(1)),
            ..UAttributesRef::empty()
        };
        let bad_id_input = AttributesCarrierInput::from_attributes_ref(
            0x10ab,
            &bad_id_ref,
            Some(now_ms),
            b"meta",
            Some(b"payload"),
        );
        assert_eq!(bad_id_input.envelope, EnvelopeCheck::Invalid);
        assert!(matches!(
            engine.forward_with_attributes(&bad_id_input, |_, _| -> Result<(), ()> {
                egress_calls = egress_calls.saturating_add(1);
                Ok(())
            }),
            Err(ForwardSinkError::Streamer(StreamerError::MalformedCarrier(
                ForwardError::Malformed
            )))
        ));

        // 7. Manual CarrierBody mismatches against payload_bytes or attribute encoding fail closed.
        let mismatched_serialized_len = AttributesCarrierInput::from_attributes(
            0x10ab,
            &with_enc,
            now_ms,
            b"meta",
            Some(b"payload"),
        )
        .with_body(CarrierBody::Serialized {
            encoding: 1,
            length: 1,
        });
        assert!(matches!(
            engine.forward_with_attributes(&mismatched_serialized_len, |_, _| -> Result<(), ()> {
                egress_calls = egress_calls.saturating_add(1);
                Ok(())
            }),
            Err(ForwardSinkError::Streamer(StreamerError::MalformedCarrier(
                ForwardError::Malformed
            )))
        ));

        let with_enc_2 = sample_publish_attributes(created_ms, 5_000, Some(up_core::EncodingId(2)));
        let mismatched_serialized_enc = AttributesCarrierInput::from_attributes(
            0x10ab,
            &with_enc_2,
            now_ms,
            b"meta",
            Some(b"ok"),
        )
        .with_body(CarrierBody::Serialized {
            encoding: 1,
            length: 2,
        });
        assert!(matches!(
            engine.forward_with_attributes(&mismatched_serialized_enc, |_, _| -> Result<(), ()> {
                egress_calls = egress_calls.saturating_add(1);
                Ok(())
            }),
            Err(ForwardSinkError::Streamer(StreamerError::MalformedCarrier(
                ForwardError::Malformed
            )))
        ));

        let serialized_for_none_payload =
            AttributesCarrierInput::from_attributes(0x10ab, &with_enc, now_ms, b"meta", None)
                .with_body(CarrierBody::Serialized {
                    encoding: 1,
                    length: 0,
                });
        assert!(matches!(
            engine.forward_with_attributes(
                &serialized_for_none_payload,
                |_, _| -> Result<(), ()> {
                    egress_calls = egress_calls.saturating_add(1);
                    Ok(())
                }
            ),
            Err(ForwardSinkError::Streamer(StreamerError::MalformedCarrier(
                ForwardError::Malformed
            )))
        ));

        let mismatched_absent_empty =
            AttributesCarrierInput::from_attributes(0x10ab, &with_enc, now_ms, b"meta", Some(&[]))
                .with_body(CarrierBody::Absent);
        assert!(matches!(
            engine.forward_with_attributes(&mismatched_absent_empty, |_, _| -> Result<(), ()> {
                egress_calls = egress_calls.saturating_add(1);
                Ok(())
            }),
            Err(ForwardSinkError::Streamer(StreamerError::MalformedCarrier(
                ForwardError::Malformed
            )))
        ));

        let mismatched_absent = AttributesCarrierInput::from_attributes(
            0x10ab,
            &with_enc,
            now_ms,
            b"meta",
            Some(b"payload"),
        )
        .with_body(CarrierBody::Absent);
        assert!(matches!(
            engine.forward_with_attributes(&mismatched_absent, |_, _| -> Result<(), ()> {
                egress_calls = egress_calls.saturating_add(1);
                Ok(())
            }),
            Err(ForwardSinkError::Streamer(StreamerError::MalformedCarrier(
                ForwardError::Malformed
            )))
        ));

        let spoofed_enc_for_missing_attr_enc =
            AttributesCarrierInput::from_attributes(0x10ab, &no_enc, now_ms, b"meta", Some(b"ok"))
                .with_body(CarrierBody::Serialized {
                    encoding: 1,
                    length: 2,
                });
        assert!(matches!(
            engine.forward_with_attributes(
                &spoofed_enc_for_missing_attr_enc,
                |_, _| -> Result<(), ()> {
                    egress_calls = egress_calls.saturating_add(1);
                    Ok(())
                }
            ),
            Err(ForwardSinkError::Streamer(StreamerError::MalformedCarrier(
                ForwardError::Malformed
            )))
        ));

        assert_eq!(egress_calls, 0);
        assert!(!engine.is_egress_retired());
        assert_eq!(engine.stats().frames_read, 5);
        assert_eq!(engine.stats().frames_refused_kernel, 5);
        assert_eq!(engine.stats().frames_forwarded, 0);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
        let losses = engine.kernel().losses(ROUTE_ID).expect("route exists");
        assert_eq!(losses.count(ForwardError::EnvelopeUnrepresentable), 5);
    }

    #[test]
    fn attributes_token_limit_enforced_by_kernel() {
        let created_ms: u64 = 1_700_000_000_000;
        let now_ms = created_ms.saturating_add(50);
        let reply: up_core::UUri = "/10AB/1/1/0".parse().expect("valid reply URI");
        let method: up_core::UUri = "//vehicle-1/20CD/1/1/7".parse().expect("valid method URI");
        let req_ref = UAttributesRef::request(
            real_uuid_v7(created_ms, 7),
            up_core::ReplyAddress::new(&reply).expect("valid reply"),
            up_core::MethodAddress::new(&method).expect("valid method"),
            5_000,
        )
        .expect("valid request")
        .with_token(b"0123456789abcdef")
        .with_encoding(up_core::EncodingId(1));
        let req_attrs = UAttributes::<64, 0>::from_ref(&req_ref).expect("fits token profile");
        let input = AttributesCarrierInput::from_attributes(
            0x10ab,
            &req_attrs,
            now_ms,
            b"req-meta",
            Some(b"req-body"),
        );
        assert_eq!(input.envelope, EnvelopeCheck::Valid);
        assert_eq!(input.token_length, 16);

        // Default StreamerEngine::new enforces max_token == 0 -> refused with TokenTooLong.
        let mut strict_engine = StreamerEngine::new(StreamerConfig {
            source_key: 0x10ab,
            allowed_encoding: 1,
            max_payload: 64,
        })
        .expect("valid config");
        let mut strict_calls: usize = 0;
        assert!(matches!(
            strict_engine
                .forward_with_attributes(&input, |_, _| -> Result<(), ()> {
                    strict_calls = strict_calls.saturating_add(1);
                    Ok(())
                })
                .expect("handled"),
            FrameOutcome::Refused {
                route: ROUTE_ID,
                cause: ForwardError::TokenTooLong,
                ..
            }
        ));
        assert_eq!(strict_calls, 0);

        // Route configured with max_token >= 16 admits and forwards once.
        let mut token_engine = StreamerEngine::with_max_token(
            StreamerConfig {
                source_key: 0x10ab,
                allowed_encoding: 1,
                max_payload: 64,
            },
            16,
        )
        .expect("valid config");
        let mut token_calls: usize = 0;
        assert!(matches!(
            token_engine
                .forward_with_attributes(&input, |meta, payload| -> Result<(), ()> {
                    token_calls = token_calls.saturating_add(1);
                    assert_eq!(meta, b"req-meta");
                    assert_eq!(payload, Some(b"req-body".as_slice()));
                    Ok(())
                })
                .expect("admitted within token budget"),
            FrameOutcome::Forwarded {
                route: ROUTE_ID,
                ordinal: 0,
                ..
            }
        ));
        assert_eq!(token_calls, 1);
    }

    #[test]
    fn attributes_egress_failure_returns_ack_lost_retires_egress_and_releases_ordinal() {
        let created_ms: u64 = 1_700_000_000_000;
        let now_ms = created_ms.saturating_add(50);
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 0x10ab,
            allowed_encoding: 1,
            max_payload: 64,
        })
        .expect("valid config");

        let attrs = sample_publish_attributes(created_ms, 5_000, Some(up_core::EncodingId(1)));
        let input = AttributesCarrierInput::from_attributes(
            0x10ab,
            &attrs,
            now_ms,
            b"meta",
            Some(b"payload"),
        );

        let mut egress_calls: usize = 0;
        let err = engine
            .forward_with_attributes(&input, |meta, payload| {
                egress_calls = egress_calls.saturating_add(1);
                assert_eq!(meta, b"meta");
                assert_eq!(payload, Some(b"payload".as_slice()));
                Err("simulated egress sink failure")
            })
            .expect_err("egress failure must surface");

        let err_display = err.to_string();
        assert!(err_display.contains("AckLost"));
        assert!(err_display.contains("simulated egress sink failure"));

        match err {
            ForwardSinkError::Egress {
                route,
                ordinal,
                report,
                cause,
                error,
            } => {
                assert_eq!(route, ROUTE_ID);
                assert_eq!(ordinal, 0);
                assert_eq!(report, ForwardReport::AckLost);
                assert_eq!(
                    cause,
                    ForwardError::Failed {
                        status: RefusalCode::UNAVAILABLE,
                    }
                );
                assert_eq!(error, "simulated egress sink failure");
            }
            other => panic!("expected ForwardSinkError::Egress, got {other:?}"),
        }

        assert_eq!(egress_calls, 1);
        assert!(engine.is_egress_retired());
        assert_eq!(engine.stats().frames_read, 1);
        assert_eq!(engine.stats().frames_forwarded, 0);
        assert_eq!(engine.stats().egress_failures, 1);
        assert_eq!(engine.stats().uncertain_exposures, 1);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
        let losses = engine.kernel().losses(ROUTE_ID).expect("route exists");
        assert_eq!(
            losses.count(ForwardError::Failed {
                status: RefusalCode::UNAVAILABLE,
            }),
            1
        );

        // Follow-up submission on retired egress fails closed with zero sink calls.
        let retired_err = engine
            .forward_with_attributes(&input, |_, _| -> Result<(), &'static str> {
                egress_calls = egress_calls.saturating_add(1);
                Ok(())
            })
            .expect_err("retired engine must fail closed");
        assert!(retired_err.to_string().contains("retired"));
        assert!(matches!(
            retired_err,
            ForwardSinkError::Streamer(StreamerError::EgressRetired)
        ));
        assert_eq!(egress_calls, 1);
    }
}
