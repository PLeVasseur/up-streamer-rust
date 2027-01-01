// SPDX-License-Identifier: Apache-2.0

//! Runnable `up-streamer` Unix domain socket IPC process (`LOCAL_IPC_ONLY`).
//!
//! Because this crate enforces `#![forbid(unsafe_code)]` with zero external
//! dependencies, no POSIX `SIGTERM`/`SIGINT` signal handler is installed.
//! Owned ingress socket and ready files are removed by RAII drop guards on
//! normal or error exit; after an abrupt `SIGTERM`/`SIGKILL`, a restart on the
//! same paths removes a stale ready file and unlinks an `AddrInUse` ingress
//! socket only when `UnixStream::connect` returns `ECONNREFUSED` on a Unix
//! socket (never unlinking a live listener or non-socket file).

#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::net::Shutdown;
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Component, Path, PathBuf};
use std::process::{self, ExitCode};
use std::time::Duration;
use up_streamer::wire_frame::MAX_IPC_PAYLOAD_BYTES;
use up_streamer::{DEFAULT_MAX_PAYLOAD, StreamerConfig, StreamerEngine, StreamerStats};

/// Bounded write deadline on the egress Unix domain socket so a stalled peer
/// cannot block `up-streamer` indefinitely.
const DEFAULT_EGRESS_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// Maximum symlink hops followed while normalizing non-existent paths for alias checks.
const MAX_SYMLINK_HOPS: usize = 16;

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
struct FileCleanupGuard {
    path: Option<PathBuf>,
}

impl FileCleanupGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for FileCleanupGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = fs::remove_file(path);
        }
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

fn parse_max_payload(raw: &str) -> Result<u64, String> {
    let parsed = raw
        .parse::<usize>()
        .map_err(|err| format!("invalid usize '{raw}': {err}"))?;
    if parsed > MAX_IPC_PAYLOAD_BYTES {
        return Err(format!(
            "--max-payload {parsed} exceeds hard IPC frame cap {MAX_IPC_PAYLOAD_BYTES}"
        ));
    }
    u64::try_from(parsed).map_err(|_| format!("max-payload '{raw}' exceeds u64"))
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    normalized
}

fn normalize_path_for_alias_check(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("path argument must not be empty".to_owned());
    }

    let mut candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let cwd = env::current_dir()
            .map_err(|err| format!("failed to determine current directory: {err}"))?;
        cwd.join(path)
    };

    // Follow explicit symlinks even when the symlink target does not exist yet.
    for _ in 0..MAX_SYMLINK_HOPS {
        match fs::symlink_metadata(&candidate) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let target = fs::read_link(&candidate).map_err(|err| {
                    format!("failed to read symlink '{}': {err}", candidate.display())
                })?;
                candidate = if target.is_absolute() {
                    target
                } else {
                    candidate
                        .parent()
                        .unwrap_or_else(|| Path::new("/"))
                        .join(target)
                };
            }
            _ => break,
        }
    }

    if let Ok(canonical) = fs::canonicalize(&candidate) {
        return Ok(canonical);
    }

    // Resolve the deepest existing ancestor canonically, then apply lexical
    // normalization to the non-existent tail so `./`, `../`, and symlinked
    // parent directories compare equal before binding.
    let mut pending: Vec<OsString> = Vec::new();
    let mut cursor = lexical_normalize(&candidate);
    loop {
        if let Ok(canonical_ancestor) = fs::canonicalize(&cursor) {
            let mut result = canonical_ancestor;
            for part in pending.into_iter().rev() {
                result.push(part);
            }
            return Ok(lexical_normalize(&result));
        }
        let Some(name) = cursor.file_name() else {
            return Ok(lexical_normalize(&candidate));
        };
        pending.push(name.to_os_string());
        if !cursor.pop() {
            return Ok(lexical_normalize(&candidate));
        }
    }
}

fn validate_distinct_paths(args: &CliArgs) -> Result<(), String> {
    let ingress = normalize_path_for_alias_check(&args.ingress_sock)?;
    let egress = normalize_path_for_alias_check(&args.egress_sock)?;
    let ready = normalize_path_for_alias_check(&args.ready_file)?;

    if ingress == egress {
        return Err(format!(
            "--ingress-sock ('{}') and --egress-sock ('{}') must not alias '{}'",
            args.ingress_sock.display(),
            args.egress_sock.display(),
            ingress.display(),
        ));
    }
    if ready == ingress {
        return Err(format!(
            "--ready-file ('{}') and --ingress-sock ('{}') must not alias '{}'",
            args.ready_file.display(),
            args.ingress_sock.display(),
            ready.display(),
        ));
    }
    if ready == egress {
        return Err(format!(
            "--ready-file ('{}') and --egress-sock ('{}') must not alias '{}'",
            args.ready_file.display(),
            args.egress_sock.display(),
            ready.display(),
        ));
    }
    Ok(())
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
                max_payload = parse_max_payload(&value)?;
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
    }

    let parsed = CliArgs {
        ingress_sock: ingress_sock.ok_or_else(|| "missing --ingress-sock".to_owned())?,
        egress_sock: egress_sock.ok_or_else(|| "missing --egress-sock".to_owned())?,
        ready_file: ready_file.ok_or_else(|| "missing --ready-file".to_owned())?,
        source_key: source_key.ok_or_else(|| "missing --source-key".to_owned())?,
        allowed_encoding: allowed_encoding
            .ok_or_else(|| "missing --allowed-encoding".to_owned())?,
        max_payload,
    };
    validate_distinct_paths(&parsed)?;
    Ok(Some(parsed))
}

