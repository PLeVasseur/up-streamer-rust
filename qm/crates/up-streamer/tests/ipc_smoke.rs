// SPDX-License-Identifier: Apache-2.0

//! Multi-process Unix domain socket integration tests for `up-streamer` (`LOCAL_IPC_ONLY`).

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use up_streamer::wire_frame::{IpcFrame, write_frame};

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

const IO_TIMEOUT: Duration = Duration::from_secs(5);
const CHILD_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const SILENCE_WINDOW: Duration = Duration::from_millis(80);

const GOLDEN_SOURCE_KEY: u64 = 0x0102_0304_0506_0708;
const GOLDEN_ENCODING_ID: u16 = 1;

/// Independently hand-crafted 42-byte raw wire vector (zero production codec reuse):
/// magic="UPS\x01", source_key=0x0102030405060708, encoding_id=1, reserved=0,
/// age_ms=7, ttl_ms=500, metadata_len=4, payload_len=6.
const GOLDEN_WIRE_1: &[u8] = &[
    0x55, 0x50, 0x53, 0x01, // magic
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, // source_key
    0x00, 0x01, // encoding_id = 1
    0x00, 0x00, // reserved = 0
    0x00, 0x00, 0x00, 0x07, // age_ms = 7
    0x00, 0x00, 0x01, 0xf4, // ttl_ms = 500
    0x00, 0x00, 0x00, 0x04, // metadata_len = 4
    0x00, 0x00, 0x00, 0x06, // payload_len = 6
    0xde, 0xad, 0x00, 0xff, // metadata (4 bytes)
    0x01, 0x23, 0x45, 0x67, 0x89, 0xab, // payload (6 bytes)
];

/// Second independently hand-crafted 45-byte raw wire vector sent while ingress
/// remains open after `GOLDEN_WIRE_1` is delivered:
/// age_ms=25, ttl_ms=1000, metadata_len=5, payload_len=8.
const GOLDEN_WIRE_2: &[u8] = &[
    0x55, 0x50, 0x53, 0x01, // magic
    0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, // source_key
    0x00, 0x01, // encoding_id = 1
    0x00, 0x00, // reserved = 0
    0x00, 0x00, 0x00, 0x19, // age_ms = 25
    0x00, 0x00, 0x03, 0xe8, // ttl_ms = 1000
    0x00, 0x00, 0x00, 0x05, // metadata_len = 5
    0x00, 0x00, 0x00, 0x08, // payload_len = 8
    0x00, 0x81, 0xfe, 0x42, 0x7f, // metadata (5 bytes)
    0xaa, 0x55, 0x00, 0xff, 0x13, 0x37, 0xca, 0xfe, // payload (8 bytes)
];

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Result<Self, String> {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = env::temp_dir().join(format!("up-streamer-ipc-{label}-{pid}-{id}"));
        fs::create_dir_all(&path)
            .map_err(|err| format!("create temp dir '{}': {err}", path.display()))?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct ChildOutput {
    status: ExitStatus,
    stderr: String,
}

struct ChildKillGuard {
    child: Option<Child>,
}

impl ChildKillGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn child_mut(&mut self) -> Result<&mut Child, String> {
        self.child
            .as_mut()
            .ok_or_else(|| "child already waited".to_owned())
    }

    fn id(&self) -> Result<u32, String> {
        self.child
            .as_ref()
            .map(Child::id)
            .ok_or_else(|| "child already waited".to_owned())
    }

    fn wait_with_timeout(mut self, timeout: Duration) -> Result<ChildOutput, String> {
        let mut child = self
            .child
            .take()
            .ok_or_else(|| "child already waited".to_owned())?;
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let stdout_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stdout_pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });
        let stderr_handle = thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stderr_pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });

        let start = Instant::now();
        let status = loop {
            if let Some(status) = child
                .try_wait()
                .map_err(|err| format!("poll child exit failed: {err}"))?
            {
                break status;
            }
            if start.elapsed() >= timeout {
                let _ = child.kill();
                let _ = child.wait();
                let stderr_bytes = stderr_handle.join().unwrap_or_default();
                let _ = stdout_handle.join();
                return Err(format!(
                    "timed out after {timeout:?} waiting for up-streamer child; stderr: {}",
                    String::from_utf8_lossy(&stderr_bytes)
                ));
            }
            thread::sleep(Duration::from_millis(5));
        };

        let _ = stdout_handle
            .join()
            .map_err(|_| "stdout drain thread panicked".to_owned())?;
        let stderr_bytes = stderr_handle
            .join()
            .map_err(|_| "stderr drain thread panicked".to_owned())?;
        Ok(ChildOutput {
            status,
            stderr: String::from_utf8_lossy(&stderr_bytes).into_owned(),
        })
    }
}

