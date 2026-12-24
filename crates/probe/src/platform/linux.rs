//! Linux collector: distribution, GNOME/Mutter, PipeWire, GStreamer, VA-API,
//! DRM connectors and link type.
//!
//! Every external command is optional: a missing tool produces an
//! `unavailable (...)` row instead of failing the report.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::report::Report;

pub fn fill(report: &mut Report) {
    system(report);
    session(report);
    gnome(report);
    pipewire(report);
    gstreamer(report);
    va_api(report);
    displays(report);
    network(report);
    gpu(report);
}

fn system(report: &mut Report) {
    let section = report.section("system");
    match read_file("/etc/os-release").and_then(|text| {
        os_release_field(&text, "PRETTY_NAME").ok_or_else(|| "PRETTY_NAME missing".to_string())
    }) {
        Ok(value) => {
            section.add("os", value);
        }
        Err(error) => {
            section.add_error("os", error);
        }
    }
    section
        .add(
            "kernel",
            read_trimmed("/proc/sys/kernel/osrelease")
                .unwrap_or_else(|e| format!("unavailable ({e})")),
        )
        .add("arch", std::env::consts::ARCH)
        .add(
            "cpu_model",
            cpu_model().unwrap_or_else(|| "unavailable".to_string()),
        )
        .add(
            "cpu_threads",
            std::thread::available_parallelism()
                .map(|n| n.get().to_string())
                .unwrap_or_else(|e| format!("unavailable ({e})")),
        );
    match meminfo_kib() {
        Ok(total) => {
            section.add("memory_total_mib", (total / 1024).to_string());
        }
        Err(error) => {
            section.add_error("memory_total_mib", error);
        }
    }
}

fn session(report: &mut Report) {
    let section = report.section("session");
    section
        .add("session_type", env_or_unset("XDG_SESSION_TYPE"))
        .add("desktop", env_or_unset("XDG_CURRENT_DESKTOP"))
        .add(
            "wayland_display_set",
            yes_no(std::env::var_os("WAYLAND_DISPLAY").is_some()),
        )
        .add(
            "session_bus_set",
            yes_no(std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some()),
        );
}

fn gnome(report: &mut Report) {
    let section = report.section("gnome");
    match first_line_of_command("gnome-shell", &["--version"]) {
        Ok(line) => {
            section.add("gnome_shell", line);
        }
        Err(error) => {
            section.add_error("gnome_shell", error);
        }
    }
    for package in ["mutter", "gnome-shell", "gnome-remote-desktop"] {
        match dpkg_version(package) {
            Ok(version) => {
                section.add(format!("package_{package}"), version);
            }
            Err(error) => {
                section.add_error(format!("package_{package}"), error);
            }
        }
    }
    match screencast_api_version() {
        Ok(version) => {
            section.add("screencast_api_version", version.to_string());
        }
        Err(error) => {
            section.add_error("screencast_api_version", error);
        }
    }
}

fn pipewire(report: &mut Report) {
    let section = report.section("pipewire");
    match command_output("pipewire", &["--version"]) {
        Ok(text) => {
            let line = text
                .lines()
                .find(|line| line.contains("Compiled with"))
                .or_else(|| text.lines().next())
                .unwrap_or("unknown")
                .trim()
                .to_string();
            section.add("version_line", line);
        }
        Err(error) => {
            section.add_error("version", error);
        }
    }
    match dpkg_version("pipewire") {
        Ok(version) => {
            section.add("package_pipewire", version);
        }
        Err(error) => {
            section.add_error("package_pipewire", error);
        }
    }
    let socket = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .map(|dir| dir.join("pipewire-0"));
    match socket {
        Some(path) => {
            section.add("socket_present", yes_no(path.exists()));
        }
        None => {
            section.add("socket_present", "unknown (XDG_RUNTIME_DIR unset)");
        }
    }
}

fn gstreamer(report: &mut Report) {
    let section = report.section("gstreamer");
    match first_line_of_command("gst-inspect-1.0", &["--version"]) {
        Ok(line) => {
            section.add("version_line", line);
        }
        Err(error) => {
            section.add_error("version", error);
        }
    }
    // Element registration, not usability: a registered VA element can still
    // fail at runtime if no driver exposes the entrypoint. Stage 2 picks the
    // encoder by an actual trial encode.
    for element in [
        "pipewiresrc",
        "vah264enc",
        "vaapih264enc",
        "x264enc",
        "h264parse",
        "videoconvert",
        "glupload",
    ] {
        let present = Command::new("gst-inspect-1.0")
            .arg(element)
            .output()
            .map(|out| out.status.success())
            .unwrap_or(false);
        section.add(format!("element_{element}"), yes_no(present));
    }
    match gst_plugin_features("va") {
        Ok(count) => {
            section.add("plugin_va_features", count.to_string());
        }
        Err(error) => {
            section.add_error("plugin_va_features", error);
        }
    }
}

