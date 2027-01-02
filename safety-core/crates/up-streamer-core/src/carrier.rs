// SPDX-License-Identifier: Apache-2.0

//! Opaque ingress carrier descriptions and egress leg placement.
//!
//! Each ingress message is described once through [`OpaqueCarrier::from_ingress`]
//! from its borrowed [`UAttributesRef`], route source [`UUri`], forwarded payload
//! length, per-arrival [`LeaseEvidence`], and checked [`MetadataEvidence`]. The
//! kernel never reads payload bytes, never decodes metadata and never transcodes.

use crate::forwarding::ForwardError;
use up_core::{LeaseEvidence, UAttributesRef, UUri, UUID};

/// Maximum 32-bit unsigned value (`u32::MAX`), spelled as a literal for the
/// pinned Aeneas translation library.
const U32_MAX: u32 = 4_294_967_295;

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
        /// Forwarded payload byte length from frame metadata (`meta.payload_len()`,
        /// never the backing loan capacity `LeaseEvidence.extent`).
        extent: u64,
        /// Contiguous initialized prefix of the loaned storage in bytes
        /// (`extent <= initialized <= loan_capacity`).
        initialized: u64,
    },
}

impl CarrierBody {
    /// Size known without reading opaque data: byte length or forwarded loan extent.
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

/// Checked internal metadata placement mode derived only through
/// [`MetadataEvidence`] constructors.
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub(crate) enum MetadataMode {
    /// Unchanged ingress metadata bytes decode exactly in the egress grammar.
    Reused { raw_coverage: CoverageChange },
    /// Specified meaning- and context-preserving conversion output decodes
    /// exactly in the egress grammar.
    Converted {
        coverage: CoverageChange,
        declared_change: CoverageChange,
    },
    /// Neither unchanged reuse nor a specified conversion decodes in egress.
    Unsupported,
}

/// Opaque route-specific metadata evidence constructed only through checked
/// constructors.
///
/// All fields are private so callers cannot fabricate inconsistent decoding or
/// reuse verdicts.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct MetadataEvidence {
    mode: MetadataMode,
    claim: ProtectionClaim,
    layout: u32,
}

impl MetadataEvidence {
    /// Unchanged ingress metadata bytes are eligible and decode to the exact
    /// ingress meaning and protection context in the egress grammar.
    pub const fn reused(
        layout: u32,
        raw_coverage: CoverageChange,
        claim: ProtectionClaim,
    ) -> MetadataEvidence {
        MetadataEvidence {
            mode: MetadataMode::Reused { raw_coverage },
            claim,
            layout,
        }
    }

    /// Ingress metadata bytes are replaced by a specified, semantically sound
    /// egress conversion output.
    pub const fn converted(
        layout: u32,
        coverage: CoverageChange,
        declared_change: CoverageChange,
        claim: ProtectionClaim,
    ) -> MetadataEvidence {
        MetadataEvidence {
            mode: MetadataMode::Converted {
                coverage,
                declared_change,
            },
            claim,
            layout,
        }
    }

    /// Neither unchanged metadata reuse nor a specified conversion decodes in
    /// the egress grammar. Admission refuses the frame with
    /// [`ForwardError::MetadataUnsupported`].
    pub const fn unsupported(layout: u32) -> MetadataEvidence {
        MetadataEvidence {
            mode: MetadataMode::Unsupported,
            claim: ProtectionClaim::Unclaimed,
            layout,
        }
    }
}

/// Private derived header facts computed exclusively by
/// [`OpaqueCarrier::from_ingress`].
#[derive(Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub(crate) struct CarrierHeader {
    source: UUri,
    id: UUID,
    ttl_ms: u32,
    envelope_valid: bool,
    fields: u8,
    token_length: u32,
}

/// Immutable description of one checked ingress message.
///
/// Constructed exclusively by [`OpaqueCarrier::from_ingress`] from borrowed
/// [`UAttributesRef`], route source [`UUri`], forwarded payload length,
/// per-arrival [`LeaseEvidence`], and checked [`MetadataEvidence`].
#[must_use]
#[derive(Clone)]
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

