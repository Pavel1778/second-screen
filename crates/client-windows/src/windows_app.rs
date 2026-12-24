//! Stage 1 client: play a local H.264 file on the selected monitor.
//!
//! Deliberately dumb about the network: this binary exists so the decoder, the
//! presenter and the fullscreen behaviour can be judged on the real machine
//! before any socket code is written.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, HWND_TOP, HWND_TOPMOST, MSG,
    PM_REMOVE, PeekMessageW, PostQuitMessage, RegisterClassW, SW_SHOW, SWP_NOACTIVATE,
    SWP_SHOWWINDOW, SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE,
    WM_DESTROY, WM_HOTKEY, WNDCLASSW, WS_POPUP, WS_VISIBLE,
};
use windows::core::w;

use client_windows::annexb::{AccessUnit, split_access_units};
use client_windows::color::Range;
use client_windows::config::{ClientConfig, FullscreenMode, config_path};

use crate::decoder::{Decoder, MediaFoundation};
use crate::monitors::{self, MonitorInfo};
use crate::renderer::Presenter;

const HOTKEY_QUIT: i32 = 1;
const HOTKEY_MONITOR: i32 = 2;

/// Set by the message pump, consumed by the playback loop. An atomic instead of
/// a `static mut`, so no unsafe access is needed.
static SWITCH_REQUESTED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ModeArg {
    Borderless,
    Exclusive,
}

#[derive(Parser, Debug)]
#[command(
    name = "second-screen-client",
    version,
    about = "Stage 1 client: decode a local H.264 file and show it on the chosen monitor"
)]
struct Cli {
    /// H.264 Annex B file to play.
    #[arg(long, value_name = "PATH")]
    file: PathBuf,

    /// Playback rate assumed for the file; the stream carries no timestamps.
    #[arg(long, default_value_t = 30)]
    fps: u32,

    /// Monitor device name, for example \\.\DISPLAY2.
    #[arg(long)]
    monitor: Option<String>,

    /// Monitor index from --list-monitors.
    #[arg(long)]
    monitor_index: Option<usize>,

    /// Fullscreen mode.
    #[arg(long, value_enum)]
    mode: Option<ModeArg>,

    /// Keep the window above other windows (a normal option for a second screen).
    #[arg(long)]
    topmost: bool,

    /// Present without waiting for vertical sync.
    #[arg(long)]
    no_vsync: bool,

    /// Source range: limited (our encoder) or full (foreign test material).
    #[arg(long)]
    range: Option<String>,

    /// Print the monitor list and exit.
    #[arg(long)]
    list_monitors: bool,

    /// Print a statistics line every second.
    #[arg(long)]
    stats: bool,

    /// Only parse the file and report the access units; no window is created.
    #[arg(long)]
    probe_file: bool,

    /// Stop after this many frames (0 = run until quit).
    #[arg(long, default_value_t = 0)]
    frames: u64,
}

pub fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("second-screen-client failed: {error:#}");
            ExitCode::from(3)
        }
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();

    let data =
        std::fs::read(&cli.file).with_context(|| format!("cannot read {}", cli.file.display()))?;
    let units = split_access_units(&data)
        .with_context(|| format!("{} is not an Annex B H.264 stream", cli.file.display()))?;
    if units.is_empty() {
        bail!("no access units in {}", cli.file.display());
    }
    let keyframes = units.iter().filter(|unit| unit.keyframe).count();
    println!(
        "file: {} ({} bytes, {} access units, {} keyframes)",
        cli.file.display(),
        data.len(),
        units.len(),
        keyframes
    );
    if keyframes == 0 {
        bail!("the stream has no IDR frame; nothing to start decoding from");
    }
    if cli.probe_file {
        for (index, unit) in units.iter().take(5).enumerate() {
            println!(
                "  unit {index}: {} bytes, keyframe {}",
                unit.len(),
                unit.keyframe
            );
        }
        return Ok(());
    }

    // Physical pixels matter for a fullscreen window; without per-monitor DPI
    // awareness Windows scales the coordinates and the picture would blur.
    // Safety: process-wide setting, no pointers involved.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).ok() };

    // Safety: initialises COM for this thread; balanced before returning.
    let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if com.is_err() {
        eprintln!("note: COM was already initialised with another threading model");
    }
    let result = play(&cli, &units);
    if com.is_ok() {
        // Safety: balances the successful CoInitializeEx above.
        unsafe { CoUninitialize() };
    }
    result
}

