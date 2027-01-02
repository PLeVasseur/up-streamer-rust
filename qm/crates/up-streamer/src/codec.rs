// SPDX-License-Identifier: Apache-2.0

//! Codec round-trip verification and `up_core::WireCodec` bridging for the QM
//! mixed-leg streamer driver (`UNPROVED_IN_AENEAS`).

use std::error::Error;
use std::fmt;
use up_core::{RefusalCode, UCode, UStatusCode, WireCodec, WireFormatId};
use up_rust::{
    AttributesCodec, UAttributes, UAttributesImportError, UStatus, WireDecoder, WireEncoder,
};

/// Normalize an open [`UStatusCode`] into a canonical [`RefusalCode`],
/// failing closed to [`RefusalCode::INTERNAL`] for `OK` or unrecognized codes.
pub(crate) const fn status_to_refusal(code: UStatusCode) -> RefusalCode {
    match code.refusal_code() {
        Some(refusal) => refusal,
        None => RefusalCode::INTERNAL,
    }
}

/// Normalize a bogus `OK` refusal returned by an external codec into
/// [`UCode::Internal`], preserving any diagnostic message and details.
fn fail_closed_status(status: UStatus) -> UStatus {
    if status.is_ok() {
        UStatus::with_details(
            UCode::Internal,
            status.message().map(str::to_owned),
            status.details().to_vec(),
        )
    } else {
        status
    }
}

/// Convert a core refusal code into a non-success [`UStatus`], failing closed
/// to [`UCode::Internal`] if a buggy [`WireCodec`] returned `Err(OK)`.
fn fail_closed_core_status(code: UStatusCode) -> UStatus {
    if code.is_ok() {
        UStatus::from_code(UCode::Internal)
    } else {
        UStatus::from_code(code)
    }
}

/// Why wire metadata verification refused a frame at the QM mixed-leg boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub enum MetadataRejectReason {
    /// Raw encoded metadata bytes were absent when required by the route
    /// binding, an unchanged metadata reuse placement
    /// ([`up_streamer_core::MetadataSource::Reused`]), or an active
    /// [`up_streamer_core::ProtectionClaim::Claimed`].
    MissingRawBytes,
    /// Raw or encoded metadata byte slice was empty.
    EmptyRawBytes,
    /// The injected codec refused to decode raw metadata bytes.
    DecodeFailed(Box<UStatus>),
    /// The injected codec refused to encode [`UAttributes`].
    EncodeFailed(Box<UStatus>),
    /// Re-encoding decoded metadata did not match the original byte sequence
    /// (`encode(decode(bytes)) != bytes`), indicating unknown or unmapped
    /// fields that would be silently dropped.
    RoundTripMismatch,
    /// Decoded [`UAttributes`] disagreed with the structured header admitted by
    /// `up-streamer-core`.
    HeaderMismatch,
    /// Structured `up_core::UAttributesRef` could not be imported into hosted
    /// [`UAttributes`] (for example invalid credential token or oversized
    /// traceparent).
    ImportFailed(UAttributesImportError),
}

impl fmt::Display for MetadataRejectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingRawBytes => {
                f.write_str("raw encoded metadata bytes were required but absent")
            }
            Self::EmptyRawBytes => f.write_str("encoded metadata byte slice must not be empty"),
            Self::DecodeFailed(status) => write!(f, "metadata decode failed: {status}"),
            Self::EncodeFailed(status) => write!(f, "metadata encode failed: {status}"),
            Self::RoundTripMismatch => {
                f.write_str("metadata failed exact round-trip preservation check")
            }
            Self::HeaderMismatch => {
                f.write_str("decoded metadata disagreed with kernel-admitted attributes")
            }
            Self::ImportFailed(err) => write!(f, "structured metadata import failed: {err}"),
        }
    }
}

impl Error for MetadataRejectReason {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::DecodeFailed(status) | Self::EncodeFailed(status) => Some(status.as_ref()),
            Self::ImportFailed(err) => Some(err),
            Self::MissingRawBytes
            | Self::EmptyRawBytes
            | Self::RoundTripMismatch
            | Self::HeaderMismatch => None,
        }
    }
}

/// Decode `raw_bytes` with `codec` and refuse unless
/// `encode(decode(raw_bytes)) == raw_bytes`.
///
/// Enforces lossless wire-metadata preservation across the SHM-to-Classic
/// boundary so unknown or unmapped fields in raw SHM metadata bytes cannot be
/// silently stripped during decode/re-encode. Any bogus `Err(OK)` returned by
/// `codec` is normalized fail-closed to [`UCode::Internal`].
///
/// # Errors
///
/// Returns [`MetadataRejectReason`] on empty input, decode failure, re-encode
/// failure, or any byte difference between `raw_bytes` and `encode(decode(raw_bytes))`.
pub fn decode_exact_roundtrip<C: AttributesCodec + ?Sized>(
    codec: &C,
    raw_bytes: &[u8],
) -> Result<UAttributes, MetadataRejectReason> {
    if raw_bytes.is_empty() {
        return Err(MetadataRejectReason::EmptyRawBytes);
    }
    let decoded = codec.decode(raw_bytes).map_err(|status| {
        MetadataRejectReason::DecodeFailed(Box::new(fail_closed_status(status)))
    })?;
    let mut reencoded = Vec::new();
    reencoded.try_reserve_exact(raw_bytes.len()).map_err(|_| {
        MetadataRejectReason::EncodeFailed(Box::new(UStatus::fail(
            UCode::ResourceExhausted,
            "metadata round-trip buffer cannot be allocated",
        )))
    })?;
    codec.encode(&decoded, &mut reencoded).map_err(|status| {
        MetadataRejectReason::EncodeFailed(Box::new(fail_closed_status(status)))
    })?;
    if reencoded.as_slice() != raw_bytes {
        return Err(MetadataRejectReason::RoundTripMismatch);
    }
    Ok(decoded)
}