fn va_api(report: &mut Report) {
    let section = report.section("va_api");
    let render_nodes = render_nodes();
    section.add(
        "render_nodes",
        if render_nodes.is_empty() {
            "none".to_string()
        } else {
            render_nodes
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        },
    );

    let mut args: Vec<String> = Vec::new();
    if let Some(first) = render_nodes.first() {
        args.push("--display".to_string());
        args.push("drm".to_string());
        args.push("--device".to_string());
        args.push(first.display().to_string());
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    match command_output("vainfo", &arg_refs) {
        Ok(text) => {
            section.add(
                "driver",
                extract_line_after(&text, "vainfo: Driver version:")
                    .unwrap_or_else(|| "unknown".to_string()),
            );
            section.add(
                "h264_encoders",
                summarize(text.lines().filter(|line| {
                    line.contains("VAProfileH264") && line.contains("VAEntrypointEnc")
                })),
            );
            section.add(
                "h264_decoders",
                summarize(text.lines().filter(|line| {
                    line.contains("VAProfileH264") && line.contains("VAEntrypointVLD")
                })),
            );
        }
        Err(error) => {
            section.add_error("vainfo", error);
        }
    }
}

fn displays(report: &mut Report) {
    let section = report.section("displays");
    let drm = Path::new("/sys/class/drm");
    let Ok(entries) = std::fs::read_dir(drm) else {
        section.add_error("drm", "cannot read /sys/class/drm");
        return;
    };
    let mut connectors: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.starts_with("card") && name.contains('-'))
                .unwrap_or(false)
        })
        .collect();
    connectors.sort();

    if connectors.is_empty() {
        section.add("connectors", "none found");
        return;
    }
    for connector in connectors {
        let Some(name) = connector.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let status =
            read_trimmed_path(&connector.join("status")).unwrap_or_else(|e| format!("? ({e})"));
        let enabled =
            read_trimmed_path(&connector.join("enabled")).unwrap_or_else(|_| "?".to_string());
        let modes = read_file_path(&connector.join("modes")).unwrap_or_default();
        let mode_list: Vec<&str> = modes.lines().filter(|l| !l.trim().is_empty()).collect();
        section
            .add(format!("connector_{name}_status"), status)
            .add(format!("connector_{name}_enabled"), enabled)
            .add(
                format!("connector_{name}_modes_count"),
                mode_list.len().to_string(),
            )
            .add(
                format!("connector_{name}_first_modes"),
                summarize(mode_list.iter().copied()),
            )
            .add(
                format!("connector_{name}_has_1920x1080"),
                yes_no(mode_list.contains(&"1920x1080")),
            );
    }
    section.add(
        "note",
        "sysfs lists resolutions without refresh rates; 60 Hz must be confirmed in stage 2",
    );
}

fn network(report: &mut Report) {
    let section = report.section("network");
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        section.add_error("interfaces", "cannot read /sys/class/net");
        return;
    };
    let mut names: Vec<String> = entries
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .filter(|name| name != "lo")
        .collect();
    names.sort();
    if names.is_empty() {
        section.add("interfaces", "none found");
        return;
    }
    for name in names {
        let base = Path::new("/sys/class/net").join(&name);
        let medium = if base.join("wireless").exists() {
            "wifi".to_string()
        } else {
            match read_trimmed_path(&base.join("type")) {
                Ok(kind) if kind == "1" => "ethernet".to_string(),
                Ok(kind) => format!("link-type {kind}"),
                Err(error) => format!("unknown ({error})"),
            }
        };
        let state =
            read_trimmed_path(&base.join("operstate")).unwrap_or_else(|e| format!("? ({e})"));
        let speed = read_trimmed_path(&base.join("speed"))
            .map(|value| format!("{value} Mb/s"))
            .unwrap_or_else(|_| "unknown".to_string());
        let mtu = read_trimmed_path(&base.join("mtu")).unwrap_or_else(|_| "?".to_string());
        section
            .add(format!("iface_{name}_medium"), medium)
            .add(format!("iface_{name}_state"), state)
            .add(format!("iface_{name}_speed"), speed)
            .add(format!("iface_{name}_mtu"), mtu);
    }
    section.add(
        "note",
        "no addresses, MAC or interface counters are collected",
    );
}

