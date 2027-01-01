// SPDX-License-Identifier: Apache-2.0

//! Multi-process Unix domain socket integration tests and planted-bug break-test
//! for `up-streamer`.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::io::{self, Cursor, ErrorKind, Read};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use up_core::RefusalCode;
use up_streamer::wire_frame::{FrameError, IpcFrame, read_frame, write_frame};
use up_streamer::{
    EgressSink, ROUTE_ID, StreamerConfig, StreamerEngine, StreamerError, WriterEgress,
};
use up_streamer_core::{ForwardError, ForwardReport};

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = env::temp_dir().join(format!("up-streamer-ipc-{label}-{pid}-{id}"));
        fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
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

struct ChildKillGuard {
    child: Option<Child>,
}

impl ChildKillGuard {
    fn new(child: Child) -> Self {
        Self { child: Some(child) }
    }

    fn child_mut(&mut self) -> &mut Child {
        self.child.as_mut().expect("child still owned")
    }

    fn wait_with_output(mut self) -> std::process::Output {
        self.child
            .take()
            .expect("child still owned")
            .wait_with_output()
            .expect("wait for child output")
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

/// Wait for `ready_file` to be published atomically by the child process,
/// failing immediately if the child exits early or `timeout` expires.
fn await_ready_pid(ready_file: &Path, child: &mut Child, timeout: Duration) -> u32 {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(contents) = fs::read_to_string(ready_file) {
            for line in contents.lines() {
                if let Some(pid_text) = line.strip_prefix("pid=") {
                    return pid_text
                        .trim()
                        .parse::<u32>()
                        .expect("ready-file pid must be u32");
                }
            }
            panic!(
                "ready file '{}' missing pid= line: {contents:?}",
                ready_file.display()
            );
        }
        if let Some(status) = child.try_wait().expect("poll child state") {
            panic!("up-streamer child exited before publishing ready file: {status}");
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for ready file '{}'",
            ready_file.display()
        );
        thread::yield_now();
    }
}

/// Read raw bytes from one accepted egress connection until EOF, then parse all
/// complete IPC frames and return `(frames, raw_byte_count)`.
fn read_all_egress_frames(
    listener: UnixListener,
    timeout: Duration,
) -> Result<(Vec<IpcFrame>, usize), String> {
    let (mut stream, _addr) = listener
        .accept()
        .map_err(|err| format!("egress accept failed: {err}"))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|err| format!("set_read_timeout failed: {err}"))?;

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|err| format!("egress read_to_end failed: {err}"))?;
    let total_bytes = raw.len();

    let mut cursor = Cursor::new(raw);
    let mut frames = Vec::new();
    while let Some(frame) =
        read_frame(&mut cursor).map_err(|err| format!("egress frame decode failed: {err}"))?
    {
        frames.push(frame);
    }
    Ok((frames, total_bytes))
}

/// Independent receiver-side observation check: requires exactly one delivered
/// frame with exact byte-for-byte metadata and payload equality.
fn observe_single_frame(
    listener: UnixListener,
    expected: &IpcFrame,
    timeout: Duration,
) -> Result<usize, String> {
    let (frames, raw_bytes) = read_all_egress_frames(listener, timeout)?;
    if frames.len() != 1 {
        return Err(format!(
            "missing or duplicate delivery: expected exactly 1 frame, observed {} frames ({raw_bytes} raw bytes)",
            frames.len()
        ));
    }
    let received = &frames[0];
    if received != expected {
        return Err(format!(
            "received frame mismatch: expected {expected:?}, got {received:?}"
        ));
    }
    Ok(raw_bytes)
}

