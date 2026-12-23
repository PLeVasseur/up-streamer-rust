// SPDX-License-Identifier: Apache-2.0
//! G10 Rust runner for up-streamer-core C3. Reads harness vectors (`<case-id>\t<op>\t<arg>...`)
//! on stdin and prints one observation per case, field for field in the format of
//! `oracle/lean/Oracle.lean`. It acts as the binding: from the shared frame recipe it derives the
//! carrier description (envelope check, header width, metadata evidence) and then asks the
//! production kernel, through its public API only, for every decision.
use std::io::{self, BufRead, Write};
use up_core::{RefusalCode, UCode, UUID};
use up_streamer_core::{
    failure_disposition, retry_disposition, victim_cause, CarrierBody, CarrierHeader, CarrierLeg,
    ConversionEvidence, CoverageChange, EgressDecoding, EncodingFilter, EnvelopeCheck,
    FailedSubmit, ForwardDisposition, ForwardError, ForwardQueue, ForwardRoute, LoanAccess,
    MetadataEvidence, MetadataReuse, MetadataSource, OpaqueCarrier, OverflowStrategy,
    PayloadPolicy, ProtectionClaim, QueueCapacity, QueueError, QueuePolicy, RetryCodes,
    RetryPolicy, RouteAdmission, RouteClosure, RouteConfigError, RouteDescriptor, RouteError,
    RouteGate, RouteLimits, RoutePath, UStreamerKernel, ValidatedStreamerConfig, WorkerWatchdog,
};

/// Two monitors and two filtered encodings, as in the shared route recipe.
type Descriptor = RouteDescriptor<2, 2>;

const TTLS: [u64; 6] = [0, 0, 1, 50, 100, 4_294_967_295];
const CREATEDS: [u64; 4] = [0, 1000, 5000, (1 << 48) - 1];
const WALLS: [u64; 9] = [0, 999, 1000, 1050, 1051, 1100, 5000, 5100, u64::MAX];
const ENCS: [u64; 5] = [0, 1, 2, 3, 65535];
const FILTERS: [u64; 3] = [0, 6, 4_294_967_295];
const ACC0S: [u64; 4] = [1, 2, 3, 65535];
const ACC1S: [u64; 3] = [2, 3, 65535];
const MAXPS: [u64; 3] = [0, 8, 64];
const MAXTS: [u64; 2] = [0, 8];

fn on(x: u64) -> bool {
    x != 0
}

fn nb(x: bool) -> u64 {
    u64::from(x)
}

fn pick(xs: &[u64], i: u64) -> u64 {
    xs.get(i as usize).copied().unwrap_or(0)
}

fn wall(kind: u64, value: u64) -> Option<u64> {
    if kind == 0 {
        None
    } else {
        Some(pick(&WALLS, value))
    }
}

fn canon_opts(kind: u64, opts: u64, canon: u64) -> u64 {
    if canon == 0 {
        opts
    } else if kind == 0 {
        opts % 2 + (opts / 32 % 2) * 32
    } else if kind == 1 {
        1 + (opts / 2 % 4) * 2 + (opts / 32 % 2) * 32
    } else {
        1 + 8 + (opts / 16 % 2) * 16 + (opts / 32 % 2) * 32
    }
}

fn status_number(status: RefusalCode) -> u64 {
    status.code().to_i32() as u64
}

fn code(e: Option<ForwardError>) -> (u64, u64, &'static str) {
    match e {
        None => (0, 0, "none"),
        Some(ForwardError::Malformed) => (1, 0, "malformed"),
        Some(ForwardError::Expired) => (2, 0, "expired"),
        Some(ForwardError::ClockUnreadable) => (3, 0, "clock"),
        Some(ForwardError::Gated) => (4, 0, "gated"),
        Some(ForwardError::Unreserved) => (5, 0, "unreserved"),
        Some(ForwardError::LoanRejected) => (6, 0, "native"),
        Some(ForwardError::MetadataUnsupported) => (7, 0, "metadata"),
        Some(ForwardError::EncodingDenied { filter }) => (8, u64::from(filter), "encoding"),
        Some(ForwardError::PayloadTooLarge) => (9, 0, "payload"),
        Some(ForwardError::TokenTooLong) => (10, 0, "token"),
        Some(ForwardError::EnvelopeUnrepresentable) => (11, 0, "envelope"),
        Some(ForwardError::RouteUnauthorized) => (12, 0, "unauthorized"),
        Some(ForwardError::Full) => (13, 0, "full"),
        Some(ForwardError::Failed { status }) => (14, status_number(status), "failed"),
        Some(ForwardError::RetentionFull { status }) => (15, status_number(status), "retention_full"),
        Some(ForwardError::GatedFailed { status }) => (16, status_number(status), "gated_failed"),
    }
}