/// Encode `attrs` with `codec` and verify that decoding the encoded bytes
/// reproduces `attrs` faithfully.
///
/// Any bogus `Err(OK)` returned by `codec` is normalized fail-closed to
/// [`UCode::Internal`].
///
/// # Errors
///
/// Returns [`MetadataRejectReason`] on encode failure, empty output, decode
/// failure, or semantic drift between `attrs` and `decode(encode(attrs))`.
pub fn encode_verified_metadata<C: AttributesCodec + ?Sized>(
    codec: &C,
    attrs: &UAttributes,
) -> Result<Vec<u8>, MetadataRejectReason> {
    let mut encoded = Vec::new();
    codec.encode(attrs, &mut encoded).map_err(|status| {
        MetadataRejectReason::EncodeFailed(Box::new(fail_closed_status(status)))
    })?;
    if encoded.is_empty() {
        return Err(MetadataRejectReason::EmptyRawBytes);
    }
    let decoded = codec.decode(&encoded).map_err(|status| {
        MetadataRejectReason::DecodeFailed(Box::new(fail_closed_status(status)))
    })?;
    if decoded != *attrs {
        return Err(MetadataRejectReason::RoundTripMismatch);
    }
    Ok(encoded)
}

/// Bridge adapting any `no_std` [`up_core::WireCodec`] over fixed-capacity
/// [`up_core::UAttributes`] into a hosted [`up_rust::AttributesCodec`] with an
/// explicit encoded-buffer cap (`UNPROVED_IN_AENEAS`).
#[derive(Clone, Debug)]
#[must_use]
pub struct CoreAttributesCodec<C, const TOKEN_CAP: usize, const TRACE_CAP: usize> {
    inner: C,
    max_encoded_bytes: usize,
}

impl<C, const TOKEN_CAP: usize, const TRACE_CAP: usize>
    CoreAttributesCodec<C, TOKEN_CAP, TRACE_CAP>
{
    /// Wrap a [`WireCodec`] with a fixed upper bound on encoded header size.
    pub const fn new(codec: C, max_encoded_bytes: usize) -> Self {
        Self {
            inner: codec,
            max_encoded_bytes,
        }
    }

    /// Borrow the wrapped [`WireCodec`].
    #[must_use]
    pub const fn inner(&self) -> &C {
        &self.inner
    }

    /// Configured maximum encoded metadata length in bytes.
    #[must_use]
    pub const fn max_encoded_bytes(&self) -> usize {
        self.max_encoded_bytes
    }

    /// Wire format identifier owned by the wrapped [`WireCodec`].
    pub fn wire_format(&self) -> WireFormatId
    where
        C: WireCodec<Message = up_core::UAttributes<TOKEN_CAP, TRACE_CAP>>,
    {
        self.inner.wire_format()
    }
}

impl<C, const TOKEN_CAP: usize, const TRACE_CAP: usize> WireEncoder<UAttributes>
    for CoreAttributesCodec<C, TOKEN_CAP, TRACE_CAP>
where
    C: WireCodec<Message = up_core::UAttributes<TOKEN_CAP, TRACE_CAP>> + Send + Sync,
{
    fn encode(&self, value: &UAttributes, out: &mut Vec<u8>) -> Result<(), UStatus> {
        let core_attrs = value
            .to_core::<TOKEN_CAP, TRACE_CAP>()
            .map_err(UStatus::from)?;
        let mut scratch = Vec::new();
        scratch
            .try_reserve_exact(self.max_encoded_bytes)
            .map_err(|_| {
                UStatus::fail(
                    UCode::ResourceExhausted,
                    "configured codec buffer bound cannot be allocated",
                )
            })?;
        scratch.resize(self.max_encoded_bytes, 0u8);
        let written = self
            .inner
            .encode(&core_attrs, &mut scratch)
            .map_err(fail_closed_core_status)?;
        let Some(slice) = scratch.get(..written) else {
            return Err(UStatus::fail(
                UCode::Internal,
                "wire codec reported written length beyond scratch buffer",
            ));
        };
        out.try_reserve(slice.len()).map_err(|_| {
            UStatus::fail(
                UCode::ResourceExhausted,
                "output metadata buffer cannot be allocated",
            )
        })?;
        out.extend_from_slice(slice);
        Ok(())
    }
}

impl<C, const TOKEN_CAP: usize, const TRACE_CAP: usize> WireDecoder<UAttributes>
    for CoreAttributesCodec<C, TOKEN_CAP, TRACE_CAP>
where
    C: WireCodec<Message = up_core::UAttributes<TOKEN_CAP, TRACE_CAP>> + Send + Sync,
{
    fn decode(&self, bytes: &[u8]) -> Result<UAttributes, UStatus> {
        if bytes.len() > self.max_encoded_bytes {
            return Err(UStatus::fail(
                UCode::ResourceExhausted,
                "encoded metadata exceeds configured codec buffer bound",
            ));
        }
        let mut core_attrs = up_core::UAttributes::<TOKEN_CAP, TRACE_CAP>::EMPTY;
        self.inner
            .decode_into(bytes, &mut core_attrs)
            .map_err(fail_closed_core_status)?;
        UAttributes::try_from(&core_attrs).map_err(UStatus::from)
    }
}
