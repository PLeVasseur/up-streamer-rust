// SPDX-License-Identifier: Apache-2.0

//! Opaque ingress carrier descriptions and egress leg placement.
//!
//! A binding describes each ingress message once, through the evidence it
//! already holds. The kernel never reads payload bytes, never decodes
//! metadata and never transcodes. It only decides from this description.

use crate::forwarding::ForwardError;
use up_core::UUID;

/// Fewest header fields a recognized carrier represents.
const MIN_HEADER_FIELDS: u8 = 5;
/// Most header fields a recognized carrier represents before a loan representation.
const MAX_HEADER_FIELDS: u8 = 12;

/// Transport kind bound to one leg of a route.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum CarrierLeg {
    /// Byte-only leg that receives the original serialized bytes.
    Bytes,
    /// Direct egress slot that receives at most one payload copy per attempt.
    Slot,
}

impl PartialEq for CarrierLeg {
    fn eq(&self, other: &Self) -> bool {
        match self {
            CarrierLeg::Bytes => matches!(other, CarrierLeg::Bytes),
            CarrierLeg::Slot => matches!(other, CarrierLeg::Slot),
        }
    }
}

impl Eq for CarrierLeg {}

/// Setup-time classification of how a route reads a loaned payload.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum LoanAccess {
    /// Stable held view, compatible layout and trusted writer.
    Held,
    /// Separate race-free access followed by a validated copy.
    SourceAccess,
    /// Invalid tenure, incompatible representation or missing access evidence.
    Invalid,
}

impl PartialEq for LoanAccess {
    fn eq(&self, other: &Self) -> bool {
        match self {
            LoanAccess::Held => matches!(other, LoanAccess::Held),
            LoanAccess::SourceAccess => matches!(other, LoanAccess::SourceAccess),
            LoanAccess::Invalid => matches!(other, LoanAccess::Invalid),
        }
    }
}

impl Eq for LoanAccess {}

/// Full native identity carried beside an opaque loaned payload.
///
/// Both legs of a route must bind the same declared, positively aligned
/// identity matching the loan's representation: the Streamer forwards native
/// payloads opaquely and never transcodes.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub struct NativeIdentity {
    /// Declared native representation identifier.
    pub name: u64,
    /// Independent encoding identifier of the representation.
    pub encoding: u16,
    /// Required alignment in bytes (must be non-zero to admit a native loan).
    pub alignment: u32,
}

impl PartialEq for NativeIdentity {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.encoding == other.encoding
            && self.alignment == other.alignment
    }
}

impl Eq for NativeIdentity {}

/// Payload as the kernel sees it: identity and size, never content.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum CarrierBody {
    /// No payload.
    Absent,
    /// Opaque serialized bytes with their representation identifier.
    Serialized {
        /// Serialized representation identifier.
        encoding: u16,
        /// Byte length.
        length: u64,
    },
    /// Opaque loan of typed storage.
    Loaned {
        /// Declared representation of the loaned storage.
        representation: u64,
        /// Payload extent required to be forwarded in bytes (`initialized >= extent`
        /// enforces full initialization of the forwarded extent).
        extent: u64,
        /// Contiguous initialized prefix of the loaned storage in bytes.
        initialized: u64,
    },
}

impl CarrierBody {
    /// Size known without reading opaque data: byte length or loan extent.
    #[must_use]
    pub const fn size(&self) -> u64 {
        match self {
            CarrierBody::Absent => 0,
            CarrierBody::Serialized { length, .. } => *length,
            CarrierBody::Loaned { extent, .. } => *extent,
        }
    }

    /// Whether a payload is present.
    #[must_use]
    pub const fn is_present(&self) -> bool {
        !matches!(self, CarrierBody::Absent)
    }
}

impl PartialEq for CarrierBody {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (CarrierBody::Absent, CarrierBody::Absent) => true,
            (
                CarrierBody::Serialized { encoding, length },
                CarrierBody::Serialized {
                    encoding: other_encoding,
                    length: other_length,
                },
            ) => *encoding == *other_encoding && *length == *other_length,
            (
                CarrierBody::Loaned {
                    representation,
                    extent,
                    initialized,
                },
                CarrierBody::Loaned {
                    representation: other_representation,
                    extent: other_extent,
                    initialized: other_initialized,
                },
            ) => {
                *representation == *other_representation
                    && *extent == *other_extent
                    && *initialized == *other_initialized
            }
            _ => false,
        }
    }
}