impl Drop for ChildKillGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn spawn_streamer(
    ingress_sock: &Path,
    egress_sock: &Path,
    ready_file: &Path,
    source_key: u64,
    allowed_encoding: u16,
    max_payload: u64,
) -> Result<ChildKillGuard, String> {
    let child = Command::new(env!("CARGO_BIN_EXE_up-streamer"))
        .arg("--ingress-sock")
        .arg(ingress_sock)
        .arg("--egress-sock")
        .arg(egress_sock)
        .arg("--ready-file")
        .arg(ready_file)
        .arg("--source-key")
        .arg(source_key.to_string())
        .arg("--allowed-encoding")
        .arg(allowed_encoding.to_string())
        .arg("--max-payload")
        .arg(max_payload.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("spawn real up-streamer child failed: {err}"))?;
    Ok(ChildKillGuard::new(child))
}

/// Wait for `ready_file` to publish `expected_pid` atomically, failing
/// immediately if the child exits early or `timeout` expires.
fn await_ready_pid(
    ready_file: &Path,
    child: &mut Child,
    expected_pid: u32,
    timeout: Duration,
) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if let Ok(contents) = fs::read_to_string(ready_file) {
            for line in contents.lines() {
                if let Some(pid_text) = line.strip_prefix("pid=") {
                    let parsed = pid_text
                        .trim()
                        .parse::<u32>()
                        .map_err(|err| format!("ready-file pid parse error: {err}"))?;
                    if parsed == expected_pid {
                        return Ok(());
                    }
                }
            }
        }
        if let Some(status) = child
            .try_wait()
            .map_err(|err| format!("poll child state failed: {err}"))?
        {
            return Err(format!(
                "up-streamer child exited before publishing ready file: {status}"
            ));
        }
        if start.elapsed() >= timeout {
            return Err(format!(
                "timed out waiting for ready file '{}' with pid={expected_pid}",
                ready_file.display()
            ));
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Accept one connection on `listener` with an explicit deadline and configure
/// both read and write timeouts on the accepted socket.
fn accept_with_timeout(listener: &UnixListener, timeout: Duration) -> Result<UnixStream, String> {
    listener
        .set_nonblocking(true)
        .map_err(|err| format!("set_nonblocking failed: {err}"))?;
    let start = Instant::now();
    loop {
        match listener.accept() {
            Ok((stream, _addr)) => {
                stream
                    .set_nonblocking(false)
                    .map_err(|err| format!("clear nonblocking failed: {err}"))?;
                stream
                    .set_read_timeout(Some(timeout))
                    .map_err(|err| format!("set_read_timeout failed: {err}"))?;
                stream
                    .set_write_timeout(Some(timeout))
                    .map_err(|err| format!("set_write_timeout failed: {err}"))?;
                return Ok(stream);
            }
            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                if start.elapsed() >= timeout {
                    return Err(format!("timed out after {timeout:?} waiting for accept"));
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(err) => return Err(format!("accept failed: {err}")),
        }
    }
}

fn connect_with_timeouts(path: &Path, timeout: Duration) -> Result<UnixStream, String> {
    let stream = UnixStream::connect(path)
        .map_err(|err| format!("connect to ingress socket '{}': {err}", path.display()))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|err| format!("set ingress read timeout: {err}"))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|err| format!("set ingress write timeout: {err}"))?;
    Ok(stream)
}

