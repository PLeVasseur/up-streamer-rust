// SPDX-License-Identifier: Apache-2.0

//! Binary IPC framing for ingress and egress Unix domain sockets.
//!
//! Frame layout (all integers unsigned big-endian, 32-byte fixed header):
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | `0..4` | 4 | Magic + version (`b"UPS\x01"`) |
//! | `4..12` | 8 | `source_key: u64` |
//! | `12..14` | 2 | `encoding_id: u16` |
//! | `14..16` | 2 | `reserved: u16` (must be `0` in v1) |
//! | `16..20` | 4 | `age_ms: u32` |
//! | `20..24` | 4 | `ttl_ms: u32` |
//! | `24..28` | 4 | `metadata_len: u32` |
//! | `28..32` | 4 | `payload_len: u32` |
//! | `32..32+metadata_len` | `metadata_len` | Opaque `metadata` bytes |
//! | `..+payload_len` | `payload_len` | Opaque `payload` bytes |
//!
//! Both `metadata` and `payload` are treated as 100% opaque byte slices.
//! This framing layer never decodes or modifies either section.

use std::error::Error;
use std::fmt;
use std::io::{self, ErrorKind, Read, Write};

/// 4-byte framing magic and version 1 tag.
pub const FRAME_MAGIC: [u8; 4] = *b"UPS\x01";

/// Fixed binary header size in bytes.
pub const FRAME_HEADER_LEN: usize = 32;

/// Upper bound on opaque metadata bytes accepted per IPC frame (64 KiB).
pub const MAX_IPC_METADATA_BYTES: usize = 64 * 1024;

/// Upper bound on opaque payload bytes accepted per IPC frame (16 MiB).
pub const MAX_IPC_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;

/// Stack buffer size used to drain oversized well-framed ingress bodies without
/// allocating a large heap buffer.
const DRAIN_BUF_LEN: usize = 4 * 1024;

/// Parsed 32-byte IPC frame header without buffered opaque body bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IpcFrameHeader {
    /// Exact reserved-address key of the ingress source.
    pub source_key: u64,
    /// Serialized payload representation identifier.
    pub encoding_id: u16,
    /// Sender-declared elapsed age in milliseconds (never checked against a host clock).
    pub age_ms: u32,
    /// Time to live in milliseconds (`0` disables expiry).
    pub ttl_ms: u32,
    /// Declared opaque metadata byte length.
    pub metadata_len: usize,
    /// Declared opaque payload byte length.
    pub payload_len: usize,
}

/// One binary IPC frame carrying routing header fields plus opaque metadata
/// and payload bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IpcFrame {
    /// Exact reserved-address key of the ingress source.
    pub source_key: u64,
    /// Serialized payload representation identifier.
    pub encoding_id: u16,
    /// Sender-declared elapsed age in milliseconds since frame creation.
    pub age_ms: u32,
    /// Time to live in milliseconds (`0` disables expiry).
    pub ttl_ms: u32,
    /// Opaque ingress metadata bytes (never parsed or mutated).
    pub metadata: Vec<u8>,
    /// Opaque ingress payload bytes (never parsed or mutated).
    pub payload: Vec<u8>,
}

impl IpcFrame {
    /// Extract the fixed header metadata and section lengths without cloning body bytes.
    #[must_use]
    pub fn header(&self) -> IpcFrameHeader {
        IpcFrameHeader {
            source_key: self.source_key,
            encoding_id: self.encoding_id,
            age_ms: self.age_ms,
            ttl_ms: self.ttl_ms,
            metadata_len: self.metadata.len(),
            payload_len: self.payload.len(),
        }
    }

    /// Total encoded byte length on the IPC socket, if representable in `usize`.
    #[must_use]
    pub fn encoded_len(&self) -> Option<usize> {
        FRAME_HEADER_LEN
            .checked_add(self.metadata.len())?
            .checked_add(self.payload.len())
    }
}

