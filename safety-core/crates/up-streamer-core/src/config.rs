// SPDX-License-Identifier: Apache-2.0

//! Raw route descriptions, checked when they are added to a deployment.
//!
//! Every deployment capacity is a const generic, so nothing here limits how
//! many monitors a route declares (`M`) or encodings its filter admits (`E`).

use crate::carrier::{CarrierLeg, LoanAccess, NativeIdentity};
use up_core::{UCode, UUri};

/// Static non-waiting overflow strategy.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub enum OverflowStrategy {
    /// Refuse the incoming frame.
    Newest,
    /// Evict the oldest runnable reservation.
    Oldest,
    /// Binding-specific all-or-nothing refusal.
    Atomic,
}

/// Named filter admitting at most `E` serialized representations.
///
/// `None` entries are unused and admit nothing.
#[must_use]
#[cfg_attr(not(charon), derive(Clone, Debug, PartialEq, Eq))]
pub struct EncodingFilter<const E: usize> {
    /// Filter identity, reported with every denial.
    pub filter: u32,
    /// Admitted representation identifiers.
    pub accepted: [Option<u16>; E],
}

impl<const E: usize> EncodingFilter<E> {
    /// Whether the filter admits `encoding`.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_streamer_core::EncodingFilter;
    ///
    /// let filter = EncodingFilter { filter: 6, accepted: [Some(2), Some(3), None] };
    /// assert!(filter.accepts(3) && !filter.accepts(1));
    /// ```
    #[must_use]
    pub fn accepts(&self, encoding: u16) -> bool {
        let mut index: usize = 0;
        while index < E {
            match self.accepted.get(index) {
                Some(Some(accepted)) if *accepted == encoding => return true,
                _ => {}
            }
            index = index.saturating_add(1);
        }
        false
    }
}

/// The bit that stands for one canonical status code.
pub(crate) const fn code_bit(code: UCode) -> u32 {
    match code {
        UCode::Ok => 0x0000_0001,
        UCode::Cancelled => 0x0000_0002,
        UCode::Unknown => 0x0000_0004,
        UCode::InvalidArgument => 0x0000_0008,
        UCode::DeadlineExceeded => 0x0000_0010,
        UCode::NotFound => 0x0000_0020,
        UCode::AlreadyExists => 0x0000_0040,
        UCode::PermissionDenied => 0x0000_0080,
        UCode::ResourceExhausted => 0x0000_0100,
        UCode::FailedPrecondition => 0x0000_0200,
        UCode::Aborted => 0x0000_0400,
        UCode::OutOfRange => 0x0000_0800,
        UCode::Unimplemented => 0x0000_1000,
        UCode::Internal => 0x0000_2000,
        UCode::Unavailable => 0x0000_4000,
        UCode::DataLoss => 0x0000_8000,
        UCode::Unauthenticated => 0x0001_0000,
    }
}

/// Set of canonical status codes. It holds any number of them.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash, Default))]
pub struct RetryCodes {
    members: u32,
}

impl RetryCodes {
    /// The empty set.
    ///
    /// # Examples
    ///
    /// ```
    /// use up_core::UCode;
    /// use up_streamer_core::RetryCodes;
    ///
    /// let codes = RetryCodes::new()
    ///     .including(UCode::Unavailable)
    ///     .including(UCode::Internal);
    /// assert!(codes.contains(UCode::Unavailable) && codes.contains(UCode::Internal));
    /// assert!(!codes.contains(UCode::NotFound));
    /// ```
    #[must_use = "the constructed set is the only result"]
    pub const fn new() -> RetryCodes {
        RetryCodes { members: 0 }
    }

    /// The set with `code` added.
    #[must_use = "the extended set is the only result"]
    pub const fn including(self, code: UCode) -> RetryCodes {
        RetryCodes {
            members: self.members | code_bit(code),
        }
    }

    /// Whether `code` is a member.
    #[must_use]
    pub const fn contains(&self, code: UCode) -> bool {
        self.members & code_bit(code) != 0
    }
}

/// Legs of a route and how it moves a payload between them.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct RoutePath {
    /// Ingress leg.
    pub ingress: CarrierLeg,
    /// Egress leg.
    pub egress: CarrierLeg,
    /// Ingress leg's bound native identity, when this route carries a native representation.
    pub ingress_native: Option<NativeIdentity>,
    /// Egress leg's bound native identity, when this route carries a native representation.
    pub egress_native: Option<NativeIdentity>,
    /// Setup-time loan access classification.
    pub loan_access: LoanAccess,
    /// Egress metadata layout.
    pub output_layout: u32,
}

