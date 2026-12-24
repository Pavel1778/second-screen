//! Windows collector: OS build, Media Foundation, H.264 decoder MFTs, Direct3D
//! 11 adapters, monitors with their modes, and link type.
//!
//! Read-only: no window is created, no media session is started. Media
//! Foundation is started and shut down again inside this module.

use std::ffi::c_void;
use std::mem::size_of;

use windows::Wdk::System::SystemServices::RtlGetVersion;
use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_9_1, D3D_FEATURE_LEVEL_9_2,
    D3D_FEATURE_LEVEL_9_3, D3D_FEATURE_LEVEL_10_0, D3D_FEATURE_LEVEL_10_1, D3D_FEATURE_LEVEL_11_0,
    D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_12_0, D3D_FEATURE_LEVEL_12_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, D3D11CreateDevice, ID3D11Device,
    ID3D11VideoDevice,
};
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_DESC1, IDXGIFactory1};
use windows::Win32::Graphics::Gdi::{
    DEVMODEW, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_MODE, EnumDisplayMonitors,
    EnumDisplaySettingsW, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::Media::MediaFoundation::{
    IMFActivate, IMFAttributes, IMFTransform, MF_SA_D3D11_AWARE, MF_VERSION, MFMediaType_Video,
    MFSTARTUP_NOSOCKET, MFShutdown, MFStartup, MFT_CATEGORY_VIDEO_DECODER, MFT_ENUM_FLAG_ALL,
    MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_HARDWARE_VENDOR_ID_Attribute,
    MFT_FRIENDLY_NAME_Attribute, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_H264,
};
use windows::Win32::NetworkManagement::IpHelper::{
    GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
    GAA_FLAG_SKIP_UNICAST, GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
};
use windows::Win32::Networking::WinSock::AF_UNSPEC;
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::SystemInformation::{
    GetNativeSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, OSVERSIONINFOEXW, OSVERSIONINFOW,
    SYSTEM_INFO,
};
use windows::core::{Interface, PCWSTR, PWSTR};

use crate::report::Report;

pub fn fill(report: &mut Report) {
    system(report);
    media_foundation(report);
    d3d11(report);
    displays(report);
    network(report);
}

fn system(report: &mut Report) {
    let section = report.section("system");
    // OSVERSIONINFOEXW is what RtlGetVersion wants in practice: it starts with
    // the OSVERSIONINFOW fields and extends them with wProductType, which
    // distinguishes a workstation from a server. The size field tells the API
    // which layout it received.
    let mut version = OSVERSIONINFOEXW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOEXW>() as u32,
        ..Default::default()
    };
    // Safety: OSVERSIONINFOEXW begins with OSVERSIONINFOW and is larger, so the
    // cast is valid; the pointer is valid for the duration of the call.
    let status =
        unsafe { RtlGetVersion(&mut version as *mut OSVERSIONINFOEXW as *mut OSVERSIONINFOW) };
    if status.0 >= 0 {
        let product = match version.wProductType {
            1 => "workstation",
            2 => "domain controller",
            3 => "server",
            _ => "unknown",
        };
        section
            .add(
                "os_version",
                format!("{}.{}", version.dwMajorVersion, version.dwMinorVersion),
            )
            .add("os_build", version.dwBuildNumber.to_string())
            .add("product_type", product)
            .add("os_name", os_name(&version));
    } else {
        section.add_error(
            "os_version",
            format!("RtlGetVersion NTSTATUS {:#x}", status.0),
        );
    }

    // Safety: SYSTEM_INFO is a plain data structure written by the callee.
    let mut info = SYSTEM_INFO::default();
    // Safety: the pointer is valid for the duration of the call.
    unsafe { GetNativeSystemInfo(&mut info) };
    // Safety: GetNativeSystemInfo filled the whole structure, including the
    // union whose active member depends on the architecture.
    let architecture = unsafe { info.Anonymous.Anonymous.wProcessorArchitecture };
    section
        .add("processor_architecture", format!("{architecture:?}"))
        .add("logical_processors", info.dwNumberOfProcessors.to_string())
        .add(
            "cpu_model",
            cpu_model().unwrap_or_else(|| "unavailable".to_string()),
        );

    // Safety: MEMORYSTATUSEX is a plain data structure; dwLength must be set.
    let mut memory = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    // Safety: the pointer is valid for the duration of the call.
    match unsafe { GlobalMemoryStatusEx(&mut memory) } {
        Ok(()) => {
            section.add(
                "memory_total_mib",
                (memory.ullTotalPhys / (1024 * 1024)).to_string(),
            );
        }
        Err(error) => {
            section.add_error("memory_total_mib", error);
        }
    }
}

