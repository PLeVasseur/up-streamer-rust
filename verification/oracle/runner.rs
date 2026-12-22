// SPDX-License-Identifier: Apache-2.0
//! G10 Rust runner for up-streamer-core C2. Reads harness vectors (`<case-id>\t<op>\t<arg>...`)
//! on stdin and prints one observation per case, field for field in the format of
//! `oracle/lean/Oracle.lean`. It acts as the binding: from the shared frame recipe it derives the
//! carrier description (envelope check, header width, metadata evidence) and then asks the
//! production kernel, through its public API only, for every decision.
use std::io::{self, BufRead, Write};
use up_streamer_core::{
    failure_disposition, retry_disposition, victim_cause, CarrierBody, CarrierHeader, CarrierLeg,
    ConversionEvidence, CoverageChange, EgressDecoding, EncodingFilter, EnvelopeCheck,
    ForwardDisposition, ForwardQueue, ForwardRoute, LoanAccess, MetadataEvidence, MetadataReuse,
    MetadataSource, OpaqueCarrier, OverflowStrategy, ProtectionClaim, QueueCapacity, RetryCodes,
    RouteAdmission, RouteClosure, RouteDescriptor, RouteGate, StreamerError, UStreamerKernel,
    ValidatedStreamerConfig, WorkerLane, WorkerWatchdog,
};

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

fn code(e: Option<StreamerError>) -> (u64, u64, &'static str) {
    match e {
        None => (0, 0, "none"),
        Some(StreamerError::Malformed) => (1, 0, "malformed"),
        Some(StreamerError::Expired) => (2, 0, "expired"),
        Some(StreamerError::ClockUnreadable) => (3, 0, "clock"),
        Some(StreamerError::Gated) => (4, 0, "gated"),
        Some(StreamerError::Unreserved) => (5, 0, "unreserved"),
        Some(StreamerError::LoanRejected) => (6, 0, "native"),
        Some(StreamerError::MetadataUnsupported) => (7, 0, "metadata"),
        Some(StreamerError::EncodingDenied { filter }) => (8, u64::from(filter), "encoding"),
        Some(StreamerError::PayloadTooLarge) => (9, 0, "payload"),
        Some(StreamerError::TokenTooLong) => (10, 0, "token"),
        Some(StreamerError::EnvelopeUnrepresentable) => (11, 0, "envelope"),
        Some(StreamerError::RouteUnauthorized) => (12, 0, "unauthorized"),
        Some(StreamerError::Full) => (13, 0, "full"),
        Some(StreamerError::Failed { status }) => (14, u64::from(status), "failed"),
        Some(StreamerError::RetentionFull { status }) => (15, u64::from(status), "retention_full"),
        Some(StreamerError::GatedFailed { status }) => (16, u64::from(status), "gated_failed"),
        Some(_) => (99, 0, "configuration"),
    }
}