/// Which payload representations a route forwards.
#[must_use]
#[cfg_attr(not(charon), derive(Clone, Debug, PartialEq, Eq))]
pub struct PayloadPolicy<const E: usize> {
    /// Declared full native identity (`name`, `encoding`, `alignment`), if any.
    pub declared_native: Option<NativeIdentity>,
    /// Encoding filter for serialized carriers, if any.
    pub encoding_filter: Option<EncodingFilter<E>>,
}

/// Size limits of one route.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct RouteLimits {
    /// Byte or extent limit of a payload.
    pub max_payload: u64,
    /// Token limit in bytes.
    pub max_token: u32,
    /// Header fields the egress envelope represents.
    pub envelope_fields: u8,
}

/// When a failed submit may be retried.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct RetryPolicy {
    /// Retries after the first attempt.
    pub retries: u8,
    /// Transient next-hop statuses.
    pub transient: RetryCodes,
    /// Independently retryable next-hop statuses.
    pub eligible: RetryCodes,
}

/// How many occurrences a route holds and what gives way when it is full.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq))]
pub struct QueuePolicy {
    /// Retained reservations, at most `capacity`.
    pub retention: usize,
    /// Total forward slots: live, retained and awaiting release.
    pub capacity: usize,
    /// Overflow strategy.
    pub overflow: OverflowStrategy,
}

/// Raw description of one static route, checked by
/// [`ForwardRoute::new`](crate::ForwardRoute::new).
///
/// `M` monitors can be declared and the encoding filter admits up to `E`
/// representations. `Clone` but not `Copy`, since it owns a concrete [`UUri`]
/// and depends on both capacities.
#[must_use]
#[cfg_attr(not(charon), derive(Clone, Debug, PartialEq, Eq))]
pub struct RouteDescriptor<const M: usize, const E: usize> {
    /// Route identity, unique in the deployment.
    pub id: u32,
    /// Exact concrete reserved source address, unique in the deployment.
    pub source: UUri,
    /// Legs and loan access.
    pub path: RoutePath,
    /// Accepted payload representations.
    pub payload: PayloadPolicy<E>,
    /// Size limits.
    pub limits: RouteLimits,
    /// Retry policy.
    pub retry: RetryPolicy,
    /// Forward slots, retention and overflow.
    pub queue: QueuePolicy,
    /// Trip condition of each monitor, by setup index. All `Some` entries must
    /// precede all unused (`None`) entries. The indices never change.
    pub monitors: [Option<u32>; M],
}

/// Why a deployment refused a route. The deployment is unchanged in every case.
#[must_use]
#[derive(Copy, Clone)]
#[cfg_attr(not(charon), derive(Debug, PartialEq, Eq, Hash))]
pub enum RouteConfigError {
    /// More reservations are retained than the route has forward slots.
    RetentionExceedsCapacity,
    /// A monitor follows an unused position, leaving a gap in the setup indices.
    SparseMonitors,
    /// The reserved source address is invalid or contains a wildcard component.
    InvalidSource,
    /// The retention is larger than the queue storage `R`.
    RetentionExceedsStorage,
    /// The capacity is larger than the forward-slot storage `S`.
    CapacityExceedsStorage,
    /// Another route already has this identity.
    DuplicateId,
    /// Another route already reserves this source address.
    DuplicateSource,
    /// All `N` route positions are taken.
    DeploymentFull,
}

// Cold impls: `not(charon)` keeps `core::fmt` out of the proof model, and
// `#[inline]` keeps it out of the crate's own object code.
#[cfg(not(charon))]
impl core::fmt::Display for RouteConfigError {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::RetentionExceedsCapacity => "retention exceeds the route's own capacity",
            Self::SparseMonitors => "a declared monitor follows an unused position",
            Self::InvalidSource => "the route source address is invalid or contains a wildcard",
            Self::RetentionExceedsStorage => "retention exceeds the queue storage",
            Self::CapacityExceedsStorage => "capacity exceeds the forward-slot storage",
            Self::DuplicateId => "another route has the same identity",
            Self::DuplicateSource => "another route reserves the same source address",
            Self::DeploymentFull => "every route position of the deployment is taken",
        })
    }
}

#[cfg(not(charon))]
impl core::error::Error for RouteConfigError {}
