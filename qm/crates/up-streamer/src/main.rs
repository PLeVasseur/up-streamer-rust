// SPDX-License-Identifier: Apache-2.0

//! Runnable `up-streamer` Unix domain socket IPC process.

#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{self, ExitCode};
use up_streamer::{DEFAULT_MAX_PAYLOAD, StreamerConfig, StreamerEngine, WriterEgress};

#[derive(Debug)]
struct CliArgs {
    ingress_sock: PathBuf,
    egress_sock: PathBuf,
    ready_file: PathBuf,
    source_key: u64,
    allowed_encoding: u16,
    max_payload: u64,
}

#[derive(Debug)]
struct SocketCleanupGuard {
    path: PathBuf,
}

impl Drop for SocketCleanupGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn usage() -> &'static str {
    "Usage: up-streamer --ingress-sock <PATH> --egress-sock <PATH> --ready-file <PATH> --source-key <U64> --allowed-encoding <U16> [--max-payload <USIZE>]"
}

fn parse_u64_radix(raw: &str) -> Result<u64, String> {
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).map_err(|err| format!("invalid hex u64 '{raw}': {err}"))
    } else {
        raw.parse::<u64>()
            .map_err(|err| format!("invalid u64 '{raw}': {err}"))
    }
}

fn parse_u16_radix(raw: &str) -> Result<u16, String> {
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        u16::from_str_radix(hex, 16).map_err(|err| format!("invalid hex u16 '{raw}': {err}"))
    } else {
        raw.parse::<u16>()
            .map_err(|err| format!("invalid u16 '{raw}': {err}"))
    }
}

fn parse_usize_as_u64(raw: &str) -> Result<u64, String> {
    let parsed = raw
        .parse::<usize>()
        .map_err(|err| format!("invalid usize '{raw}': {err}"))?;
    u64::try_from(parsed).map_err(|_| format!("max-payload '{raw}' exceeds u64"))
}

fn parse_args<I>(mut args: I) -> Result<Option<CliArgs>, String>
where
    I: Iterator<Item = String>,
{
    let _program = args.next();
    let mut ingress_sock: Option<PathBuf> = None;
    let mut egress_sock: Option<PathBuf> = None;
    let mut ready_file: Option<PathBuf> = None;
    let mut source_key: Option<u64> = None;
    let mut allowed_encoding: Option<u16> = None;
    let mut max_payload: u64 = DEFAULT_MAX_PAYLOAD;

    while let Some(flag) = args.next() {
        match flag.as_str() {
            "-h" | "--help" => return Ok(None),
            "--ingress-sock" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--ingress-sock requires a value".to_owned())?;
                ingress_sock = Some(PathBuf::from(value));
            }
            "--egress-sock" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--egress-sock requires a value".to_owned())?;
                egress_sock = Some(PathBuf::from(value));
            }
            "--ready-file" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--ready-file requires a value".to_owned())?;
                ready_file = Some(PathBuf::from(value));
            }
            "--source-key" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--source-key requires a value".to_owned())?;
                source_key = Some(parse_u64_radix(&value)?);
            }
            "--allowed-encoding" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--allowed-encoding requires a value".to_owned())?;
                allowed_encoding = Some(parse_u16_radix(&value)?);
            }
            "--max-payload" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--max-payload requires a value".to_owned())?;
                max_payload = parse_usize_as_u64(&value)?;
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
    }

    Ok(Some(CliArgs {
        ingress_sock: ingress_sock.ok_or_else(|| "missing --ingress-sock".to_owned())?,
        egress_sock: egress_sock.ok_or_else(|| "missing --egress-sock".to_owned())?,
        ready_file: ready_file.ok_or_else(|| "missing --ready-file".to_owned())?,
        source_key: source_key.ok_or_else(|| "missing --source-key".to_owned())?,
        allowed_encoding: allowed_encoding
            .ok_or_else(|| "missing --allowed-encoding".to_owned())?,
        max_payload,
    }))
}