const fn flag_u8(flag: bool) -> u8 {
    if flag {
        1
    } else {
        0
    }
}

const fn validate_has_payload(
    payload_len: Option<u32>,
    native_representation: Option<u64>,
    encoding: Option<up_core::EncodingId>,
) -> bool {
    if payload_len.is_none() {
        false
    } else if native_representation.is_none() {
        true
    } else {
        encoding.is_some()
    }
}

const fn is_serialized(body: CarrierBody) -> bool {
    matches!(body, CarrierBody::Serialized { .. })
}

fn measure_token(token: Option<&[u8]>) -> (u32, bool) {
    match token {
        None => (0, true),
        Some(bytes) => match up_core::platform::usize_to_u32(bytes.len()) {
            Some(len) => (len, true),
            None => (U32_MAX, false),
        },
    }
}

fn check_route_source(source: Option<&UUri>, route_source: &UUri) -> Result<UUri, ForwardError> {
    match source {
        None => Err(ForwardError::Malformed),
        Some(address) => {
            if *address == *route_source {
                Ok(route_source.clone())
            } else {
                Err(ForwardError::Unreserved)
            }
        }
    }
}

fn build_carrier_body(
    payload_len: Option<u32>,
    native_representation: Option<u64>,
    encoding: Option<up_core::EncodingId>,
    lease: LeaseEvidence,
) -> Result<CarrierBody, ForwardError> {
    match payload_len {
        None => match native_representation {
            None => Ok(CarrierBody::Absent),
            Some(_) => Err(ForwardError::LoanRejected),
        },
        Some(forwarded_len) => {
            if lease.payload_base == 0 || forwarded_len > lease.initialized_len {
                return Err(ForwardError::LoanRejected);
            }
            match native_representation {
                None => {
                    let encoding_id = match encoding {
                        Some(enc) => enc.0,
                        None => 0,
                    };
                    Ok(CarrierBody::Serialized {
                        encoding: encoding_id,
                        length: forwarded_len as u64,
                    })
                }
                Some(representation) => Ok(CarrierBody::Loaned {
                    representation,
                    extent: forwarded_len as u64,
                    initialized: lease.initialized_len as u64,
                }),
            }
        }
    }
}

