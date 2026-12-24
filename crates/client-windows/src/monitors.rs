//! Monitor enumeration and selection.
//!
//! The remembered identifier is the GDI device name (`\\.\DISPLAY2`), which is
//! stable across restarts for a given port. If the monitor disappears the
//! caller falls back to the primary monitor and says so.

use anyhow::{Context, Result, anyhow};
use windows::Win32::Foundation::{LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::core::BOOL;

#[derive(Debug, Clone)]
pub struct MonitorInfo {
    pub device: String,
    pub rect: RECT,
    pub primary: bool,
    pub handle: HMONITOR,
}

impl MonitorInfo {
    pub fn width(&self) -> u32 {
        (self.rect.right - self.rect.left).unsigned_abs()
    }

    pub fn height(&self) -> u32 {
        (self.rect.bottom - self.rect.top).unsigned_abs()
    }
}

pub fn enumerate() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    let data = LPARAM(&mut monitors as *mut Vec<MonitorInfo> as isize);
    // Safety: the callback writes into `monitors`, which outlives this call.
    let ok = unsafe { EnumDisplayMonitors(None, None, Some(enum_proc), data) };
    if !ok.as_bool() {
        return Vec::new();
    }
    monitors
}

unsafe extern "system" fn enum_proc(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    // Safety: `data` is the pointer handed to EnumDisplayMonitors above and is
    // valid for the whole enumeration.
    let monitors = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };

    // Safety: MONITORINFOEXW is a plain data structure and cbSize is set.
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // Safety: the pointer is valid for the duration of the call.
    if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
        return TRUE;
    }
    let length = info
        .szDevice
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(info.szDevice.len());
    monitors.push(MonitorInfo {
        device: String::from_utf16_lossy(&info.szDevice[..length]),
        rect: info.monitorInfo.rcMonitor,
        primary: info.monitorInfo.dwFlags & 1 == 1,
        handle: monitor,
    });
    TRUE
}

/// Chooses a monitor by device name, then by index, then the primary one.
pub fn select<'a>(
    monitors: &'a [MonitorInfo],
    wanted_device: Option<&str>,
    wanted_index: Option<usize>,
) -> Result<(usize, &'a MonitorInfo)> {
    if let Some(device) = wanted_device {
        if let Some((index, monitor)) = monitors
            .iter()
            .enumerate()
            .find(|(_, monitor)| monitor.device.eq_ignore_ascii_case(device))
        {
            return Ok((index, monitor));
        }
    }
    if let Some(index) = wanted_index {
        if let Some(monitor) = monitors.get(index) {
            return Ok((index, monitor));
        }
        return Err(anyhow!(
            "monitor index {index} does not exist; {} monitor(s) found",
            monitors.len()
        ));
    }
    monitors
        .iter()
        .find(|monitor| monitor.primary)
        .or_else(|| monitors.first())
        .map(|monitor| {
            let index = monitors
                .iter()
                .position(|candidate| candidate.device == monitor.device)
                .unwrap_or(0);
            (index, monitor)
        })
        .ok_or_else(|| anyhow!("no monitors found"))
}

/// Index of the next monitor after `current`, wrapping around.
pub fn next_index(count: usize, current: usize) -> usize {
    if count == 0 { 0 } else { (current + 1) % count }
}

/// Human readable list for `--help` output and diagnostics.
pub fn describe(monitors: &[MonitorInfo]) -> String {
    let mut out = String::new();
    for (index, monitor) in monitors.iter().enumerate() {
        out.push_str(&format!(
            "  [{index}] {} {}x{}{}\n",
            monitor.device,
            monitor.width(),
            monitor.height(),
            if monitor.primary { " (primary)" } else { "" }
        ));
    }
    out
}

/// Finds the DXGI output that drives `monitor`, needed by exclusive fullscreen.
pub fn find_output(
    factory: &windows::Win32::Graphics::Dxgi::IDXGIFactory1,
    monitor: HMONITOR,
) -> Result<windows::Win32::Graphics::Dxgi::IDXGIOutput> {
    let mut adapter_index = 0u32;
    loop {
        // Safety: adapter_index is a valid ordinal; the call fails past the end.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(adapter_index) }) else {
            break;
        };
        let mut output_index = 0u32;
        loop {
            // Safety: same contract as above, for outputs of this adapter.
            let Ok(output) = (unsafe { adapter.EnumOutputs(output_index) }) else {
                break;
            };
            // Safety: the output is alive, so its description can be read.
            let description = unsafe { output.GetDesc() }.context("DXGI output description")?;
            if description.Monitor == monitor {
                return Ok(output);
            }
            output_index += 1;
        }
        adapter_index += 1;
    }
    Err(anyhow!(
        "no DXGI output drives the selected monitor; exclusive fullscreen needs one"
    ))
}
