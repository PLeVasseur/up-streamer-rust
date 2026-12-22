// SPDX-License-Identifier: Apache-2.0
//! check-target-elf probe for up-streamer-core C2: opaque inputs keep every public operation of
//! `carrier`, `config`, `routing`, `queue`, `forwarding` and `watchdog` in the linked image.

use core::hint::black_box;
use up_streamer_core::{
    failure_disposition, retry_disposition, victim_cause, CarrierBody, CarrierHeader, CarrierLeg,
    ConversionEvidence, CoverageChange, EgressDecoding, EncodingFilter, EnvelopeCheck,
    ForwardAttempt, ForwardQueue, ForwardReport, ForwardRoute, LoanAccess, LossCounters,
    MetadataEvidence, MetadataReuse, OpaqueCarrier, OverflowStrategy, QueueCapacity, RetryCodes,
    ReverseReservation, RouteClosure, RouteDescriptor, RouteGate, SettlementState, StreamerError,
    UStreamerKernel, ValidatedStreamerConfig, WorkerLane, WorkerWatchdog,
};

fn evidence(layout: u32) -> MetadataEvidence {
    MetadataEvidence {
        reuse: MetadataReuse::Eligible,
        raw_decoding: EgressDecoding::Exact,
        raw_coverage: CoverageChange::Unchanged,
        conversion: ConversionEvidence::Present {
            decoding: EgressDecoding::Exact,
            coverage: CoverageChange::Changed,
        },
        declared_change: CoverageChange::Unchanged,
        claim: up_streamer_core::ProtectionClaim::Claimed,
        layout,
    }
}

fn descriptor(id: u32, source: u64) -> RouteDescriptor {
    RouteDescriptor {
        id,
        source,
        ingress: CarrierLeg::Slot,
        egress: CarrierLeg::Slot,
        loan_access: LoanAccess::Held,
        output_layout: 0,
        representation: Some(9),
        encoding_filter: Some(EncodingFilter { filter: 3, accepted: [1, 2] }),
        max_payload: 64,
        max_token: 8,
        envelope_fields: 12,
        retention: 2,
        retries: 1,
        transient: RetryCodes::new([14; 4]),
        eligible: RetryCodes::new([14; 4]),
        overflow: OverflowStrategy::Oldest,
        capacity: 8,
        monitors: [7, 8],
        monitor_count: 1,
    }
}

#[no_mangle]
pub fn audit_carrier(source: u64, wall: Option<u64>, body: CarrierBody) -> Option<OpaqueCarrier> {
    let header = CarrierHeader {
        source,
        id_high: black_box(1000 << 16),
        ttl_ms: black_box(50),
        envelope: EnvelopeCheck::Valid,
        fields: black_box(6),
        token_length: black_box(2),
    };
    let _ = black_box(body.size());
    let _ = black_box(body.is_present());
    let _ = black_box(body == CarrierBody::Absent);
    match black_box(OpaqueCarrier::new(header, body, evidence(black_box(0)))) {
        Ok(c) => {
            let _ = black_box(c.source());
            let _ = black_box(c.body());
            let _ = black_box(c.created_ms());
            let _ = black_box(c.header_width());
            let _ = black_box(c.expiry(wall));
            Some(c)
        }
        Err(e) => {
            let _ = black_box(e == StreamerError::Malformed);
            None
        }
    }
}