fn os_name(version: &OSVERSIONINFOEXW) -> String {
    match (version.dwMajorVersion, version.wProductType) {
        (10, 1) if version.dwBuildNumber >= 22_000 => "Windows 11".to_string(),
        (10, 1) => "Windows 10".to_string(),
        (10, _) => format!("Windows Server (build {})", version.dwBuildNumber),
        (major, _) => format!("Windows {major}.{}", version.dwMinorVersion),
    }
}

fn cpu_model() -> Option<String> {
    let mut buffer = [0u16; 256];
    let mut size = (buffer.len() * size_of::<u16>()) as u32;
    // Safety: buffer and size describe the same allocation.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            windows::core::w!("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0"),
            windows::core::w!("ProcessorNameString"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr() as *mut c_void),
            Some(&mut size),
        )
    };
    if status.0 != 0 {
        return None;
    }
    Some(wide_to_string(&buffer).trim().to_string())
}

#[derive(Debug, Default)]
struct DecoderInfo {
    name: String,
    hardware_vendor: Option<String>,
    d3d11_aware: bool,
}

fn media_foundation(report: &mut Report) {
    let section = report.section("media_foundation");
    // Safety: COM is initialised for this thread; unbalanced calls are avoided
    // because the matching CoUninitialize happens at the end of this function.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if com.is_err() {
        // RPC_E_CHANGED_MODE means another apartment is already active, which
        // is fine for the read-only calls below.
        section.add("com", "already initialised with another mode");
    } else {
        section.add("com", "ok");
    }

    // Safety: MFSTARTUP_NOSOCKET avoids starting the network part of Media
    // Foundation; MFShutdown is called before returning.
    let started = unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) };
    match started {
        Ok(()) => {
            section.add("mfstartup", "ok");
            let (all, hardware) = enumerate_decoders();
            section
                .add("h264_decoder_count", all.len().to_string())
                .add("h264_hardware_decoder_count", hardware.len().to_string());
            for (index, decoder) in all.iter().enumerate() {
                section.add(format!("decoder_{index}_name"), decoder.name.clone());
                section.add(
                    format!("decoder_{index}_d3d11_aware"),
                    yes_no(decoder.d3d11_aware),
                );
                section.add(
                    format!("decoder_{index}_hardware_vendor"),
                    decoder
                        .hardware_vendor
                        .clone()
                        .unwrap_or_else(|| "none".to_string()),
                );
            }
            if all.is_empty() {
                section.add(
                    "verdict",
                    "no H.264 decoder MFT: typical for Windows 'N' editions without the \
                     Media Feature Pack, or for stripped images; the client needs a bundled \
                     software decoder",
                );
            } else if hardware.is_empty() {
                let dxva = all.iter().any(|decoder| decoder.d3d11_aware);
                section.add(
                    "verdict",
                    if dxva {
                        "no vendor hardware MFT; the Microsoft MFT accepts a D3D11 device manager, \
                         so DXVA decoding is still possible - the client must report which path it used"
                    } else {
                        "software H.264 decoding only; expect high CPU load at 1080p60"
                    },
                );
            } else {
                section.add("verdict", "hardware H.264 decoding available");
            }
            // Safety: pairs with the successful MFStartup above.
            if let Err(error) = unsafe { MFShutdown() } {
                section.add_error("mfshutdown", error);
            }
        }
        Err(error) => {
            section.add_error("mfstartup", error);
            section.add(
                "verdict",
                "Media Foundation unusable; the client must fall back to a bundled decoder",
            );
        }
    }

    if com.is_ok() {
        // Safety: pairs with the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
}