fn decision(d: ForwardDisposition) -> Option<ForwardError> {
    match d {
        ForwardDisposition::Retain => None,
        ForwardDisposition::Discard { cause } => Some(cause),
    }
}

fn leg(slot: bool) -> CarrierLeg {
    if slot {
        CarrierLeg::Slot
    } else {
        CarrierLeg::Bytes
    }
}

fn access(x: u64) -> LoanAccess {
    match x {
        0 => LoanAccess::Held,
        1 => LoanAccess::SourceAccess,
        _ => LoanAccess::Invalid,
    }
}

fn coverage(changed: bool) -> CoverageChange {
    if changed {
        CoverageChange::Changed
    } else {
        CoverageChange::Unchanged
    }
}

fn decoding(exact: bool) -> EgressDecoding {
    if exact {
        EgressDecoding::Exact
    } else {
        EgressDecoding::Mismatch
    }
}

fn message_id(created: u64) -> UUID {
    UUID::from_words(created * 65536 + 0x7000, 1 << 63)
}

fn descriptor(id: u32, source: u64) -> Descriptor {
    let codes = RetryCodes::new().including(UCode::Unavailable);
    RouteDescriptor {
        id,
        source,
        path: RoutePath {
            ingress: CarrierLeg::Slot,
            egress: CarrierLeg::Slot,
            loan_access: LoanAccess::Held,
            output_layout: 0,
        },
        payload: PayloadPolicy {
            representation: None,
            encoding_filter: None,
        },
        limits: RouteLimits {
            max_payload: 65535,
            max_token: 1024,
            envelope_fields: 12,
        },
        retry: RetryPolicy {
            retries: 1,
            transient: codes,
            eligible: codes,
        },
        queue: QueuePolicy {
            retention: 2,
            capacity: 8,
            overflow: OverflowStrategy::Newest,
        },
        monitors: [None, None],
    }
}

/// The binding's checked-use envelope test for the shared recipe: a valid UUIDv7 and the
/// Classic shape of the message kind (the trace is empty, hence valid).
fn envelope_ok(id_valid: bool, kind: u64, opts: u64, ttl: u64) -> bool {
    let bit = |i: u32| opts >> i & 1 == 1;
    let (sink, token, perm, reqid, status) = (bit(0), bit(1), bit(2), bit(3), bit(4));
    let shape = match kind {
        0 => !(token || perm || reqid || status),
        1 => sink && ttl > 0 && !(reqid || status),
        _ => sink && reqid && !(token || perm),
    };
    id_valid && shape
}