/// Result of reading one well-framed ingress message under a route payload bound.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IngressFrame {
    /// Complete frame whose payload fit within the caller's configured `max_payload`.
    Complete(IpcFrame),
    /// Well-framed message whose payload exceeded the caller's `max_payload` (while
    /// remaining within [`MAX_IPC_PAYLOAD_BYTES`]); metadata and payload bytes were
    /// drained in bounded stack chunks without allocating a payload buffer.
    OversizedPayload(IpcFrameHeader),
}

/// Failure while encoding, decoding, reading, or writing an [`IpcFrame`].
#[derive(Debug)]
pub enum FrameError {
    /// Underlying I/O error.
    Io(io::Error),
    /// Peer closed mid-frame after sending at least one header byte.
    UnexpectedEof,
    /// Header did not start with [`FRAME_MAGIC`].
    BadMagic([u8; 4]),
    /// Header carried non-zero reserved flags unsupported by v1.
    UnsupportedFlags(u16),
    /// Metadata section exceeded [`MAX_IPC_METADATA_BYTES`] or `u32::MAX`.
    MetadataTooLarge {
        /// Declared or actual byte count.
        actual: usize,
        /// Configured IPC frame bound.
        max: usize,
    },
    /// Payload section exceeded [`MAX_IPC_PAYLOAD_BYTES`] or `u32::MAX`.
    PayloadTooLarge {
        /// Declared or actual byte count.
        actual: usize,
        /// Configured IPC frame bound.
        max: usize,
    },
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "IPC frame I/O error: {err}"),
            Self::UnexpectedEof => f.write_str("unexpected EOF mid-frame"),
            Self::BadMagic(magic) => write!(f, "bad IPC frame magic: {magic:02x?}"),
            Self::UnsupportedFlags(flags) => {
                write!(f, "unsupported IPC frame flags: 0x{flags:04x}")
            }
            Self::MetadataTooLarge { actual, max } => {
                write!(f, "IPC metadata length {actual} exceeds cap {max}")
            }
            Self::PayloadTooLarge { actual, max } => {
                write!(f, "IPC payload length {actual} exceeds cap {max}")
            }
        }
    }
}

impl Error for FrameError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for FrameError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Validate [`IpcFrame`] section bounds against the IPC framing caps and return
/// its exact encoded wire byte length.
///
/// # Errors
///
/// Returns [`FrameError::MetadataTooLarge`] or [`FrameError::PayloadTooLarge`] if
/// either section exceeds the IPC wire cap or `u32::MAX`, or if total wire length
/// overflows `usize`.
pub fn validate_frame_limits(frame: &IpcFrame) -> Result<usize, FrameError> {
    if frame.metadata.len() > MAX_IPC_METADATA_BYTES {
        return Err(FrameError::MetadataTooLarge {
            actual: frame.metadata.len(),
            max: MAX_IPC_METADATA_BYTES,
        });
    }
    if frame.payload.len() > MAX_IPC_PAYLOAD_BYTES {
        return Err(FrameError::PayloadTooLarge {
            actual: frame.payload.len(),
            max: MAX_IPC_PAYLOAD_BYTES,
        });
    }
    let _metadata_len =
        u32::try_from(frame.metadata.len()).map_err(|_| FrameError::MetadataTooLarge {
            actual: frame.metadata.len(),
            max: MAX_IPC_METADATA_BYTES,
        })?;
    let _payload_len =
        u32::try_from(frame.payload.len()).map_err(|_| FrameError::PayloadTooLarge {
            actual: frame.payload.len(),
            max: MAX_IPC_PAYLOAD_BYTES,
        })?;
    frame.encoded_len().ok_or(FrameError::PayloadTooLarge {
        actual: frame.payload.len(),
        max: MAX_IPC_PAYLOAD_BYTES,
    })
}