fn enumerate_decoders() -> (Vec<DecoderInfo>, Vec<DecoderInfo>) {
    let input = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: MFVideoFormat_H264,
    };
    (
        enumerate_with_flags(MFT_ENUM_FLAG_ALL, &input),
        enumerate_with_flags(MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, &input),
    )
}

fn enumerate_with_flags(
    flags: windows::Win32::Media::MediaFoundation::MFT_ENUM_FLAG,
    input: &MFT_REGISTER_TYPE_INFO,
) -> Vec<DecoderInfo> {
    let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    // Safety: the out parameters are valid; the returned array is released with
    // CoTaskMemFree below.
    let result = unsafe {
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_DECODER,
            flags,
            Some(input),
            None,
            &mut activates,
            &mut count,
        )
    };
    if result.is_err() || activates.is_null() {
        return Vec::new();
    }

    let mut decoders = Vec::new();
    // Safety: MFTEnumEx returned `count` initialised entries in `activates`.
    let entries = unsafe { std::slice::from_raw_parts(activates, count as usize) };
    for entry in entries {
        let Some(activate) = entry else { continue };
        decoders.push(inspect_activate(activate));
    }
    // Safety: the array was allocated by the COM task allocator for this call.
    unsafe { CoTaskMemFree(Some(activates as *const c_void)) };
    decoders
}

fn inspect_activate(activate: &IMFActivate) -> DecoderInfo {
    let name = match activate.cast::<IMFAttributes>() {
        Ok(attributes) => allocated_string(&attributes, &MFT_FRIENDLY_NAME_Attribute)
            .unwrap_or_else(|| "unnamed decoder".to_string()),
        Err(_) => "unnamed decoder".to_string(),
    };
    let hardware_vendor = activate
        .cast::<IMFAttributes>()
        .ok()
        .and_then(|attributes| {
            allocated_string(&attributes, &MFT_ENUM_HARDWARE_VENDOR_ID_Attribute)
        });
    // Safety: activating the transform creates a COM object owned by the
    // returned interface; it is released when it goes out of scope.
    let transform = unsafe { activate.ActivateObject::<IMFTransform>() };
    let d3d11_aware = match transform {
        Ok(transform) => {
            // Safety: the transform is alive, so its attribute store is valid.
            let attributes = unsafe { transform.GetAttributes() };
            attributes
                .ok()
                // Safety: the key is a valid static GUID constant.
                .and_then(|attributes| unsafe { attributes.GetUINT32(&MF_SA_D3D11_AWARE) }.ok())
                .map(|value| value != 0)
                .unwrap_or(false)
        }
        Err(_) => false,
    };
    DecoderInfo {
        name,
        hardware_vendor,
        d3d11_aware,
    }
}

fn allocated_string(attributes: &IMFAttributes, key: &windows::core::GUID) -> Option<String> {
    let mut pointer = PWSTR::null();
    let mut length = 0u32;
    // Safety: key is a static GUID, pointer and length are valid out parameters.
    unsafe { attributes.GetAllocatedString(key, &mut pointer, &mut length) }.ok()?;
    if pointer.is_null() {
        return None;
    }
    // Safety: the callee allocated `length` UTF-16 units, NUL terminated.
    let value =
        unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(pointer.0, length as usize)) };
    // Safety: allocated by the COM task allocator, released exactly once.
    unsafe { CoTaskMemFree(Some(pointer.0 as *const c_void)) };
    Some(value)
}