fn admission(a: &[u64]) -> Option<String> {
    let kind = a[2];
    let opts = canon_opts(kind, a[3], a[4]);
    let body = match a[5] {
        0 => CarrierBody::Absent,
        1 => CarrierBody::Serialized {
            encoding: pick(&ENCS, a[6]) as u16,
            length: a[7],
        },
        _ => CarrierBody::Loaned {
            representation: a[8],
            extent: a[9],
            initialized: a[10],
        },
    };
    let evidence = MetadataEvidence {
        reuse: if on(a[11]) {
            MetadataReuse::Eligible
        } else {
            MetadataReuse::Ineligible
        },
        raw_decoding: decoding(on(a[12])),
        raw_coverage: coverage(a[13] == 3),
        conversion: if on(a[14]) {
            ConversionEvidence::Present {
                decoding: decoding(on(a[15])),
                coverage: coverage(a[16] == 3),
            }
        } else {
            ConversionEvidence::Absent
        },
        declared_change: coverage(a[17] == 3),
        claim: if on(a[18]) {
            ProtectionClaim::Claimed
        } else {
            ProtectionClaim::Unclaimed
        },
        layout: a[19] as u32,
    };
    let ttl = pick(&TTLS, a[21]);
    let token = if opts >> 1 & 1 == 1 { a[20] } else { 0 };
    let width = 5 + (opts & 0x3f).count_ones() as u8 + u8::from(a[5] == 1);
    let header = CarrierHeader {
        source: 1,
        id: message_id(pick(&CREATEDS, a[22])),
        ttl_ms: ttl as u32,
        envelope: if envelope_ok(on(a[1]), kind, opts, ttl) {
            EnvelopeCheck::Valid
        } else {
            EnvelopeCheck::Invalid
        },
        fields: width,
        token_length: token as u32,
    };
    let carrier = OpaqueCarrier::new(header, body, evidence).ok()?;
    let mut d = descriptor(7, if on(a[0]) { 1 } else { 2 });
    d.path.ingress = leg(on(a[26]));
    d.path.egress = leg(on(a[27]));
    d.path.loan_access = access(a[28]);
    d.path.output_layout = a[29] as u32;
    d.payload.representation = if on(a[30]) { Some(a[31]) } else { None };
    d.payload.encoding_filter = if a[32] == 0 {
        Some(EncodingFilter {
            filter: pick(&FILTERS, a[33]) as u32,
            accepted: [
                Some(pick(&ACC0S, a[34]) as u16),
                Some(pick(&ACC1S, a[35]) as u16),
            ],
        })
    } else {
        None
    };
    d.limits.max_payload = pick(&MAXPS, a[36]);
    d.limits.max_token = pick(&MAXTS, a[37]) as u32;
    d.limits.envelope_fields = a[38] as u8;
    let r = ForwardRoute::new(d).ok()?;
    let gate = if a[25] == 0 {
        RouteGate::Closed
    } else {
        RouteGate::Open
    };
    let w = wall(a[23], a[24]);
    let admitted = r.admit(&carrier, gate, w);
    // The check without a placement agrees with the combined admission.
    if r.check_frame(&carrier, gate, w).err() != admitted.err() {
        return None;
    }
    let (place, why) = match admitted {
        Err(e) => (
            "layout=-\tconverted=-\trebuilt=-\tclaimed=-\tread=-\tdest=-\tcopies=-".to_string(),
            Some(e),
        ),
        Ok(p) => {
            let read = match p.read_access {
                None => 0,
                Some(LoanAccess::Held) => 1,
                Some(LoanAccess::SourceAccess) => 2,
                Some(LoanAccess::Invalid) => 3,
            };
            (
                format!(
                    "layout={}\tconverted={}\trebuilt={}\tclaimed={}\tread={}\tdest={}\tcopies={}",
                    p.layout,
                    nb(p.metadata == MetadataSource::Converted),
                    nb(p.rebuilt),
                    nb(p.claim == ProtectionClaim::Claimed),
                    read,
                    nb(p.destination == CarrierLeg::Slot),
                    p.copies
                ),
                None,
            )
        }
    };
    let (c, detail, label) = code(why);
    let branch = if why.is_none() { "admitted" } else { label };
    Some(format!(
        "cause={c}\tdetail={detail}\t{place}\tcreated={}\twidth={}\tsize={}\treserves={}\tbranch={branch}",
        carrier.created_ms(),
        carrier.header_width(),
        carrier.body().size(),
        nb(r.reserves(&carrier))
    ))
}

fn retry_codes(a: &[u64]) -> RetryCodes {
    // Numbers above 16 name no canonical code and are dropped, as in the Lean recipe.
    a.iter()
        .filter_map(|n| UCode::from_i32(*n as i32))
        .fold(RetryCodes::new(), RetryCodes::including)
}

fn plain_carrier(source: u64, ttl_ms: u32, created: u64) -> Option<OpaqueCarrier> {
    let header = CarrierHeader {
        source,
        id: message_id(created),
        ttl_ms,
        envelope: EnvelopeCheck::Valid,
        fields: 5,
        token_length: 0,
    };
    let evidence = MetadataEvidence {
        reuse: MetadataReuse::Eligible,
        raw_decoding: EgressDecoding::Exact,
        raw_coverage: CoverageChange::Unchanged,
        conversion: ConversionEvidence::Absent,
        declared_change: CoverageChange::Unchanged,
        claim: ProtectionClaim::Unclaimed,
        layout: 0,
    };
    OpaqueCarrier::new(header, CarrierBody::Absent, evidence).ok()
}