fn remove_file_if_exists(path: &Path, label: &str) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!(
            "failed to remove {label} '{}': {err}",
            path.display()
        )),
    }
}

/// Bind `ingress_sock` while removing any stale `ready_file` before binding.
///
/// If `bind` returns `AddrInUse`, this probes `ingress_sock`:
/// - Never unlinks a non-socket file or a live listening socket.
/// - Only when `ingress_sock` is a Unix socket AND `UnixStream::connect` returns
///   `ECONNREFUSED` (stale dead socket), removes the stale `ready_file`, unlinks
///   the stale socket, and retries `bind` once.
fn bind_ingress_with_stale_recovery(
    ingress_sock: &Path,
    ready_file: &Path,
) -> Result<(UnixListener, FileCleanupGuard), String> {
    // Only remove a pre-existing ready file before first bind when no ingress
    // path already exists (avoiding clobbering a live instance's ready file).
    let ingress_preexisted = match fs::symlink_metadata(ingress_sock) {
        Ok(_) => true,
        Err(err) if err.kind() == ErrorKind::NotFound => false,
        Err(err) => {
            return Err(format!(
                "failed to inspect ingress socket path '{}': {err}",
                ingress_sock.display()
            ));
        }
    };
    if !ingress_preexisted {
        remove_file_if_exists(ready_file, "stale ready file")?;
    }

    match UnixListener::bind(ingress_sock) {
        Ok(listener) => Ok((listener, FileCleanupGuard::new(ingress_sock.to_path_buf()))),
        Err(bind_err) if bind_err.kind() == ErrorKind::AddrInUse => {
            let meta = fs::symlink_metadata(ingress_sock).map_err(|err| {
                format!(
                    "failed to inspect existing ingress path '{}': {err}",
                    ingress_sock.display()
                )
            })?;
            if !meta.file_type().is_socket() {
                return Err(format!(
                    "failed to bind ingress socket '{}': path exists and is not a Unix socket",
                    ingress_sock.display()
                ));
            }
            match UnixStream::connect(ingress_sock) {
                Ok(probe_stream) => {
                    drop(probe_stream);
                    Err(format!(
                        "failed to bind ingress socket '{}': Address already in use by a live listener",
                        ingress_sock.display()
                    ))
                }
                Err(connect_err) if connect_err.kind() == ErrorKind::ConnectionRefused => {
                    remove_file_if_exists(ready_file, "stale ready file")?;
                    remove_file_if_exists(ingress_sock, "stale ingress socket")?;
                    let listener = UnixListener::bind(ingress_sock).map_err(|err| {
                        format!(
                            "failed to bind ingress socket '{}' after stale cleanup: {err}",
                            ingress_sock.display()
                        )
                    })?;
                    Ok((listener, FileCleanupGuard::new(ingress_sock.to_path_buf())))
                }
                Err(connect_err) => Err(format!(
                    "failed to bind ingress socket '{}': refusing to unlink existing socket (probe error: {connect_err})",
                    ingress_sock.display()
                )),
            }
        }
        Err(bind_err) => Err(format!(
            "failed to bind ingress socket '{}': {bind_err}",
            ingress_sock.display()
        )),
    }
}

fn write_ready_file_atomically(
    path: &Path,
    args: &CliArgs,
    pid: u32,
) -> Result<FileCleanupGuard, String> {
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
    let mut tmp_guard = FileCleanupGuard::new(tmp_path.clone());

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
        format!(
            "failed to publish ready file '{}' from '{}': {err}",
            path.display(),
            tmp_path.display()
        )
    })?;
    tmp_guard.disarm();

    Ok(FileCleanupGuard::new(path.to_path_buf()))
}

fn print_summary(pid: u32, stats: StreamerStats) {
    eprintln!(
        "up-streamer pid={pid} read={} forwarded={} refused={} unreserved={} deferred={} egress_failures={} uncertain_exposures={} bytes={}",
        stats.frames_read,
        stats.frames_forwarded,
        stats.frames_refused_kernel,
        stats.frames_unreserved,
        stats.frames_deferred,
        stats.egress_failures,
        stats.uncertain_exposures,
        stats.bytes_forwarded,
    );
}