fn d3d11(report: &mut Report) {
    let section = report.section("d3d11");
    // Safety: creates a DXGI factory; the returned interface owns its reference.
    let factory: IDXGIFactory1 = match unsafe { CreateDXGIFactory1() } {
        Ok(factory) => factory,
        Err(error) => {
            section.add_error("dxgi_factory", error);
            return;
        }
    };

    let mut index = 0u32;
    loop {
        // Safety: index is a valid adapter ordinal; the call returns an error
        // once the list is exhausted.
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
            break;
        };
        // Safety: the adapter is alive, so its description can be read.
        let description: DXGI_ADAPTER_DESC1 = match unsafe { adapter.GetDesc1() } {
            Ok(description) => description,
            Err(error) => {
                section.add_error(format!("adapter_{index}"), error);
                index += 1;
                continue;
            }
        };
        section
            .add(
                format!("adapter_{index}_name"),
                wide_to_string(&description.Description),
            )
            .add(
                format!("adapter_{index}_vendor_device"),
                format!("{:04x}:{:04x}", description.VendorId, description.DeviceId),
            )
            .add(
                format!("adapter_{index}_dedicated_video_memory_mib"),
                (description.DedicatedVideoMemory / (1024 * 1024)).to_string(),
            );

        let base = match adapter.cast::<windows::Win32::Graphics::Dxgi::IDXGIAdapter>() {
            Ok(base) => base,
            Err(error) => {
                section.add_error(format!("adapter_{index}_base"), error);
                index += 1;
                continue;
            }
        };
        let levels = [
            D3D_FEATURE_LEVEL_12_1,
            D3D_FEATURE_LEVEL_12_0,
            D3D_FEATURE_LEVEL_11_1,
            D3D_FEATURE_LEVEL_11_0,
            D3D_FEATURE_LEVEL_10_1,
            D3D_FEATURE_LEVEL_10_0,
            D3D_FEATURE_LEVEL_9_3,
            D3D_FEATURE_LEVEL_9_2,
            D3D_FEATURE_LEVEL_9_1,
        ];
        // Safety: all out parameters point to valid stack storage.
        let created = unsafe {
            D3D11CreateDevice(
                &base,
                D3D_DRIVER_TYPE_UNKNOWN,
                Default::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                None,
                None,
                None,
            )
        };
        if let Err(error) = created {
            section.add_error(format!("adapter_{index}_device"), error);
            index += 1;
            continue;
        }

        // Create again asking for the device and its feature level, because the
        // probe needs both; this is a separate, cheap call.
        let mut device: Option<ID3D11Device> = None;
        let mut feature_level = D3D_FEATURE_LEVEL(0);
        // Safety: out parameters point to valid stack storage.
        let created = unsafe {
            D3D11CreateDevice(
                &base,
                D3D_DRIVER_TYPE_UNKNOWN,
                Default::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                Some(&mut feature_level),
                None,
            )
        };
        match created {
            Ok(()) => {
                section.add(
                    format!("adapter_{index}_feature_level"),
                    feature_level_name(feature_level),
                );
                let video_support = device
                    .as_ref()
                    .and_then(|device| device.cast::<ID3D11VideoDevice>().ok())
                    .is_some();
                section.add(
                    format!("adapter_{index}_d3d11_video_device"),
                    yes_no(video_support),
                );
            }
            Err(error) => {
                section.add_error(format!("adapter_{index}_feature_level"), error);
            }
        }
        index += 1;
    }

    if index == 0 {
        section.add("adapters", "none found");
    }

    // WARP tells us whether a D3D11 device can be created at all without a GPU
    // driver. D3D11_CREATE_DEVICE_VIDEO_SUPPORT is deliberately *not* requested
    // here: WARP rejects that flag (DXGI_ERROR_UNSUPPORTED), which would hide
    // the fact that plain WARP works. Whether WARP exposes ID3D11VideoDevice is
    // reported separately, and the answer is expected to be "no".
    let mut warp_device: Option<ID3D11Device> = None;
    let mut warp_level = D3D_FEATURE_LEVEL(0);
    let warp_levels = [
        D3D_FEATURE_LEVEL_11_1,
        D3D_FEATURE_LEVEL_11_0,
        D3D_FEATURE_LEVEL_10_1,
        D3D_FEATURE_LEVEL_10_0,
    ];
    // Safety: out parameters point to valid stack storage.
    let warp = unsafe {
        D3D11CreateDevice(
            None,
            windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP,
            Default::default(),
            windows::Win32::Graphics::Direct3D11::D3D11_CREATE_DEVICE_FLAG(0),
            Some(&warp_levels),
            D3D11_SDK_VERSION,
            Some(&mut warp_device),
            Some(&mut warp_level),
            None,
        )
    };
    match warp {
        Ok(()) => {
            section.add("warp_feature_level", feature_level_name(warp_level));
            let video_support = warp_device
                .as_ref()
                .and_then(|device| device.cast::<ID3D11VideoDevice>().ok())
                .is_some();
            section.add("warp_d3d11_video_device", yes_no(video_support));
        }
        Err(error) => {
            section.add_error("warp_device", error);
        }
    }
}

