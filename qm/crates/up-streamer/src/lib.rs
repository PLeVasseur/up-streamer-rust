// SPDX-License-Identifier: Apache-2.0

//! Runnable QM streamer engine driving [`up_streamer_core::UStreamerKernel`]
//! over opaque binary IPC frames (`LOCAL_IPC_ONLY`).
//!
//! > `PRODUCTION = NO-GO` · `SILICON_QUALIFICATION = NO-GO` · `ASIL-B = NO-GO`
//! > `QEMU_EMULATED_ONLY` · `PRODUCT_QUALIFICATION_PASS = false`
//!
//! Scope and honesty boundary:
//! - This crate is an ISO 26262 Quality Management (`qm/`) Rust Edition 2024 `std`
//!   adapter outside formal Aeneas/Lean extraction (`UNPROVED_IN_AENEAS`). It makes
//!   no safety, SHM, network-delivery, E2E-protection, or zero-copy claim.
//! - Each ingress [`wire_frame::IpcFrame`] is described to [`UStreamerKernel`] as a
//!   `Serialized` carrier on a `Bytes -> Bytes` route with 1 slot, 0 retention, and
//!   0 retries. Wire metadata and payload bytes are never decoded or mutated.
//! - Kernel admission checks exact source, encoding filter, and payload-length limits
//!   against the configured route. Envelope validity (`EnvelopeCheck::Valid`,
//!   `fields = 6`), synthetic UUIDv7 IDs anchored at `CREATED_BASE_MS`, and
//!   sender-declared `age_ms` (forwarded unchanged without reading a host wall clock)
//!   are nominal local-IPC inputs, not verified transport evidence.
//! - On kernel admission, `write_frame` writes and flushes the frame to `egress: W`
//!   before calling [`UStreamerKernel::forwarded`]. On a local `UnixStream`,
//!   `UnixStream::flush` is a no-op, so `forwarded` records only that the local OS
//!   kernel accepted the frame into the socket send buffer — not remote peer receipt
//!   or end-to-end acknowledgement. Any write or flush failure retires the egress
//!   stream, discards the occurrence with uncertain exposure, and releases its slot.

#![forbid(unsafe_code)]

pub mod wire_frame;

use std::error::Error;
use std::fmt;
use std::io::{self, ErrorKind, Read, Write};
use up_core::{RefusalCode, UUID};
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

/// Header field count described to `up-streamer-core` (within `5..=12`).
pub const DEFAULT_HEADER_FIELDS: u8 = 6;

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
    /// Validate `config` and construct an active [`UStreamerKernel`].
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::MaxPayloadExceedsIpcCap`] if `config.max_payload`
    /// exceeds [`MAX_IPC_PAYLOAD_BYTES`], or [`StreamerError::RouteConfig`] if
    /// `up-streamer-core` rejects the route descriptor.
    pub fn new(config: StreamerConfig) -> Result<Self, StreamerError> {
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
                max_token: 0,
                envelope_fields: DEFAULT_HEADER_FIELDS,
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
                        .discard(route, ordinal, ForwardError::MetadataUnsupported)?;
                    self.kernel.release(route, ordinal)?;
                    return Err(StreamerError::UnexpectedPlacement(placement));
                }

                let attempt = ForwardAttempt::plan(&self.route, ordinal, 0, &carrier.body());
                if attempt.loan.is_some() || attempt.copies != 0 {
                    self.kernel
                        .discard(route, ordinal, ForwardError::LoanRejected)?;
                    self.kernel.release(route, ordinal)?;
                    return Err(StreamerError::InternalInvariant(
                        "Bytes -> Bytes attempt planned a loan or payload copy",
                    ));
                }

                // Write and flush opaque bytes to egress FIRST.
                let write_result = match write_frame(egress, frame) {
                    Ok(bytes_written) if bytes_written == expected_wire_bytes => Ok(bytes_written),
                    Ok(_) => Err(FrameError::Io(io::Error::new(
                        ErrorKind::WriteZero,
                        "egress write length did not match frame encoded length",
                    ))),
                    Err(source) => Err(source),
                };

                match write_result {
                    Ok(bytes_written) => {
                        // Settle with kernel ONLY after write_all + flush succeeds.
                        // On local UnixStream, flush is a no-op, so this confirms local
                        // socket send-buffer acceptance rather than peer receipt.
                        self.kernel.forwarded(route, ordinal)?;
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
                    Err(source) => {
                        // Retire the potentially partially written egress stream, record
                        // uncertain exposure, discard via kernel disposition, and release once.
                        self.egress_retired = true;
                        let report = ForwardReport::AckLost;
                        let status = report.failure_status().unwrap_or(RefusalCode::UNAVAILABLE);
                        let gate = self.kernel.gate(route)?;
                        let disposition = failure_disposition(
                            &self.route,
                            &carrier,
                            gate,
                            Some(wall_ms),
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
                        self.kernel.discard(route, ordinal, cause)?;
                        self.kernel.release(route, ordinal)?;
                        self.stats.egress_failures = self.stats.egress_failures.saturating_add(1);
                        self.stats.uncertain_exposures =
                            self.stats.uncertain_exposures.saturating_add(1);
                        Err(StreamerError::EgressWrite {
                            route,
                            ordinal,
                            report,
                            cause,
                            source,
                        })
                    }
                }
            }
            RouteAdmission::Parked { route, ordinal, .. } => {
                self.kernel.discard(route, ordinal, ForwardError::Full)?;
                self.kernel.release(route, ordinal)?;
                Err(StreamerError::InternalInvariant(
                    "kernel parked frame despite QueueCapacity::Available",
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
                    "kernel evicted frame despite QueueCapacity::Available",
                ))
            }
        }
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
}
