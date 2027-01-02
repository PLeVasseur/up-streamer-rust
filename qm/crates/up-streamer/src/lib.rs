// SPDX-License-Identifier: Apache-2.0

//! Quality Management (`qm/`) generic mixed-leg streamer driver over
//! [`up_streamer_core::UStreamerKernel`], [`up_core::Rx`]/[`up_core::Tx`],
//! [`up_rust::UTransport`]/[`up_rust::UListener`], and
//! [`up_rust::AttributesCodec`]/[`up_core::WireCodec`].
//!
//! > `PRODUCTION = NO-GO` · `SILICON_QUALIFICATION = NO-GO` · `ASIL-B = NO-GO`
//! > `QEMU_EMULATED_ONLY` · `PRODUCT_QUALIFICATION_PASS = false`
//!
//! Scope and honesty boundary:
//! - This crate is an ISO 26262 Quality Management (`qm/`) Rust Edition 2024 `std`
//!   adapter outside formal Aeneas/Lean extraction (`UNPROVED_IN_AENEAS`). Both
//!   mixed-leg drivers copy present payload bytes across transport legs and make
//!   no safety, ASIL, SHM, network-delivery, E2E-protection, or zero-copy claim.
//! - Zero concrete transport (`iceoryx2`, `zenoh`, `vsomeip`), wire codec
//!   (`protobuf`, `xcdrv2`, `native`), or async runtime crates are dependencies;
//!   the launcher supplies the executor and concrete types.
//! - SHM-to-Classic ([`ShmToClassicDriver`], [`ForwardOneFuture`]) keeps
//!   [`up_core::Rx`] strictly synchronous, copies present payload bytes and
//!   releases every SHM ingress lease before returning [`ForwardOneFuture`],
//!   refuses unless `encode(decode(bytes)) == bytes`, keeps custody borrow-scoped
//!   to the owning kernel (no detached staging token and no public
//!   `kernel_mut()`), settles cancellation and drop custody via
//!   [`up_rust::SendFuture::cancel`], rejects native-loan bindings on the
//!   detached Classic byte leg before consuming ingress, resamples
//!   [`up_rust::platform::WallClock`] at admission, submit start, and failed
//!   disposition, and never retries [`up_rust::Exposure::Uncertain`].
//! - Classic-to-SHM ([`ClassicToShmListener`], [`ClassicInboxListener`], and
//!   [`ClassicToShmDriver`]) validates route and native-leg bindings upfront in
//!   [`ClassicToShmListener::new`] and before consuming ingress, rejects
//!   unsupported metadata reuse / protection claims without raw ingress bytes
//!   before metadata encoding and reservation, resamples
//!   [`up_rust::platform::WallClock`] at admission, submit start, and failed
//!   disposition, validates and encodes metadata via the injected codec,
//!   reserves and copies into SHM [`up_core::Tx`], commits, and settles
//!   `NotExposed` / `Uncertain` exposure cleanly without leaking slots.
//!
//! Detached staging tokens do not exist in this crate:
//!
//! ```compile_fail,E0432
//! use up_streamer::StagedShmFrame;
//! ```

#![forbid(unsafe_code)]

mod classic_to_shm;
mod codec;
mod shm_to_classic;

pub use classic_to_shm::{
    ClassicInboxListener, ClassicToShmBinding, ClassicToShmDrainError, ClassicToShmDriver,
    ClassicToShmError, ClassicToShmListener, ClassicToShmStep, ClassicToShmSummary,
};
pub use codec::{
    CoreAttributesCodec, MetadataRejectReason, decode_exact_roundtrip, encode_verified_metadata,
};
pub use shm_to_classic::{
    ForwardOneFuture, ShmPreSendOutcome, ShmToClassicBinding, ShmToClassicDrainError,
    ShmToClassicDrainSummary, ShmToClassicDriver, ShmToClassicError, ShmToClassicFault,
    ShmToClassicStep,
};

use up_core::{Rx, Tx, UUri};
use up_streamer_core::{
    CarrierLeg, EncodingFilter, ForwardDriver, LoanAccess, OverflowStrategy, PayloadPolicy,
    QueuePolicy, RetryCodes, RetryPolicy, RouteConfigError, RouteDescriptor, RouteLimits,
    RoutePath, UStreamerKernel, ValidatedStreamerConfig,
};

/// Static route identifier configured for [`StreamerEngine`].
pub const ROUTE_ID: u32 = 1;

/// Encoding filter identifier bound to [`ROUTE_ID`].
pub const ENCODING_FILTER_ID: u32 = 1;

/// Default maximum payload byte length admitted by [`StreamerEngine`].
pub const DEFAULT_MAX_PAYLOAD: u64 = 65_536;

/// Maximum header field count accepted by [`StreamerEngine`] (`up_core::UAttributes`
/// carries 5 base fields plus up to 7 optional fields).
pub const MAX_HEADER_FIELDS: u8 = 12;

