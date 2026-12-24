//! Message set of protocol version 1.
//!
//! Control messages are `serde` + `postcard`. [`Message::VideoFrame`] keeps the
//! H.264 access unit as raw bytes behind a postcard encoded metadata block, so
//! decoding never has to allocate a length taken from the peer.

use serde::{Deserialize, Serialize};
use thiserror::Error as ThisError;

use crate::frame::{FrameHeader, FrameKind, HeaderError};
use crate::{MAX_TEXT_LEN, MAX_VIDEO_PAYLOAD_LEN, PROTOCOL_VERSION};

/// First message of a connection. `pairing_token` is a secret: it is never
/// printed by [`std::fmt::Debug`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientHello {
    pub protocol_version: u16,
    pub client_name: String,
    pub pairing_token: String,
}

impl std::fmt::Debug for ClientHello {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientHello")
            .field("protocol_version", &self.protocol_version)
            .field("client_name", &self.client_name)
            .field("pairing_token", &"<redacted>")
            .finish()
    }
}

/// Answer of the host after a successful handshake.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerConfig {
    pub protocol_version: u16,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: Codec,
    /// Target bitrate in kbit/s. The host may deviate at runtime.
    pub bitrate_kbps: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Codec {
    H264,
}

/// Metadata of [`Message::VideoFrame`]; the bytes follow it on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoFrameMeta {
    pub seq: u64,
    /// Presentation time in microseconds on the host's monotonic clock. It is a
    /// relative value only: the client must not compare it with its own clock.
    pub pts_micros: u64,
    pub keyframe: bool,
    pub data_len: u32,
}

/// One H.264 access unit in Annex B format (start codes included).
#[derive(Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub meta: VideoFrameMeta,
    pub data: Vec<u8>,
}

