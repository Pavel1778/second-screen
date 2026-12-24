//! Platform specific collectors. Each one only adds rows; a failed probe is
//! reported as a row value and never aborts the run.

use crate::report::Report;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "windows")]
mod windows;

pub fn fill(report: &mut Report) {
    #[cfg(target_os = "linux")]
    linux::fill(report);
    #[cfg(target_os = "windows")]
    windows::fill(report);
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    report
        .section("platform")
        .add("supported", "no collector for this platform");
}