impl OpaqueCarrier {
    /// Derive a checked ingress carrier directly from borrowed [`UAttributesRef`],
    /// the route's concrete source [`UUri`], forwarded payload length
    /// (`meta.payload_len()`), optional native representation identifier,
    /// per-arrival [`LeaseEvidence`], and checked [`MetadataEvidence`].
    ///
    /// Enforces:
    /// - valid uProtocol UUIDv7 (`UUID::is_uprotocol`),
    /// - full [`UUri`] equality between `attrs.source` and `route_source`,
    /// - valid [`LeaseEvidence`] (`LeaseEvidence::is_valid`),
    /// - non-zero `lease.payload_base` whenever a payload is present,
    /// - strict separation of forwarded payload length (`payload_len`) from
    ///   loan capacity (`lease.extent`), checking
    ///   `forwarded_len <= lease.initialized_len <= lease.extent`,
    /// - internal envelope validation via [`UAttributesRef::validate`] and
    ///   computed header field width (`5..=12`).
    ///
    /// # Errors
    ///
    /// * [`ForwardError::Malformed`] when `attrs.id` is absent or not a
    ///   uProtocol UUIDv7, or when `attrs.source` is absent.
    /// * [`ForwardError::Unreserved`] when `attrs.source` does not equal
    ///   `route_source` by full [`UUri`] equality.
    /// * [`ForwardError::LoanRejected`] when `lease` is invalid, a present
    ///   payload has `payload_base == 0`, an absent payload specifies a native
    ///   representation, or `forwarded_len > lease.initialized_len`.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_core::{
    ///     EncodingId, LeaseEvidence, LoanAccessClass, TopicAddress, UAttributesRef, UUri, UUID,
    /// };
    /// use up_streamer_core::{
    ///     CoverageChange, ForwardError, MetadataEvidence, OpaqueCarrier, ProtectionClaim,
    /// };
    ///
    /// let topic = UUri::local(0x10A, 1, 1, 0x8001).expect("concrete topic");
    /// let id = UUID::from_words((1000 << 16) | 0x7000, 1 << 63);
    /// let attrs = UAttributesRef::publish(id, TopicAddress::new(&topic).expect("topic"))
    ///     .expect("valid id")
    ///     .with_encoding(EncodingId(1));
    /// let lease = LeaseEvidence {
    ///     payload_base: 64,
    ///     payload_align: 64,
    ///     extent: 64,
    ///     initialized_len: 16,
    ///     generation: 0,
    ///     access_class: LoanAccessClass::Held,
    /// };
    /// let evidence = MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed);
    /// let carrier = OpaqueCarrier::from_ingress(&attrs, &topic, Some(3), None, lease, evidence)?;
    /// assert_eq!((carrier.created_ms(), carrier.header_width(), carrier.body().size()), (1000, 6, 3));
    ///
    /// let other = UUri::local(0x10B, 1, 1, 0x8001).expect("other topic");
    /// assert_eq!(
    ///     OpaqueCarrier::from_ingress(&attrs, &other, Some(3), None, lease, evidence),
    ///     Err(ForwardError::Unreserved)
    /// );
    /// # Ok::<(), ForwardError>(())
    /// ```
    pub fn from_ingress(
        attrs: &UAttributesRef<'_>,
        route_source: &UUri,
        payload_len: Option<u32>,
        native_representation: Option<u64>,
        lease: LeaseEvidence,
        evidence: MetadataEvidence,
    ) -> Result<OpaqueCarrier, ForwardError> {
        let id = match attrs.id {
            Some(id) if id.is_uprotocol() => id,
            _ => return Err(ForwardError::Malformed),
        };
        let validate_payload =
            validate_has_payload(payload_len, native_representation, attrs.encoding);
        let attrs_valid = attrs.validate(validate_payload).is_ok();
        let source = match check_route_source(attrs.source, route_source) {
            Ok(uri) => uri,
            Err(cause) => return Err(cause),
        };
        if !lease.is_valid() {
            return Err(ForwardError::LoanRejected);
        }
        let body =
            match build_carrier_body(payload_len, native_representation, attrs.encoding, lease) {
                Ok(body) => body,
                Err(cause) => return Err(cause),
            };
        let (token_length, token_len_ok) = measure_token(attrs.token);
        let has_serialized = is_serialized(body);
        let fields = 5u8
            .saturating_add(flag_u8(attrs.sink.is_some()))
            .saturating_add(flag_u8(attrs.token.is_some()))
            .saturating_add(flag_u8(attrs.request_id.is_some()))
            .saturating_add(flag_u8(attrs.commstatus.is_some()))
            .saturating_add(flag_u8(attrs.permission_level.is_some()))
            .saturating_add(flag_u8(attrs.traceparent.is_some()))
            .saturating_add(flag_u8(has_serialized));
        let envelope_valid = token_len_ok & attrs_valid;
        Ok(OpaqueCarrier {
            header: CarrierHeader {
                source,
                id,
                ttl_ms: attrs.ttl,
                envelope_valid,
                fields,
                token_length,
            },
            payload: body,
            evidence,
        })
    }