fn write_ready_file_atomically(path: &Path, args: &CliArgs, pid: u32) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("invalid ready-file path '{}'", path.display()))?;
    let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}"));

    let mut file = File::create(&tmp_path).map_err(|err| {
        format!(
            "failed to create temp ready file '{}': {err}",
            tmp_path.display()
        )
    })?;
    writeln!(file, "pid={pid}")
        .and_then(|()| writeln!(file, "source_key={}", args.source_key))
        .and_then(|()| writeln!(file, "allowed_encoding={}", args.allowed_encoding))
        .and_then(|()| writeln!(file, "max_payload={}", args.max_payload))
        .and_then(|()| file.flush())
        .and_then(|()| file.sync_all())
        .map_err(|err| {
            format!(
                "failed to write temp ready file '{}': {err}",
                tmp_path.display()
            )
        })?;
    drop(file);

    fs::rename(&tmp_path, path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        format!(
            "failed to publish ready file '{}' from '{}': {err}",
            path.display(),
            tmp_path.display()
        )
    })
}

fn run(args: CliArgs) -> Result<(), String> {
    let pid = process::id();
    let mut engine = StreamerEngine::new(StreamerConfig {
        source_key: args.source_key,
        allowed_encoding: args.allowed_encoding,
        max_payload: args.max_payload,
    })
    .map_err(|err| format!("failed to initialize streamer kernel: {err}"))?;

    let ingress_listener = UnixListener::bind(&args.ingress_sock).map_err(|err| {
        format!(
            "failed to bind ingress socket '{}': {err}",
            args.ingress_sock.display()
        )
    })?;
    let _socket_guard = SocketCleanupGuard {
        path: args.ingress_sock.clone(),
    };

    let egress_stream = UnixStream::connect(&args.egress_sock).map_err(|err| {
        format!(
            "failed to connect egress socket '{}': {err}",
            args.egress_sock.display()
        )
    })?;

    write_ready_file_atomically(&args.ready_file, &args, pid)?;

    let (mut ingress_stream, _peer_addr) = ingress_listener
        .accept()
        .map_err(|err| format!("failed to accept ingress connection: {err}"))?;

    let mut egress = WriterEgress::new(egress_stream);
    let stats = engine
        .pump_stream(&mut ingress_stream, &mut egress)
        .map_err(|err| format!("streamer pump failed: {err}"))?;

    let egress_stream = egress.into_inner();
    let _ = egress_stream.shutdown(Shutdown::Write);

    eprintln!(
        "up-streamer pid={pid} read={} forwarded={} refused={} unreserved={} deferred={} egress_failures={} bytes={}",
        stats.frames_read,
        stats.frames_forwarded,
        stats.frames_refused_kernel,
        stats.frames_unreserved,
        stats.frames_deferred,
        stats.egress_failures,
        stats.bytes_forwarded,
    );
    Ok(())
}

fn main() -> ExitCode {
    match parse_args(env::args()) {
        Ok(None) => {
            println!("{}", usage());
            ExitCode::SUCCESS
        }
        Ok(Some(args)) => match run(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("up-streamer error: {err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("up-streamer argument error: {err}\n{}", usage());
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_strings(slice: &[&str]) -> impl Iterator<Item = String> {
        slice
            .iter()
            .map(|item| (*item).to_owned())
            .collect::<Vec<_>>()
            .into_iter()
    }

    #[test]
    fn parses_required_and_optional_cli_args() {
        let parsed = parse_args(to_strings(&[
            "up-streamer",
            "--ingress-sock",
            "/tmp/in.sock",
            "--egress-sock",
            "/tmp/out.sock",
            "--ready-file",
            "/tmp/ready",
            "--source-key",
            "0x10ab",
            "--allowed-encoding",
            "0x02",
            "--max-payload",
            "1024",
        ]))
        .expect("valid args")
        .expect("not help");

        assert_eq!(parsed.ingress_sock, PathBuf::from("/tmp/in.sock"));
        assert_eq!(parsed.egress_sock, PathBuf::from("/tmp/out.sock"));
        assert_eq!(parsed.ready_file, PathBuf::from("/tmp/ready"));
        assert_eq!(parsed.source_key, 0x10ab);
        assert_eq!(parsed.allowed_encoding, 2);
        assert_eq!(parsed.max_payload, 1024);
    }

    #[test]
    fn rejects_unknown_and_missing_cli_args() {
        let err = parse_args(to_strings(&["up-streamer", "--dry-run-fault=skip-write"]))
            .expect_err("unknown fault flag must be rejected");
        assert!(err.contains("unknown argument"));

        let missing = parse_args(to_strings(&["up-streamer", "--source-key", "1"]))
            .expect_err("missing required flags must fail");
        assert!(missing.contains("missing"));
    }
}