fn verify_no_egress_bytes(stream: &mut UnixStream, window: Duration) -> Result<(), String> {
    stream
        .set_read_timeout(Some(window))
        .map_err(|err| format!("set silence read timeout: {err}"))?;
    let mut probe = [0_u8; 64];
    let check = match stream.read(&mut probe) {
        Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Ok(()),
        Ok(0) => Err("egress stream closed unexpectedly during silence window".to_owned()),
        Ok(n) => Err(format!(
            "refused frames leaked {n} unexpected egress bytes: {:02x?}",
            probe.get(..n)
        )),
        Err(err) => Err(format!(
            "unexpected egress read error during silence window: {err}"
        )),
    };
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .map_err(|err| format!("restore egress read timeout: {err}"))?;
    check
}

#[test]
fn ipc_forwards_golden_frames_while_ingress_open_and_cleans_up() {
    let tmp = TempDirGuard::new("golden-open").expect("temp dir");
    let ingress_sock = tmp.path().join("ingress.sock");
    let egress_sock = tmp.path().join("egress.sock");
    let ready_file = tmp.path().join("streamer.ready");

    let receiver_listener = UnixListener::bind(&egress_sock).expect("bind receiver egress socket");
    let receiver_pid = std::process::id();

    let mut child_guard = spawn_streamer(
        &ingress_sock,
        &egress_sock,
        &ready_file,
        GOLDEN_SOURCE_KEY,
        GOLDEN_ENCODING_ID,
        4096,
    )
    .expect("spawn streamer");
    let child_pid = child_guard.id().expect("child pid");
    assert_ne!(
        child_pid, receiver_pid,
        "streamer must run as a distinct OS PID"
    );

    await_ready_pid(
        &ready_file,
        child_guard.child_mut().expect("child ref"),
        child_pid,
        IO_TIMEOUT,
    )
    .expect("ready file published");
    let mut egress_stream =
        accept_with_timeout(&receiver_listener, IO_TIMEOUT).expect("accept egress stream");
    let mut ingress_stream = connect_with_timeouts(&ingress_sock, IO_TIMEOUT).expect("connect");

    // Frame 1: write raw golden bytes directly (zero production codec reuse) and
    // verify exact raw egress delivery WHILE ingress stays open.
    ingress_stream
        .write_all(GOLDEN_WIRE_1)
        .expect("write raw golden frame 1");
    ingress_stream.flush().expect("flush ingress frame 1");

    let mut got_1 = vec![0_u8; GOLDEN_WIRE_1.len()];
    egress_stream
        .read_exact(&mut got_1)
        .expect("read exact golden frame 1 while ingress remains open");
    assert_eq!(got_1.as_slice(), GOLDEN_WIRE_1);

    // Frame 2: send a second independent raw golden vector over the still-open stream.
    ingress_stream
        .write_all(GOLDEN_WIRE_2)
        .expect("write raw golden frame 2");
    ingress_stream.flush().expect("flush ingress frame 2");

    let mut got_2 = vec![0_u8; GOLDEN_WIRE_2.len()];
    egress_stream
        .read_exact(&mut got_2)
        .expect("read exact golden frame 2");
    assert_eq!(got_2.as_slice(), GOLDEN_WIRE_2);

    // Close ingress and verify clean EOF with zero trailing bytes.
    ingress_stream
        .shutdown(Shutdown::Write)
        .expect("shutdown ingress write half");
    drop(ingress_stream);

    let mut trailing = Vec::new();
    egress_stream
        .read_to_end(&mut trailing)
        .expect("egress clean EOF");
    assert!(
        trailing.is_empty(),
        "unexpected trailing bytes: {:02x?}",
        trailing
    );

    let output = child_guard
        .wait_with_timeout(CHILD_WAIT_TIMEOUT)
        .expect("child exited within timeout");
    assert!(
        output.status.success(),
        "up-streamer exited with {}: {}",
        output.status,
        output.stderr
    );
    let expected_bytes = GOLDEN_WIRE_1.len().saturating_add(GOLDEN_WIRE_2.len());
    assert!(
        output.stderr.contains("read=2")
            && output.stderr.contains("forwarded=2")
            && output.stderr.contains(&format!("bytes={expected_bytes}")),
        "unexpected telemetry: {}",
        output.stderr
    );

    // Both owned ingress socket and ready file must be removed on clean exit.
    assert!(
        !ingress_sock.exists(),
        "ingress socket must be removed on normal exit"
    );
    assert!(
        !ready_file.exists(),
        "ready file must be removed on normal exit"
    );
}