#[no_mangle]
pub fn audit_route(id: u32, frame: &OpaqueCarrier, wall: Option<u64>, closure: RouteClosure) {
    let codes = black_box(RetryCodes::new([1, 2, 3, 14]));
    let _ = black_box(codes.contains(black_box(14)));
    if let Ok(r) = black_box(ForwardRoute::new(descriptor(id, 5))) {
        let _ = black_box(r.id());
        let _ = black_box(r.retries());
        let _ = black_box(r.reserves(frame));
        let _ = black_box(r.check_body(&frame.body()));
        let _ = black_box(r.limits(frame));
        let _ = black_box(r.refusal(frame, RouteGate::Open, wall));
        if let Ok(p) = black_box(r.admit(frame, RouteGate::Open, wall)) {
            let _ = black_box(p == black_box(p));
        }
        let _ = black_box(r.declares(closure));
        let _ = black_box(ForwardAttempt::plan(&r, black_box(3), black_box(1), &frame.body()));
        let d = black_box(retry_disposition(&r, black_box(14), black_box(true), black_box(1)));
        let _ = black_box(d == black_box(d));
        let d = failure_disposition(&r, frame, RouteGate::Closed, wall, 14, false, 1);
        let _ = black_box(d);
        let _ = black_box(victim_cause(frame, black_box(RouteGate::Open), wall));
    }
}

#[no_mangle]
pub fn audit_kernel(frame: &OpaqueCarrier, wall: Option<u64>, cause: StreamerError) {
    let config = ValidatedStreamerConfig::new(descriptor(1, 5), Some(descriptor(2, 6)));
    if let Ok(config) = black_box(config) {
        let _ = black_box(config.primary());
        let _ = black_box(config.secondary());
        let mut k = UStreamerKernel::new(config);
        let _ = black_box(k.route_for(frame));
        let a = black_box(k.ingest(frame, black_box(QueueCapacity::Full), wall));
        let _ = black_box(a == black_box(a));
        let _ = black_box(k.close(black_box(1), RouteClosure::Disabled));
        let _ = black_box(k.forwarded(black_box(1), black_box(0)));
        let _ = black_box(k.discard(black_box(2), black_box(0), cause));
        let _ = black_box(k.release(black_box(2)));
        let _ = black_box(k.unreserved());
        let _ = black_box(k.occupied(1));
        let _ = black_box(k.awaiting_release(1));
        let _ = black_box(k.gate(1));
        let _ = black_box(k.closure(1));
        let _ = black_box(k.losses(1));
        let _ = black_box(k.retained(1));
    }
}

#[no_mangle]
pub fn audit_queue(frame: &OpaqueCarrier, ordinal: u64) {
    if let Ok(mut q) = black_box(ForwardQueue::new(black_box(4))) {
        let _ = black_box(q.retention());
        let _ = black_box(q.park(ordinal, *frame));
        let _ = black_box(q.len());
        let _ = black_box(q.is_empty());
        let _ = black_box(q.contains(ordinal));
        let _ = black_box(q.has_room(ordinal));
        let _ = black_box(q.stage(ordinal) == Some(SettlementState::Parked));
        let _ = black_box(q.carrier(ordinal));
        let _ = black_box(q.oldest_parked());
        let _ = black_box(q.mark_invoked(ordinal));
        let _ = black_box(q.remove(ordinal));
    }
    let _ = black_box(QueueCapacity::Leave == black_box(QueueCapacity::Full));
    let mut r = ReverseReservation::vacant();
    let _ = black_box(r.claim(ordinal));
    let _ = black_box(r.owner());
    let _ = black_box(r.release(ordinal));
}

#[no_mangle]
pub fn audit_forwarding(cause: StreamerError, report: ForwardReport) {
    let _ = black_box(cause.bucket());
    let _ = black_box(report.failure_status());
    let mut c = LossCounters::new(black_box(Some(6)));
    let _ = black_box(c.record(cause));
    let _ = black_box(c.count(cause));
    let _ = black_box(c.has_overflowed(cause));
    let _ = black_box(LossCounters::default());
    let _ = black_box(cause == black_box(StreamerError::Full));
    let mut w = WorkerWatchdog::new(black_box(2), black_box(1));
    let _ = black_box(w.charge(black_box(WorkerLane::Secondary)));
    let _ = black_box(w.is_exhausted());
    let _ = black_box(w.spent(WorkerLane::Primary));
    let _ = black_box(WorkerLane::Primary == black_box(WorkerLane::Secondary));
    w.rearm();
    let _ = black_box(w);
}

