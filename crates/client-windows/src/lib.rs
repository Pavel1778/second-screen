//! Support code of the Windows client that does not need Windows: Annex B
//! splitting, colour maths and the persisted monitor choice. Keeping it in a
//! library crate means it is unit tested on every platform.
//!
//! The binary lives in `main.rs` and is empty on non-Windows targets.

pub mod annexb;
pub mod color;
pub mod config;