fn play(cli: &Cli, units: &[AccessUnit]) -> Result<()> {
    let monitors = monitors::enumerate();
    if monitors.is_empty() {
        bail!("no monitors found");
    }
    if cli.list_monitors {
        print!("{}", monitors::describe(&monitors));
        return Ok(());
    }

    let path = config_path();
    let mut config = ClientConfig::load(&path);
    let mode = cli
        .mode
        .map(|mode| match mode {
            ModeArg::Borderless => FullscreenMode::Borderless,
            ModeArg::Exclusive => FullscreenMode::Exclusive,
        })
        .or(config.mode)
        .unwrap_or(FullscreenMode::Borderless);
    let topmost = cli.topmost || config.topmost;
    let range = cli
        .range
        .as_deref()
        .and_then(Range::from_label)
        .or_else(|| config.range.as_deref().and_then(Range::from_label))
        .unwrap_or(Range::Limited);

    let wanted_device = cli.monitor.as_deref().or(config.monitor.as_deref());
    let (mut monitor_index, selected) =
        monitors::select(&monitors, wanted_device, cli.monitor_index)?;
    let mut monitor = selected.clone();
    println!(
        "monitor: [{}] {} {}x{}",
        monitor_index,
        monitor.device,
        monitor.width(),
        monitor.height()
    );
    if let Some(requested) = wanted_device {
        if !requested.eq_ignore_ascii_case(&monitor.device) {
            println!(
                "note: saved monitor {requested} is gone; using {}",
                monitor.device
            );
        }
    }

    let _mf = MediaFoundation::start()?;
    let mut decoder = Decoder::open()?;
    println!("{}", decoder.describe());

    let (hwnd, _class) = create_window(&monitor, topmost)?;
    let mut presenter = Presenter::new(
        hwnd,
        monitor.width(),
        monitor.height(),
        !cli.no_vsync,
        range,
    )?;
    println!("presenter: {} (range {range:?})", presenter.describe());

    if mode == FullscreenMode::Exclusive {
        let output = monitors::find_output(presenter.factory(), monitor.handle)?;
        presenter.set_exclusive(true, Some(&output))?;
        println!("exclusive fullscreen enabled");
    }

    let hotkeys = Hotkeys::register(hwnd);
    if !hotkeys.quit {
        eprintln!("warning: Ctrl+Alt+Q could not be registered; close the window instead");
    }
    if !hotkeys.monitor {
        eprintln!("warning: Ctrl+Alt+M could not be registered");
    }

    config.monitor = Some(monitor.device.clone());
    config.mode = Some(mode);
    config.topmost = topmost;
    config.range = Some(match range {
        Range::Limited => "limited".to_string(),
        Range::Full => "full".to_string(),
    });
    if let Err(error) = config.save(&path) {
        eprintln!(
            "warning: cannot save settings to {}: {error}",
            path.display()
        );
    }

    println!(
        "playing {} access units at {} fps, {} mode, Ctrl+Alt+Q to quit",
        units.len(),
        cli.fps.max(1),
        mode.as_str()
    );

    let mut player = Player::new(units, cli.fps.max(1));
    let mut stats = Stats::new();
    let mut last_monitor_check = Instant::now();

    loop {
        if !pump_messages()?.running {
            break;
        }
        if SWITCH_REQUESTED.swap(false, Ordering::Relaxed) {
            let next = monitors::next_index(monitors.len(), monitor_index);
            if let Some(target) = monitors.get(next).cloned() {
                println!("switching to monitor [{}] {}", next, target.device);
                present_on_monitor(&mut presenter, &target, mode, topmost)?;
                monitor_index = next;
                monitor = target;
                config.monitor = Some(monitor.device.clone());
                let _ = config.save(&path);
            }
        }
        if last_monitor_check.elapsed() >= Duration::from_secs(1) {
            last_monitor_check = Instant::now();
            let current = monitors::enumerate();
            if !current
                .iter()
                .any(|candidate| candidate.device.eq_ignore_ascii_case(&monitor.device))
            {
                println!(
                    "monitor {} disappeared; stopping instead of presenting into nothing",
                    monitor.device
                );
                break;
            }
        }

        let index = player.current_index();
        let timestamp = player.timestamp_100ns();
        let unit = &player.units()[index];
        let cycle_start = Instant::now();
        decode_and_present(&mut decoder, &mut presenter, &mut stats, unit, timestamp)?;
        stats.record_cycle(cycle_start.elapsed());
        if cli.stats {
            stats.maybe_print();
        }
        player.advance();
        if cli.frames != 0 && stats.frames >= cli.frames {
            println!("frame limit reached");
            break;
        }
        player.sleep_until_schedule();
    }

    println!("{}", stats.summary());
    Ok(())
}