fn gpu(report: &mut Report) {
    let section = report.section("gpu");
    let mut found = false;
    for index in 0..4 {
        let uevent = PathBuf::from(format!("/sys/class/drm/card{index}/device/uevent"));
        let Ok(text) = read_file_path(&uevent) else {
            continue;
        };
        found = true;
        let driver = uevent_field(&text, "DRIVER").unwrap_or_else(|| "unknown".to_string());
        let pci_id = uevent_field(&text, "PCI_ID").unwrap_or_else(|| "unknown".to_string());
        section
            .add(format!("card{index}_driver"), driver)
            .add(format!("card{index}_pci_id"), pci_id);
    }
    if !found {
        section.add("cards", "no DRM card found (virtual machine or headless?)");
    }
}

// --- helpers -----------------------------------------------------------------

fn command_output(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|error| format!("{program}: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "{program} exited with {status}",
            status = output
                .status
                .code()
                .map(|c| c.to_string())
                .unwrap_or_else(|| "signal".to_string())
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn first_line_of_command(program: &str, args: &[&str]) -> Result<String, String> {
    let text = command_output(program, args)?;
    text.lines()
        .next()
        .map(|line| line.trim().to_string())
        .ok_or_else(|| format!("{program} printed nothing"))
}

fn gst_plugin_features(plugin: &str) -> Result<usize, String> {
    let text = command_output("gst-inspect-1.0", &[plugin])?;
    let count_line = text
        .lines()
        .find(|line| line.trim_start().starts_with("0 features"))
        .or_else(|| text.lines().rev().find(|line| line.contains("features:")));
    match count_line {
        Some(line) => line
            .split_whitespace()
            .next()
            .and_then(|n| n.parse::<usize>().ok())
            .ok_or_else(|| "cannot parse feature count".to_string()),
        None => Err("feature count not found".to_string()),
    }
}

fn dpkg_version(package: &str) -> Result<String, String> {
    let text = command_output("dpkg-query", &["-W", "-f=${Version}", package])
        .map_err(|_| format!("{package}: package not found"))?;
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        Err(format!("{package}: package not found"))
    } else {
        Ok(trimmed)
    }
}

fn read_file(path: &str) -> Result<String, String> {
    read_file_path(Path::new(path))
}

fn read_file_path(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn read_trimmed(path: &str) -> Result<String, String> {
    read_file(path).map(|text| text.trim().to_string())
}

fn read_trimmed_path(path: &Path) -> Result<String, String> {
    read_file_path(path).map(|text| text.trim().to_string())
}

fn os_release_field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        if name.trim() != key {
            return None;
        }
        Some(value.trim().trim_matches('"').to_string())
    })
}

fn uevent_field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        if name.trim() != key {
            return None;
        }
        Some(value.trim().to_string())
    })
}

fn cpu_model() -> Option<String> {
    let text = read_file("/proc/cpuinfo").ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("model name"))
        .and_then(|rest| rest.split_once(':'))
        .map(|(_, value)| value.trim().to_string())
}

fn meminfo_kib() -> Result<u64, String> {
    let text = read_file("/proc/meminfo")?;
    text.lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|value| value.parse::<u64>().ok())
        .ok_or_else(|| "MemTotal not found".to_string())
}

fn render_nodes() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir("/dev/dri") else {
        return Vec::new();
    };
    let mut nodes: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.starts_with("renderD"))
                .unwrap_or(false)
        })
        .collect();
    nodes.sort();
    nodes
}

fn extract_line_after(text: &str, prefix: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix(prefix))
        .map(|rest| rest.trim().to_string())
}

fn summarize<'a>(items: impl Iterator<Item = &'a str>) -> String {
    let collected: Vec<&str> = items.map(str::trim).filter(|s| !s.is_empty()).collect();
    if collected.is_empty() {
        return "none".to_string();
    }
    collected.join("; ")
}

fn env_or_unset(key: &str) -> String {
    match std::env::var(key) {
        Ok(value) if !value.is_empty() => value,
        _ => "unset".to_string(),
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

fn screencast_api_version() -> Result<i32, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("tokio runtime: {error}"))?;
    runtime.block_on(async {
        let connection = zbus::Connection::session()
            .await
            .map_err(|error| format!("session bus: {error}"))?;
        let proxy = zbus::Proxy::new(
            &connection,
            "org.gnome.Mutter.ScreenCast",
            "/org/gnome/Mutter/ScreenCast",
            "org.gnome.Mutter.ScreenCast",
        )
        .await
        .map_err(|error| format!("proxy: {error}"))?;
        proxy
            .get_property::<i32>("Version")
            .await
            .map_err(|error| format!("Version property: {error}"))
    })
}