/// Entry driven by the harness runtime; `black_box` keeps every probe live.
pub fn uvh_audit_entry() {
    let body = black_box(CarrierBody::Serialized { encoding: 1, length: 3 });
    if let Some(frame) = audit_carrier(black_box(5), black_box(Some(1000)), body) {
        audit_route(black_box(1), &frame, black_box(Some(1000)), black_box(RouteClosure::Disabled));
        audit_kernel(&frame, black_box(None), black_box(StreamerError::Expired));
        audit_queue(&frame, black_box(7));
    }
    audit_forwarding(black_box(StreamerError::Failed { status: 3 }), black_box(ForwardReport::AckLost));
}

/// Freestanding memory routines for the audited image: the platform runtime the safety core
/// requires (`memcpy`/`memset` and the ARM EABI `__aeabi_mem*` entry points). Outside the
/// production crate, which forbids unsafe code.
///
/// Each routine is a volatile byte loop. LLVM cannot turn a volatile loop back into a
/// `memcpy`/`memset` libcall, and no entry point calls another libcall-named symbol, so there is
/// no recursion and every routine is a leaf with a `.stack_sizes` record. Copies move each byte
/// as a `MaybeUninit<u8>`, so an uninitialized source byte (struct padding, the inactive part
/// of an enum) is copied as it is and never read as a `u8` value.
///
/// The entry points follow the C and ARM run-time ABI contracts their callers (compiler-emitted
/// aggregate moves and fills) rely on. Each is exported once per image (`#[no_mangle]`), and the
/// image is single-threaded.
#[allow(unsafe_code)]
#[deny(unsafe_op_in_unsafe_fn)]
pub mod uvh_mem {
    use core::mem::MaybeUninit;
    use core::ptr::{read_volatile, write_volatile};

    /// Copy `n` bytes from `src` to `dst`, preserving each byte's initialization state.
    ///
    /// # Safety
    ///
    /// `src` must be valid for reads and `dst` valid for writes of `n` bytes, the two ranges
    /// must not overlap, and no other access to either range may run during the copy.
    #[inline(always)]
    unsafe fn uvh_copy(dst: *mut u8, src: *const u8, n: usize) {
        let dst = dst.cast::<MaybeUninit<u8>>();
        let src = src.cast::<MaybeUninit<u8>>();
        let mut i = 0usize;
        while i < n {
            // SAFETY: `i < n`, so both offsets lie inside the ranges the caller guarantees
            // valid, and an in-bounds offset of an allocation fits in `isize`. `MaybeUninit<u8>`
            // has alignment 1 and every byte, initialized or not, is a valid value of it, so the
            // volatile read produces a valid value and the volatile write stores it unchanged.
            // The ranges do not overlap and nothing else accesses them, so no write clobbers a
            // byte that is read later.
            unsafe { write_volatile(dst.add(i), read_volatile(src.add(i))) };
            i = i.wrapping_add(1);
        }
    }

    /// Store `c` into each of the `n` bytes at `dst`.
    ///
    /// # Safety
    ///
    /// `dst` must be valid for writes of `n` bytes, and no other access to the range may run
    /// during the fill.
    #[inline(always)]
    unsafe fn uvh_fill(dst: *mut u8, c: u8, n: usize) {
        let mut i = 0usize;
        while i < n {
            // SAFETY: `i < n`, so the offset lies inside the range the caller guarantees valid
            // for writes; `u8` has alignment 1 and `c` is an initialized `u8`. The old byte is
            // never read.
            unsafe { write_volatile(dst.add(i), c) };
            i = i.wrapping_add(1);
        }
    }