fn decode_and_present(
    decoder: &mut Decoder,
    presenter: &mut Presenter,
    stats: &mut Stats,
    unit: &AccessUnit,
    timestamp_100ns: i64,
) -> Result<()> {
    let accepted = decoder.submit(&unit.data, timestamp_100ns)?;
    if !accepted {
        drain(decoder, presenter, stats)?;
        if !decoder.submit(&unit.data, timestamp_100ns)? {
            bail!("decoder refuses input after draining; the stream or decoder is broken");
        }
    }
    drain(decoder, presenter, stats)
}

fn drain(decoder: &mut Decoder, presenter: &mut Presenter, stats: &mut Stats) -> Result<()> {
    while let Some(frame) = decoder.receive()? {
        let present_start = Instant::now();
        presenter.upload(&frame)?;
        presenter.render()?;
        stats.record_present(present_start.elapsed());
    }
    Ok(())
}

fn present_on_monitor(
    presenter: &mut Presenter,
    monitor: &MonitorInfo,
    mode: FullscreenMode,
    topmost: bool,
) -> Result<()> {
    if mode == FullscreenMode::Exclusive {
        presenter.set_exclusive(false, None)?;
    }
    let insert_after = if topmost { HWND_TOPMOST } else { HWND_TOP };
    // Safety: the window handle kept by the presenter is alive.
    unsafe {
        SetWindowPos(
            presenter.window(),
            Some(insert_after),
            monitor.rect.left,
            monitor.rect.top,
            monitor.width() as i32,
            monitor.height() as i32,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        )
    }
    .ok()
    .context("SetWindowPos")?;
    presenter.resize(monitor.width(), monitor.height())?;
    if mode == FullscreenMode::Exclusive {
        let output = monitors::find_output(presenter.factory(), monitor.handle)?;
        presenter.set_exclusive(true, Some(&output))?;
    }
    Ok(())
}

struct Player<'a> {
    units: &'a [AccessUnit],
    index: usize,
    start: Instant,
    frame_duration: Duration,
}

impl<'a> Player<'a> {
    fn new(units: &'a [AccessUnit], fps: u32) -> Self {
        Self {
            units,
            index: 0,
            start: Instant::now(),
            frame_duration: Duration::from_secs_f64(1.0 / f64::from(fps)),
        }
    }

    fn units(&self) -> &'a [AccessUnit] {
        self.units
    }

    fn current_index(&self) -> usize {
        self.index.min(self.units.len().saturating_sub(1))
    }

    fn advance(&mut self) {
        self.index += 1;
        if self.index >= self.units.len() {
            // Loop so the picture stays on screen for inspection.
            self.index = 0;
            self.start = Instant::now();
        }
    }

    fn timestamp_100ns(&self) -> i64 {
        (self.start.elapsed().as_nanos() as i64) / 100
    }

    fn sleep_until_schedule(&self) {
        let target = self.frame_duration.saturating_mul(self.index as u32);
        let elapsed = self.start.elapsed();
        if target > elapsed {
            std::thread::sleep(target - elapsed);
        }
    }
}

struct Stats {
    frames: u64,
    presented: u64,
    cycle_total: Duration,
    present_total: Duration,
    last_report: Instant,
    frames_at_last_report: u64,
}

impl Stats {
    fn new() -> Self {
        Self {
            frames: 0,
            presented: 0,
            cycle_total: Duration::ZERO,
            present_total: Duration::ZERO,
            last_report: Instant::now(),
            frames_at_last_report: 0,
        }
    }

    fn record_cycle(&mut self, elapsed: Duration) {
        self.frames += 1;
        self.cycle_total += elapsed;
    }

    fn record_present(&mut self, elapsed: Duration) {
        self.presented += 1;
        self.present_total += elapsed;
    }

    fn maybe_print(&mut self) {
        let elapsed = self.last_report.elapsed();
        if elapsed < Duration::from_secs(1) {
            return;
        }
        let frames = self.frames.saturating_sub(self.frames_at_last_report);
        let fps = frames as f64 / elapsed.as_secs_f64();
        println!(
            "fps {fps:5.1}  frames {}  cycle avg {:.2} ms  present avg {:.2} ms",
            self.frames,
            self.average(self.cycle_total, self.frames),
            self.average(self.present_total, self.presented)
        );
        self.last_report = Instant::now();
        self.frames_at_last_report = self.frames;
    }

