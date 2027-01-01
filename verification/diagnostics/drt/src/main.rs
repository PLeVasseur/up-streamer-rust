// SPDX-License-Identifier: Apache-2.0
//! CLI runner for the `up-streamer-core` Rust-vs-Lean Differential Random Testing (DRT) oracle.

use std::path::PathBuf;
use std::process::ExitCode;

use up_streamer_diag_drt::{DEFAULT_SEED, default_oracle_path, run_full_drt};

fn parse_args() -> Result<(PathBuf, u64), String> {
    let mut oracle = default_oracle_path();
    let mut seed = DEFAULT_SEED;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--oracle" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--oracle requires a path argument".to_owned())?;
                oracle = PathBuf::from(val);
            }
            "--seed" => {
                let val = args
                    .next()
                    .ok_or_else(|| "--seed requires a u64 argument".to_owned())?;
                seed = val
                    .parse::<u64>()
                    .map_err(|e| format!("invalid --seed value '{val}': {e}"))?;
            }
            other => {
                return Err(format!(
                    "unknown argument '{other}' (supported: --oracle <PATH>, --seed <U64>)"
                ));
            }
        }
    }
    Ok((oracle, seed))
}

fn main() -> ExitCode {
    let (oracle, seed) = match parse_args() {
        Ok(v) => v,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::from(2);
        }
    };

    match run_full_drt(&oracle, seed) {
        Ok((report, live_neg)) => {
            println!(
                "DRT PASS: {}/{} vectors matched (0 divergences, seed=0x{seed:016x}); negative controls PASS (comparator=1/1, live_oracle={live_neg}/{live_neg})",
                report.matched, report.total
            );
            ExitCode::SUCCESS
        }
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::FAILURE
        }
    }
}