impl Eq for CarrierBody {}

/// Result of the binding's checked-use envelope test (identifier, trace and shape).
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub enum EnvelopeCheck {
    /// The header passes the common checked-use boundary.
    Valid,
    /// The header fails the common checked-use boundary.
    Invalid,
}

/// Whether the ingress metadata bytes are eligible for reuse in the egress grammar.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub enum MetadataReuse {
    /// Parses, keeps its meaning, fits the limits and needs no field update.
    Eligible,
    /// At least one reuse condition fails.
    Ineligible,
}

/// How a candidate metadata placement decodes in the route's egress layout.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub enum EgressDecoding {
    /// Decodes to the exact ingress meaning and protection context.
    Exact,
    /// Does not decode, or decodes to something else.
    Mismatch,
}

/// Whether a placement changes an input covered by the active protection profile.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub enum CoverageChange {
    /// No covered input changes.
    Unchanged,
    /// A covered input changes, or the change is unknown.
    Changed,
}

/// Evidence for the specified conversion of the ingress metadata, when one exists.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub enum ConversionEvidence {
    /// No specified conversion is available.
    Absent,
    /// A specified conversion output exists.
    Present {
        /// Decoding of the conversion output.
        decoding: EgressDecoding,
        /// Covered-input change caused by placing the conversion output.
        coverage: CoverageChange,
    },
}

/// Protection claim carried by a carrier.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum ProtectionClaim {
    /// The carrier claims protection.
    Claimed,
    /// No protection claim.
    Unclaimed,
}

impl PartialEq for ProtectionClaim {
    fn eq(&self, other: &Self) -> bool {
        match self {
            ProtectionClaim::Claimed => matches!(other, ProtectionClaim::Claimed),
            ProtectionClaim::Unclaimed => matches!(other, ProtectionClaim::Unclaimed),
        }
    }
}

impl Eq for ProtectionClaim {}

/// Route-specific metadata evidence furnished by the binding.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct MetadataEvidence {
    /// Reuse eligibility of the ingress bytes.
    pub reuse: MetadataReuse,
    /// Decoding of the unchanged ingress bytes in the egress layout.
    pub raw_decoding: EgressDecoding,
    /// Covered-input change caused by reusing the ingress bytes.
    pub raw_coverage: CoverageChange,
    /// Specified conversion, if one exists.
    pub conversion: ConversionEvidence,
    /// Covered-input change declared by the converter itself.
    pub declared_change: CoverageChange,
    /// Protection claim of the ingress carrier.
    pub claim: ProtectionClaim,
    /// Ingress metadata layout.
    pub layout: u32,
}

/// Header facts a binding supplies for one recognized ingress message.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct CarrierHeader {
    /// Exact reserved-address key of the ingress source.
    pub source: u64,
    /// Message UUID. Its timestamp is the only creation time the kernel uses.
    pub id: UUID,
    /// Time to live in milliseconds. Zero bypasses the wall-clock test.
    pub ttl_ms: u32,
    /// Checked-use envelope test result.
    pub envelope: EnvelopeCheck,
    /// Header fields the egress envelope must represent, excluding a loan representation.
    pub fields: u8,
    /// Token length in bytes.
    pub token_length: u32,
}

/// Immutable description of one recognized ingress message.
///
/// `Copy` on purpose although it is 88 bytes: it is a plain value with no
/// identity, and the retention queue stores its own copy of it.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct OpaqueCarrier {
    header: CarrierHeader,
    payload: CarrierBody,
    evidence: MetadataEvidence,
}

/// Which metadata bytes an egress placement uses.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum MetadataSource {
    /// The unchanged ingress bytes.
    Reused,
    /// The specified conversion output.
    Converted,
}

