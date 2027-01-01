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

/// One binary IPC frame carrying routing header fields plus opaque metadata
/// and payload bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IpcFrame {
    /// Exact reserved-address key of the ingress source.
    pub source_key: u64,
    /// Serialized payload representation identifier.
    pub encoding_id: u16,
    /// Elapsed age in milliseconds since frame creation.
    pub age_ms: u32,
    /// Time to live in milliseconds (`0` disables expiry).
    pub ttl_ms: u32,
    /// Opaque ingress metadata bytes (never parsed or mutated).
    pub metadata: Vec<u8>,
    /// Opaque ingress payload bytes (never parsed or mutated).
    pub payload: Vec<u8>,
}

impl IpcFrame {
    /// Total encoded byte length on the IPC socket, if representable in `usize`.
    #[must_use]
    pub fn encoded_len(&self) -> Option<usize> {
        FRAME_HEADER_LEN
            .checked_add(self.metadata.len())?
            .checked_add(self.payload.len())
    }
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

/// Write one [`IpcFrame`] to `writer` and flush it, returning total wire bytes written.
///
/// # Errors
///
/// Returns [`FrameError::MetadataTooLarge`] or [`FrameError::PayloadTooLarge`] if
/// either opaque section exceeds the framing cap, or [`FrameError::Io`] on write
/// or flush failure.
pub fn write_frame<W: Write>(writer: &mut W, frame: &IpcFrame) -> Result<usize, FrameError> {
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

    Ok(FRAME_HEADER_LEN + frame.metadata.len() + frame.payload.len())
}

/// Read one [`IpcFrame`] from `reader`.
///
/// Returns `Ok(None)` only on clean EOF at a frame boundary (zero bytes read).
///
/// # Errors
///
/// Returns [`FrameError`] on mid-frame EOF, invalid magic or flags, oversized
/// section lengths, or underlying I/O failure.
pub fn read_frame<R: Read>(reader: &mut R) -> Result<Option<IpcFrame>, FrameError> {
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

    let mut metadata = vec![0_u8; metadata_len];
    read_exact_or_eof(reader, &mut metadata)?;

    let mut payload = vec![0_u8; payload_len];
    read_exact_or_eof(reader, &mut payload)?;

    Ok(Some(IpcFrame {
        source_key,
        encoding_id,
        age_ms,
        ttl_ms,
        metadata,
        payload,
    }))
}

fn read_exact_or_eof<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<(), FrameError> {
    match reader.read_exact(buf) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::UnexpectedEof => Err(FrameError::UnexpectedEof),
        Err(err) => Err(FrameError::Io(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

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
}