#[test]
fn ipc_refuses_past_slot_capacity_and_drains_oversized_body_zero_egress() {
    let tmp = TempDirGuard::new("refusal-capacity").expect("temp dir");
    let ingress_sock = tmp.path().join("ingress.sock");
    let egress_sock = tmp.path().join("egress.sock");
    let ready_file = tmp.path().join("streamer.ready");

    let receiver_listener = UnixListener::bind(&egress_sock).expect("bind receiver egress socket");
    let mut child_guard = spawn_streamer(
        &ingress_sock,
        &egress_sock,
        &ready_file,
        GOLDEN_SOURCE_KEY,
        GOLDEN_ENCODING_ID,
        64,
    )
    .expect("spawn streamer");
    let child_pid = child_guard.id().expect("child pid");
    await_ready_pid(
        &ready_file,
        child_guard.child_mut().expect("child ref"),
        child_pid,
        IO_TIMEOUT,
    )
    .expect("ready file published");

    let mut egress_stream =
        accept_with_timeout(&receiver_listener, IO_TIMEOUT).expect("accept egress stream");
    let mut ingress_stream = connect_with_timeouts(&ingress_sock, IO_TIMEOUT).expect("connect");

    let disallowed_encoding = IpcFrame {
        source_key: GOLDEN_SOURCE_KEY,
        encoding_id: 99,
        age_ms: 1,
        ttl_ms: 100,
        metadata: vec![0x11, 0x22],
        payload: b"DISALLOWED-ENCODING".to_vec(),
    };
    let unreserved_source = IpcFrame {
        source_key: 999,
        encoding_id: GOLDEN_ENCODING_ID,
        age_ms: 1,
        ttl_ms: 100,
        metadata: vec![0x33, 0x44],
        payload: b"UNRESERVED-SOURCE".to_vec(),
    };
    let expired_frame = IpcFrame {
        source_key: GOLDEN_SOURCE_KEY,
        encoding_id: GOLDEN_ENCODING_ID,
        age_ms: 51,
        ttl_ms: 50,
        metadata: vec![0x55],
        payload: b"EXPIRED-TTL".to_vec(),
    };
    let oversized_frame = IpcFrame {
        source_key: GOLDEN_SOURCE_KEY,
        encoding_id: GOLDEN_ENCODING_ID,
        age_ms: 0,
        ttl_ms: 100,
        metadata: vec![0x66],
        payload: vec![0xaa; 65],
    };
    // Well-framed body exceeding --max-payload (64) by 128 KiB to exercise bounded chunk draining.
    let large_oversized_frame = IpcFrame {
        source_key: GOLDEN_SOURCE_KEY,
        encoding_id: GOLDEN_ENCODING_ID,
        age_ms: 0,
        ttl_ms: 100,
        metadata: vec![0x77, 0x88],
        payload: vec![0xbb; 128 * 1024],
    };

    // Send 13 kernel refusals + 4 unreserved frames (well past 1-slot capacity).
    for _ in 0..4 {
        for frame in [
            &disallowed_encoding,
            &unreserved_source,
            &expired_frame,
            &oversized_frame,
        ] {
            write_frame(&mut ingress_stream, frame).expect("write refused frame");
        }
    }
    write_frame(&mut ingress_stream, &large_oversized_frame)
        .expect("write 128 KiB well-framed oversized frame");

    // Verify ZERO bytes arrive on egress before sending the valid golden frame.
    verify_no_egress_bytes(&mut egress_stream, SILENCE_WINDOW).expect("zero leaked bytes");

    // Send raw golden frame 1 and verify exact delivery (zero slot debt).
    ingress_stream
        .write_all(GOLDEN_WIRE_1)
        .expect("write golden frame after refusals");
    ingress_stream
        .shutdown(Shutdown::Write)
        .expect("shutdown ingress write half");
    drop(ingress_stream);

    let mut received = Vec::new();
    egress_stream
        .read_to_end(&mut received)
        .expect("read egress until EOF");
    assert_eq!(
        received.as_slice(),
        GOLDEN_WIRE_1,
        "refused frames must emit zero bytes and leave zero slot debt"
    );

    let output = child_guard
        .wait_with_timeout(CHILD_WAIT_TIMEOUT)
        .expect("child exited within timeout");
    assert!(
        output.status.success(),
        "up-streamer exited with {}: {}",
        output.status,
        output.stderr
    );
    assert!(
        output.stderr.contains("read=18")
            && output.stderr.contains("forwarded=1")
            && output.stderr.contains("refused=13")
            && output.stderr.contains("unreserved=4"),
        "expected exact refusal/forward telemetry, got: {}",
        output.stderr
    );
    assert!(!ingress_sock.exists());
    assert!(!ready_file.exists());
}