fn retry(a: &[u64]) -> Option<String> {
    let submit = FailedSubmit {
        status: RefusalCode::from_code(UCode::from_i32(a[0] as i32)?)?,
        has_room: on(a[1]),
        fuel: a[2] as u8,
    };
    let mut d = descriptor(7, 1);
    d.retry.transient = retry_codes(&a[3..7]);
    d.retry.eligible = retry_codes(&a[7..11]);
    let r = ForwardRoute::new(d).ok()?;
    let gate = if a[11] == 0 {
        RouteGate::Closed
    } else {
        RouteGate::Open
    };
    let c = plain_carrier(1, pick(&TTLS, a[12]) as u32, pick(&CREATEDS, a[13]))?;
    let w = wall(a[14], a[15]);
    let post = decision(failure_disposition(&r, &c, gate, w, submit));
    let iso = decision(retry_disposition(&r, submit));
    let victim = victim_cause(&c, gate, w);
    let (pc, pd, pl) = code(post);
    let (ic, id, _) = code(iso);
    let (vc, vd, _) = code(Some(victim));
    let branch = if post.is_none() { "retain" } else { pl };
    Some(format!(
        "post={pc}\tpost_detail={pd}\tdecision={ic}\tdecision_detail={id}\tvictim={vc}\tvictim_detail={vd}\tbranch={branch}"
    ))
}

fn queue(a: &[u64]) -> Option<String> {
    let mut q = ForwardQueue::<4>::new(a[0] as usize).ok()?;
    // Ops 0 and 3 offer the same UUID with a 50 ms or zero TTL.
    let timed = plain_carrier(1, 50, 1000)?;
    let unlimited = plain_carrier(1, 0, 1000)?;
    let mut conflict = false;
    let mut steps = Vec::new();
    let (mut full, mut missing) = (false, false);
    for k in 0..a[1] as usize {
        let op = a[2 + 2 * k];
        let i = a[3 + 2 * k];
        let result = match op {
            0 | 3 => {
                let offered = if op == 0 { &timed } else { &unlimited };
                conflict |= q.carrier(i).is_some_and(|stored| stored != offered);
                q.park(i, offered)
            }
            1 => q.remove(i),
            _ => q.mark_invoked(i),
        };
        let res = match result {
            Ok(()) => 0,
            Err(QueueError::Full) => 1,
            Err(QueueError::NotRetained) => 2,
        };
        full |= res == 1;
        missing |= res == 2;
        let mask: u64 = (0..8u64).filter(|o| q.contains(*o)).map(|o| 1u64 << o).sum();
        let oldest = q.oldest_parked().map_or(0, |o| o + 1);
        // Observe the retained frame itself and its expiry, even while invoked.
        let (frame, cause) = match q.carrier(i) {
            None => (0, 0),
            Some(stored) => {
                let tag = if stored == &timed { 1 } else if stored == &unlimited { 2 } else { 3 };
                (tag, code(Some(victim_cause(stored, RouteGate::Open, Some(1051)))).0)
            }
        };
        steps.push(format!("{res}:{}:{mask}:{oldest}:{frame}:{cause}", q.len()));
    }
    let branch = if full {
        "full"
    } else if missing {
        "missing"
    } else if conflict {
        "retry_conflict"
    } else {
        "ok"
    };
    Some(format!("steps={}\tbranch={branch}", steps.join(",")))
}

fn activate(a: &[u64]) -> Option<String> {
    let mut config = ValidatedStreamerConfig::<4, 8, 4, 2, 2>::new();
    let mut refused = None;
    for i in 0..a[0] as usize {
        let added = config.add_route(descriptor(a[1 + 2 * i] as u32, a[2 + 2 * i] + 1));
        refused = refused.or(added.err());
    }
    let branch = match refused {
        None => "accepted",
        Some(RouteConfigError::DuplicateId) => "duplicate_id",
        Some(RouteConfigError::DuplicateSource) => "duplicate_source",
        Some(_) => return None,
    };
    Some(format!("accepted={}\tbranch={branch}", nb(refused.is_none())))
}