impl PartialEq for MetadataSource {
    fn eq(&self, other: &Self) -> bool {
        match self {
            MetadataSource::Reused => matches!(other, MetadataSource::Reused),
            MetadataSource::Converted => matches!(other, MetadataSource::Converted),
        }
    }
}

impl Eq for MetadataSource {}

/// Checked egress placement. Only a successful submit executes its copy.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub struct CarrierPlacement {
    /// Physical egress metadata layout.
    pub layout: u32,
    /// Metadata bytes placed on egress.
    pub metadata: MetadataSource,
    /// Whether placement is rebuilt for a different layout.
    pub rebuilt: bool,
    /// Surviving protection claim.
    pub claim: ProtectionClaim,
    /// Loan read mechanism, present only for a loaned payload.
    pub read_access: Option<LoanAccess>,
    /// Egress leg receiving the carrier.
    pub destination: CarrierLeg,
    /// Planned direct payload copies per attempt.
    pub copies: u8,
}

impl PartialEq for CarrierPlacement {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        self.layout == other.layout
            && self.metadata == other.metadata
            && self.rebuilt == other.rebuilt
            && self.claim == other.claim
            && same_access(self.read_access, other.read_access)
            && self.destination == other.destination
            && self.copies == other.copies
    }
}

impl Eq for CarrierPlacement {}