#[test]
fn ipc_egress_peer_close_prints_failure_summary_and_cleans_up() {
    let tmp = TempDirGuard::new("peer-close").expect("temp dir");
    let ingress_sock = tmp.path().join("ingress.sock");
    let egress_sock = tmp.path().join("egress.sock");
    let ready_file = tmp.path().join("streamer.ready");

    let receiver_listener = UnixListener::bind(&egress_sock).expect("bind receiver egress socket");
    let mut child_guard = spawn_streamer(
        &ingress_sock,
        &egress_sock,
        &ready_file,
        GOLDEN_SOURCE_KEY,
        GOLDEN_ENCODING_ID,
        4096,
    )
    .expect("spawn streamer");
    let child_pid = child_guard.id().expect("child pid");
    await_ready_pid(
        &ready_file,
        child_guard.child_mut().expect("child ref"),
        child_pid,
        IO_TIMEOUT,
    )
    .expect("ready file published");

    // Accept and immediately close the egress peer before any ingress frame is written.
    let egress_stream =
        accept_with_timeout(&receiver_listener, IO_TIMEOUT).expect("accept egress stream");
    let _ = egress_stream.shutdown(Shutdown::Both);
    drop(egress_stream);
    drop(receiver_listener);

    let mut ingress_stream = connect_with_timeouts(&ingress_sock, IO_TIMEOUT).expect("connect");
    ingress_stream
        .write_all(GOLDEN_WIRE_1)
        .expect("write frame toward closed egress peer");
    let _ = ingress_stream.shutdown(Shutdown::Write);
    drop(ingress_stream);

    let output = child_guard
        .wait_with_timeout(CHILD_WAIT_TIMEOUT)
        .expect("child exited within timeout");
    assert!(
        !output.status.success(),
        "closed egress peer must cause non-zero exit"
    );
    assert!(
        output.stderr.contains("forwarded=0")
            && output.stderr.contains("egress_failures=1")
            && output.stderr.contains("uncertain_exposures=1"),
        "pump failure must print summary totals on stderr, got: {}",
        output.stderr
    );
    assert!(
        output.stderr.contains("AckLost"),
        "pump failure must report AckLost, got: {}",
        output.stderr
    );
    assert!(
        !ingress_sock.exists(),
        "ingress socket must be cleaned up on pump error"
    );
    assert!(
        !ready_file.exists(),
        "ready file must be cleaned up on pump error"
    );
}

