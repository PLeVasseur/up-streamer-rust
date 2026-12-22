// SPDX-License-Identifier: Apache-2.0

//! Validated Streamer deployment descriptor.

use crate::carrier::{CarrierLeg, LoanAccess};
use crate::forwarding::StreamerError;
use crate::routing::ForwardRoute;

/// Largest status wire number.
const LAST_STATUS: u8 = 16;

/// Static non-waiting overflow strategy.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub enum OverflowStrategy {
    /// Refuse the incoming frame.
    Newest,
    /// Evict the oldest runnable reservation.
    Oldest,
    /// Binding-specific all-or-nothing refusal.
    Atomic,
}

/// Named filter admitting at most two serialized representations.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub struct EncodingFilter {
    /// Filter identity, reported with every denial.
    pub filter: u32,
    /// Admitted representation identifiers.
    pub accepted: [u16; 2],
}

/// Set of up to four status wire numbers. Numbers above 16 never match.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub struct RetryCodes {
    codes: [u8; 4],
}

impl RetryCodes {
    /// Build a set from up to four wire numbers. Repeat a number to use fewer.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_streamer_core::RetryCodes;
    ///
    /// let codes = RetryCodes::new([14, 13, 200, 200]);
    /// assert!(codes.contains(14) && codes.contains(13));
    /// assert!(!codes.contains(200) && !codes.contains(3));
    /// ```
    pub fn new(codes: [u8; 4]) -> RetryCodes {
        RetryCodes { codes }
    }

    /// Whether `status` is a member.
    #[must_use]
    pub fn contains(&self, status: u8) -> bool {
        let [a, b, c, d] = self.codes;
        status <= LAST_STATUS && (a == status || b == status || c == status || d == status)
    }
}

/// Raw description of one static route, checked by [`ForwardRoute::new`].
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub struct RouteDescriptor {
    /// Route identity, unique in the deployment.
    pub id: u32,
    /// Exact reserved-address key of the ingress source.
    pub source: u64,
    /// Ingress leg.
    pub ingress: CarrierLeg,
    /// Egress leg.
    pub egress: CarrierLeg,
    /// Setup-time loan access classification.
    pub loan_access: LoanAccess,
    /// Egress metadata layout.
    pub output_layout: u32,
    /// Declared loan representation, if any.
    pub representation: Option<u64>,
    /// Encoding filter for serialized carriers, if any.
    pub encoding_filter: Option<EncodingFilter>,
    /// Byte or extent limit.
    pub max_payload: u64,
    /// Token limit in bytes.
    pub max_token: u64,
    /// Header fields the egress envelope represents.
    pub envelope_fields: u8,
    /// Retained reservations, at most four.
    pub retention: u8,
    /// Retries after the first attempt.
    pub retries: u8,
    /// Transient next-hop statuses.
    pub transient: RetryCodes,
    /// Independently retryable next-hop statuses.
    pub eligible: RetryCodes,
    /// Overflow strategy.
    pub overflow: OverflowStrategy,
    /// Total forward slots: live, retained and awaiting release.
    pub capacity: u32,
    /// Trip condition of each declared monitor, by setup index.
    pub monitors: [u32; 2],
    /// Declared monitors, at most two.
    pub monitor_count: u8,
}

/// Deployment of one or two routes with unique identities and distinct
/// reserved source addresses.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug))]
pub struct ValidatedStreamerConfig {
    first: ForwardRoute,
    second: Option<ForwardRoute>,
}

impl ValidatedStreamerConfig {
    /// Validate a deployment before any route is activated.
    ///
    /// # Errors
    ///
    /// Returns [`StreamerError::InvalidRoute`] when a descriptor violates a
    /// route bound and [`StreamerError::DuplicateRoute`] when both routes
    /// share an identity or a reserved source address.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_streamer_core::{
    ///     CarrierBody, CarrierHeader, CarrierLeg, ConversionEvidence, CoverageChange, EgressDecoding,
    ///     EnvelopeCheck, ForwardRoute, LoanAccess, MetadataEvidence, MetadataReuse, OpaqueCarrier,
    ///     OverflowStrategy, ProtectionClaim, RetryCodes, RouteDescriptor, RouteGate, StreamerError,
    ///     ValidatedStreamerConfig,
    /// };
    /// let descriptor = RouteDescriptor {
    ///     id: 1,
    ///     source: 10,
    ///     ingress: CarrierLeg::Slot,
    ///     egress: CarrierLeg::Slot,
    ///     loan_access: LoanAccess::Held,
    ///     output_layout: 0,
    ///     representation: None,
    ///     encoding_filter: None,
    ///     max_payload: 64,
    ///     max_token: 8,
    ///     envelope_fields: 12,
    ///     retention: 2,
    ///     retries: 1,
    ///     transient: RetryCodes::new([14; 4]),
    ///     eligible: RetryCodes::new([14; 4]),
    ///     overflow: OverflowStrategy::Oldest,
    ///     capacity: 8,
    ///     monitors: [7, 0],
    ///     monitor_count: 1,
    /// };
    /// # let _ = (CarrierHeader::clone, MetadataEvidence::clone, CarrierBody::Absent, RouteGate::Open);
    /// # let _ = (OpaqueCarrier::new, EnvelopeCheck::Valid, MetadataReuse::Eligible, EgressDecoding::Exact);
    /// # let _ = (CoverageChange::Unchanged, ConversionEvidence::Absent, ProtectionClaim::Claimed);
    /// # let _ = ForwardRoute::new;
    /// let mut second = descriptor;
    /// second.id = 2;
    /// let clash = ValidatedStreamerConfig::new(descriptor, Some(second));
    /// assert!(clash.err() == Some(StreamerError::DuplicateRoute));
    /// second.source = 11;
    /// let both = ValidatedStreamerConfig::new(descriptor, Some(second));
    /// assert!(both.is_ok_and(|d| d.primary().id() == 1));
    /// ```
    pub fn new(
        primary: RouteDescriptor,
        secondary: Option<RouteDescriptor>,
    ) -> Result<ValidatedStreamerConfig, StreamerError> {
        let first = match ForwardRoute::new(primary) {
            Ok(route) => route,
            Err(error) => return Err(error),
        };
        match secondary {
            None => Ok(ValidatedStreamerConfig {
                first,
                second: None,
            }),
            Some(descriptor) => {
                let second = match ForwardRoute::new(descriptor) {
                    Ok(route) => route,
                    Err(error) => return Err(error),
                };
                if first.id() == second.id() || first.source_key() == second.source_key() {
                    Err(StreamerError::DuplicateRoute)
                } else {
                    Ok(ValidatedStreamerConfig {
                        first,
                        second: Some(second),
                    })
                }
            }
        }
    }

    /// First route.
    pub fn primary(&self) -> ForwardRoute {
        self.first
    }

    /// Second route, if deployed.
    #[must_use]
    pub fn secondary(&self) -> Option<ForwardRoute> {
        self.second
    }
}