fn same_access(left: Option<LoanAccess>, right: Option<LoanAccess>) -> bool {
    match (left, right) {
        (None, None) => true,
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

impl OpaqueCarrier {
    /// Describe a recognized ingress message.
    ///
    /// # Errors
    ///
    /// Returns [`ForwardError::Malformed`] when the header represents fewer
    /// than five or more than twelve fields, or when `header.id` is not a
    /// uProtocol UUIDv7 (`UUID::is_uprotocol`).
    ///
    /// # Examples
    ///
    /// ```
    /// use up_core::UUID;
    /// use up_streamer_core::{
    ///     CarrierBody, CarrierHeader, ConversionEvidence, CoverageChange, EgressDecoding,
    ///     EnvelopeCheck, ForwardError, MetadataEvidence, MetadataReuse, OpaqueCarrier,
    ///     ProtectionClaim,
    /// };
    ///
    /// let header = CarrierHeader {
    ///     source: 10,
    ///     id: UUID::from_words(1000 << 16 | 0x7000, 1 << 63),
    ///     ttl_ms: 50,
    ///     envelope: EnvelopeCheck::Valid,
    ///     fields: 6,
    ///     token_length: 0,
    /// };
    /// let evidence = MetadataEvidence {
    ///     reuse: MetadataReuse::Eligible,
    ///     raw_decoding: EgressDecoding::Exact,
    ///     raw_coverage: CoverageChange::Unchanged,
    ///     conversion: ConversionEvidence::Absent,
    ///     declared_change: CoverageChange::Unchanged,
    ///     claim: ProtectionClaim::Unclaimed,
    ///     layout: 0,
    /// };
    /// let body = CarrierBody::Serialized { encoding: 1, length: 3 };
    /// let frame = OpaqueCarrier::new(header, body, evidence)?;
    /// assert_eq!((frame.created_ms(), frame.header_width()), (1000, 6));
    ///
    /// let short = CarrierHeader { fields: 4, ..header };
    /// assert_eq!(OpaqueCarrier::new(short, body, evidence), Err(ForwardError::Malformed));
    /// let nil_id = CarrierHeader { id: UUID::NIL, ..header };
    /// assert_eq!(OpaqueCarrier::new(nil_id, body, evidence), Err(ForwardError::Malformed));
    /// # Ok::<(), ForwardError>(())
    /// ```
    pub const fn new(
        header: CarrierHeader,
        body: CarrierBody,
        evidence: MetadataEvidence,
    ) -> Result<OpaqueCarrier, ForwardError> {
        if header.fields < MIN_HEADER_FIELDS
            || header.fields > MAX_HEADER_FIELDS
            || !header.id.is_uprotocol()
        {
            Err(ForwardError::Malformed)
        } else {
            Ok(OpaqueCarrier {
                header,
                payload: body,
                evidence,
            })
        }
    }

    /// Exact reserved-address key of the ingress source.
    #[must_use]
    pub const fn source(&self) -> u64 {
        self.header.source
    }

    /// Opaque payload identity and size.
    pub const fn body(&self) -> CarrierBody {
        self.payload
    }

    /// Creation time in milliseconds, taken only from the message UUID.
    #[must_use]
    pub const fn created_ms(&self) -> u64 {
        self.header.id.timestamp_ms()
    }

    /// Envelope fields needed on egress, counting a loan representation.
    #[must_use]
    pub const fn header_width(&self) -> u8 {
        match self.payload {
            CarrierBody::Loaned { .. } => self.header.fields.saturating_add(1),
            _ => self.header.fields,
        }
    }

    /// Time check against one wall-clock sample. `None` means the clock is unreadable.
    ///
    /// A zero time to live never expires.
    ///
    /// # Errors
    ///
    /// [`ForwardError::ClockUnreadable`] when a frame with a time to live meets
    /// an unreadable clock, and [`ForwardError::Expired`] when the sample is
    /// strictly after creation plus time to live.
    ///
    /// # Examples
    ///
    /// ```
    /// # use up_streamer_core::{CarrierBody, CarrierHeader, ConversionEvidence, CoverageChange};
    /// # use up_streamer_core::{EgressDecoding, EnvelopeCheck, MetadataEvidence, MetadataReuse};
    /// # use up_streamer_core::ProtectionClaim;
    /// use up_core::UUID;
    /// use up_streamer_core::{ForwardError, OpaqueCarrier};
    ///
    /// # let evidence = MetadataEvidence {
    /// #     reuse: MetadataReuse::Eligible,
    /// #     raw_decoding: EgressDecoding::Exact,
    /// #     raw_coverage: CoverageChange::Unchanged,
    /// #     conversion: ConversionEvidence::Absent,
    /// #     declared_change: CoverageChange::Unchanged,
    /// #     claim: ProtectionClaim::Unclaimed,
    /// #     layout: 0,
    /// # };
    /// let header = CarrierHeader {
    ///     source: 10,
    ///     id: UUID::from_words(1000 << 16 | 0x7000, 1 << 63),
    ///     ttl_ms: 50,
    ///     envelope: EnvelopeCheck::Valid,
    ///     fields: 6,
    ///     token_length: 0,
    /// };
    /// let frame = OpaqueCarrier::new(header, CarrierBody::Absent, evidence)?;
    /// assert_eq!(frame.check_expiry(Some(1050)), Ok(()));
    /// assert_eq!(frame.check_expiry(Some(1051)), Err(ForwardError::Expired));
    /// assert_eq!(frame.check_expiry(None), Err(ForwardError::ClockUnreadable));
    /// # Ok::<(), ForwardError>(())
    /// ```
    pub const fn check_expiry(&self, wall: Option<u64>) -> Result<(), ForwardError> {
        if self.header.ttl_ms == 0 {
            return Ok(());
        }
        if !self.header.id.is_uprotocol() {
            return Err(ForwardError::Expired);
        }
        match wall {
            None => Err(ForwardError::ClockUnreadable),
            Some(now) => {
                let deadline = self.created_ms().saturating_add(self.header.ttl_ms as u64);
                if now > deadline {
                    Err(ForwardError::Expired)
                } else {
                    Ok(())
                }
            }
        }
    }

    pub(crate) const fn token_length(&self) -> u32 {
        self.header.token_length
    }

    pub(crate) const fn has_valid_envelope(&self) -> bool {
        matches!(self.header.envelope, EnvelopeCheck::Valid)
    }

    pub(crate) const fn fields(&self) -> u8 {
        self.header.fields
    }

    /// Reuse the ingress bytes only when they decode exactly and either keep
    /// every covered input or no sound conversion exists.
    pub(crate) const fn reuses_metadata(&self) -> bool {
        let raw_exact = matches!(self.evidence.raw_decoding, EgressDecoding::Exact);
        let raw_kept = matches!(self.evidence.raw_coverage, CoverageChange::Unchanged);
        let reusable = matches!(self.evidence.reuse, MetadataReuse::Eligible);
        reusable && raw_exact && (raw_kept || !self.has_sound_conversion())
    }

    const fn has_sound_conversion(&self) -> bool {
        matches!(
            self.evidence.conversion,
            ConversionEvidence::Present {
                decoding: EgressDecoding::Exact,
                ..
            }
        )
    }

    /// A declined reuse needs a sound specified conversion.
    pub(crate) const fn metadata_supported(&self) -> bool {
        self.reuses_metadata() || self.has_sound_conversion()
    }

    /// Placement on an egress leg. The payload stays the binding's original.
    pub(crate) const fn placement(
        &self,
        egress: CarrierLeg,
        access: LoanAccess,
        output_layout: u32,
    ) -> CarrierPlacement {
        let reuse = self.reuses_metadata();
        let covered = if reuse {
            self.evidence.raw_coverage
        } else {
            match self.evidence.conversion {
                ConversionEvidence::Present { coverage, .. } => coverage,
                ConversionEvidence::Absent => CoverageChange::Changed,
            }
        };
        let declared_kept = matches!(self.evidence.declared_change, CoverageChange::Unchanged);
        let claimed = matches!(self.evidence.claim, ProtectionClaim::Claimed)
            && (reuse || declared_kept)
            && matches!(covered, CoverageChange::Unchanged);
        let read_access = match self.payload {
            CarrierBody::Loaned { .. } => Some(access),
            _ => None,
        };
        let copies = if matches!(egress, CarrierLeg::Slot) && self.payload.is_present() {
            1
        } else {
            0
        };
        CarrierPlacement {
            layout: output_layout,
            metadata: if reuse {
                MetadataSource::Reused
            } else {
                MetadataSource::Converted
            },
            rebuilt: self.evidence.layout != output_layout,
            claim: if claimed {
                ProtectionClaim::Claimed
            } else {
                ProtectionClaim::Unclaimed
            },
            read_access,
            destination: egress,
            copies,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_evidence() -> MetadataEvidence {
        MetadataEvidence {
            reuse: MetadataReuse::Eligible,
            raw_decoding: EgressDecoding::Exact,
            raw_coverage: CoverageChange::Unchanged,
            conversion: ConversionEvidence::Absent,
            declared_change: CoverageChange::Unchanged,
            claim: ProtectionClaim::Unclaimed,
            layout: 0,
        }
    }

    fn raw_header(id: UUID, ttl_ms: u32) -> CarrierHeader {
        CarrierHeader {
            source: 1,
            id,
            ttl_ms,
            envelope: EnvelopeCheck::Valid,
            fields: 6,
            token_length: 0,
        }
    }

    #[test]
    fn non_uprotocol_uuids_fail_closed_in_new_and_check_expiry() {
        let v4 = UUID::from_words((1000 << 16) | 0x4000, 1 << 63);
        let bad_variant = UUID::from_words((1000 << 16) | 0x7000, 0xc000_0000_0000_0000);
        for bad_id in [UUID::NIL, v4, bad_variant] {
            assert!(!bad_id.is_uprotocol());
            assert_eq!(
                OpaqueCarrier::new(
                    raw_header(bad_id, 50),
                    CarrierBody::Absent,
                    valid_evidence()
                ),
                Err(ForwardError::Malformed)
            );
            // Defense-in-depth: even if constructed directly, positive TTL fails closed.
            let direct = OpaqueCarrier {
                header: raw_header(bad_id, 50),
                payload: CarrierBody::Absent,
                evidence: valid_evidence(),
            };
            assert_eq!(direct.check_expiry(Some(0)), Err(ForwardError::Expired));
            assert_eq!(direct.check_expiry(Some(1000)), Err(ForwardError::Expired));
            assert_eq!(direct.check_expiry(None), Err(ForwardError::Expired));

            let no_ttl = OpaqueCarrier {
                header: raw_header(bad_id, 0),
                payload: CarrierBody::Absent,
                evidence: valid_evidence(),
            };
            assert_eq!(no_ttl.check_expiry(Some(1000)), Ok(()));
            assert_eq!(no_ttl.check_expiry(None), Ok(()));
        }
    }
}
