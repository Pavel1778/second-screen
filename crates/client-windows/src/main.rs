//! Windows client of the second-screen project.
//!
//! Stage 1: decode a local H.264 file and show it on the selected monitor, so
//! the decoder and the presenter can be judged before any network code exists.
//! The network client lands in stage 3.

#![cfg_attr(windows, allow(clippy::cast_possible_truncation))]

#[cfg(not(windows))]
fn main() {
    eprintln!(
        "second-screen-client runs on Windows only.\n\
         The platform independent parts (Annex B splitting, colour maths, settings)\n\
         are covered by `cargo test -p client-windows`."
    );
    std::process::exit(2);
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    windows_app::main()
}

#[cfg(windows)]
mod decoder;
#[cfg(windows)]
mod monitors;
#[cfg(windows)]
mod renderer;
#[cfg(windows)]
mod windows_app;