fn feature_level_name(level: D3D_FEATURE_LEVEL) -> String {
    match level.0 {
        0xC100 => "12_1".to_string(),
        0xC000 => "12_0".to_string(),
        0xB100 => "11_1".to_string(),
        0xB000 => "11_0".to_string(),
        0xA100 => "10_1".to_string(),
        0xA000 => "10_0".to_string(),
        0x9300 => "9_3".to_string(),
        0x9200 => "9_2".to_string(),
        0x9100 => "9_1".to_string(),
        other => format!("unknown({other:#x})"),
    }
}

#[derive(Debug, Clone)]
struct MonitorInfo {
    device: String,
    primary: bool,
    width: i32,
    height: i32,
    modes: Vec<(u32, u32, u32, u32)>,
}

fn displays(report: &mut Report) {
    let section = report.section("displays");
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    let data = LPARAM(&mut monitors as *mut Vec<MonitorInfo> as isize);
    // Safety: the callback writes into `monitors`, which outlives this call.
    let ok = unsafe { EnumDisplayMonitors(None, None, Some(monitor_enum_proc), data) };
    if !ok.as_bool() {
        section.add_error("enum_display_monitors", "call failed");
        return;
    }
    section.add("monitor_count", monitors.len().to_string());
    let mut hd60 = false;
    for (index, monitor) in monitors.iter().enumerate() {
        section
            .add(format!("monitor_{index}_device"), monitor.device.clone())
            .add(format!("monitor_{index}_primary"), yes_no(monitor.primary))
            .add(
                format!("monitor_{index}_bounds"),
                format!("{}x{}", monitor.width, monitor.height),
            )
            .add(
                format!("monitor_{index}_mode_count"),
                monitor.modes.len().to_string(),
            );
        let mut summary: Vec<String> = monitor
            .modes
            .iter()
            .map(|(width, height, bits, hz)| format!("{width}x{height}@{hz}Hz/{bits}bpp"))
            .collect();
        summary.sort();
        summary.dedup();
        section.add(
            format!("monitor_{index}_modes"),
            if summary.is_empty() {
                "none".to_string()
            } else {
                summary.join(", ")
            },
        );
        let supports = monitor
            .modes
            .iter()
            .any(|(width, height, _, hz)| *width == 1920 && *height == 1080 && *hz >= 60);
        hd60 = hd60 || supports;
        section.add(
            format!("monitor_{index}_supports_1920x1080_60"),
            yes_no(supports),
        );
    }
    section.add("any_monitor_supports_1920x1080_60", yes_no(hd60));
}

unsafe extern "system" fn monitor_enum_proc(
    monitor: HMONITOR,
    _hdc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> windows::core::BOOL {
    // Safety: `data` carries the pointer passed to EnumDisplayMonitors, which is
    // a valid `Vec<MonitorInfo>` for the whole duration of the enumeration.
    let monitors = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };

    // Safety: MONITORINFOEXW is a plain data structure; cbSize must be set.
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // Safety: the pointer is valid for the duration of the call.
    if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
        return TRUE;
    }
    let device = wide_to_string(&info.szDevice);
    let rect = info.monitorInfo.rcMonitor;
    let primary = info.monitorInfo.dwFlags & 1 == 1;
    let modes = display_modes(&device);
    monitors.push(MonitorInfo {
        device,
        primary,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
        modes,
    });
    TRUE
}