/// Write one [`IpcFrame`] to `writer` and flush it, returning total wire bytes written.
///
/// On a local Unix domain socket, `write_all` plus `flush` guarantees only that
/// the local OS kernel accepted the bytes into the socket send buffer (Rust's
/// `UnixStream::flush` is a no-op); it does not prove remote peer receipt.
///
/// # Errors
///
/// Returns [`FrameError::MetadataTooLarge`] or [`FrameError::PayloadTooLarge`] if
/// either opaque section exceeds the framing cap, or [`FrameError::Io`] on write
/// or flush failure.
pub fn write_frame<W: Write>(writer: &mut W, frame: &IpcFrame) -> Result<usize, FrameError> {
    let total_len = validate_frame_limits(frame)?;
    let metadata_len =
        u32::try_from(frame.metadata.len()).map_err(|_| FrameError::MetadataTooLarge {
            actual: frame.metadata.len(),
            max: MAX_IPC_METADATA_BYTES,
        })?;
    let payload_len =
        u32::try_from(frame.payload.len()).map_err(|_| FrameError::PayloadTooLarge {
            actual: frame.payload.len(),
            max: MAX_IPC_PAYLOAD_BYTES,
        })?;

    let mut header = [0_u8; FRAME_HEADER_LEN];
    header[0..4].copy_from_slice(&FRAME_MAGIC);
    header[4..12].copy_from_slice(&frame.source_key.to_be_bytes());
    header[12..14].copy_from_slice(&frame.encoding_id.to_be_bytes());
    header[14..16].copy_from_slice(&0_u16.to_be_bytes());
    header[16..20].copy_from_slice(&frame.age_ms.to_be_bytes());
    header[20..24].copy_from_slice(&frame.ttl_ms.to_be_bytes());
    header[24..28].copy_from_slice(&metadata_len.to_be_bytes());
    header[28..32].copy_from_slice(&payload_len.to_be_bytes());

    writer.write_all(&header)?;
    writer.write_all(&frame.metadata)?;
    writer.write_all(&frame.payload)?;
    writer.flush()?;

    Ok(total_len)
}