/// Route configuration for a single-route [`StreamerEngine`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub struct StreamerConfig {
    /// Concrete source address reserved by [`ROUTE_ID`].
    pub source: UUri,
    /// Sole serialized encoding identifier admitted by the kernel filter.
    pub allowed_encoding: u16,
    /// Maximum serialized payload byte length admitted by the kernel.
    pub max_payload: u64,
}

/// Stateful QM streamer engine wrapping one single-route, single-slot,
/// zero-retention [`UStreamerKernel`] (`UNPROVED_IN_AENEAS`).
///
/// The wrapped kernel is exposed read-only via [`StreamerEngine::kernel`];
/// mutable kernel replacement is forbidden at compile time:
///
/// ```compile_fail,E0599
/// use up_core::UUri;
/// use up_streamer::{StreamerConfig, StreamerEngine};
///
/// let topic = UUri::local(0x10A, 1, 1, 0x8001).expect("concrete topic");
/// let mut engine = StreamerEngine::new(StreamerConfig {
///     source: topic,
///     allowed_encoding: 1,
///     max_payload: 64,
/// })
/// .expect("valid config");
/// let _ = engine.kernel_mut();
/// ```
///
/// While a [`ForwardOneFuture`] is in flight, the engine remains exclusively
/// borrowed so neither inspection nor replacement can occur mid-flight:
///
/// ```compile_fail,E0502
/// use up_core::profiles::CompactBus;
/// use up_core::Rx;
/// use up_rust::{AttributesCodec, UTransport};
/// use up_streamer::{ShmToClassicBinding, StreamerEngine};
///
/// fn cannot_access_engine_while_in_flight<E: UTransport, C: AttributesCodec>(
///     engine: &mut StreamerEngine,
///     rx: &mut CompactBus<2, 64>,
///     binding: &ShmToClassicBinding,
///     egress: &E,
///     codec: &C,
/// ) {
///     let mark = rx.drain_mark();
///     let mut driver = engine.shm_to_classic(egress, codec);
///     let fut = driver.forward_one(rx, binding, mark, None);
///     let _ = engine.kernel();
///     drop(fut);
/// }
/// ```
#[derive(Debug)]
#[must_use]
pub struct StreamerEngine {
    kernel: UStreamerKernel<1, 1, 0, 0, 1>,
}

impl StreamerEngine {
    /// Validate `config` and construct an active [`UStreamerKernel`] with a
    /// zero-byte token limit.
    ///
    /// # Errors
    ///
    /// Returns [`RouteConfigError`] if `up-streamer-core` rejects the route
    /// descriptor (for example a wildcard source address).
    pub fn new(config: StreamerConfig) -> Result<Self, RouteConfigError> {
        Self::with_max_token(config, 0)
    }

    /// Validate `config` and construct an active [`UStreamerKernel`] allowing
    /// credential tokens up to `max_token` bytes.
    ///
    /// # Errors
    ///
    /// Returns [`RouteConfigError`] if `up-streamer-core` rejects the route
    /// descriptor.
    pub fn with_max_token(
        config: StreamerConfig,
        max_token: u32,
    ) -> Result<Self, RouteConfigError> {
        let mut validated = ValidatedStreamerConfig::<1, 1, 0, 0, 1>::new();
        validated.add_route(RouteDescriptor {
            id: ROUTE_ID,
            source: config.source,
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

        Ok(Self {
            kernel: UStreamerKernel::new(validated),
        })
    }

    /// Borrow the underlying [`UStreamerKernel`] read-only for inspection or
    /// telemetry.
    #[must_use]
    pub const fn kernel(&self) -> &UStreamerKernel<1, 1, 0, 0, 1> {
        &self.kernel
    }

    /// Bind the engine's kernel to an ingress [`Rx`] and egress [`Tx`]
    /// transport pair through [`ForwardDriver`].
    pub fn driver<'a, I: Rx, E: Tx>(
        &'a mut self,
        ingress: &'a mut I,
        egress: &'a mut E,
    ) -> ForwardDriver<'a, I, E, 1, 1, 0, 0, 1> {
        ForwardDriver::new(&mut self.kernel, ingress, egress)
    }