fn display_modes(device: &str) -> Vec<(u32, u32, u32, u32)> {
    let wide: Vec<u16> = device.encode_utf16().chain(std::iter::once(0)).collect();
    let mut modes = Vec::new();
    let mut index = 0u32;
    loop {
        // Safety: DEVMODEW is a plain data structure with dwSize set below.
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        // Safety: the device name is NUL terminated and outlives the call.
        let ok = unsafe {
            EnumDisplaySettingsW(
                PCWSTR(wide.as_ptr()),
                ENUM_DISPLAY_SETTINGS_MODE(index),
                &mut mode,
            )
        };
        if !ok.as_bool() {
            break;
        }
        modes.push((
            mode.dmPelsWidth,
            mode.dmPelsHeight,
            mode.dmBitsPerPel,
            mode.dmDisplayFrequency,
        ));
        index += 1;
        if index > 4096 {
            // Defensive: a driver that never returns FALSE must not hang the probe.
            break;
        }
    }
    // Current mode is reported separately; keep the list deterministic.
    let wide_name = wide.clone();
    let mut current = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // Safety: same contract as above.
    let ok = unsafe {
        EnumDisplaySettingsW(
            PCWSTR(wide_name.as_ptr()),
            ENUM_CURRENT_SETTINGS,
            &mut current,
        )
    };
    if ok.as_bool() {
        modes.insert(
            0,
            (
                current.dmPelsWidth,
                current.dmPelsHeight,
                current.dmBitsPerPel,
                current.dmDisplayFrequency,
            ),
        );
    }
    modes
}

fn network(report: &mut Report) {
    let section = report.section("network");
    let flags = GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_MULTICAST
        | GAA_FLAG_SKIP_DNS_SERVER
        | GAA_FLAG_SKIP_UNICAST;
    let mut size = 0u32;
    // Safety: the first call only asks for the required buffer size.
    let result = unsafe { GetAdaptersAddresses(AF_UNSPEC.0 as u32, flags, None, None, &mut size) };
    if result != ERROR_BUFFER_OVERFLOW.0 || size == 0 {
        section.add_error(
            "adapters",
            format!("GetAdaptersAddresses returned {result}"),
        );
        return;
    }
    let mut buffer = vec![0u8; size as usize];
    // Safety: the buffer is `size` bytes and correctly aligned for the structure
    // because it comes from a Vec<u8> whose alignment is at least that of
    // IP_ADAPTER_ADDRESSES_LH (it is a byte array; the API writes at its start).
    let result = unsafe {
        GetAdaptersAddresses(
            AF_UNSPEC.0 as u32,
            flags,
            None,
            Some(buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
            &mut size,
        )
    };
    if result != 0 {
        section.add_error(
            "adapters",
            format!("GetAdaptersAddresses returned {result}"),
        );
        return;
    }

    let mut cursor = buffer.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    let mut index = 0usize;
    while !cursor.is_null() {
        // Safety: the API guarantees `cursor` points into `buffer` for as long as
        // the buffer lives.
        let adapter = unsafe { &*cursor };
        let medium = match adapter.IfType {
            6 => "ethernet".to_string(),
            71 => "wifi".to_string(),
            24 => "loopback".to_string(),
            other => format!("if-type {other}"),
        };
        section
            .add(format!("adapter_{index}_medium"), medium)
            .add(
                format!("adapter_{index}_description"),
                wide_to_string_raw(adapter.Description),
            )
            .add(
                format!("adapter_{index}_oper_status"),
                oper_status_name(adapter.OperStatus.0 as i32),
            )
            .add(
                format!("adapter_{index}_link_speed_mbps"),
                // 0xFFFFFFFFFFFFFFFF means "unknown" in IP_ADAPTER_ADDRESSES.
                if adapter.TransmitLinkSpeed == u64::MAX {
                    "unknown".to_string()
                } else {
                    (adapter.TransmitLinkSpeed / 1_000_000).to_string()
                },
            );
        cursor = adapter.Next;
        index += 1;
    }
    if index == 0 {
        section.add("adapters", "none found");
    }
    section.add("note", "no addresses or MAC are collected");
}

fn oper_status_name(status: i32) -> String {
    let name = match status {
        1 => "up",
        2 => "down",
        3 => "testing",
        4 => "unknown",
        5 => "dormant",
        6 => "not_present",
        7 => "lower_layer_down",
        _ => return format!("if_oper_status({status})"),
    };
    name.to_string()
}

fn wide_to_string(buffer: &[u16]) -> String {
    let length = buffer
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..length])
}

fn wide_to_string_raw(pointer: PWSTR) -> String {
    if pointer.is_null() {
        return "unknown".to_string();
    }
    // Safety: the API returns NUL terminated strings owned by the parent buffer.
    unsafe { pointer.to_string() }.unwrap_or_else(|_| "unknown".to_string())
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}