#[test]
fn ipc_forwards_opaque_frame_byte_identical() {
    let tmp = TempDirGuard::new("forward");
    let ingress_sock = tmp.path().join("ingress.sock");
    let egress_sock = tmp.path().join("egress.sock");
    let ready_file = tmp.path().join("streamer.ready");

    // 1. Bind receiver Unix socket FIRST.
    let receiver_listener = UnixListener::bind(&egress_sock).expect("bind receiver egress socket");
    let receiver_pid = std::process::id();
    let receiver_handle =
        thread::spawn(move || read_all_egress_frames(receiver_listener, Duration::from_secs(5)));

    // 2. Spawn the REAL compiled `up-streamer` child process.
    let source_key: u64 = 0x10ab_0001;
    let allowed_encoding: u16 = 1;
    let child = Command::new(env!("CARGO_BIN_EXE_up-streamer"))
        .arg("--ingress-sock")
        .arg(&ingress_sock)
        .arg("--egress-sock")
        .arg(&egress_sock)
        .arg("--ready-file")
        .arg(&ready_file)
        .arg("--source-key")
        .arg(source_key.to_string())
        .arg("--allowed-encoding")
        .arg(allowed_encoding.to_string())
        .arg("--max-payload")
        .arg("4096")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn real up-streamer child");
    let mut child_guard = ChildKillGuard::new(child);

    // 3. Await atomic readiness file (no blind sleep hacks).
    let ready_pid = await_ready_pid(&ready_file, child_guard.child_mut(), Duration::from_secs(5));
    let child_pid = child_guard.child_mut().id();
    assert_eq!(ready_pid, child_pid);
    assert_ne!(
        child_pid, receiver_pid,
        "streamer must be a distinct OS PID"
    );

    // 4. Send one frame with unique non-empty opaque binary metadata + payload.
    let frame = IpcFrame {
        source_key,
        encoding_id: allowed_encoding,
        age_ms: 7,
        ttl_ms: 500,
        metadata: vec![0x00, 0xff, 0x81, 0xfe, 0x42, 0x13, 0x37],
        payload: b"w0-06-opaque-first-frame-\x00\xff\xaa\x55-unique-payload".to_vec(),
    };
    let expected_wire_bytes = frame.encoded_len().expect("wire len fits usize");

    let mut ingress_stream =
        UnixStream::connect(&ingress_sock).expect("connect to streamer ingress socket");
    let sent_bytes = write_frame(&mut ingress_stream, &frame).expect("write ingress frame");
    assert_eq!(sent_bytes, expected_wire_bytes);
    ingress_stream
        .shutdown(Shutdown::Write)
        .expect("shutdown ingress write half");
    drop(ingress_stream);

    // 5. Verify clean child exit and exact byte-identical single-frame receipt.
    let output = child_guard.wait_with_output();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "up-streamer exited with {}: {stderr}",
        output.status
    );

    let (received_frames, raw_bytes) = receiver_handle
        .join()
        .expect("receiver thread did not panic")
        .expect("receiver read succeeded");
    assert_eq!(
        received_frames.len(),
        1,
        "expected exactly 1 forwarded frame"
    );
    assert_eq!(raw_bytes, expected_wire_bytes);
    assert_eq!(received_frames[0].source_key, frame.source_key);
    assert_eq!(received_frames[0].encoding_id, frame.encoding_id);
    assert_eq!(received_frames[0].age_ms, frame.age_ms);
    assert_eq!(received_frames[0].ttl_ms, frame.ttl_ms);
    assert_eq!(received_frames[0].metadata, frame.metadata);
    assert_eq!(received_frames[0].payload, frame.payload);

    eprintln!(
        "IPC_SMOKE_PASS receiver_pid={receiver_pid} streamer_pid={child_pid} wire_bytes={raw_bytes} metadata_bytes={} payload_bytes={}",
        received_frames[0].metadata.len(),
        received_frames[0].payload.len(),
    );
}