    /// Bind the engine's kernel to a generic borrow-scoped SHM-to-Classic
    /// forwarding driver over Classic `egress` and header `codec`.
    pub fn shm_to_classic<'a, E, C>(
        &'a mut self,
        egress: &'a E,
        codec: &'a C,
    ) -> ShmToClassicDriver<'a, E, C, 1, 1, 0, 0, 1>
    where
        E: up_rust::UTransport + ?Sized,
        C: up_rust::AttributesCodec + ?Sized,
    {
        ShmToClassicDriver::new(&mut self.kernel, egress, codec)
    }

    /// Bind the engine's kernel to a generic Classic-to-SHM forwarding driver.
    pub fn classic_to_shm<'a, E: Tx>(
        &'a mut self,
        egress: &'a mut E,
    ) -> ClassicToShmDriver<'a, E, 1, 1, 0, 0, 1> {
        ClassicToShmDriver::new(&mut self.kernel, egress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use up_core::frame::{AdmissionPath, TransportOrigin};
    use up_core::profiles::CompactBus;
    use up_core::{
        EncodingId, FrameMetaRef, ReleaseOutcome, RouteDirection, RouteSetup, RouteSpec,
        TopicAddress, UAttributesRef, UUID, WireFormatId,
    };
    use up_streamer_core::{
        CoverageChange, ForwardError, ForwardStep, ForwardingBinding, MetadataEvidence,
        ProtectionClaim,
    };

    #[test]
    fn engine_rejects_wildcard_source_and_forwards_via_safety_driver() {
        let bad = StreamerEngine::new(StreamerConfig {
            source: UUri::any(),
            allowed_encoding: 1,
            max_payload: DEFAULT_MAX_PAYLOAD,
        });
        assert_eq!(bad.unwrap_err(), RouteConfigError::InvalidSource);

        let topic = UUri::local(0x10A, 1, 1, 0x8001).expect("concrete topic");
        let mut engine = StreamerEngine::new(StreamerConfig {
            source: topic.clone(),
            allowed_encoding: 1,
            max_payload: 64,
        })
        .expect("valid config");

        let mut ingress = CompactBus::<2, 64>::new(TransportOrigin(1));
        let mut egress = CompactBus::<2, 64>::new(TransportOrigin(2));
        let setup = RouteSetup::new(
            AdmissionPath::DirectTrustedSealed,
            RouteDirection::Bidirectional,
            64,
            64,
        )
        .expect("valid setup");
        let spec = RouteSpec::new(&topic, None, WireFormatId(1));
        let in_route = ingress.prepare_tx(spec, setup).expect("ingress route");
        let out_route = egress.prepare_tx(spec, setup).expect("egress route");

        let created_ms: u64 = 1_700_000_000_000;
        let id = UUID::from_words((created_ms << 16) | 0x7000, 1u64 << 63);
        let attrs = UAttributesRef::publish(id, TopicAddress::new(&topic).expect("topic"))
            .expect("valid id")
            .with_ttl(5_000)
            .with_encoding(EncodingId(1));
        let meta = FrameMetaRef::for_len(&attrs, Some(5), WireFormatId(1)).expect("meta");
        let tx = ingress
            .reserve(in_route, &meta, Some(b"qm-meta"))
            .expect("reserve");
        ingress
            .slot_mut(&tx)
            .expect("slot")
            .copy_from_slice(b"hello");
        ingress.commit(tx, Some(5)).expect("commit");

        let binding = ForwardingBinding {
            route_id: ROUTE_ID,
            ingress: in_route,
            egress: out_route,
            metadata: MetadataEvidence::reused(
                0,
                CoverageChange::Unchanged,
                ProtectionClaim::Unclaimed,
            ),
            native_representation: None,
        };

        let mark = ingress.drain_mark();
        let step = engine
            .driver(&mut ingress, &mut egress)
            .forward_one(binding, mark, Some(created_ms.saturating_add(10)))
            .expect("driver step");
        assert!(matches!(
            step,
            ForwardStep::Forwarded {
                route: ROUTE_ID,
                ordinal: 0,
                attempts: 1,
                payload_bytes: Some(5),
                ingress_release: ReleaseOutcome::ExclusiveScrubbed,
                ..
            }
        ));

        let out_mark = egress.drain_mark();
        let lease = egress
            .poll(out_route, out_mark)
            .expect("poll")
            .expect("ready");
        assert_eq!(egress.payload(&lease), Ok(Some(&b"hello"[..])));
        assert_eq!(egress.metadata_bytes(&lease), Ok(Some(&b"qm-meta"[..])));
        let _ = egress.release(lease).expect("release");

        // Denied encoding is refused by the kernel with zero egress bytes written.
        let bad_attrs = UAttributesRef::publish(id, TopicAddress::new(&topic).expect("topic"))
            .expect("valid id")
            .with_ttl(5_000)
            .with_encoding(EncodingId(2));
        let bad_meta = FrameMetaRef::for_len(&bad_attrs, Some(2), WireFormatId(1)).expect("meta");
        let bad_tx = ingress.reserve(in_route, &bad_meta, None).expect("reserve");
        ingress
            .slot_mut(&bad_tx)
            .expect("slot")
            .copy_from_slice(b"no");
        ingress.commit(bad_tx, Some(2)).expect("commit");

        let mark2 = ingress.drain_mark();
        let step2 = engine
            .driver(&mut ingress, &mut egress)
            .forward_one(binding, mark2, Some(created_ms.saturating_add(10)))
            .expect("refusal step");
        assert!(matches!(
            step2,
            ForwardStep::Refused {
                route: ROUTE_ID,
                cause: ForwardError::EncodingDenied {
                    filter: ENCODING_FILTER_ID
                },
                ingress_release: ReleaseOutcome::ExclusiveScrubbed,
                ..
            }
        ));
        assert_eq!(ingress.free_slots(), 2);
        assert_eq!(egress.free_slots(), 2);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
    }
}