impl std::fmt::Debug for VideoFrame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoFrame")
            .field("meta", &self.meta)
            .field("data_len", &self.data.len())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestKeyframe {
    /// Last sequence number the client rendered; used for metrics only.
    pub last_seq: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ping {
    pub nonce: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pong {
    pub nonce: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Error {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    IncompatibleVersion,
    BadToken,
    BadRequest,
    Internal,
    Timeout,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bye {
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    ClientHello(ClientHello),
    ServerConfig(ServerConfig),
    VideoFrame(VideoFrame),
    RequestKeyframe(RequestKeyframe),
    Ping(Ping),
    Pong(Pong),
    Error(Error),
    Bye(Bye),
}

impl Message {
    pub fn kind(&self) -> FrameKind {
        match self {
            Self::ClientHello(_) => FrameKind::ClientHello,
            Self::ServerConfig(_) => FrameKind::ServerConfig,
            Self::VideoFrame(_) => FrameKind::VideoFrame,
            Self::RequestKeyframe(_) => FrameKind::RequestKeyframe,
            Self::Ping(_) => FrameKind::Ping,
            Self::Pong(_) => FrameKind::Pong,
            Self::Error(_) => FrameKind::Error,
            Self::Bye(_) => FrameKind::Bye,
        }
    }

    /// Encodes the complete message: header followed by payload.
    pub fn encode(&self) -> Result<Vec<u8>, MessageError> {
        self.validate()?;
        let kind = self.kind();
        let payload = match self {
            Self::ClientHello(m) => postcard::to_stdvec(m),
            Self::ServerConfig(m) => postcard::to_stdvec(m),
            Self::VideoFrame(frame) => postcard::to_stdvec(&frame.meta).map(|mut buf| {
                buf.extend_from_slice(&frame.data);
                buf
            }),
            Self::RequestKeyframe(m) => postcard::to_stdvec(m),
            Self::Ping(m) => postcard::to_stdvec(m),
            Self::Pong(m) => postcard::to_stdvec(m),
            Self::Error(m) => postcard::to_stdvec(m),
            Self::Bye(m) => postcard::to_stdvec(m),
        }
        .map_err(|source| MessageError::Encode { kind, source })?;
        let header = FrameHeader::new(kind, payload.len())?;
        let mut out = Vec::with_capacity(FrameHeader::ENCODED_LEN + payload.len());
        out.extend_from_slice(&header.encode());
        out.extend_from_slice(&payload);
        Ok(out)
    }

    /// Decodes `payload`, which must already be validated against `header`.
    pub fn decode(header: FrameHeader, payload: &[u8]) -> Result<Self, MessageError> {
        if payload.len() != header.payload_len as usize {
            return Err(MessageError::PayloadLengthMismatch {
                declared: header.payload_len as usize,
                actual: payload.len(),
            });
        }
        let kind = header.kind;
        match kind {
            FrameKind::VideoFrame => {
                let (meta, rest) = postcard::take_from_bytes::<VideoFrameMeta>(payload)
                    .map_err(|source| MessageError::Decode { kind, source })?;
                if rest.len() != meta.data_len as usize {
                    return Err(MessageError::VideoLengthMismatch {
                        declared: meta.data_len as usize,
                        actual: rest.len(),
                    });
                }
                Ok(Self::VideoFrame(VideoFrame {
                    meta,
                    data: rest.to_vec(),
                }))
            }
            FrameKind::ClientHello => {
                let m = postcard::from_bytes(payload)
                    .map_err(|source| MessageError::Decode { kind, source })?;
                Ok(Self::ClientHello(m))
            }
            FrameKind::ServerConfig => {
                let m = postcard::from_bytes(payload)
                    .map_err(|source| MessageError::Decode { kind, source })?;
                Ok(Self::ServerConfig(m))
            }
            FrameKind::RequestKeyframe => {
                let m = postcard::from_bytes(payload)
                    .map_err(|source| MessageError::Decode { kind, source })?;
                Ok(Self::RequestKeyframe(m))
            }
            FrameKind::Ping => {
                let m = postcard::from_bytes(payload)
                    .map_err(|source| MessageError::Decode { kind, source })?;
                Ok(Self::Ping(m))
            }
            FrameKind::Pong => {
                let m = postcard::from_bytes(payload)
                    .map_err(|source| MessageError::Decode { kind, source })?;
                Ok(Self::Pong(m))
            }
            FrameKind::Error => {
                let m = postcard::from_bytes(payload)
                    .map_err(|source| MessageError::Decode { kind, source })?;
                Ok(Self::Error(m))
            }
            FrameKind::Bye => {
                let m = postcard::from_bytes(payload)
                    .map_err(|source| MessageError::Decode { kind, source })?;
                Ok(Self::Bye(m))
            }
        }
    }

    /// Decodes a complete framed message produced by [`Message::encode`].
    pub fn decode_frame(bytes: &[u8]) -> Result<(Self, usize), MessageError> {
        let header = FrameHeader::decode(bytes)?;
        let end = FrameHeader::ENCODED_LEN + header.payload_len as usize;
        let payload = bytes.get(FrameHeader::ENCODED_LEN..end).ok_or(
            MessageError::PayloadLengthMismatch {
                declared: header.payload_len as usize,
                actual: bytes.len().saturating_sub(FrameHeader::ENCODED_LEN),
            },
        )?;
        Ok((Self::decode(header, payload)?, end))
    }

    fn validate(&self) -> Result<(), MessageError> {
        match self {
            Self::ClientHello(m) => {
                check_text("client_name", &m.client_name)?;
                check_text("pairing_token", &m.pairing_token)?;
            }
            Self::ServerConfig(m) => {
                if m.width == 0 || m.height == 0 || m.fps == 0 {
                    return Err(MessageError::InvalidConfig {
                        width: m.width,
                        height: m.height,
                        fps: m.fps,
                    });
                }
            }
            Self::Error(m) => check_text("message", &m.message)?,
            Self::Bye(m) => check_text("reason", &m.reason)?,
            Self::VideoFrame(frame) => {
                if frame.data.len() > MAX_VIDEO_PAYLOAD_LEN {
                    return Err(MessageError::VideoTooLarge {
                        len: frame.data.len(),
                    });
                }
                if frame.meta.data_len as usize != frame.data.len() {
                    return Err(MessageError::VideoLengthMismatch {
                        declared: frame.meta.data_len as usize,
                        actual: frame.data.len(),
                    });
                }
            }
            Self::RequestKeyframe(_) | Self::Ping(_) | Self::Pong(_) => {}
        }
        Ok(())
    }
}

fn check_text(field: &'static str, value: &str) -> Result<(), MessageError> {
    if value.len() > MAX_TEXT_LEN {
        return Err(MessageError::TextTooLong {
            field,
            len: value.len(),
            max: MAX_TEXT_LEN,
        });
    }
    Ok(())
}

/// Returns the message to send when the client speaks another protocol version.
pub fn version_mismatch(client_version: u16) -> Option<Message> {
    if client_version == PROTOCOL_VERSION {
        None
    } else {
        Some(Message::Error(Error {
            code: ErrorCode::IncompatibleVersion,
            message: format!(
                "unsupported protocol version {client_version}; this host speaks version {PROTOCOL_VERSION}"
            ),
        }))
    }
}

#[derive(Debug, ThisError)]
pub enum MessageError {
    #[error(transparent)]
    Header(#[from] HeaderError),
    #[error("failed to decode {kind:?} payload: {source}")]
    Decode {
        kind: FrameKind,
        #[source]
        source: postcard::Error,
    },
    #[error("failed to encode {kind:?} payload: {source}")]
    Encode {
        kind: FrameKind,
        #[source]
        source: postcard::Error,
    },
    #[error("message declares {declared} payload bytes, got {actual}")]
    PayloadLengthMismatch { declared: usize, actual: usize },
    #[error("video frame declares {declared} bytes of H.264 data, got {actual}")]
    VideoLengthMismatch { declared: usize, actual: usize },
    #[error("text field '{field}' is {len} bytes, limit is {max}")]
    TextTooLong {
        field: &'static str,
        len: usize,
        max: usize,
    },
    #[error("video frame of {len} bytes exceeds the payload limit")]
    VideoTooLarge { len: usize },
    #[error("invalid server config: {width}x{height}@{fps}")]
    InvalidConfig { width: u32, height: u32, fps: u32 },
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn annex_b_sample() -> Vec<u8> {
        vec![
            0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00,
        ]
    }

    fn all_messages() -> Vec<Message> {
        vec![
            Message::ClientHello(ClientHello {
                protocol_version: PROTOCOL_VERSION,
                client_name: "windows-client".to_string(),
                pairing_token: "0123456789abcdef".to_string(),
            }),
            Message::ServerConfig(ServerConfig {
                protocol_version: PROTOCOL_VERSION,
                width: 1920,
                height: 1080,
                fps: 60,
                codec: Codec::H264,
                bitrate_kbps: 12_000,
            }),
            Message::VideoFrame(VideoFrame {
                meta: VideoFrameMeta {
                    seq: 7,
                    pts_micros: 1_234_567,
                    keyframe: true,
                    data_len: annex_b_sample().len() as u32,
                },
                data: annex_b_sample(),
            }),
            Message::RequestKeyframe(RequestKeyframe { last_seq: 6 }),
            Message::Ping(Ping { nonce: 42 }),
            Message::Pong(Pong { nonce: 42 }),
            Message::Error(Error {
                code: ErrorCode::BadToken,
                message: "pairing token rejected".to_string(),
            }),
            Message::Bye(Bye {
                reason: "host shutting down".to_string(),
            }),
        ]
    }

    #[test]
    fn every_message_roundtrips() {
        for message in all_messages() {
            let bytes = message.encode().unwrap();
            let (decoded, consumed) = Message::decode_frame(&bytes).unwrap();
            assert_eq!(decoded, message);
            assert_eq!(consumed, bytes.len());
        }
    }

    #[test]
    fn message_kind_matches_the_frame_header() {
        for message in all_messages() {
            let bytes = message.encode().unwrap();
            let header = FrameHeader::decode(&bytes).unwrap();
            assert_eq!(header.kind, message.kind());
            assert_eq!(
                header.payload_len as usize,
                bytes.len() - FrameHeader::ENCODED_LEN
            );
        }
    }

    #[test]
    fn annex_b_bytes_are_preserved_byte_for_byte() {
        let message = all_messages()
            .into_iter()
            .find(|m| matches!(m, Message::VideoFrame(_)))
            .unwrap();
        let bytes = message.encode().unwrap();
        let (decoded, _) = Message::decode_frame(&bytes).unwrap();
        let Message::VideoFrame(frame) = decoded else {
            panic!("expected a video frame");
        };
        assert!(frame.data.starts_with(&[0, 0, 0, 1]));
        assert_eq!(frame.data, annex_b_sample());
    }

    #[test]
    fn truncated_frame_is_rejected() {
        let bytes = Message::Ping(Ping { nonce: 1 }).encode().unwrap();
        for len in 0..bytes.len() {
            let err = Message::decode_frame(&bytes[..len]);
            assert!(err.is_err(), "prefix of {len} bytes must not decode");
        }
    }

    #[test]
    fn declared_payload_longer_than_buffer_is_rejected() {
        let mut bytes = Message::Ping(Ping { nonce: 1 }).encode().unwrap();
        bytes.truncate(bytes.len() - 1);
        assert!(matches!(
            Message::decode_frame(&bytes),
            Err(MessageError::PayloadLengthMismatch { .. })
        ));
    }

    #[test]
    fn garbage_payload_never_panics() {
        let header = FrameHeader::new(FrameKind::ClientHello, 16).unwrap();
        let payload = [0xAAu8; 16];
        assert!(matches!(
            Message::decode(header, &payload),
            Err(MessageError::Decode { .. })
        ));
    }

    #[test]
    fn empty_payload_for_control_message_is_rejected() {
        let header = FrameHeader::new(FrameKind::ServerConfig, 0).unwrap();
        assert!(Message::decode(header, &[]).is_err());
    }

    #[test]
    fn oversized_video_frame_is_not_encodable() {
        let message = Message::VideoFrame(VideoFrame {
            meta: VideoFrameMeta {
                seq: 1,
                pts_micros: 0,
                keyframe: true,
                data_len: (MAX_VIDEO_PAYLOAD_LEN + 1) as u32,
            },
            data: vec![0u8; MAX_VIDEO_PAYLOAD_LEN + 1],
        });
        assert!(matches!(
            message.encode(),
            Err(MessageError::VideoTooLarge { .. })
        ));
    }

    #[test]
    fn video_length_mismatch_is_rejected() {
        let message = Message::VideoFrame(VideoFrame {
            meta: VideoFrameMeta {
                seq: 1,
                pts_micros: 0,
                keyframe: false,
                data_len: 99,
            },
            data: annex_b_sample(),
        });
        assert!(matches!(
            message.encode(),
            Err(MessageError::VideoLengthMismatch { .. })
        ));
    }

    #[test]
    fn long_text_is_rejected() {
        let message = Message::Bye(Bye {
            reason: "x".repeat(MAX_TEXT_LEN + 1),
        });
        assert!(matches!(
            message.encode(),
            Err(MessageError::TextTooLong {
                field: "reason",
                ..
            })
        ));
    }

    #[test]
    fn version_mismatch_produces_a_readable_error() {
        assert!(version_mismatch(PROTOCOL_VERSION).is_none());
        let Some(Message::Error(error)) = version_mismatch(PROTOCOL_VERSION + 1) else {
            panic!("expected an error message");
        };
        assert_eq!(error.code, ErrorCode::IncompatibleVersion);
        assert!(error.message.contains("unsupported protocol version"));
        assert!(error.message.contains(&PROTOCOL_VERSION.to_string()));
        assert!(error.message.len() <= MAX_TEXT_LEN);
    }

    #[test]
    fn debug_does_not_leak_the_pairing_token() {
        let hello = ClientHello {
            protocol_version: PROTOCOL_VERSION,
            client_name: "c".to_string(),
            pairing_token: "super-secret".to_string(),
        };
        let rendered = format!("{hello:?}");
        assert!(!rendered.contains("super-secret"));
        assert!(rendered.contains("<redacted>"));
    }

    #[test]
    fn random_bytes_never_panic_the_decoder() {
        let mut state = 0x1234_5678_9ABC_DEF0_u64;
        for len in 0..64usize {
            let mut buf = vec![0u8; len];
            for byte in &mut buf {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                *byte = (state >> 33) as u8;
            }
            let _ = Message::decode_frame(&buf);
        }
    }
}