#[test]
fn ipc_rejects_aliased_paths_and_oversized_max_payload_before_binding() {
    let tmp = TempDirGuard::new("aliases").expect("temp dir");
    let ingress_sock = tmp.path().join("ingress.sock");
    let egress_sock = tmp.path().join("egress.sock");
    let ready_file = tmp.path().join("streamer.ready");

    // Pre-bind egress socket so we prove aliased args never delete or overwrite it.
    let _egress_listener = UnixListener::bind(&egress_sock).expect("bind egress socket");

    let cases: [(&Path, &Path, &Path, &str, &str); 4] = [
        (
            &ingress_sock,
            &egress_sock,
            &ingress_sock,
            "4096",
            "must not alias",
        ),
        (
            &ingress_sock,
            &egress_sock,
            &egress_sock,
            "4096",
            "must not alias",
        ),
        (
            &egress_sock,
            &egress_sock,
            &ready_file,
            "4096",
            "must not alias",
        ),
        (
            &ingress_sock,
            &egress_sock,
            &ready_file,
            "16777217",
            "exceeds hard IPC frame cap",
        ),
    ];

    for (in_path, out_path, ready_path, max_payload, expected_err) in cases {
        let output = Command::new(env!("CARGO_BIN_EXE_up-streamer"))
            .arg("--ingress-sock")
            .arg(in_path)
            .arg("--egress-sock")
            .arg(out_path)
            .arg("--ready-file")
            .arg(ready_path)
            .arg("--source-key")
            .arg(GOLDEN_SOURCE_KEY.to_string())
            .arg("--allowed-encoding")
            .arg(GOLDEN_ENCODING_ID.to_string())
            .arg("--max-payload")
            .arg(max_payload)
            .output()
            .expect("run up-streamer with invalid args");
        assert_eq!(
            output.status.code(),
            Some(2),
            "invalid args must exit 2, stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains(expected_err),
            "expected '{expected_err}' in stderr, got: {stderr}"
        );
        assert!(
            egress_sock.exists(),
            "egress socket must remain intact after rejected args"
        );
        assert!(
            !ingress_sock.exists(),
            "ingress socket must never be bound on rejected args"
        );
    }
}