fn watch(a: &[u64]) -> Option<String> {
    let mut w = WorkerWatchdog::new([a[0] as u32, a[1] as u32]);
    let mut steps = Vec::new();
    for i in 0..a[2] as usize {
        let granted = w.charge(usize::from(a[3 + i] != 0)).is_ok();
        steps.push(format!(
            "{}:{}:{}:{}",
            nb(granted),
            w.spent(0)?,
            w.spent(1)?,
            nb(w.is_exhausted())
        ));
    }
    let branch = if w.is_exhausted() { "exhausted" } else { "open" };
    Some(format!("steps={}\tbranch={branch}", steps.join(",")))
}

/// Exercise every mask of a two-position descriptor, including a leading gap.
fn monitor_setup(a: &[u64]) -> Option<String> {
    let mut d = descriptor(7, 1);
    d.monitors = [(a[0] & 1 != 0).then_some(41), (a[0] & 2 != 0).then_some(42)];
    let accepted = |r: Result<(), RouteConfigError>| match r {
        Ok(()) => Some(true),
        Err(RouteConfigError::SparseMonitors) => Some(false),
        _ => None,
    };
    let direct = accepted(ForwardRoute::new(d.clone()).map(|_| ()))?;
    let mut config = ValidatedStreamerConfig::<1, 8, 4, 2, 2>::new();
    let added = accepted(config.add_route(d))?;
    let present = config.route(7).is_some();
    let branch = if added { "prefix" } else { "sparse" };
    Some(format!("direct={}\tadded={}\tpresent={}\tbranch={branch}", nb(direct), nb(added), nb(present)))
}

fn declares(a: &[u64]) -> Option<String> {
    let mut d = descriptor(7, 1);
    d.monitors = [
        (a[0] > 0).then_some(a[1] as u32),
        (a[0] > 1).then_some(a[2] as u32),
    ];
    let closure = if a[3] == 0 {
        RouteClosure::Disabled
    } else {
        RouteClosure::Tripped {
            monitor: a[4] as usize,
            condition: a[5] as u32,
        }
    };
    let declared = ForwardRoute::new(d).ok()?.declares(closure);
    let branch = if a[3] == 0 {
        "operator"
    } else if declared {
        "monitor"
    } else {
        "undeclared"
    };
    Some(format!("declared={}\tbranch={branch}", nb(declared)))
}

/// Wall samples of a kernel step: readable at creation, just past a 50 ms deadline, unreadable,
/// and long after.
const KWALLS: [Option<u64>; 4] = [Some(1000), Some(1051), None, Some(5000)];

/// Frame of a kernel step: below 4, `x % 2` selects a 50 ms time to live and `x / 2` a
/// serialized body (encoding 1) instead of none; from 4 on, a plain frame without either.
fn kernel_frame(x: u64) -> Option<OpaqueCarrier> {
    let serialized = x == 2 || x == 3;
    let header = CarrierHeader {
        source: 1,
        id: message_id(1000),
        ttl_ms: if x == 1 || x == 3 { 50 } else { 0 },
        envelope: EnvelopeCheck::Valid,
        fields: 5 + u8::from(serialized),
        token_length: 0,
    };
    let evidence = MetadataEvidence {
        reuse: MetadataReuse::Eligible,
        raw_decoding: EgressDecoding::Exact,
        raw_coverage: CoverageChange::Unchanged,
        conversion: ConversionEvidence::Absent,
        declared_change: CoverageChange::Unchanged,
        claim: ProtectionClaim::Unclaimed,
        layout: 0,
    };
    let body = if serialized {
        CarrierBody::Serialized {
            encoding: 1,
            length: 3,
        }
    } else {
        CarrierBody::Absent
    };
    OpaqueCarrier::new(header, body, evidence).ok()
}

/// Discard causes of a kernel step: two route causes, the route's filter, another filter.
const KCAUSES: [ForwardError; 4] = [
    ForwardError::Expired,
    ForwardError::Gated,
    ForwardError::EncodingDenied { filter: 6 },
    ForwardError::EncodingDenied { filter: 7 },
];

fn settle_code(r: Result<(), RouteError>) -> &'static str {
    match r {
        Ok(()) => "O",
        Err(RouteError::NotLive | RouteError::NotAwaitingRelease) => "N",
        Err(RouteError::ForeignCause) => "I",
        Err(RouteError::UnknownRoute) => "?",
        Err(RouteError::UndeclaredClosure) => "X",
    }
}

