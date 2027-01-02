// SPDX-License-Identifier: Apache-2.0
//! Integration tests for the `up-streamer-core` Rust-vs-Lean DRT harness.

use up_streamer_diag_drt::{
    DEFAULT_SEED, DrtCase, LIVE_NEGATIVE_CONTROLS, TOTAL_VECTORS, default_oracle_path,
    generate_corpus, run_full_drt, verify_comparator_negative_control,
};

fn has_col(corpus: &[DrtCase], prefix: &str, col: usize, expected: &str) -> bool {
    corpus.iter().any(|c| {
        c.rust_verdict.starts_with(prefix)
            && c.rust_verdict.split_whitespace().nth(col) == Some(expected)
    })
}

fn has_col_prefix(corpus: &[DrtCase], prefix: &str, col: usize, expected_prefix: &str) -> bool {
    corpus.iter().any(|c| {
        c.rust_verdict.starts_with(prefix)
            && c.rust_verdict
                .split_whitespace()
                .nth(col)
                .is_some_and(|tok| tok.starts_with(expected_prefix))
    })
}

fn has_col_substr(corpus: &[DrtCase], prefix: &str, col: usize, needle: &str) -> bool {
    corpus.iter().any(|c| {
        c.rust_verdict.starts_with(prefix)
            && c.rust_verdict
                .split_whitespace()
                .nth(col)
                .is_some_and(|tok| tok.contains(needle))
    })
}