#[test]
fn ipc_refuses_disallowed_encoding_zero_egress() {
    let tmp = TempDirGuard::new("refusal");
    let ingress_sock = tmp.path().join("ingress.sock");
    let egress_sock = tmp.path().join("egress.sock");
    let ready_file = tmp.path().join("streamer.ready");

    let receiver_listener = UnixListener::bind(&egress_sock).expect("bind receiver egress socket");
    let receiver_handle =
        thread::spawn(move || read_all_egress_frames(receiver_listener, Duration::from_secs(5)));

    let source_key: u64 = 42;
    let allowed_encoding: u16 = 7;
    let child = Command::new(env!("CARGO_BIN_EXE_up-streamer"))
        .arg("--ingress-sock")
        .arg(&ingress_sock)
        .arg("--egress-sock")
        .arg(&egress_sock)
        .arg("--ready-file")
        .arg(&ready_file)
        .arg("--source-key")
        .arg(source_key.to_string())
        .arg("--allowed-encoding")
        .arg(allowed_encoding.to_string())
        .arg("--max-payload")
        .arg("64")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn real up-streamer child");
    let mut child_guard = ChildKillGuard::new(child);

    let child_pid = await_ready_pid(&ready_file, child_guard.child_mut(), Duration::from_secs(5));
    assert_eq!(child_pid, child_guard.child_mut().id());

    let disallowed_encoding = IpcFrame {
        source_key,
        encoding_id: 99,
        age_ms: 1,
        ttl_ms: 100,
        metadata: vec![0x11, 0x22],
        payload: b"DISALLOWED-ENCODING-MUST-NOT-EMIT".to_vec(),
    };
    let unreserved_source = IpcFrame {
        source_key: 999,
        encoding_id: allowed_encoding,
        age_ms: 1,
        ttl_ms: 100,
        metadata: vec![0x33, 0x44],
        payload: b"UNRESERVED-SOURCE-MUST-NOT-EMIT".to_vec(),
    };
    let expired_frame = IpcFrame {
        source_key,
        encoding_id: allowed_encoding,
        age_ms: 51,
        ttl_ms: 50,
        metadata: vec![0x55],
        payload: b"EXPIRED-TTL-MUST-NOT-EMIT".to_vec(),
    };
    let oversized_frame = IpcFrame {
        source_key,
        encoding_id: allowed_encoding,
        age_ms: 0,
        ttl_ms: 100,
        metadata: vec![0x66],
        payload: vec![0xaa; 65],
    };
    let valid_frame = IpcFrame {
        source_key,
        encoding_id: allowed_encoding,
        age_ms: 10,
        ttl_ms: 50,
        metadata: vec![0xca, 0xfe, 0xba, 0xbe],
        payload: b"VALID-FRAME-AFTER-KERNEL-REFUSALS".to_vec(),
    };
    let expected_wire_bytes = valid_frame.encoded_len().expect("wire len fits usize");

    let mut ingress_stream =
        UnixStream::connect(&ingress_sock).expect("connect to streamer ingress socket");
    for frame in [
        &disallowed_encoding,
        &unreserved_source,
        &expired_frame,
        &oversized_frame,
        &valid_frame,
    ] {
        write_frame(&mut ingress_stream, frame).expect("write test frame");
    }
    ingress_stream
        .shutdown(Shutdown::Write)
        .expect("shutdown ingress write half");
    drop(ingress_stream);

    let output = child_guard.wait_with_output();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "up-streamer exited with {}: {stderr}",
        output.status
    );
    assert!(
        stderr.contains("forwarded=1")
            && stderr.contains("refused=3")
            && stderr.contains("unreserved=1"),
        "expected refusal/forward telemetry in stderr, got: {stderr}"
    );

    let (received_frames, raw_bytes) = receiver_handle
        .join()
        .expect("receiver thread did not panic")
        .expect("receiver read succeeded");
    assert_eq!(
        received_frames.len(),
        1,
        "disallowed/unreserved/expired/oversized frames must emit zero frames"
    );
    assert_eq!(
        raw_bytes, expected_wire_bytes,
        "refused frames must emit zero bytes on egress"
    );
    assert_eq!(received_frames[0], valid_frame);
}

/// Planted-bug egress sink: falsely reports `Ok(wire_len)` while writing ZERO
/// bytes to the real egress socket (simulating an unverified silent-drop bug).
struct PlantedSkippedWriteSink;

impl EgressSink for PlantedSkippedWriteSink {
    fn send_frame(&mut self, frame: &IpcFrame) -> Result<usize, FrameError> {
        Ok(frame.encoded_len().unwrap_or(0))
    }
}

/// Faulting egress sink: simulates an OS short write / broken pipe after admission.
struct FailingEgressSink;

impl EgressSink for FailingEgressSink {
    fn send_frame(&mut self, _frame: &IpcFrame) -> Result<usize, FrameError> {
        Err(FrameError::Io(io::Error::new(
            ErrorKind::WriteZero,
            "injected short write on egress socket",
        )))
    }
}