/// Read one frame from `reader` under an active `max_payload` route limit.
///
/// Returns `Ok(None)` only on clean EOF at a frame boundary (zero bytes read).
/// If a well-framed header declares `payload_len > max_payload` while staying
/// within [`MAX_IPC_PAYLOAD_BYTES`], this function drains `metadata_len + payload_len`
/// bytes in bounded stack chunks without allocating a large payload `Vec` and
/// returns `Ok(Some(IngressFrame::OversizedPayload(header)))`.
///
/// # Errors
///
/// Returns [`FrameError`] on mid-frame EOF, invalid magic or flags, section lengths
/// exceeding the hard IPC framing caps, or underlying I/O failure.
pub fn read_frame_with_limit<R: Read>(
    reader: &mut R,
    max_payload: usize,
) -> Result<Option<IngressFrame>, FrameError> {
    let mut header = [0_u8; FRAME_HEADER_LEN];
    loop {
        match reader.read(&mut header[0..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(FrameError::Io(err)),
        }
    }
    read_exact_or_eof(reader, &mut header[1..])?;

    let magic = [header[0], header[1], header[2], header[3]];
    if magic != FRAME_MAGIC {
        return Err(FrameError::BadMagic(magic));
    }

    let source_key = u64::from_be_bytes([
        header[4], header[5], header[6], header[7], header[8], header[9], header[10], header[11],
    ]);
    let encoding_id = u16::from_be_bytes([header[12], header[13]]);
    let flags = u16::from_be_bytes([header[14], header[15]]);
    if flags != 0 {
        return Err(FrameError::UnsupportedFlags(flags));
    }
    let age_ms = u32::from_be_bytes([header[16], header[17], header[18], header[19]]);
    let ttl_ms = u32::from_be_bytes([header[20], header[21], header[22], header[23]]);
    let metadata_len_u32 = u32::from_be_bytes([header[24], header[25], header[26], header[27]]);
    let payload_len_u32 = u32::from_be_bytes([header[28], header[29], header[30], header[31]]);

    let metadata_len =
        usize::try_from(metadata_len_u32).map_err(|_| FrameError::MetadataTooLarge {
            actual: usize::MAX,
            max: MAX_IPC_METADATA_BYTES,
        })?;
    if metadata_len > MAX_IPC_METADATA_BYTES {
        return Err(FrameError::MetadataTooLarge {
            actual: metadata_len,
            max: MAX_IPC_METADATA_BYTES,
        });
    }

    let payload_len =
        usize::try_from(payload_len_u32).map_err(|_| FrameError::PayloadTooLarge {
            actual: usize::MAX,
            max: MAX_IPC_PAYLOAD_BYTES,
        })?;
    if payload_len > MAX_IPC_PAYLOAD_BYTES {
        return Err(FrameError::PayloadTooLarge {
            actual: payload_len,
            max: MAX_IPC_PAYLOAD_BYTES,
        });
    }

    let parsed_header = IpcFrameHeader {
        source_key,
        encoding_id,
        age_ms,
        ttl_ms,
        metadata_len,
        payload_len,
    };

    if payload_len > max_payload {
        let body_len =
            metadata_len
                .checked_add(payload_len)
                .ok_or(FrameError::PayloadTooLarge {
                    actual: payload_len,
                    max: MAX_IPC_PAYLOAD_BYTES,
                })?;
        drain_exact_or_eof(reader, body_len)?;
        return Ok(Some(IngressFrame::OversizedPayload(parsed_header)));
    }

    let mut metadata = vec![0_u8; metadata_len];
    read_exact_or_eof(reader, &mut metadata)?;

    let mut payload = vec![0_u8; payload_len];
    read_exact_or_eof(reader, &mut payload)?;

    Ok(Some(IngressFrame::Complete(IpcFrame {
        source_key,
        encoding_id,
        age_ms,
        ttl_ms,
        metadata,
        payload,
    })))
}

/// Read one complete [`IpcFrame`] from `reader` up to [`MAX_IPC_PAYLOAD_BYTES`].
///
/// Returns `Ok(None)` only on clean EOF at a frame boundary (zero bytes read).
///
/// # Errors
///
/// Returns [`FrameError`] on mid-frame EOF, invalid magic or flags, oversized
/// section lengths, or underlying I/O failure.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Option<IpcFrame>, FrameError> {
    match read_frame_with_limit(reader, MAX_IPC_PAYLOAD_BYTES)? {
        None => Ok(None),
        Some(IngressFrame::Complete(frame)) => Ok(Some(frame)),
        Some(IngressFrame::OversizedPayload(header)) => Err(FrameError::PayloadTooLarge {
            actual: header.payload_len,
            max: MAX_IPC_PAYLOAD_BYTES,
        }),
    }
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<(), FrameError> {
    match reader.read_exact(buf) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::UnexpectedEof => Err(FrameError::UnexpectedEof),
        Err(err) => Err(FrameError::Io(err)),
    }
}