    /// C `memcpy`: copy `n` bytes and return `dst`.
    ///
    /// # Safety
    ///
    /// As for [`uvh_copy`]: `src` readable and `dst` writable for `n` bytes, non-overlapping,
    /// with no concurrent access.
    #[no_mangle]
    pub unsafe extern "C" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
        // SAFETY: the caller upholds the `memcpy` contract, which is `uvh_copy`'s contract.
        unsafe { uvh_copy(dst, src, n) };
        dst
    }

    /// C `memset`: store the low byte of `c` into `n` bytes and return `dst`.
    ///
    /// # Safety
    ///
    /// As for [`uvh_fill`]: `dst` writable for `n` bytes, with no concurrent access.
    #[no_mangle]
    pub unsafe extern "C" fn memset(dst: *mut u8, c: i32, n: usize) -> *mut u8 {
        // SAFETY: the caller upholds the `memset` contract, which is `uvh_fill`'s contract.
        unsafe { uvh_fill(dst, c as u8, n) };
        dst
    }

    /// ARM EABI `__aeabi_memcpy` (and the 4- and 8-byte aligned variants): `memcpy` without
    /// a return value.
    ///
    /// # Safety
    ///
    /// As for [`memcpy`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memcpy(dst: *mut u8, src: *const u8, n: usize) {
        // SAFETY: the caller upholds the `memcpy` contract.
        unsafe { uvh_copy(dst, src, n) };
    }

    /// ARM EABI `__aeabi_memcpy4`; the extra alignment guarantee is not needed.
    ///
    /// # Safety
    ///
    /// As for [`memcpy`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memcpy4(dst: *mut u8, src: *const u8, n: usize) {
        // SAFETY: the caller upholds the `memcpy` contract.
        unsafe { uvh_copy(dst, src, n) };
    }

    /// ARM EABI `__aeabi_memcpy8`; the extra alignment guarantee is not needed.
    ///
    /// # Safety
    ///
    /// As for [`memcpy`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memcpy8(dst: *mut u8, src: *const u8, n: usize) {
        // SAFETY: the caller upholds the `memcpy` contract.
        unsafe { uvh_copy(dst, src, n) };
    }

    /// ARM EABI `__aeabi_memset`: length before value, no return value.
    ///
    /// # Safety
    ///
    /// As for [`memset`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memset(dst: *mut u8, n: usize, c: i32) {
        // SAFETY: the caller upholds the `memset` contract.
        unsafe { uvh_fill(dst, c as u8, n) };
    }

    /// ARM EABI `__aeabi_memset4`; the extra alignment guarantee is not needed.
    ///
    /// # Safety
    ///
    /// As for [`memset`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memset4(dst: *mut u8, n: usize, c: i32) {
        // SAFETY: the caller upholds the `memset` contract.
        unsafe { uvh_fill(dst, c as u8, n) };
    }

    /// ARM EABI `__aeabi_memset8`; the extra alignment guarantee is not needed.
    ///
    /// # Safety
    ///
    /// As for [`memset`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memset8(dst: *mut u8, n: usize, c: i32) {
        // SAFETY: the caller upholds the `memset` contract.
        unsafe { uvh_fill(dst, c as u8, n) };
    }

    /// ARM EABI `__aeabi_memclr`: `memset` with zero.
    ///
    /// # Safety
    ///
    /// As for [`memset`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memclr(dst: *mut u8, n: usize) {
        // SAFETY: the caller upholds the `memset` contract.
        unsafe { uvh_fill(dst, 0, n) };
    }

    /// ARM EABI `__aeabi_memclr4`; the extra alignment guarantee is not needed.
    ///
    /// # Safety
    ///
    /// As for [`memset`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memclr4(dst: *mut u8, n: usize) {
        // SAFETY: the caller upholds the `memset` contract.
        unsafe { uvh_fill(dst, 0, n) };
    }

    /// ARM EABI `__aeabi_memclr8`; the extra alignment guarantee is not needed.
    ///
    /// # Safety
    ///
    /// As for [`memset`].
    #[cfg(target_arch = "arm")]
    #[no_mangle]
    pub unsafe extern "C" fn __aeabi_memclr8(dst: *mut u8, n: usize) {
        // SAFETY: the caller upholds the `memset` contract.
        unsafe { uvh_fill(dst, 0, n) };
    }
}