fn decision(d: ForwardDisposition) -> Option<StreamerError> {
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

fn id_high(created: u64) -> u64 {
    created * 65536 + 0x7000
}

fn descriptor(id: u32, source: u64) -> RouteDescriptor {
    RouteDescriptor {
        id,
        source,
        ingress: CarrierLeg::Slot,
        egress: CarrierLeg::Slot,
        loan_access: LoanAccess::Held,
        output_layout: 0,
        representation: None,
        encoding_filter: None,
        max_payload: 65535,
        max_token: 1024,
        envelope_fields: 12,
        retention: 2,
        retries: 1,
        transient: RetryCodes::new([14; 4]),
        eligible: RetryCodes::new([14; 4]),
        overflow: OverflowStrategy::Newest,
        capacity: 8,
        monitors: [0, 0],
        monitor_count: 0,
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

fn admit(a: &[u64]) -> Option<String> {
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
        id_high: id_high(pick(&CREATEDS, a[22])),
        ttl_ms: ttl as u32,
        envelope: if envelope_ok(on(a[1]), kind, opts, ttl) {
            EnvelopeCheck::Valid
        } else {
            EnvelopeCheck::Invalid
        },
        fields: width,
        token_length: token,
    };
    let carrier = OpaqueCarrier::new(header, body, evidence).ok()?;
    let mut d = descriptor(7, if on(a[0]) { 1 } else { 2 });
    d.ingress = leg(on(a[26]));
    d.egress = leg(on(a[27]));
    d.loan_access = access(a[28]);
    d.output_layout = a[29] as u32;
    d.representation = if on(a[30]) { Some(a[31]) } else { None };
    d.encoding_filter = if a[32] == 0 {
        Some(EncodingFilter {
            filter: pick(&FILTERS, a[33]) as u32,
            accepted: [pick(&ACC0S, a[34]) as u16, pick(&ACC1S, a[35]) as u16],
        })
    } else {
        None
    };
    d.max_payload = pick(&MAXPS, a[36]);
    d.max_token = pick(&MAXTS, a[37]);
    d.envelope_fields = a[38] as u8;
    let r = ForwardRoute::new(d).ok()?;
    let gate = if a[25] == 0 {
        RouteGate::Closed
    } else {
        RouteGate::Open
    };
    let w = wall(a[23], a[24]);
    let admitted = r.admit(&carrier, gate, w);
    // The isolated refusal, limit and payload checks agree with the combined admission.
    let refusal = r.refusal(&carrier, gate, w);
    if refusal != admitted.err() {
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
    RetryCodes::new([a[0] as u8, a[1] as u8, a[2] as u8, a[3] as u8])
}

fn plain_carrier(ttl_ms: u32, created: u64) -> Option<OpaqueCarrier> {
    let header = CarrierHeader {
        source: 1,
        id_high: id_high(created),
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
    let status = a[0] as u8;
    let room = on(a[1]);
    let fuel = a[2] as u8;
    let mut d = descriptor(7, 1);
    d.transient = retry_codes(&a[3..7]);
    d.eligible = retry_codes(&a[7..11]);
    let r = ForwardRoute::new(d).ok()?;
    let gate = if a[11] == 0 {
        RouteGate::Closed
    } else {
        RouteGate::Open
    };
    let c = plain_carrier(pick(&TTLS, a[12]) as u32, pick(&CREATEDS, a[13]))?;
    let w = wall(a[14], a[15]);
    let post = decision(failure_disposition(&r, &c, gate, w, status, room, fuel));
    let iso = decision(retry_disposition(&r, status, room, fuel));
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
    let mut q = ForwardQueue::new(a[0] as u8).ok()?;
    let c = plain_carrier(0, 0)?;
    let mut steps = Vec::new();
    let (mut full, mut missing) = (false, false);
    for k in 0..a[1] as usize {
        let op = a[2 + 2 * k];
        let i = a[3 + 2 * k];
        let result = match op {
            0 => q.park(i, c),
            1 => q.remove(i),
            _ => q.mark_invoked(i),
        };
        let res = match result {
            Ok(()) => 0,
            Err(StreamerError::Full) => 1,
            Err(_) => 2,
        };
        full |= res == 1;
        missing |= res == 2;
        let mask: u64 = (0..8u64).filter(|o| q.contains(*o)).map(|o| 1u64 << o).sum();
        let oldest = q.oldest_parked().map_or(0, |o| o + 1);
        steps.push(format!("{res}:{}:{mask}:{oldest}", q.len()));
    }
    let branch = if full {
        "full"
    } else if missing {
        "missing"
    } else {
        "ok"
    };
    Some(format!("steps={}\tbranch={branch}", steps.join(",")))
}

fn activate(a: &[u64]) -> Option<String> {
    let d1 = descriptor(a[1] as u32, a[2] + 1);
    let d2 = descriptor(a[3] as u32, a[4] + 1);
    let second = if on(a[0]) { Some(d2) } else { None };
    let ok = ValidatedStreamerConfig::new(d1, second).is_ok();
    let branch = if ok { "accepted" } else { "duplicate" };
    Some(format!("accepted={}\tbranch={branch}", nb(ok)))
}

fn watch(a: &[u64]) -> Option<String> {
    let mut w = WorkerWatchdog::new(a[0] as u32, a[1] as u32);
    let mut steps = Vec::new();
    for i in 0..a[2] as usize {
        let lane = if a[3 + i] == 0 {
            WorkerLane::Primary
        } else {
            WorkerLane::Secondary
        };
        let granted = w.charge(lane);
        steps.push(format!(
            "{}:{}:{}:{}",
            nb(granted),
            w.spent(WorkerLane::Primary),
            w.spent(WorkerLane::Secondary),
            nb(w.is_exhausted())
        ));
    }
    let branch = if w.is_exhausted() { "exhausted" } else { "open" };
    Some(format!("steps={}\tbranch={branch}", steps.join(",")))
}

fn declares(a: &[u64]) -> Option<String> {
    let mut d = descriptor(7, 1);
    d.monitor_count = a[0] as u8;
    d.monitors = [a[1] as u32, a[2] as u32];
    let closure = if a[3] == 0 {
        RouteClosure::Disabled
    } else {
        RouteClosure::Tripped {
            monitor: a[4] as u8,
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
        id_high: id_high(1000),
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
const KCAUSES: [StreamerError; 4] = [
    StreamerError::Expired,
    StreamerError::Gated,
    StreamerError::EncodingDenied { filter: 6 },
    StreamerError::EncodingDenied { filter: 7 },
];

fn settle_code(r: Result<(), StreamerError>) -> &'static str {
    match r {
        Ok(()) => "O",
        Err(StreamerError::NothingPending) => "N",
        Err(StreamerError::InvalidRoute) => "I",
        Err(_) => "X",
    }
}

/// `kernel`: a script of up to eight ingest / settle / discard / release / close steps on one
/// route of a kernel, observed after every step: the result, the forward slots, the storage
/// awaiting release, the retained order and the loss counters of six buckets. Step actions:
/// 0..=3 ingest `Full`, 4 `Available`, 5 `Leave`, 6..=7 settle ordinal `x`, 8 discard `x`,
/// 9 release, 10 close, 11 settle a never-taken ordinal. Overflow: 0..=1 oldest, 2 newest,
/// 3 atomic (eviction-heavy on purpose).
fn kernel(a: &[u64]) -> Option<String> {
    let retention = a[0] as u8;
    let mut d = descriptor(1, 1);
    d.retention = retention;
    d.capacity = a[1].max(a[0]) as u32;
    d.overflow = match a[2] {
        0 | 1 => OverflowStrategy::Oldest,
        2 => OverflowStrategy::Newest,
        _ => OverflowStrategy::Atomic,
    };
    d.encoding_filter = if on(a[3]) {
        Some(EncodingFilter {
            filter: 6,
            accepted: [2, 3],
        })
    } else {
        None
    };
    let mut k = UStreamerKernel::new(ValidatedStreamerConfig::new(d, None).ok()?);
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
            9 => settle_code(k.release(1)).to_string(),
            _ => match k.close(1, RouteClosure::Disabled) {
                Ok(_) => "C".to_string(),
                Err(_) => "X".to_string(),
            },
        };
        seen[1] |= res == "N" && (6..=8).contains(&act);
        let l = k.losses(1)?;
        let counts = [
            StreamerError::Full,
            StreamerError::Expired,
            StreamerError::ClockUnreadable,
            StreamerError::Gated,
            StreamerError::EncodingDenied { filter: 6 },
            StreamerError::EncodingDenied { filter: 7 },
        ]
        .map(|e| l.count(e).to_string())
        .join(".");
        steps.push(format!(
            "{res}:{}:{}:{}:{counts}",
            k.occupied(1)?,
            k.awaiting_release(1)?,
            k.retained(1)?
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

fn main() {
    let stdin = io::stdin();
    let mut out = io::BufWriter::new(io::stdout().lock());
    for line in stdin.lock().lines().map_while(Result::ok) {
        let mut parts = line.split('\t');
        let (Some(cid), Some(op)) = (parts.next(), parts.next()) else {
            continue;
        };
        let a: Vec<u64> = parts.map(|s| s.parse().unwrap_or(u64::MAX)).collect();
        let row = match op {
            "admit" => admit(&a),
            "retry" => retry(&a),
            "queue" => queue(&a),
            "activate" => activate(&a),
            "watch" => watch(&a),
            "declares" => declares(&a),
            "kernel" => kernel(&a),
            _ => None,
        };
        // A refused construction prints an incomplete row (no branch), which the harness rejects.
        let row = row.unwrap_or_else(|| "error=construction".to_string());
        let _ = writeln!(out, "{cid}\t{op}\t{row}");
    }
}