#[test]
fn ipc_duplicate_launch_before_client_fails_closed_without_disturbing_live_listener() {
    let tmp = TempDirGuard::new("dup-before-client").expect("temp dir");
    let ingress_sock = tmp.path().join("ingress.sock");
    let egress_sock = tmp.path().join("egress.sock");
    let ready_file = tmp.path().join("streamer.ready");

    let receiver_listener = UnixListener::bind(&egress_sock).expect("bind receiver egress socket");

    // 1. Start live instance #1 and wait until it is bound, egress-connected, and ready
    //    (blocked in accept() BEFORE its real ingress client connects).
    let mut child1 = spawn_streamer(
        &ingress_sock,
        &egress_sock,
        &ready_file,
        GOLDEN_SOURCE_KEY,
        GOLDEN_ENCODING_ID,
        4096,
    )
    .expect("spawn child 1");
    let pid1 = child1.id().expect("child 1 pid");
    await_ready_pid(
        &ready_file,
        child1.child_mut().expect("child 1 ref"),
        pid1,
        IO_TIMEOUT,
    )
    .expect("child 1 ready");
    let mut egress1 = accept_with_timeout(&receiver_listener, IO_TIMEOUT).expect("accept egress 1");

    // 2. Launch duplicate instance #2 BEFORE instance #1's real ingress client connects.
    //    Instance #2 must fail closed on AddrInUse without connecting to or unlinking
    //    instance #1's ingress socket or clobbering its ready file.
    let child2 = spawn_streamer(
        &ingress_sock,
        &egress_sock,
        &ready_file,
        GOLDEN_SOURCE_KEY,
        GOLDEN_ENCODING_ID,
        4096,
    )
    .expect("spawn child 2");
    let out2 = child2
        .wait_with_timeout(CHILD_WAIT_TIMEOUT)
        .expect("child 2 exited");
    assert!(
        !out2.status.success(),
        "second streamer on occupied socket must fail closed"
    );
    assert!(
        out2.stderr.contains("Address already in use"),
        "expected Address already in use, got: {}",
        out2.stderr
    );
    assert!(
        ingress_sock.exists(),
        "live listener socket must not be unlinked"
    );
    let ready_contents = fs::read_to_string(&ready_file).expect("live ready file preserved");
    assert!(
        ready_contents.contains(&format!("pid={pid1}")),
        "live ready file must still report pid1={pid1}, got: {ready_contents:?}"
    );

    // Confirm instance #1 was neither poked out of accept() nor exited early.
    verify_no_egress_bytes(&mut egress1, SILENCE_WINDOW)
        .expect("instance 1 egress stream must remain open and idle");
    assert!(
        child1
            .child_mut()
            .expect("child 1 ref")
            .try_wait()
            .expect("poll child 1")
            .is_none(),
        "instance 1 must still be running after duplicate launch fails closed"
    );

    // 3. Now connect instance #1's real ingress client and verify it still forwards
    //    the golden frame cleanly and cleans up on normal exit.
    let mut ingress1 = connect_with_timeouts(&ingress_sock, IO_TIMEOUT).expect("connect 1");
    ingress1
        .write_all(GOLDEN_WIRE_1)
        .expect("write golden frame to live instance 1");
    ingress1.flush().expect("flush golden frame 1");

    let mut got1 = vec![0_u8; GOLDEN_WIRE_1.len()];
    egress1
        .read_exact(&mut got1)
        .expect("read golden frame from live instance 1");
    assert_eq!(got1.as_slice(), GOLDEN_WIRE_1);

    ingress1
        .shutdown(Shutdown::Write)
        .expect("shutdown ingress 1");
    drop(ingress1);

    let mut trailing = Vec::new();
    egress1
        .read_to_end(&mut trailing)
        .expect("egress 1 clean EOF");
    assert!(trailing.is_empty());

    let out1 = child1
        .wait_with_timeout(CHILD_WAIT_TIMEOUT)
        .expect("child 1 exited");
    assert!(
        out1.status.success(),
        "instance 1 exited with {}: {}",
        out1.status,
        out1.stderr
    );
    assert!(
        out1.stderr.contains("read=1") && out1.stderr.contains("forwarded=1"),
        "expected read=1 forwarded=1 telemetry, got: {}",
        out1.stderr
    );
    assert!(!ingress_sock.exists());
    assert!(!ready_file.exists());
}

