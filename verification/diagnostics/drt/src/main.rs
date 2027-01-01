// SPDX-License-Identifier: Apache-2.0
//! CLI runner for the `up-streamer-core` Rust-vs-Lean Differential Random Testing (DRT) oracle.

use std::path::PathBuf;
use std::process::ExitCode;

use up_streamer_diag_drt::{DEFAULT_SEED, default_oracle_path, run_full_drt};

fn parse_seed(val: &str) -> Result<u64, String> {
    if let Some(hex) = val.strip_prefix("0x").or_else(|| val.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).map_err(|e| format!("invalid hex --seed value '{val}': {e}"))
    } else {
        val.parse::<u64>()
            .map_err(|e| format!("invalid --seed value '{val}': {e}"))
    }
}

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
                seed = parse_seed(&val)?;
            }
            other => {
                return Err(format!(
                    "unknown argument '{other}' (supported: --oracle <PATH>, --seed <U64|0xHEX>)"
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

#[cfg(test)]
mod tests {
    use super::{DEFAULT_SEED, parse_seed};

    #[test]
    fn parse_seed_accepts_decimal_and_hex() -> Result<(), String> {
        let cases: &[(&str, u64)] = &[
            ("0", 0),
            ("42", 42),
            ("18446744073709551615", u64::MAX),
            ("0x0", 0),
            ("0x5550535452445254", DEFAULT_SEED),
            ("0X5550535452445254", DEFAULT_SEED),
            ("0xffffffffffffffff", u64::MAX),
        ];
        for &(input, expected) in cases {
            let got = parse_seed(input)?;
            if got != expected {
                return Err(format!(
                    "parse_seed({input:?}) returned {got:#x}, expected {expected:#x}"
                ));
            }
        }
        Ok(())
    }

    #[test]
    fn parse_seed_rejects_malformed_values() -> Result<(), String> {
        for bad in ["", "0x", "0X", "0x10000000000000000", "0xzz", "-1", "abc"] {
            if let Ok(v) = parse_seed(bad) {
                return Err(format!("expected parse_seed({bad:?}) to fail, got {v:#x}"));
            }
        }
        Ok(())
    }
}
