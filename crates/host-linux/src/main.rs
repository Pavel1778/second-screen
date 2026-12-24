//! Linux host of the second-screen project.
//!
//! Stage 0 contains the skeleton only. The Mutter ScreenCast session, PipeWire
//! consumer, GStreamer pipeline and encoder selection land in stage 2.

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!(
        "second-screen-host: not implemented yet (stage 0 skeleton).\n\
         See docs/STATUS.md for the current stage."
    );
    ExitCode::from(2)
}