#[test]
fn ipc_stale_socket_after_sigterm_fails_closed_until_launcher_cleans_up() {
    let tmp = TempDirGuard::new("sigterm-fail-closed").expect("temp dir");
    let ingress_sock = tmp.path().join("ingress.sock");
    let egress_sock = tmp.path().join("egress.sock");
    let ready_file = tmp.path().join("streamer.ready");

    let receiver_listener = UnixListener::bind(&egress_sock).expect("bind receiver egress socket");

    // 1. Start instance #1 and terminate it abruptly with SIGTERM, leaving a stale
    //    ingress socket and ready file behind.
    let mut child1 = spawn_streamer(
        &ingress_sock,
        &egress_sock,
        &ready_file,
        GOLDEN_SOURCE_KEY,
        GOLDEN_ENCODING_ID,
        4096,
    )
    .expect("spawn child 1");
    let pid1 = child1.id().expect("child 1 pid");
    await_ready_pid(
        &ready_file,
        child1.child_mut().expect("child 1 ref"),
        pid1,
        IO_TIMEOUT,
    )
    .expect("child 1 ready");
    let egress1 = accept_with_timeout(&receiver_listener, IO_TIMEOUT).expect("accept egress 1");

    let term_status = Command::new("kill")
        .arg("-TERM")
        .arg(pid1.to_string())
        .status()
        .expect("send SIGTERM to child 1");
    assert!(term_status.success(), "kill -TERM must succeed");
    let _out1 = child1
        .wait_with_timeout(CHILD_WAIT_TIMEOUT)
        .expect("child 1 reaped");
    drop(egress1);

    assert!(
        ingress_sock.exists() && ready_file.exists(),
        "abrupt SIGTERM under forbid(unsafe_code) leaves stale socket and ready file"
    );

    // 2. Restarting without launcher cleanup must fail closed on AddrInUse without
    //    connecting to or unlinking the stale socket or overwriting the ready file.
    let child2 = spawn_streamer(
        &ingress_sock,
        &egress_sock,
        &ready_file,
        GOLDEN_SOURCE_KEY,
        GOLDEN_ENCODING_ID,
        4096,
    )
    .expect("spawn child 2");
    let out2 = child2
        .wait_with_timeout(CHILD_WAIT_TIMEOUT)
        .expect("child 2 exited");
    assert!(
        !out2.status.success(),
        "restart on uncleaned stale socket must fail closed"
    );
    assert!(
        out2.stderr.contains("Address already in use"),
        "expected Address already in use, got: {}",
        out2.stderr
    );
    assert!(
        ingress_sock.exists(),
        "stale socket must not be auto-unlinked"
    );
    let stale_ready = fs::read_to_string(&ready_file).expect("stale ready file preserved");
    assert!(
        stale_ready.contains(&format!("pid={pid1}")),
        "stale ready file must remain untouched, got: {stale_ready:?}"
    );

    // 3. Once the launcher removes the stale socket and ready file, a fresh instance
    //    binds, forwards GOLDEN_WIRE_2, and cleans up on normal exit.
    fs::remove_file(&ingress_sock).expect("launcher removes stale ingress socket");
    fs::remove_file(&ready_file).expect("launcher removes stale ready file");

    let mut child3 = spawn_streamer(
        &ingress_sock,
        &egress_sock,
        &ready_file,
        GOLDEN_SOURCE_KEY,
        GOLDEN_ENCODING_ID,
        4096,
    )
    .expect("spawn child 3");
    let pid3 = child3.id().expect("child 3 pid");
    assert_ne!(pid3, pid1);
    await_ready_pid(
        &ready_file,
        child3.child_mut().expect("child 3 ref"),
        pid3,
        IO_TIMEOUT,
    )
    .expect("child 3 ready");

    let mut egress3 = accept_with_timeout(&receiver_listener, IO_TIMEOUT).expect("accept egress 3");
    let mut ingress3 = connect_with_timeouts(&ingress_sock, IO_TIMEOUT).expect("connect 3");
    ingress3
        .write_all(GOLDEN_WIRE_2)
        .expect("write golden frame 2 after launcher cleanup");
    ingress3
        .shutdown(Shutdown::Write)
        .expect("shutdown ingress 3");
    drop(ingress3);

    let mut got3 = Vec::new();
    egress3
        .read_to_end(&mut got3)
        .expect("read golden frame 2 after launcher cleanup");
    assert_eq!(got3.as_slice(), GOLDEN_WIRE_2);

    let out3 = child3
        .wait_with_timeout(CHILD_WAIT_TIMEOUT)
        .expect("child 3 exited");
    assert!(
        out3.status.success(),
        "streamer after launcher cleanup exited with {}: {}",
        out3.status,
        out3.stderr
    );
    assert!(!ingress_sock.exists());
    assert!(!ready_file.exists());
}