    /// Exact source address of the ingress carrier.
    #[must_use]
    pub const fn source(&self) -> &UUri {
        &self.header.source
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
    /// use up_core::{LeaseEvidence, LoanAccessClass, TopicAddress, UAttributesRef, UUri, UUID};
    /// use up_streamer_core::{
    ///     CoverageChange, ForwardError, MetadataEvidence, OpaqueCarrier, ProtectionClaim,
    /// };
    ///
    /// let topic = UUri::local(0x10A, 1, 1, 0x8001).expect("topic");
    /// let id = UUID::from_words((1000 << 16) | 0x7000, 1 << 63);
    /// let attrs = UAttributesRef::publish(id, TopicAddress::new(&topic).expect("topic"))
    ///     .expect("valid id")
    ///     .with_ttl(50);
    /// let lease = LeaseEvidence {
    ///     payload_base: 0,
    ///     payload_align: 64,
    ///     extent: 0,
    ///     initialized_len: 0,
    ///     generation: 0,
    ///     access_class: LoanAccessClass::Held,
    /// };
    /// let evidence = MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed);
    /// let frame = OpaqueCarrier::from_ingress(&attrs, &topic, None, None, lease, evidence)?;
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
        self.header.envelope_valid
    }

    pub(crate) const fn fields(&self) -> u8 {
        self.header.fields
    }

    /// Whether the checked metadata evidence reuses unchanged ingress bytes.
    pub(crate) const fn reuses_metadata(&self) -> bool {
        matches!(self.evidence.mode, MetadataMode::Reused { .. })
    }

    /// Whether either unchanged reuse or a sound specified conversion is supported.
    pub(crate) const fn metadata_supported(&self) -> bool {
        !matches!(self.evidence.mode, MetadataMode::Unsupported)
    }