#[test]
fn drt_corpus_and_comparator_negative_control() -> Result<(), String> {
    let corpus = generate_corpus(DEFAULT_SEED)?;
    if corpus.len() != TOTAL_VECTORS {
        return Err(format!(
            "expected {TOTAL_VECTORS} DRT vectors, got {}",
            corpus.len()
        ));
    }

    // Verify exact column-level corpus non-degeneracy across all 6 categories.
    let col_checks: &[(&str, &str, usize, &str)] = &[
        // carrier: col 2=status, 5=present, 7=expiry, 8=admit
        ("carrier malformed", "carrier ", 2, "err:malformed"),
        ("carrier unreserved", "carrier ", 2, "err:unreserved"),
        ("carrier loan err at ingress", "carrier ", 2, "err:loan"),
        ("carrier ok", "carrier ", 2, "ok"),
        ("carrier absent body", "carrier ", 5, "0"),
        ("carrier present body", "carrier ", 5, "1"),
        ("carrier expiry ok", "carrier ", 7, "ok"),
        ("carrier expiry expired", "carrier ", 7, "expired"),
        ("carrier expiry clock", "carrier ", 7, "clock"),
        ("carrier admit metadata err", "carrier ", 8, "err:metadata"),
        ("carrier admit envelope err", "carrier ", 8, "err:envelope"),
        ("carrier admit loan err", "carrier ", 8, "err:loan"),
        // route: col 2=status, 3=reserves, 4=encAcc, 5=body, 6=limits, 7=frame, 9=declares
        (
            "route retention_exceeds_capacity",
            "route ",
            2,
            "err:retention_exceeds_capacity",
        ),
        ("route sparse_monitors", "route ", 2, "err:sparse_monitors"),
        ("route ok", "route ", 2, "ok"),
        ("route reserves=1", "route ", 3, "1"),
        ("route reserves=0", "route ", 3, "0"),
        ("route encAcc=1", "route ", 4, "1"),
        ("route encAcc=0", "route ", 4, "0"),
        ("route encAcc=-", "route ", 4, "-"),
        ("route body ok", "route ", 5, "ok"),
        ("route body loan err", "route ", 5, "err:loan"),
        ("route limits ok", "route ", 6, "ok"),
        ("route limits unreserved", "route ", 6, "err:unreserved"),
        ("route limits envelope", "route ", 6, "err:envelope"),
        ("route limits metadata", "route ", 6, "err:metadata"),
        ("route limits payload", "route ", 6, "err:payload"),
        ("route limits token", "route ", 6, "err:token"),
        ("route frame ok", "route ", 7, "ok"),
        ("route frame expired", "route ", 7, "err:expired"),
        ("route frame clock", "route ", 7, "err:clock"),
        ("route frame gated", "route ", 7, "err:gated"),
        ("route declares=1", "route ", 9, "1"),
        ("route declares=0", "route ", 9, "0"),
        // forwarding: col 2=repStatus, 3=retryDisp, 4=failDisp, 5=victimCause, 8=covers
        ("forwarding report success none", "forwarding ", 2, "none"),
        ("forwarding retry retain", "forwarding ", 3, "retain"),
        ("forwarding fail retain", "forwarding ", 4, "retain"),
        (
            "forwarding fail expired",
            "forwarding ",
            4,
            "discard:expired",
        ),
        ("forwarding fail clock", "forwarding ", 4, "discard:clock"),
        ("forwarding victim expired", "forwarding ", 5, "expired"),
        ("forwarding victim clock", "forwarding ", 5, "clock"),
        ("forwarding victim gated", "forwarding ", 5, "gated"),
        ("forwarding victim full", "forwarding ", 5, "full"),
        ("forwarding covers=1", "forwarding ", 8, "1"),
        ("forwarding covers=0", "forwarding ", 8, "0"),
        // queue: col 2=status, 6=isEmpty, 8=hasRoom, 9=contains, 10=stage, 12=probeExp
        (
            "queue retention_exceeds_storage",
            "queue ",
            2,
            "err:retention_exceeds_storage",
        ),
        ("queue ok", "queue ", 2, "ok"),
        ("queue empty=1", "queue ", 6, "1"),
        ("queue empty=0", "queue ", 6, "0"),
        ("queue hasRoom=1", "queue ", 8, "1"),
        ("queue hasRoom=0", "queue ", 8, "0"),
        ("queue contains=1", "queue ", 9, "1"),
        ("queue contains=0", "queue ", 9, "0"),
        ("queue stage parked", "queue ", 10, "parked"),
        ("queue stage invoked", "queue ", 10, "invoked"),
        ("queue probeExp ok", "queue ", 12, "ok"),
        ("queue probeExp expired", "queue ", 12, "expired"),
        ("queue probeExp clock", "queue ", 12, "clock"),
        // kernel: col 4=routeFor, 6=unreservedOverflow, 8=unknownMissing
        ("kernel routeFor none", "kernel ", 4, "-"),
        ("kernel unreservedOverflow=0", "kernel ", 6, "0"),
        ("kernel unknownMissing=1", "kernel ", 8, "1"),
        // watchdog: col 2=initExh, 4=finalExh
        ("watchdog initExh=1", "watchdog ", 2, "1"),
        ("watchdog initExh=0", "watchdog ", 2, "0"),
        ("watchdog finalExh=1", "watchdog ", 4, "1"),
        ("watchdog finalExh=0", "watchdog ", 4, "0"),
    ];
    for &(label, prefix, col, expected) in col_checks {
        if !has_col(&corpus, prefix, col, expected) {
            return Err(format!(
                "DRT corpus coverage gap: no verdict matched '{label}' ({prefix} col[{col}] == {expected})"
            ));
        }
    }

    let prefix_checks: &[(&str, &str, usize, &str)] = &[
        ("carrier admit ok", "carrier ", 8, "ok:"),
        ("route body encoding err", "route ", 5, "err:encoding:"),
        ("route admit ok", "route ", 8, "ok:"),
        (
            "forwarding retry retention_full",
            "forwarding ",
            3,
            "discard:retention_full:",
        ),
        (
            "forwarding retry failed",
            "forwarding ",
            3,
            "discard:failed:",
        ),
        (
            "forwarding fail gated_failed",
            "forwarding ",
            4,
            "discard:gated_failed:",
        ),
        ("forwarding attempt none", "forwarding ", 6, "none:0"),
        ("forwarding attempt slot copy=1", "forwarding ", 6, "some:"),
    ];
    for &(label, prefix, col, expected_prefix) in prefix_checks {
        if !has_col_prefix(&corpus, prefix, col, expected_prefix) {
            return Err(format!(
                "DRT corpus coverage gap: no verdict matched '{label}' ({prefix} col[{col}] starts with {expected_prefix})"
            ));
        }
    }

    let substr_checks: &[(&str, &str, usize, &str)] = &[
        ("carrier reused placement", "carrier ", 8, ":reused:"),
        ("carrier converted placement", "carrier ", 8, ":converted:"),
        ("carrier claimed placement", "carrier ", 8, ":claimed:"),
        ("carrier unclaimed placement", "carrier ", 8, ":unclaimed:"),
        ("queue op err:full", "queue ", 4, "err:full"),
        ("queue op err:not_retained", "queue ", 4, "err:not_retained"),
        ("kernel add duplicate_id", "kernel ", 2, "err:duplicate_id"),
        (
            "kernel add duplicate_source",
            "kernel ",
            2,
            "err:duplicate_source",
        ),
        (
            "kernel add capacity_exceeds_storage",
            "kernel ",
            2,
            "err:capacity_exceeds_storage",
        ),
        (
            "kernel add retention_exceeds_storage",
            "kernel ",
            2,
            "err:retention_exceeds_storage",
        ),
        (
            "kernel add deployment_full",
            "kernel ",
            2,
            "err:deployment_full",
        ),
        ("kernel op unreserved", "kernel ", 3, "unreserved"),
        ("kernel op deferred", "kernel ", 3, "deferred:"),
        ("kernel op refused", "kernel ", 3, "refused:"),
        ("kernel op admitted", "kernel ", 3, "admitted:"),
        ("kernel op parked", "kernel ", 3, "parked:"),
        ("kernel op evicted", "kernel ", 3, "evicted:"),
        ("kernel op foreign_cause", "kernel ", 3, "err:foreign_cause"),
        (
            "kernel op not_awaiting_release",
            "kernel ",
            3,
            "err:not_awaiting_release",
        ),
        (
            "kernel op undeclared_closure",
            "kernel ",
            3,
            "err:undeclared_closure",
        ),
        ("kernel op rev occupied", "kernel ", 3, "err:occupied"),
        ("kernel op rev not_owner", "kernel ", 3, "err:not_owner"),
        ("watchdog op budget_spent", "watchdog ", 3, "budget_spent"),
        ("watchdog op unknown_share", "watchdog ", 3, "unknown_share"),
        ("watchdog op rearmed", "watchdog ", 3, "rearmed:"),
    ];
    for &(label, prefix, col, needle) in substr_checks {
        if !has_col_substr(&corpus, prefix, col, needle) {
            return Err(format!(
                "DRT corpus coverage gap: no verdict matched '{label}' ({prefix} col[{col}] contains '{needle}')"
            ));
        }
    }

    // Paired input-row assertion: `ack_lost` input token MUST yield report status `2` (Unknown).
    if !corpus.iter().any(|c| {
        c.input.starts_with("forwarding ")
            && c.input.split_whitespace().nth(7) == Some("ack_lost")
            && c.rust_verdict.split_whitespace().nth(2) == Some("2")
    }) {
        return Err(
            "DRT corpus coverage gap: no forwarding vector paired input 'ack_lost' with verdict report status '2' (Unknown)"
                .to_owned(),
        );
    }

    // Paired check for composed AckLost non-retryable disposition (`discard:failed:2`).
    if !corpus.iter().any(|c| {
        c.input.starts_with("forwarding ")
            && c.input.split_whitespace().nth(7) == Some("ack_lost")
            && c.input.split_whitespace().nth(8) == Some("2")
            && c.rust_verdict.split_whitespace().nth(2) == Some("2")
            && c.rust_verdict.split_whitespace().nth(3) == Some("discard:failed:2")
    }) {
        return Err(
            "DRT corpus coverage gap: no forwarding vector paired AckLost (status 2) with non-retryable discard:failed:2"
                .to_owned(),
        );
    }

    // Verify fixed native boundary vectors: mismatched declaration, LoanAccess::Invalid,
    // mismatched egress name, and missing ingress identity all produce `err:loan`.
    for expected_id in ["route_011", "route_012", "route_013", "route_014"] {
        if !corpus.iter().any(|c| {
            c.id == expected_id
                && c.rust_verdict.split_whitespace().nth(5) == Some("err:loan")
                && c.rust_verdict.split_whitespace().nth(6) == Some("err:loan")
        }) {
            return Err(format!(
                "DRT corpus coverage gap: fixed native boundary vector {expected_id} missing or did not refuse with err:loan"
            ));
        }
    }

    verify_comparator_negative_control(&corpus)?;
    Ok(())
}

#[test]
#[ignore = "needs Lean oracle"]
fn drt_live_rust_vs_lean_oracle() -> Result<(), String> {
    let oracle = default_oracle_path();
    let required = std::env::var("UP_STREAMER_DRT_REQUIRE")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);

    if !oracle.is_file() {
        let prefix = if required {
            "UP_STREAMER_DRT_REQUIRE=1 but "
        } else {
            ""
        };
        return Err(format!(
            "{prefix}Lean oracle binary is missing at {} (build `proofs/` target `up-streamer-drt` or set UP_STREAMER_DRT_BIN)",
            oracle.display()
        ));
    }

    let (report, live_neg) = run_full_drt(&oracle, DEFAULT_SEED)?;
    if report.matched != TOTAL_VECTORS
        || !report.divergences.is_empty()
        || live_neg != LIVE_NEGATIVE_CONTROLS
    {
        return Err(format!(
            "unexpected DRT summary: matched={}/{}, divergences={}, live_neg={live_neg}",
            report.matched,
            report.total,
            report.divergences.len()
        ));
    }
    Ok(())
}