    fn average(&self, total: Duration, count: u64) -> f64 {
        if count == 0 {
            return 0.0;
        }
        total.as_secs_f64() * 1000.0 / count as f64
    }

    fn summary(&self) -> String {
        format!(
            "summary: {} frames submitted, {} presented, cycle avg {:.2} ms, present avg {:.2} ms",
            self.frames,
            self.presented,
            self.average(self.cycle_total, self.frames),
            self.average(self.present_total, self.presented)
        )
    }
}

struct Hotkeys {
    hwnd: HWND,
    quit: bool,
    monitor: bool,
}

impl Hotkeys {
    fn register(hwnd: HWND) -> Self {
        let modifiers = HOT_KEY_MODIFIERS(MOD_CONTROL.0 | MOD_ALT.0);
        // Safety: registers window-wide hotkeys with ids unique to this window.
        let quit =
            unsafe { RegisterHotKey(Some(hwnd), HOTKEY_QUIT, modifiers, u32::from(b'Q')) }.is_ok();
        // Safety: same contract.
        let monitor =
            unsafe { RegisterHotKey(Some(hwnd), HOTKEY_MONITOR, modifiers, u32::from(b'M')) }
                .is_ok();
        Self {
            hwnd,
            quit,
            monitor,
        }
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        // Safety: unregisters only the ids this process registered.
        unsafe {
            UnregisterHotKey(Some(self.hwnd), HOTKEY_QUIT).ok();
            UnregisterHotKey(Some(self.hwnd), HOTKEY_MONITOR).ok();
        }
    }
}

struct PumpResult {
    running: bool,
}

fn pump_messages() -> Result<PumpResult> {
    let mut message = MSG::default();
    // Safety: standard message pump; the message structure is valid.
    while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
        if message.message == WM_HOTKEY {
            match message.wParam.0 as i32 {
                HOTKEY_QUIT => {
                    println!("exit requested (Ctrl+Alt+Q)");
                    return Ok(PumpResult { running: false });
                }
                HOTKEY_MONITOR => SWITCH_REQUESTED.store(true, Ordering::Relaxed),
                _ => {}
            }
            continue;
        }
        if message.message == WM_DESTROY {
            return Ok(PumpResult { running: false });
        }
        // Safety: standard dispatch for all other messages.
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(PumpResult { running: true })
}

fn create_window(monitor: &MonitorInfo, topmost: bool) -> Result<(HWND, WindowClass)> {
    // Safety: returns the module handle of this executable.
    let instance = unsafe { GetModuleHandleW(None) }.context("GetModuleHandleW")?;
    let class_name = w!("SecondScreenClientWindow");
    let window_class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: HINSTANCE(instance.0),
        lpszClassName: class_name,
        ..Default::default()
    };
    // Safety: the class description is valid for the duration of the call.
    let atom = unsafe { RegisterClassW(&window_class) };
    if atom == 0 {
        bail!(
            "RegisterClassW failed: {}",
            windows::core::Error::from_thread()
        );
    }

    // Safety: the class is registered; the title and class strings are static.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class_name,
            w!("second-screen"),
            WS_POPUP | WS_VISIBLE,
            monitor.rect.left,
            monitor.rect.top,
            monitor.width() as i32,
            monitor.height() as i32,
            None,
            None,
            Some(HINSTANCE(instance.0)),
            None,
        )
    }
    .context("CreateWindowExW")?;
    if hwnd.0.is_null() {
        bail!("CreateWindowExW returned a null window");
    }
    // Safety: the window is alive; the return value says whether it was
    // previously visible, which does not matter here.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
    }
    let insert_after = if topmost { HWND_TOPMOST } else { HWND_TOP };
    // Safety: the window is alive; sizes come from the monitor rectangle.
    unsafe {
        SetWindowPos(
            hwnd,
            Some(insert_after),
            monitor.rect.left,
            monitor.rect.top,
            monitor.width() as i32,
            monitor.height() as i32,
            SWP_SHOWWINDOW | SWP_NOACTIVATE,
        )
    }
    .ok()
    .context("SetWindowPos(initial)")?;
    Ok((hwnd, WindowClass { _atom: atom }))
}

/// Keeps the window class registered for the lifetime of the process.
struct WindowClass {
    _atom: u16,
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_CLOSE => {
            // Safety: destroying our own window; the pump then sees WM_DESTROY.
            unsafe { DestroyWindow(hwnd).ok() };
            LRESULT(0)
        }
        WM_DESTROY => {
            // Safety: ends the message loop.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => {
            // Safety: default processing for everything else.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
    }
}