    /// Placement on an egress leg. The payload stays the binding's original.
    pub(crate) const fn placement(
        &self,
        egress: CarrierLeg,
        access: LoanAccess,
        output_layout: u32,
    ) -> CarrierPlacement {
        let reuse = self.reuses_metadata();
        let (covered, declared_kept) = match self.evidence.mode {
            MetadataMode::Reused { raw_coverage } => (raw_coverage, true),
            MetadataMode::Converted {
                coverage,
                declared_change,
            } => (
                coverage,
                matches!(declared_change, CoverageChange::Unchanged),
            ),
            MetadataMode::Unsupported => (CoverageChange::Changed, false),
        };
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
    use up_core::{EncodingId, LoanAccessClass, UMessageType, UPriority};

    fn test_topic(service: u16) -> UUri {
        UUri::local(service, 1, 1, 0x8001).expect("concrete topic")
    }

    fn absent_lease() -> LeaseEvidence {
        LeaseEvidence {
            payload_base: 0,
            payload_align: 64,
            extent: 0,
            initialized_len: 0,
            generation: 0,
            access_class: LoanAccessClass::Held,
        }
    }

    fn present_lease(extent: u32, initialized_len: u32, base: usize) -> LeaseEvidence {
        LeaseEvidence {
            payload_base: base,
            payload_align: 64,
            extent,
            initialized_len,
            generation: 1,
            access_class: LoanAccessClass::Held,
        }
    }

    fn valid_evidence() -> MetadataEvidence {
        MetadataEvidence::reused(0, CoverageChange::Unchanged, ProtectionClaim::Unclaimed)
    }

    fn raw_attrs<'a>(source: Option<&'a UUri>, id: Option<UUID>, ttl: u32) -> UAttributesRef<'a> {
        UAttributesRef {
            kind: Some(UMessageType::Publish),
            id,
            source,
            sink: None,
            priority: UPriority::CS4.to_i32(),
            ttl,
            permission_level: None,
            token: None,
            request_id: None,
            commstatus: None,
            traceparent: None,
            encoding: None,
        }
    }

    #[test]
    fn non_uprotocol_uuids_fail_closed_in_from_ingress_and_check_expiry() {
        let topic = test_topic(0x10A);
        let v4 = UUID::from_words((1000 << 16) | 0x4000, 1 << 63);
        let bad_variant = UUID::from_words((1000 << 16) | 0x7000, 0xc000_0000_0000_0000);
        for bad_id in [UUID::NIL, v4, bad_variant] {
            assert!(!bad_id.is_uprotocol());
            let attrs = raw_attrs(Some(&topic), Some(bad_id), 50);
            assert_eq!(
                OpaqueCarrier::from_ingress(
                    &attrs,
                    &topic,
                    None,
                    None,
                    absent_lease(),
                    valid_evidence()
                ),
                Err(ForwardError::Malformed)
            );
            // Defense-in-depth: even if constructed directly, positive TTL fails closed.
            let direct = OpaqueCarrier {
                header: CarrierHeader {
                    source: topic.clone(),
                    id: bad_id,
                    ttl_ms: 50,
                    envelope_valid: true,
                    fields: 5,
                    token_length: 0,
                },
                payload: CarrierBody::Absent,
                evidence: valid_evidence(),
            };
            assert_eq!(direct.check_expiry(Some(0)), Err(ForwardError::Expired));
            assert_eq!(direct.check_expiry(Some(1000)), Err(ForwardError::Expired));
            assert_eq!(direct.check_expiry(None), Err(ForwardError::Expired));

            let no_ttl = OpaqueCarrier {
                header: CarrierHeader {
                    source: topic.clone(),
                    id: bad_id,
                    ttl_ms: 0,
                    envelope_valid: true,
                    fields: 5,
                    token_length: 0,
                },
                payload: CarrierBody::Absent,
                evidence: valid_evidence(),
            };
            assert_eq!(no_ttl.check_expiry(Some(1000)), Ok(()));
            assert_eq!(no_ttl.check_expiry(None), Ok(()));
        }
    }

    #[test]
    fn from_ingress_enforces_full_uri_equality_payload_base_and_extent_bounds() {
        let topic_a = test_topic(0x10A);
        let topic_b = test_topic(0x10B);
        let id = UUID::from_words((1000 << 16) | 0x7000, 1 << 63);
        let mut attrs = raw_attrs(Some(&topic_a), Some(id), 0);
        attrs.encoding = Some(EncodingId(1));

        // Missing source is malformed; mismatched source is unreserved by full URI equality.
        let missing_src = raw_attrs(None, Some(id), 0);
        assert_eq!(
            OpaqueCarrier::from_ingress(
                &missing_src,
                &topic_a,
                None,
                None,
                absent_lease(),
                valid_evidence()
            ),
            Err(ForwardError::Malformed)
        );
        assert_eq!(
            OpaqueCarrier::from_ingress(
                &attrs,
                &topic_b,
                Some(8),
                None,
                present_lease(64, 16, 64),
                valid_evidence()
            ),
            Err(ForwardError::Unreserved)
        );

        // Null payload_base for present payload is rejected.
        assert_eq!(
            OpaqueCarrier::from_ingress(
                &attrs,
                &topic_a,
                Some(8),
                None,
                present_lease(64, 16, 0),
                valid_evidence()
            ),
            Err(ForwardError::LoanRejected)
        );
        assert_eq!(
            OpaqueCarrier::from_ingress(
                &attrs,
                &topic_a,
                Some(8),
                Some(9),
                present_lease(64, 16, 0),
                valid_evidence()
            ),
            Err(ForwardError::LoanRejected)
        );

        // forwarded_len <= initialized_len <= loan_capacity keeps extent strictly separate from capacity.
        let loan = OpaqueCarrier::from_ingress(
            &attrs,
            &topic_a,
            Some(12),
            Some(9),
            present_lease(128, 32, 64),
            valid_evidence(),
        )
        .expect("12 <= 32 <= 128 admitted");
        assert_eq!(
            loan.body(),
            CarrierBody::Loaned {
                representation: 9,
                extent: 12,
                initialized: 32,
            }
        );
        assert_eq!(loan.body().size(), 12);

        // forwarded_len > initialized_len rejected.
        assert_eq!(
            OpaqueCarrier::from_ingress(
                &attrs,
                &topic_a,
                Some(33),
                Some(9),
                present_lease(128, 32, 64),
                valid_evidence()
            ),
            Err(ForwardError::LoanRejected)
        );

        // initialized_len > extent (invalid lease) rejected.
        assert_eq!(
            OpaqueCarrier::from_ingress(
                &attrs,
                &topic_a,
                Some(12),
                Some(9),
                present_lease(32, 64, 64),
                valid_evidence()
            ),
            Err(ForwardError::LoanRejected)
        );
    }
}
