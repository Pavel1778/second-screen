//! `second-screen-probe`: read-only diagnostics for both machines.
//!
//! Prints a plain-text report with the facts needed to choose an encoder, a
//! decoder and a display mode. Nothing is changed on the machine and nothing
//! personal is collected (see `report` for the exact policy).

mod platform;
mod report;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

#[derive(Parser, Debug)]
#[command(
    name = "second-screen-probe",
    version,
    about = "Collect host/client capabilities for the second-screen project"
)]
struct Cli {
    /// Write the report to this file instead of stdout.
    #[arg(long, value_name = "PATH")]
    report_file: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("second-screen-probe failed: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> anyhow::Result<()> {
    let cli = Cli::parse();

    let mut report = report::Report::new(format!(
        "second-screen-probe {} on {} (protocol version {})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        protocol::PROTOCOL_VERSION
    ));

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    report
        .section("report")
        .add("collected_utc", report::format_utc(now))
        .add("tool_version", env!("CARGO_PKG_VERSION"))
        .add("protocol_version", protocol::PROTOCOL_VERSION.to_string())
        .add("os_target", std::env::consts::OS)
        .add("arch", std::env::consts::ARCH);

    platform::fill(&mut report);

    let rendered = report.render();
    match cli.report_file {
        Some(path) => {
            std::fs::write(&path, &rendered)?;
            eprintln!("report written to {}", path.display());
        }
        None => print!("{rendered}"),
    }
    Ok(())
}
