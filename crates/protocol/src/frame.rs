//! Frame header: message kind and payload length.
//!
//! Decoding never trusts the length field: it is validated against the limit of
//! the message kind before the caller sizes any buffer.

use thiserror::Error;

use crate::{HEADER_LEN, MAX_CONTROL_PAYLOAD_LEN, MAX_VIDEO_PAYLOAD_LEN};

/// Message kinds of protocol version 1.
///
/// The numeric values are part of the wire format. A value is never reused for a
/// different meaning; unknown values are a protocol error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FrameKind {
    ClientHello = 1,
    ServerConfig = 2,
    VideoFrame = 3,
    RequestKeyframe = 4,
    Ping = 5,
    Pong = 6,
    Error = 7,
    Bye = 8,
}

impl FrameKind {
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(raw: u8) -> Result<Self, HeaderError> {
        match raw {
            1 => Ok(Self::ClientHello),
            2 => Ok(Self::ServerConfig),
            3 => Ok(Self::VideoFrame),
            4 => Ok(Self::RequestKeyframe),
            5 => Ok(Self::Ping),
            6 => Ok(Self::Pong),
            7 => Ok(Self::Error),
            8 => Ok(Self::Bye),
            other => Err(HeaderError::UnknownKind(other)),
        }
    }

    /// Largest payload allowed for this kind.
    pub const fn max_payload_len(self) -> usize {
        match self {
            Self::VideoFrame => MAX_VIDEO_PAYLOAD_LEN,
            _ => MAX_CONTROL_PAYLOAD_LEN,
        }
    }
}

/// Decoded frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub kind: FrameKind,
    pub payload_len: u32,
}

impl FrameHeader {
    /// Encoded size of a header, in bytes.
    pub const ENCODED_LEN: usize = HEADER_LEN;

    /// Builds a header, rejecting payloads that exceed the kind limit.
    pub fn new(kind: FrameKind, payload_len: usize) -> Result<Self, HeaderError> {
        let max = kind.max_payload_len();
        if payload_len > max {
            return Err(HeaderError::PayloadTooLarge {
                kind,
                len: payload_len,
                max,
            });
        }
        let payload_len = u32::try_from(payload_len).map_err(|_| HeaderError::PayloadTooLarge {
            kind,
            len: payload_len,
            max,
        })?;
        Ok(Self { kind, payload_len })
    }

    pub fn encode(self) -> [u8; Self::ENCODED_LEN] {
        let mut out = [0u8; Self::ENCODED_LEN];
        out[0] = self.kind.to_u8();
        out[1..].copy_from_slice(&self.payload_len.to_be_bytes());
        out
    }