fn run(args: CliArgs) -> Result<(), String> {
    let pid = process::id();
    let mut engine = StreamerEngine::new(StreamerConfig {
        source_key: args.source_key,
        allowed_encoding: args.allowed_encoding,
        max_payload: args.max_payload,
    })
    .map_err(|err| format!("failed to initialize streamer kernel: {err}"))?;

    let (ingress_listener, _ingress_guard) =
        bind_ingress_with_stale_recovery(&args.ingress_sock, &args.ready_file)?;

    let mut egress_stream = UnixStream::connect(&args.egress_sock).map_err(|err| {
        format!(
            "failed to connect egress socket '{}': {err}",
            args.egress_sock.display()
        )
    })?;
    egress_stream
        .set_write_timeout(Some(DEFAULT_EGRESS_WRITE_TIMEOUT))
        .map_err(|err| format!("failed to set egress write timeout: {err}"))?;

    let _ready_guard = write_ready_file_atomically(&args.ready_file, &args, pid)?;

    let (mut ingress_stream, _peer_addr) = ingress_listener
        .accept()
        .map_err(|err| format!("failed to accept ingress connection: {err}"))?;

    match engine.pump_stream(&mut ingress_stream, &mut egress_stream) {
        Ok(stats) => {
            let _ = egress_stream.shutdown(Shutdown::Write);
            print_summary(pid, stats);
            Ok(())
        }
        Err(err) => {
            // Retire potentially partially written egress stream immediately and
            // emit summary totals on stderr before exiting.
            let _ = egress_stream.shutdown(Shutdown::Both);
            print_summary(pid, engine.stats());
            Err(format!("streamer pump failed: {err}"))
        }
    }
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
            "16777216",
        ]))
        .expect("valid args at 16 MiB cap")
        .expect("not help");

        assert_eq!(parsed.ingress_sock, PathBuf::from("/tmp/in.sock"));
        assert_eq!(parsed.egress_sock, PathBuf::from("/tmp/out.sock"));
        assert_eq!(parsed.ready_file, PathBuf::from("/tmp/ready"));
        assert_eq!(parsed.source_key, 0x10ab);
        assert_eq!(parsed.allowed_encoding, 2);
        assert_eq!(parsed.max_payload, 16_777_216);
    }

    #[test]
    fn rejects_unknown_missing_and_oversized_max_payload_cli_args() {
        let err = parse_args(to_strings(&["up-streamer", "--dry-run-fault=skip-write"]))
            .expect_err("unknown fault flag must be rejected");
        assert!(err.contains("unknown argument"));

        let missing = parse_args(to_strings(&["up-streamer", "--source-key", "1"]))
            .expect_err("missing required flags must fail");
        assert!(missing.contains("missing"));

        let oversized = parse_args(to_strings(&[
            "up-streamer",
            "--ingress-sock",
            "/tmp/in.sock",
            "--egress-sock",
            "/tmp/out.sock",
            "--ready-file",
            "/tmp/ready",
            "--source-key",
            "1",
            "--allowed-encoding",
            "1",
            "--max-payload",
            "16777217",
        ]))
        .expect_err("--max-payload > 16 MiB must fail at startup");
        assert!(oversized.contains("exceeds hard IPC frame cap"));
    }

    #[test]
    fn rejects_aliased_paths_including_non_canonical_forms() {
        let ready_eq_ingress = parse_args(to_strings(&[
            "up-streamer",
            "--ingress-sock",
            "/tmp/up-alias-test/in.sock",
            "--egress-sock",
            "/tmp/up-alias-test/out.sock",
            "--ready-file",
            "/tmp/up-alias-test/./sub/../in.sock",
            "--source-key",
            "1",
            "--allowed-encoding",
            "1",
        ]))
        .expect_err("ready-file == ingress-sock must be rejected");
        assert!(ready_eq_ingress.contains("must not alias"));

        let ready_eq_egress = parse_args(to_strings(&[
            "up-streamer",
            "--ingress-sock",
            "/tmp/up-alias-test/in.sock",
            "--egress-sock",
            "/tmp/up-alias-test/out.sock",
            "--ready-file",
            "/tmp/up-alias-test/./out.sock",
            "--source-key",
            "1",
            "--allowed-encoding",
            "1",
        ]))
        .expect_err("ready-file == egress-sock must be rejected");
        assert!(ready_eq_egress.contains("must not alias"));

        let ingress_eq_egress = parse_args(to_strings(&[
            "up-streamer",
            "--ingress-sock",
            "/tmp/up-alias-test/same.sock",
            "--egress-sock",
            "/tmp/up-alias-test/./same.sock",
            "--ready-file",
            "/tmp/up-alias-test/ready",
            "--source-key",
            "1",
            "--allowed-encoding",
            "1",
        ]))
        .expect_err("ingress-sock == egress-sock must be rejected");
        assert!(ingress_eq_egress.contains("must not alias"));
    }
}