/// `kernel`: a script of up to eight ingest / settle / discard / release / close steps on one
/// route of a kernel, observed after every step: the result, the forward slots, the storage
/// awaiting release, the retained count and six loss counters. Later evictions reveal order. Step actions:
/// 0..=3 ingest `Full`, 4 `Available`, 5 `Leave`, 6..=7 settle ordinal `x`, 8 discard `x`,
/// 9 release ordinal `x`, 10 close, 11 settle a never-taken ordinal. Overflow: 0..=1 oldest, 2 newest,
/// 3 atomic (eviction-heavy on purpose).
fn kernel(a: &[u64]) -> Option<String> {
    let retention = a[0] as usize;
    let mut d = descriptor(1, 1);
    d.queue.retention = retention;
    d.queue.capacity = a[1].max(a[0]) as usize;
    d.queue.overflow = match a[2] {
        0 | 1 => OverflowStrategy::Oldest,
        2 => OverflowStrategy::Newest,
        _ => OverflowStrategy::Atomic,
    };
    d.payload.encoding_filter = if on(a[3]) {
        Some(EncodingFilter {
            filter: 6,
            accepted: [Some(2), Some(3)],
        })
    } else {
        None
    };
    let mut config = ValidatedStreamerConfig::<1, 8, 4, 2, 2>::new();
    config.add_route(d).ok()?;
    let mut k = UStreamerKernel::new(config);
    let mut steps = Vec::new();
    let mut seen = [false; 6];
    for i in 0..a[4] as usize {
        let (act, x, y) = (a[5 + 3 * i], a[6 + 3 * i], a[7 + 3 * i]);
        let res = match act {
            0..=5 => {
                let cap = match act {
                    0..=3 => QueueCapacity::Full,
                    4 => QueueCapacity::Available,
                    _ => QueueCapacity::Leave,
                };
                match k.ingest(&kernel_frame(x)?, cap, KWALLS[y as usize]) {
                    RouteAdmission::Deferred { .. } => {
                        seen[5] = true;
                        "D".to_string()
                    }
                    RouteAdmission::Refused { ordinal, cause, .. } => {
                        seen[2] = true;
                        let (c, dt, _) = code(Some(cause));
                        format!("R{ordinal}.{c}.{dt}")
                    }
                    RouteAdmission::Admitted { ordinal, .. } => {
                        seen[4] = true;
                        format!("A{ordinal}")
                    }
                    RouteAdmission::Parked { ordinal, .. } => {
                        seen[3] = true;
                        format!("P{ordinal}")
                    }
                    RouteAdmission::Evicted {
                        ordinal,
                        victim,
                        victim_cause,
                        ..
                    } => {
                        seen[0] = true;
                        let (c, dt, _) = code(Some(victim_cause));
                        format!("E{ordinal}.{victim}.{c}.{dt}")
                    }
                    RouteAdmission::Unreserved => "U".to_string(),
                }
            }
            6 | 7 | 11 => {
                settle_code(k.forwarded(1, if act == 11 { 100 + x } else { x })).to_string()
            }
            8 => settle_code(k.discard(1, x, KCAUSES[y as usize])).to_string(),
            9 => settle_code(k.release(1, x)).to_string(),
            _ => match k.close(1, RouteClosure::Disabled) {
                Ok(_) => "C".to_string(),
                Err(_) => "X".to_string(),
            },
        };
        seen[1] |= res == "N" && (6..=8).contains(&act);
        let l = k.losses(1).ok()?;
        let counts = [
            ForwardError::Full,
            ForwardError::Expired,
            ForwardError::ClockUnreadable,
            ForwardError::Gated,
            ForwardError::EncodingDenied { filter: 6 },
            ForwardError::EncodingDenied { filter: 7 },
        ]
        .map(|e| l.count(e).to_string())
        .join(".");
        steps.push(format!(
            "{res}:{}:{}:{}:{counts}",
            k.occupied(1).ok()?,
            k.awaiting_release(1).ok()?,
            k.retained(1).ok()?
        ));
    }
    let labels = ["evicted", "duplicate", "refused", "parked", "admitted", "deferred"];
    let branch = labels
        .iter()
        .zip(seen)
        .find(|(_, s)| *s)
        .map_or("idle", |(l, _)| l);
    Some(format!("steps={}\tbranch={branch}", steps.join(",")))
}