    /// Decodes the first [`FrameHeader::ENCODED_LEN`] bytes of `buf`.
    pub fn decode(buf: &[u8]) -> Result<Self, HeaderError> {
        if buf.len() < Self::ENCODED_LEN {
            return Err(HeaderError::TruncatedHeader {
                got: buf.len(),
                need: Self::ENCODED_LEN,
            });
        }
        let kind = FrameKind::from_u8(buf[0])?;
        let payload_len = u32::from_be_bytes([buf[1], buf[2], buf[3], buf[4]]);
        let max = kind.max_payload_len();
        let payload_len = payload_len as usize;
        if payload_len > max {
            return Err(HeaderError::PayloadTooLarge {
                kind,
                len: payload_len,
                max,
            });
        }
        Ok(Self {
            kind,
            payload_len: payload_len as u32,
        })
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum HeaderError {
    #[error("truncated frame header: got {got} bytes, need {need}")]
    TruncatedHeader { got: usize, need: usize },
    #[error("unknown message kind {0}")]
    UnknownKind(u8),
    #[error("payload of {len} bytes exceeds the limit of {max} bytes for {kind:?}")]
    PayloadTooLarge {
        kind: FrameKind,
        len: usize,
        max: usize,
    },
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const ALL_KINDS: [FrameKind; 8] = [
        FrameKind::ClientHello,
        FrameKind::ServerConfig,
        FrameKind::VideoFrame,
        FrameKind::RequestKeyframe,
        FrameKind::Ping,
        FrameKind::Pong,
        FrameKind::Error,
        FrameKind::Bye,
    ];

    #[test]
    fn kind_numbers_roundtrip() {
        for kind in ALL_KINDS {
            assert_eq!(FrameKind::from_u8(kind.to_u8()), Ok(kind));
        }
    }

    #[test]
    fn header_roundtrip() {
        for kind in ALL_KINDS {
            let header = FrameHeader::new(kind, 1234).unwrap();
            let bytes = header.encode();
            assert_eq!(bytes.len(), FrameHeader::ENCODED_LEN);
            assert_eq!(FrameHeader::decode(&bytes), Ok(header));
        }
    }

    #[test]
    fn payload_length_is_big_endian_on_the_wire() {
        let header = FrameHeader::new(FrameKind::VideoFrame, 0x0001_0203).unwrap();
        assert_eq!(header.encode(), [3, 0, 1, 2, 3]);
    }

    #[test]
    fn truncated_header_is_rejected() {
        let bytes = FrameHeader::new(FrameKind::Ping, 0).unwrap().encode();
        for len in 0..FrameHeader::ENCODED_LEN {
            let err = FrameHeader::decode(&bytes[..len]).unwrap_err();
            assert_eq!(
                err,
                HeaderError::TruncatedHeader {
                    got: len,
                    need: FrameHeader::ENCODED_LEN
                }
            );
        }
    }

    #[test]
    fn unknown_kind_is_rejected() {
        for raw in [0u8, 9, 42, 255] {
            let mut bytes = [0u8; FrameHeader::ENCODED_LEN];
            bytes[0] = raw;
            assert_eq!(
                FrameHeader::decode(&bytes),
                Err(HeaderError::UnknownKind(raw))
            );
        }
    }

    #[test]
    fn oversized_payload_is_rejected_before_allocation() {
        let too_big = [0xFF_u8, 0xFF, 0xFF, 0xFF, 0xFF];
        let mut bytes = too_big;
        bytes[0] = FrameKind::Ping.to_u8();
        assert_eq!(
            FrameHeader::decode(&bytes),
            Err(HeaderError::PayloadTooLarge {
                kind: FrameKind::Ping,
                len: u32::MAX as usize,
                max: MAX_CONTROL_PAYLOAD_LEN,
            })
        );

        bytes[0] = FrameKind::VideoFrame.to_u8();
        assert_eq!(
            FrameHeader::decode(&bytes),
            Err(HeaderError::PayloadTooLarge {
                kind: FrameKind::VideoFrame,
                len: u32::MAX as usize,
                max: MAX_VIDEO_PAYLOAD_LEN,
            })
        );
    }

    #[test]
    fn control_kinds_are_capped_lower_than_video() {
        // A size that is legal for a video frame must be rejected for a control
        // message, which is what the per-kind limits are for.
        let mid = (MAX_CONTROL_PAYLOAD_LEN + 1) as u32;
        let mut bytes = [0u8; FrameHeader::ENCODED_LEN];
        bytes[0] = FrameKind::Ping.to_u8();
        bytes[1..].copy_from_slice(&mid.to_be_bytes());
        assert!(FrameHeader::decode(&bytes).is_err());

        bytes[0] = FrameKind::VideoFrame.to_u8();
        assert_eq!(
            FrameHeader::decode(&bytes).map(|header| header.payload_len),
            Ok(mid)
        );
    }

    #[test]
    fn encoding_rejects_oversized_payload() {
        assert!(
            FrameHeader::new(FrameKind::Ping, MAX_CONTROL_PAYLOAD_LEN + 1).is_err(),
            "control payload above the limit must not be encodable"
        );
        assert!(FrameHeader::new(FrameKind::VideoFrame, MAX_VIDEO_PAYLOAD_LEN).is_ok());
    }
}