fn drain_exact_or_eof<R: Read>(reader: &mut R, mut remaining: usize) -> Result<(), FrameError> {
    let mut scratch = [0_u8; DRAIN_BUF_LEN];
    while remaining > 0 {
        let chunk_len = remaining.min(scratch.len());
        let Some(slice) = scratch.get_mut(..chunk_len) else {
            return Err(FrameError::UnexpectedEof);
        };
        read_exact_or_eof(reader, slice)?;
        remaining = remaining.saturating_sub(chunk_len);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Independently hand-crafted raw wire vector matching the documented 32-byte
    /// big-endian header plus 4 metadata bytes and 6 payload bytes (42 bytes total).
    const GOLDEN_WIRE: &[u8] = &[
        0x55, 0x50, 0x53, 0x01, // magic "UPS\x01"
        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, // source_key
        0x00, 0x01, // encoding_id = 1
        0x00, 0x00, // reserved = 0
        0x00, 0x00, 0x00, 0x07, // age_ms = 7
        0x00, 0x00, 0x01, 0xf4, // ttl_ms = 500
        0x00, 0x00, 0x00, 0x04, // metadata_len = 4
        0x00, 0x00, 0x00, 0x06, // payload_len = 6
        0xde, 0xad, 0x00, 0xff, // metadata
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, // payload
    ];

    struct FlushErrorWriter {
        written: Vec<u8>,
    }

    impl Write for FlushErrorWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Err(io::Error::new(
                ErrorKind::BrokenPipe,
                "injected flush error",
            ))
        }
    }

    /// Zero-allocation streaming reader that emits a valid header, `fill_len`
    /// synthetic body bytes, and then `tail` bytes without buffering the body.
    struct SyntheticOversizedReader {
        prefix: Vec<u8>,
        prefix_pos: usize,
        remaining_fill: usize,
        tail: Vec<u8>,
        tail_pos: usize,
    }

    impl Read for SyntheticOversizedReader {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.prefix_pos < self.prefix.len() {
                let avail = self.prefix.len().saturating_sub(self.prefix_pos);
                let n = out.len().min(avail);
                let end = self.prefix_pos.saturating_add(n);
                out[..n].copy_from_slice(&self.prefix[self.prefix_pos..end]);
                self.prefix_pos = end;
                return Ok(n);
            }
            if self.remaining_fill > 0 {
                let n = out.len().min(self.remaining_fill);
                out[..n].fill(0x5a);
                self.remaining_fill = self.remaining_fill.saturating_sub(n);
                return Ok(n);
            }
            if self.tail_pos < self.tail.len() {
                let avail = self.tail.len().saturating_sub(self.tail_pos);
                let n = out.len().min(avail);
                let end = self.tail_pos.saturating_add(n);
                out[..n].copy_from_slice(&self.tail[self.tail_pos..end]);
                self.tail_pos = end;
                return Ok(n);
            }
            Ok(0)
        }
    }

    #[test]
    fn golden_wire_bytes_match_spec_layout_independently() {
        let expected = IpcFrame {
            source_key: 0x0102_0304_0506_0708,
            encoding_id: 1,
            age_ms: 7,
            ttl_ms: 500,
            metadata: vec![0xde, 0xad, 0x00, 0xff],
            payload: vec![0x01, 0x23, 0x45, 0x67, 0x89, 0xab],
        };

        let mut encoded = Vec::new();
        let written = write_frame(&mut encoded, &expected).expect("write golden frame");
        assert_eq!(written, GOLDEN_WIRE.len());
        assert_eq!(encoded.as_slice(), GOLDEN_WIRE);

        let mut cursor = Cursor::new(GOLDEN_WIRE);
        let decoded = read_frame(&mut cursor)
            .expect("read golden wire")
            .expect("frame present");
        assert_eq!(decoded, expected);
        assert_eq!(read_frame(&mut cursor).expect("clean eof"), None);
    }

    #[test]
    fn round_trip_preserves_opaque_binary_bytes() {
        let metadata: Vec<u8> = (0_u8..=255).collect();
        let payload: Vec<u8> = (0_u8..=255).rev().collect();
        let frame = IpcFrame {
            source_key: 0x0123_4567_89ab_cdef,
            encoding_id: 7,
            age_ms: 12,
            ttl_ms: 500,
            metadata,
            payload,
        };

        let mut wire = Vec::new();
        let written = write_frame(&mut wire, &frame).expect("write succeeds");
        assert_eq!(Some(written), frame.encoded_len());
        assert_eq!(written, wire.len());

        let mut cursor = Cursor::new(wire);
        let decoded = read_frame(&mut cursor)
            .expect("read succeeds")
            .expect("frame present");
        assert_eq!(decoded, frame);
        assert_eq!(read_frame(&mut cursor).expect("clean eof"), None);
    }

    #[test]
    fn write_frame_surfaces_flush_error() {
        let frame = IpcFrame {
            source_key: 1,
            encoding_id: 2,
            age_ms: 0,
            ttl_ms: 10,
            metadata: vec![0xaa],
            payload: vec![0xbb, 0xcc],
        };
        let mut writer = FlushErrorWriter {
            written: Vec::new(),
        };
        let err = write_frame(&mut writer, &frame).expect_err("flush error must propagate");
        assert!(matches!(
            err,
            FrameError::Io(ref io_err) if io_err.kind() == ErrorKind::BrokenPipe
        ));
    }

    #[test]
    fn rejects_bad_magic_flags_and_truncation() {
        let bad_magic = [0_u8; FRAME_HEADER_LEN];
        assert!(matches!(
            read_frame(&mut Cursor::new(&bad_magic)),
            Err(FrameError::BadMagic([0, 0, 0, 0]))
        ));

        let mut bad_flags = [0_u8; FRAME_HEADER_LEN];
        bad_flags[0..4].copy_from_slice(&FRAME_MAGIC);
        bad_flags[14..16].copy_from_slice(&1_u16.to_be_bytes());
        assert!(matches!(
            read_frame(&mut Cursor::new(&bad_flags)),
            Err(FrameError::UnsupportedFlags(1))
        ));

        let short_header = &FRAME_MAGIC[..3];
        assert!(matches!(
            read_frame(&mut Cursor::new(short_header)),
            Err(FrameError::UnexpectedEof)
        ));
    }

    #[test]
    fn read_frame_with_limit_drains_oversized_body_and_preserves_stream_sync() {
        let mut oversized_hdr = [0_u8; FRAME_HEADER_LEN];
        oversized_hdr[0..4].copy_from_slice(&FRAME_MAGIC);
        oversized_hdr[4..12].copy_from_slice(&0x0102_0304_0506_0708_u64.to_be_bytes());
        oversized_hdr[12..14].copy_from_slice(&1_u16.to_be_bytes());
        oversized_hdr[16..20].copy_from_slice(&3_u32.to_be_bytes());
        oversized_hdr[20..24].copy_from_slice(&100_u32.to_be_bytes());
        oversized_hdr[24..28].copy_from_slice(&16_u32.to_be_bytes());
        oversized_hdr[28..32].copy_from_slice(
            &u32::try_from(MAX_IPC_PAYLOAD_BYTES)
                .expect("fits u32")
                .to_be_bytes(),
        );

        let mut reader = SyntheticOversizedReader {
            prefix: oversized_hdr.to_vec(),
            prefix_pos: 0,
            remaining_fill: 16_usize.saturating_add(MAX_IPC_PAYLOAD_BYTES),
            tail: GOLDEN_WIRE.to_vec(),
            tail_pos: 0,
        };

        let first = read_frame_with_limit(&mut reader, 64)
            .expect("well-framed 16 MiB body drains cleanly")
            .expect("first frame present");
        assert_eq!(
            first,
            IngressFrame::OversizedPayload(IpcFrameHeader {
                source_key: 0x0102_0304_0506_0708,
                encoding_id: 1,
                age_ms: 3,
                ttl_ms: 100,
                metadata_len: 16,
                payload_len: MAX_IPC_PAYLOAD_BYTES,
            })
        );

        let second = read_frame_with_limit(&mut reader, 64)
            .expect("subsequent golden frame parses cleanly")
            .expect("second frame present");
        assert!(matches!(second, IngressFrame::Complete(ref f) if f.payload.len() == 6));
        assert_eq!(read_frame_with_limit(&mut reader, 64).expect("eof"), None);

        // Truncated 16 MiB declaration must still fail with UnexpectedEof without allocating 16 MiB.
        let mut truncated = SyntheticOversizedReader {
            prefix: oversized_hdr.to_vec(),
            prefix_pos: 0,
            remaining_fill: 100,
            tail: Vec::new(),
            tail_pos: 0,
        };
        assert!(matches!(
            read_frame_with_limit(&mut truncated, 64),
            Err(FrameError::UnexpectedEof)
        ));
    }
}