/// `fleet`: three routes behind one kernel. Step actions: 0 ingest `Available`, 1 ingest `Full`,
/// 2 settle, 3 discard, 4 release, 5 close. Route 3 names an unreserved source or an unknown
/// identity. Observed after every step: the result, the unreserved count, and per route the
/// forward slots, the storage awaiting release and the retained count. Later evictions reveal order.
fn fleet(a: &[u64]) -> Option<String> {
    let mut config = ValidatedStreamerConfig::<3, 4, 2, 2, 2>::new();
    for i in 0..3u32 {
        let mut d = descriptor(i + 1, u64::from(i) + 1);
        d.queue = QueuePolicy {
            retention: 1 + i as usize % 2,
            capacity: 4,
            overflow: OverflowStrategy::Oldest,
        };
        config.add_route(d).ok()?;
    }
    let mut k = UStreamerKernel::new(config);
    let mut steps = Vec::new();
    let mut seen = [false; 5];
    let mut taken = [0u64; 3];
    for i in 0..a[0] as usize {
        let (act, q, o) = (a[1 + 3 * i], a[2 + 3 * i], a[3 + 3 * i]);
        let id = q as u32 + 1;
        let res = match act {
            0 | 1 => {
                let sample = if act == 0 {
                    QueueCapacity::Available
                } else {
                    QueueCapacity::Full
                };
                match k.ingest(&plain_carrier(q + 1, 0, 1000)?, sample, Some(1000)) {
                    RouteAdmission::Unreserved => {
                        seen[3] = true;
                        "U".to_string()
                    }
                    RouteAdmission::Deferred { .. } => "D".to_string(),
                    RouteAdmission::Refused { ordinal, cause, .. } => {
                        format!("R{ordinal}.{}", code(Some(cause)).0)
                    }
                    RouteAdmission::Evicted {
                        ordinal, victim, ..
                    } => {
                        seen[4] = true;
                        format!("E{ordinal}.{victim}")
                    }
                    RouteAdmission::Admitted { ordinal, .. }
                    | RouteAdmission::Parked { ordinal, .. } => format!("T{ordinal}"),
                }
            }
            2 => settle_code(k.forwarded(id, o)).to_string(),
            3 => settle_code(k.discard(id, o, ForwardError::Expired)).to_string(),
            4 => settle_code(k.release(id, o)).to_string(),
            _ => match k.close(id, RouteClosure::Disabled) {
                Ok(RouteClosure::Disabled) => "C".to_string(),
                Ok(_) => "X".to_string(),
                Err(e) => settle_code(Err(e)).to_string(),
            },
        };
        seen[2] |= res == "?";
        if act <= 1 && res != "D" && res != "U" {
            taken[q as usize] += 1;
        }
        if act == 4 && q < 3 {
            seen[0] |= res == "O";
            seen[1] |= res == "N" && o < taken[q as usize];
        }
        let mut lanes = Vec::new();
        for id in 1..=3 {
            lanes.push(format!(
                "{}/{}/{}",
                k.occupied(id).ok()?,
                k.awaiting_release(id).ok()?,
                k.retained(id).ok()?
            ));
        }
        steps.push(format!("{res}:{}:{}", k.unreserved(), lanes.join("/")));
    }
    let labels = ["released", "stale_release", "unknown", "unreserved", "evicted"];
    let branch = labels
        .iter()
        .zip(seen)
        .find(|(_, s)| *s)
        .map_or("quiet", |(l, _)| l);
    Some(format!("steps={}\tbranch={branch}", steps.join(",")))
}

fn main() -> io::Result<()> {
    let stdin = io::stdin();
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in stdin.lock().lines() {
        let line = line?;
        let mut parts = line.split('\t');
        let (Some(cid), Some(op)) = (parts.next(), parts.next()) else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "missing case or operation"));
        };
        let a: Vec<u64> = parts.map(str::parse).collect::<Result<_, _>>()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let row = match op {
            "admission" => admission(&a),
            "retry" => retry(&a),
            "queue" => queue(&a),
            "activate" => activate(&a),
            "watch" => watch(&a),
            "declares" => declares(&a),
            "monitor_setup" => monitor_setup(&a),
            "kernel" => kernel(&a),
            "fleet" => fleet(&a),
            _ => None,
        };
        let row = row.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData,
            format!("case {cid} ({op}) could not be constructed")))?;
        writeln!(out, "{cid}\t{op}\t{row}")?;
    }
    out.flush()
}