#[test]
fn planted_bug_skipped_write_fails_observation() {
    let tmp = TempDirGuard::new("breaktest");
    let frame = IpcFrame {
        source_key: 77,
        encoding_id: 3,
        age_ms: 0,
        ttl_ms: 250,
        metadata: vec![0x01, 0x02, 0x03],
        payload: b"planted-bug-must-fail-when-egress-write-skipped".to_vec(),
    };
    let mut ingress_bytes = Vec::new();
    let expected_wire_bytes =
        write_frame(&mut ingress_bytes, &frame).expect("encode ingress fixture");

    // Part A: Planted bug — engine believes frame was forwarded, but sink skips
    // the egress socket write. Independent receiver observation MUST FAIL.
    {
        let egress_sock = tmp.path().join("buggy-egress.sock");
        let receiver_listener = UnixListener::bind(&egress_sock).expect("bind buggy receiver");
        let expected_clone = frame.clone();
        let receiver_handle = thread::spawn(move || {
            observe_single_frame(receiver_listener, &expected_clone, Duration::from_secs(5))
        });

        let egress_stream = UnixStream::connect(&egress_sock).expect("connect buggy egress");
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 77,
            allowed_encoding: 3,
            max_payload: 1024,
        })
        .expect("valid config");
        let mut buggy_sink = PlantedSkippedWriteSink;
        let stats = engine
            .pump_stream(&mut Cursor::new(&ingress_bytes), &mut buggy_sink)
            .expect("planted buggy sink returns Ok");
        assert_eq!(stats.frames_forwarded, 1);

        // Close egress without ever writing frame bytes.
        let _ = egress_stream.shutdown(Shutdown::Write);
        drop(egress_stream);

        let observation = receiver_handle
            .join()
            .expect("receiver thread did not panic");
        assert!(
            observation.is_err(),
            "receiver observation MUST FAIL when egress write is skipped"
        );
        let failure_msg = observation.expect_err("verified error above");
        assert!(
            failure_msg.contains("observed 0 frames"),
            "expected missing delivery diagnosis, got: {failure_msg}"
        );
    }

    // Part B: Restored real `WriterEgress<UnixStream>` MUST PASS the exact same
    // receiver observation check with exact byte count.
    {
        let egress_sock = tmp.path().join("real-egress.sock");
        let receiver_listener = UnixListener::bind(&egress_sock).expect("bind real receiver");
        let expected_clone = frame.clone();
        let receiver_handle = thread::spawn(move || {
            observe_single_frame(receiver_listener, &expected_clone, Duration::from_secs(5))
        });

        let egress_stream = UnixStream::connect(&egress_sock).expect("connect real egress");
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 77,
            allowed_encoding: 3,
            max_payload: 1024,
        })
        .expect("valid config");
        let mut real_sink = WriterEgress::new(egress_stream);
        let stats = engine
            .pump_stream(&mut Cursor::new(&ingress_bytes), &mut real_sink)
            .expect("real sink forwards cleanly");
        assert_eq!(stats.frames_forwarded, 1);
        let egress_stream = real_sink.into_inner();
        let _ = egress_stream.shutdown(Shutdown::Write);
        drop(egress_stream);

        let observed_bytes = receiver_handle
            .join()
            .expect("receiver thread did not panic")
            .expect("restored real sink must pass receiver observation");
        assert_eq!(observed_bytes, expected_wire_bytes);
    }

    // Part C: Egress I/O failure MUST surface error, NEVER mark `forwarded`,
    // record loss counter, and release the ordinal cleanly.
    {
        let mut engine = StreamerEngine::new(StreamerConfig {
            source_key: 77,
            allowed_encoding: 3,
            max_payload: 1024,
        })
        .expect("valid config");
        let mut failing_sink = FailingEgressSink;
        let err = engine
            .pump_stream(&mut Cursor::new(&ingress_bytes), &mut failing_sink)
            .expect_err("failing egress sink must fail pump_stream");
        assert!(matches!(
            err,
            StreamerError::EgressWrite {
                route: ROUTE_ID,
                ordinal: 0,
                report: ForwardReport::AckLost,
                cause: ForwardError::Failed { .. },
                ..
            }
        ));
        assert_eq!(engine.stats().frames_forwarded, 0);
        assert_eq!(engine.stats().egress_failures, 1);
        assert_eq!(engine.stats().uncertain_exposures, 1);
        assert_eq!(engine.kernel().occupied(ROUTE_ID), Ok(0));
        assert_eq!(engine.kernel().awaiting_release(ROUTE_ID), Ok(0));
        let losses = engine.kernel().losses(ROUTE_ID).expect("route exists");
        assert_eq!(
            losses.count(ForwardError::Failed {
                status: RefusalCode::UNAVAILABLE
            }),
            1
        );
    }
}
