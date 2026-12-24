//! Wire protocol of the second-screen project, version 1.
//!
//! This crate is platform independent on purpose: the Linux host, the Windows
//! client and the diagnostic probe all link it, so it must not pull in `zbus`,
//! `windows` or GStreamer.
//!
//! Wire format of one message:
//!
//! ```text
//! +--------+------------------+--------------------------+
//! | kind   | payload length   | payload                  |
//! | u8     | u32, big endian  | payload_length bytes     |
//! +--------+------------------+--------------------------+
//! ```
//!
//! The length is checked against a per-kind limit *before* any buffer is
//! allocated. Control messages are `serde` + `postcard`; `VideoFrame` carries a
//! postcard encoded [`message::VideoFrameMeta`] followed by the raw H.264 Annex B
//! access unit, so a frame is never copied through a length-prefixed container.

pub mod frame;
pub mod message;

/// Protocol version implemented by this crate.
pub const PROTOCOL_VERSION: u16 = 1;

/// Size of the fixed frame header: 1 byte kind + 4 bytes big endian length.
pub const HEADER_LEN: usize = 5;

/// Largest control message payload. Control messages are tiny (a few hundred
/// bytes); the cap exists to reject garbage early.
pub const MAX_CONTROL_PAYLOAD_LEN: usize = 64 * 1024;

/// Largest video payload. 1920x1080 H.264 key frames of a desktop screen stay
/// far below this; the value is a safety limit, not a tuning knob.
pub const MAX_VIDEO_PAYLOAD_LEN: usize = 8 * 1024 * 1024;

/// Largest accepted length of a text field (client name, error text, ...).
pub const MAX_TEXT_LEN: usize = 512;
