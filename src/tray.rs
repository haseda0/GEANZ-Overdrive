use crate::config::OverdriveConfig;
use crate::guardian::{enumerate_processes, probe_foreground_window, ProcessGuardian};
use crate::ipc::{run_pipe_server_loop, DaemonCommand, DaemonSnapshot, PipeRequest};
use crate::system_ops::{
    app_data_dir, clean_safe_caches_and_flush_dns, current_display_resolution,
    default_gta5_settings_path, disable_startup_entry, ensure_high_perf_gpu_preference,
    is_display_768p_turbo, is_magpie_installed, is_ui_snap_enabled, launch_magpie_fsr,
    list_hkcu_run_entries, load_startup_backup, optimize_gta5_settings_xml, restore_startup_entry,
    scale_foreground_for_fsr, set_display_768p_turbo, set_instant_ui_snap,
};
use crate::telemetry::{
    probe_intel_gpu_driver, sample_cpu_frequency, sample_memory, sample_power, sample_storage,
    to_wide_null, CpuLoadSampler, GpuDriverInfo, TelemetrySnapshot,
};
use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Console::SetConsoleCtrlHandler;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::ProcessStatus::{
    EmptyWorkingSet, GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
};
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, SetPriorityClass, NORMAL_PRIORITY_CLASS,
};
use windows::Win32::UI::Accessibility::{
    SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_WARNING, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, KillTimer, LoadCursorW, LoadIconW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SetForegroundWindow, SetTimer, TrackPopupMenu,
    TranslateMessage, HICON, IDC_ARROW, IDI_APPLICATION, MF_CHECKED, MF_SEPARATOR, MF_STRING,
    MF_UNCHECKED, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_ENDSESSION, WM_HOTKEY, WM_LBUTTONDBLCLK,
    WM_QUERYENDSESSION, WM_RBUTTONUP, WM_TIMER, WM_USER, WNDCLASSEXW,
};

const WM_TRAYICON: u32 = WM_USER + 1;
const WM_FG_CHANGED: u32 = WM_USER + 2;
const TRAY_ICON_ID: u32 = 1;
const TIMER_POLL_ID: usize = 1;

const EVENT_SYSTEM_FOREGROUND: u32 = 0x0003;
const WINEVENT_OUTOFCONTEXT: u32 = 0x0000;
const WINEVENT_SKIPOWNPROCESS: u32 = 0x0002;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const HOTKEY_TOGGLE_OVERDRIVE: i32 = 1;
const HOTKEY_BOOST_FOREGROUND: i32 = 2;
const HOTKEY_SCALE_FSR: i32 = 3;

const IDM_OPEN_HUD: usize = 1001;
const IDM_FORCE_OVERDRIVE: usize = 1002;
const IDM_RELEASE_STANDBY: usize = 1003;
const IDM_WHITELIST_FG: usize = 1004;
const IDM_CLEANUP: usize = 1005;
const IDM_TOGGLE_AUTO: usize = 1006;
const IDM_EXIT: usize = 1007;
const IDM_RELIEF_RAM: usize = 1008;
const IDM_LAUNCH_MAGPIE: usize = 1009;
const IDM_DISPLAY_768P: usize = 1010;
const IDM_SCALE_720P_FSR: usize = 1011;
const IDM_TOGGLE_AUTO_768P: usize = 1012;

struct DaemonContext {
    hwnd: HWND,
    config: OverdriveConfig,
    config_path: PathBuf,
    gpu_backup_path: PathBuf,
    startup_backup_path: PathBuf,
    guardian: ProcessGuardian,
    cpu_sampler: CpuLoadSampler,
    gpu_info: GpuDriverInfo,
    pipe_rx: Receiver<PipeRequest>,
    last_action_msg: Option<String>,
    last_relief_trimmed: usize,
    auto_768p_engaged: bool,
    warned_battery_in_session: bool,
    last_tooltip: String,
    gta5_path: Option<PathBuf>,
}

thread_local! {
    static HOOK_HWND: RefCell<isize> = const { RefCell::new(0) };
    static DAEMON_CTX: RefCell<Option<DaemonContext>> = const { RefCell::new(None) };
}

pub fn run_daemon() -> anyhow::Result<()> {
    let mutex_name = to_wide_null("Local\\GEANZOverdriveDaemonMutex");
    let mutex = unsafe { CreateMutexW(None, true, PCWSTR(mutex_name.as_ptr())) }?;
    let already_exists =
        windows::core::Error::from_win32().code() == ERROR_ALREADY_EXISTS.into();
    if already_exists {
        unsafe {
            let _ = CloseHandle(mutex);
        }
        return Ok(());
    }

    unsafe {
        let _ = SetConsoleCtrlHandler(Some(console_ctrl_handler), true);
        // Task Scheduler launches user tasks at BelowNormal by default; restore Normal so hooks never lag
        let _ = SetPriorityClass(GetCurrentProcess(), NORMAL_PRIORITY_CLASS);
    }

    let data_dir = app_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let config_path = data_dir.join("config.json");
    let journal_path = data_dir.join("active_session.json");
    let gpu_backup_path = data_dir.join("gpu_prefs_backup.json");
    let startup_backup_path = data_dir.join("startup_backup.json");

    let config = OverdriveConfig::load_or_default(&config_path);
    let _ = config.save_atomic(&config_path);
    if config.auto_launch_magpie
        && is_magpie_installed()
        && !enumerate_processes().iter().any(|p| p.stem == "magpie")
    {
        let _ = launch_magpie_fsr();
    }
    let mut guardian = ProcessGuardian::new(journal_path);
    let mut cpu_sampler = CpuLoadSampler::default();
    let _ = cpu_sampler.sample_load_pct();
    let _ = cpu_sampler.sample_perf_pct();
    let gpu_info = probe_intel_gpu_driver();
    let gta5_path = default_gta5_settings_path();

    let (tx, rx) = mpsc::channel::<PipeRequest>();
    std::thread::Builder::new()
        .name("geanz-overdrive-pipe".to_string())
        .spawn(move || run_pipe_server_loop(tx))?;

    let hinstance = unsafe { GetModuleHandleW(None)? };
    let class_name = to_wide_null("GEANZOverdriveTrayWindowClass");
    let wnd_title = to_wide_null("GEANZ Overdrive Daemon");

    let icon = unsafe { LoadIconW(None, IDI_APPLICATION)? };
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW)? };

    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(tray_wnd_proc),
        hInstance: hinstance.into(),
        hIcon: icon,
        hCursor: cursor,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..unsafe { zeroed() }
    };
    unsafe {
        RegisterClassExW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(wnd_title.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        )?
    };

    HOOK_HWND.with(|h| *h.borrow_mut() = hwnd.0 as isize);

    let mem = sample_memory();
    let mut gpu_cb = |exe_path: &str| {
        ensure_high_perf_gpu_preference(exe_path, &gpu_backup_path);
    };
    let mut config_mut = config;
    let init_stats = guardian.tick(&mut config_mut, mem.used_mb, &mut gpu_cb);

    let ctx = DaemonContext {
        hwnd,
        config: config_mut,
        config_path,
        gpu_backup_path,
        startup_backup_path,
        guardian,
        cpu_sampler,
        gpu_info,
        pipe_rx: rx,
        last_action_msg: Some("GEANZ Overdrive v1.5 Auto-Pilot active in tray.".to_string()),
        last_relief_trimmed: 0,
        auto_768p_engaged: false,
        warned_battery_in_session: false,
        last_tooltip: format!("GEANZ Overdrive - {}", init_stats.phase),
        gta5_path,
    };

    DAEMON_CTX.with(|cell| {
        *cell.borrow_mut() = Some(ctx);
    });

    add_tray_icon(hwnd, icon, "GEANZ Overdrive - Standby (Ctrl+Alt+O)");

    let hook: HWINEVENTHOOK = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(win_event_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        )
    };

    unsafe {
        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_TOGGLE_OVERDRIVE,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            0x4F, // 'O'
        );
        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_BOOST_FOREGROUND,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            0x47, // 'G'
        );
        let _ = RegisterHotKey(
            hwnd,
            HOTKEY_SCALE_FSR,
            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            0x53, // 'S'
        );
        SetTimer(hwnd, TIMER_POLL_ID, 400, None);
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, TIMER_POLL_ID);
        let _ = UnregisterHotKey(hwnd, HOTKEY_TOGGLE_OVERDRIVE);
        let _ = UnregisterHotKey(hwnd, HOTKEY_BOOST_FOREGROUND);
        let _ = UnregisterHotKey(hwnd, HOTKEY_SCALE_FSR);
        if !hook.0.is_null() {
            let _ = UnhookWinEvent(hook);
        }
        remove_tray_icon(hwnd);
        let _ = CloseHandle(mutex);
    }

    if is_display_768p_turbo() {
        let _ = set_display_768p_turbo(false);
    }
    DAEMON_CTX.with(|cell| {
        if let Some(mut c) = cell.borrow_mut().take() {
            c.guardian.release_overdrive();
        }
    });

    Ok(())
}

unsafe extern "system" fn console_ctrl_handler(_ctrl_type: u32) -> windows::Win32::Foundation::BOOL {
    HOOK_HWND.with(|h| {
        let raw = *h.borrow();
        if raw != 0 {
            let _ = PostMessageW(HWND(raw as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    });
    true.into()
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    _hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    HOOK_HWND.with(|h| {
        let raw = *h.borrow();
        if raw != 0 {
            let _ = PostMessageW(
                HWND(raw as *mut _),
                WM_FG_CHANGED,
                WPARAM(0),
                LPARAM(0),
            );
        }
    });
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER | WM_FG_CHANGED => {
            process_daemon_cycle(msg == WM_TIMER);
            LRESULT(0)
        }
        WM_HOTKEY => {
            let id = wparam.0 as i32;
            if id == HOTKEY_TOGGLE_OVERDRIVE {
                handle_hotkey_toggle();
            } else if id == HOTKEY_BOOST_FOREGROUND {
                handle_hotkey_boost_fg();
            } else if id == HOTKEY_SCALE_FSR {
                DAEMON_CTX.with(|c| {
                    if let Some(ctx) = c.borrow_mut().as_mut() {
                        let snap = execute_daemon_command(ctx, DaemonCommand::ScaleForegroundForFsr(720));
                        if let Some(msg) = snap.last_action_message {
                            show_tray_balloon(hwnd, "GEANZ 720p + Magpie FSR", &msg);
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_TRAYICON => {
            let ev = lparam.0 as u32;
            if ev == WM_RBUTTONUP {
                show_tray_menu(hwnd);
            } else if ev == WM_LBUTTONDBLCLK {
                launch_hud_detached();
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd_id = wparam.0 & 0xFFFF;
            handle_tray_command(hwnd, cmd_id);
            LRESULT(0)
        }
        WM_QUERYENDSESSION | WM_ENDSESSION | WM_CLOSE => {
            if is_display_768p_turbo() {
                let _ = set_display_768p_turbo(false);
            }
            DAEMON_CTX.with(|cell| {
                if let Some(ref mut ctx) = *cell.borrow_mut() {
                    ctx.guardian.release_overdrive();
                }
            });
            let _ = DestroyWindow(hwnd);
            LRESULT(1)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn process_daemon_cycle(run_tick: bool) {
    let mut should_quit = false;
    DAEMON_CTX.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(ctx) = borrow.as_mut() else {
            return;
        };

        // Drain IPC commands immediately on every cycle
        while let Ok(req) = ctx.pipe_rx.try_recv() {
            let is_shutdown = matches!(req.command, DaemonCommand::ShutdownDaemon);
            let snap = execute_daemon_command(ctx, req.command);
            let _ = req.reply_tx.send(snap);
            if is_shutdown {
                should_quit = true;
            }
        }
        if should_quit {
            ctx.guardian.release_overdrive();
            return;
        }

        if !run_tick {
            // Instant reaction from SetWinEventHook foreground change
            let mem = sample_memory();
            let gpu_bak = ctx.gpu_backup_path.clone();
            let mut gpu_cb = |exe: &str| ensure_high_perf_gpu_preference(exe, &gpu_bak);
            let stats = ctx.guardian.tick(&mut ctx.config, mem.used_mb, &mut gpu_cb);
            sync_autopilot_display(ctx, &stats.phase);
        } else {
            let mem = sample_memory();
            let gpu_bak = ctx.gpu_backup_path.clone();
            let mut gpu_cb = |exe: &str| ensure_high_perf_gpu_preference(exe, &gpu_bak);
            let stats = ctx.guardian.tick(&mut ctx.config, mem.used_mb, &mut gpu_cb);
            sync_autopilot_display(ctx, &stats.phase);

            if stats.phase == "Standby" {
                ctx.warned_battery_in_session = false;
            } else if !ctx.warned_battery_in_session {
                let pwr = sample_power();
                if !pwr.on_ac {
                    ctx.warned_battery_in_session = true;
                    show_tray_balloon(
                        ctx.hwnd,
                        "GEANZ Overdrive — Battery Mode",
                        "Laptop sedang di baterai! Colok charger agar Turbo Boost & Intel UHD tidak tertahan.",
                    );
                }
            }

            let tip = match stats.active_game {
                Some(ref g) if stats.phase != "Standby" => {
                    format!(
                        "GEANZ Overdrive — GAME BOOST: {} ({:.2}ms)",
                        g,
                        stats.timer_engaged_ms.unwrap_or(0.5)
                    )
                }
                _ if ctx.config.desktop_flow_enabled => {
                    format!(
                        "GEANZ Overdrive — Desktop Flow ({})",
                        stats.desktop_fg_app.as_deref().unwrap_or("active")
                    )
                }
                _ => "GEANZ Overdrive — Standby (Auto-Detect ON)".to_string(),
            };
            if tip != ctx.last_tooltip {
                ctx.last_tooltip = tip.clone();
                update_tray_tooltip(ctx.hwnd, &tip);
            }
        }
    });

    if should_quit {
        HOOK_HWND.with(|h| {
            let raw = *h.borrow();
            if raw != 0 {
                unsafe {
                    let _ = PostMessageW(HWND(raw as *mut _), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
        });
    }
}

fn handle_hotkey_toggle() {
    DAEMON_CTX.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(ctx) = borrow.as_mut() else {
            return;
        };
        let stats = ctx.guardian.snapshot_stats();
        if stats.phase == "Standby" {
            let mem = sample_memory();
            let gpu_bak = ctx.gpu_backup_path.clone();
            let mut gpu_cb = |exe: &str| ensure_high_perf_gpu_preference(exe, &gpu_bak);
            ctx.guardian
                .force_overdrive_now(&ctx.config, mem.used_mb, &mut gpu_cb);
            ctx.last_action_msg = Some("Force Overdrive engaged via Ctrl+Alt+O".to_string());
            show_tray_balloon(
                ctx.hwnd,
                "GEANZ Overdrive ACTIVE",
                "Mode Gaming dipaksa aktif (0.5ms Timer + Priority Boost + Arena Isolation).",
            );
        } else {
            ctx.guardian.release_overdrive();
            ctx.last_action_msg = Some("Released to Standby via Ctrl+Alt+O".to_string());
            show_tray_balloon(
                ctx.hwnd,
                "GEANZ Overdrive Standby",
                "Mode normal dipulihkan & semua proses background di-resume.",
            );
        }
    });
}

fn handle_hotkey_boost_fg() {
    DAEMON_CTX.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(ctx) = borrow.as_mut() else {
            return;
        };
        let mem = sample_memory();
        let gpu_bak = ctx.gpu_backup_path.clone();
        let mut gpu_cb = |exe: &str| ensure_high_perf_gpu_preference(exe, &gpu_bak);
        if let Some(exe) = ctx.guardian.boost_and_whitelist_foreground(
            &mut ctx.config,
            &ctx.config_path,
            mem.used_mb,
            &mut gpu_cb,
        ) {
            ctx.last_action_msg = Some(format!("Boosted & remembered {exe}"));
            show_tray_balloon(
                ctx.hwnd,
                "Game Ditambahkan & Di-Boost",
                &format!("{exe} otomatis masuk whitelist + GpuPreference=2."),
            );
        }
    });
}

fn execute_daemon_command(ctx: &mut DaemonContext, cmd: DaemonCommand) -> DaemonSnapshot {
    let mem = sample_memory();
    let gpu_bak = ctx.gpu_backup_path.clone();
    let mut gpu_cb = |exe: &str| ensure_high_perf_gpu_preference(exe, &gpu_bak);

    match cmd {
        DaemonCommand::GetSnapshot => {}
        DaemonCommand::ForceOverdrive => {
            ctx.guardian
                .force_overdrive_now(&ctx.config, mem.used_mb, &mut gpu_cb);
            ctx.last_action_msg = Some("Focus Lock / Overdrive forced ON (0.5ms + Core Isolation).".to_string());
        }
        DaemonCommand::ReleaseOverdrive => {
            ctx.guardian.release_overdrive();
            ctx.last_action_msg = Some("Returned cleanly to Desktop Flow / Standby.".to_string());
        }
        DaemonCommand::ToggleDesktopFlow(v) => {
            ctx.config.desktop_flow_enabled = v;
            if !v {
                ctx.guardian.release_desktop_flow();
            }
            let _ = ctx.config.save_atomic(&ctx.config_path);
            ctx.last_action_msg = Some(format!("Desktop Flow set to {v}"));
        }
        DaemonCommand::ToggleAutoDetect(v) => {
            ctx.config.auto_detect_enabled = v;
            let _ = ctx.config.save_atomic(&ctx.config_path);
            ctx.last_action_msg = Some(format!("Auto-Detect set to {v}"));
        }
        DaemonCommand::ToggleAutoSuspend(v) => {
            ctx.config.auto_suspend_enabled = v;
            let _ = ctx.config.save_atomic(&ctx.config_path);
            ctx.last_action_msg = Some(format!("Auto-Suspend Arena set to {v}"));
        }
        DaemonCommand::ToggleSuspendBrowsers(v) => {
            ctx.config.auto_suspend_idle_browsers = v;
            let _ = ctx.config.save_atomic(&ctx.config_path);
            ctx.last_action_msg = Some(format!("Suspend Idle Browsers set to {v}"));
        }
        DaemonCommand::ToggleUnknownFullscreen(v) => {
            ctx.config.auto_boost_unknown_fullscreen = v;
            let _ = ctx.config.save_atomic(&ctx.config_path);
            ctx.last_action_msg = Some(format!("Auto-Boost Unknown Fullscreen set to {v}"));
        }
        DaemonCommand::ToggleInstantUiSnap(v) => {
            let bak = app_data_dir().join("ui_snap_backup.json");
            match set_instant_ui_snap(v, &bak) {
                Ok(()) => {
                    ctx.last_action_msg = Some(format!(
                        "Instant Window Snap (MinAnimate={}) {}",
                        if v { "0" } else { "1" },
                        if v { "ON" } else { "OFF" }
                    ));
                }
                Err(e) => ctx.last_action_msg = Some(format!("UI Snap error: {e}")),
            }
        }
        DaemonCommand::AddCustomGame(name) => {
            if ctx.config.add_custom_game(&name) {
                let _ = ctx.config.save_atomic(&ctx.config_path);
                ctx.last_action_msg = Some(format!("Added custom game: {name}"));
            } else {
                ctx.last_action_msg = Some(format!("Ignored invalid/already-listed name: {name}"));
            }
        }
        DaemonCommand::BoostAndWhitelistForeground => {
            if let Some(exe) = ctx.guardian.boost_and_whitelist_foreground(
                &mut ctx.config,
                &ctx.config_path,
                mem.used_mb,
                &mut gpu_cb,
            ) {
                ctx.last_action_msg = Some(format!("Boosted & whitelisted {exe}"));
            } else {
                ctx.last_action_msg = Some("No non-critical foreground app to whitelist.".to_string());
            }
        }
        DaemonCommand::DisableStartupItem(name) => {
            match disable_startup_entry(&name, &ctx.startup_backup_path) {
                Ok(true) => ctx.last_action_msg = Some(format!("Disabled startup '{name}' (backed up)")),
                Ok(false) => ctx.last_action_msg = Some(format!("Cannot disable '{name}'")),
                Err(e) => ctx.last_action_msg = Some(format!("Startup toggle error: {e}")),
            }
        }
        DaemonCommand::RestoreStartupItem(name) => {
            match restore_startup_entry(&name, &ctx.startup_backup_path) {
                Ok(true) => ctx.last_action_msg = Some(format!("Restored startup '{name}'")),
                Ok(false) => ctx.last_action_msg = Some(format!("No backup found for '{name}'")),
                Err(e) => ctx.last_action_msg = Some(format!("Restore error: {e}")),
            }
        }
        DaemonCommand::CleanSafeCaches => {
            let sum = clean_safe_caches_and_flush_dns();
            ctx.last_action_msg = Some(format!(
                "Cleaned {} files ({:.1} MB), DNS flushed={}",
                sum.files_removed, sum.mb_freed, sum.dns_flushed
            ));
        }
        DaemonCommand::ReliefMemoryNow => {
            let before = mem.used_mb;
            let trimmed = ctx.guardian.relief_memory_now(&ctx.config);
            ctx.last_relief_trimmed = trimmed;
            let after = sample_memory().used_mb;
            let freed_mb = before.saturating_sub(after);
            ctx.last_action_msg = Some(format!(
                "RAM Trim: {trimmed} bg procs trimmed ({before} -> {after} MB, -{freed_mb} MB Flex headroom)"
            ));
        }
        DaemonCommand::LaunchMagpieFsr => {
            let magpie_up = enumerate_processes().iter().any(|p| p.stem == "magpie");
            if !is_magpie_installed() {
                ctx.last_action_msg = Some("Magpie FSR executable not found in LocalAppData.".to_string());
            } else if magpie_up {
                ctx.last_action_msg = Some(
                    "Magpie FSR already running in tray — press Win+Shift+A on a 540p/720p window!"
                        .to_string(),
                );
            } else {
                match launch_magpie_fsr() {
                    Ok(true) => {
                        ctx.last_action_msg = Some(
                            "Started Magpie 0.13 FSR (0s delay) — focus window & press Win+Shift+A!"
                                .to_string(),
                        );
                    }
                    Ok(false) => {
                        ctx.last_action_msg = Some("Magpie FSR not found.".to_string());
                    }
                    Err(e) => ctx.last_action_msg = Some(format!("Magpie launch error: {e}")),
                }
            }
        }
        DaemonCommand::ToggleDisplay768p(enable) => {
            ctx.auto_768p_engaged = false;
            match set_display_768p_turbo(enable) {
                Ok((dw, dh)) => {
                    ctx.last_action_msg = Some(format!(
                        "Display switched cleanly to {dw}x{dh} ({})",
                        if enable {
                            "768p TURBO: 50% GPU Pixel Load"
                        } else {
                            "Native 1080p"
                        }
                    ));
                }
                Err(e) => ctx.last_action_msg = Some(format!("Display switch error: {e}")),
            }
        }
        DaemonCommand::ToggleAutoDisplay768p(v) => {
            ctx.config.auto_display_768p_on_game = v;
            if !v && ctx.auto_768p_engaged {
                let _ = set_display_768p_turbo(false);
                ctx.auto_768p_engaged = false;
            }
            let _ = ctx.config.save_atomic(&ctx.config_path);
            ctx.last_action_msg = Some(format!(
                "Auto-Pilot 768p on Game {}",
                if v { "ON (Zero-Touch)" } else { "OFF" }
            ));
        }
        DaemonCommand::ScaleForegroundForFsr(target_h) => {
            let magpie_up = enumerate_processes().iter().any(|p| p.stem == "magpie");
            match scale_foreground_for_fsr(target_h, magpie_up) {
                Ok(msg) => ctx.last_action_msg = Some(msg),
                Err(e) => ctx.last_action_msg = Some(format!("720p+FSR note: {e}")),
            }
        }
        DaemonCommand::OptimizeGta5Preset => {
            if let Some(ref path) = ctx.gta5_path {
                match optimize_gta5_settings_xml(path) {
                    Ok(true) => {
                        ctx.last_action_msg =
                            Some("Applied Intel UHD G1 preset to GTA V settings.xml (.geanz.bak saved)".to_string())
                    }
                    Ok(false) => ctx.last_action_msg = Some("GTA V settings.xml not found on disk.".to_string()),
                    Err(e) => ctx.last_action_msg = Some(format!("GTA V patch error: {e}")),
                }
            }
        }
        DaemonCommand::ShutdownDaemon => {
            if is_display_768p_turbo() {
                let _ = set_display_768p_turbo(false);
            }
            ctx.guardian.release_overdrive();
            ctx.last_action_msg = Some("Daemon shutting down safely.".to_string());
        }
    }

    build_snapshot(ctx)
}

fn build_snapshot(ctx: &mut DaemonContext) -> DaemonSnapshot {
    let load = ctx.cpu_sampler.sample_load_pct();
    let perf = ctx.cpu_sampler.sample_perf_pct();
    let cpu = sample_cpu_frequency(load, Some(perf));
    let mem = sample_memory();
    let power = sample_power();
    let storage = sample_storage();
    let timer_res_ms = ctx
        .guardian
        .timer
        .query_snapshot()
        .map(|s| s.current_ms())
        .unwrap_or(15.625);

    if ctx.guardian.snapshot_stats().phase == "Standby" {
        unsafe {
            let _ = EmptyWorkingSet(GetCurrentProcess());
        }
    }

    let telemetry = TelemetrySnapshot {
        cpu,
        memory: mem,
        power,
        storage,
        gpu: ctx.gpu_info.clone(),
        timer_res_ms,
    };

    let stats = ctx.guardian.snapshot_stats();
    let startup_entries = list_hkcu_run_entries();
    let startup_disabled_backup: Vec<String> = load_startup_backup(&ctx.startup_backup_path)
        .disabled_entries
        .into_keys()
        .collect();
    let gta5_settings_found = ctx
        .gta5_path
        .as_ref()
        .map(|p| p.exists())
        .unwrap_or(false);
    let magpie_installed = is_magpie_installed();
    let magpie_running = enumerate_processes().iter().any(|p| p.stem == "magpie");
    let (display_width, display_height) = current_display_resolution();
    let display_768p_turbo = display_width <= 1366 && display_height <= 768;
    let restrained_browsers = ctx.guardian.restrained_browsers_count();

    DaemonSnapshot {
        telemetry,
        phase: stats.phase,
        active_game: stats.active_game,
        desktop_fg_app: stats.desktop_fg_app,
        desktop_bloat_count: stats.desktop_bloat_count,
        desktop_boosts: stats.desktop_boosts,
        unknown_fullscreen_candidate: stats.unknown_fullscreen_candidate,
        throttled_count: stats.throttled_count,
        suspended_count: stats.suspended_count,
        timer_engaged_ms: stats.timer_engaged_ms,
        total_boosts: stats.total_boosts,
        total_ram_relief_passes: stats.total_ram_relief_passes,
        config: ctx.config.clone(),
        startup_entries,
        startup_disabled_backup,
        gta5_settings_found,
        ui_snap_enabled: is_ui_snap_enabled(),
        magpie_installed,
        magpie_running,
        last_relief_trimmed: ctx.last_relief_trimmed,
        display_width,
        display_height,
        display_768p_turbo,
        restrained_browsers,
        last_action_message: ctx.last_action_msg.clone(),
        daemon_ram_mb: current_process_ram_mb(),
    }
}

fn current_process_ram_mb() -> f64 {
    let mut pmc = PROCESS_MEMORY_COUNTERS {
        cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
        ..Default::default()
    };
    let ok = unsafe {
        GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb).is_ok()
    };
    if ok {
        ((pmc.WorkingSetSize as f64 / (1024.0 * 1024.0)) * 10.0).round() / 10.0
    } else {
        0.0
    }
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let auto_on = DAEMON_CTX.with(|c| {
        c.borrow()
            .as_ref()
            .map(|ctx| ctx.config.auto_detect_enabled)
            .unwrap_or(true)
    });
    let auto_768p_on = DAEMON_CTX.with(|c| {
        c.borrow()
            .as_ref()
            .map(|ctx| ctx.config.auto_display_768p_on_game)
            .unwrap_or(true)
    });

    let open_w = to_wide_null("Open Telemetry Cockpit (HUD)");
    let force_w = to_wide_null("Force Overdrive Now (Ctrl+Alt+O)");
    let release_w = to_wide_null("Release to Standby");
    let fg_w = to_wide_null("Boost & Remember Active App (Ctrl+Alt+G)");
    let relief_w = to_wide_null("Trim RAM Now (<8GB Dual-Ch)");
    let fsr_w = to_wide_null("Launch Magpie FSR Upscaler (Win+Shift+A)");
    let scale_720_w = to_wide_null("Auto Resize 720p + Magpie FSR (Ctrl+Alt+S)");
    let turbo_768_w = to_wide_null(if is_display_768p_turbo() {
        "Restore Display 1920x1080"
    } else {
        "Display 1366x768 Turbo (50% GPU Load)"
    });
    let clean_w = to_wide_null("Quick Clean Temp + Flush DNS");
    let auto_w = to_wide_null("Auto-Detect Games");
    let exit_w = to_wide_null("Restore All & Exit");

    let _ = AppendMenuW(menu, MF_STRING, IDM_OPEN_HUD, PCWSTR(open_w.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, IDM_FORCE_OVERDRIVE, PCWSTR(force_w.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, IDM_RELEASE_STANDBY, PCWSTR(release_w.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, IDM_WHITELIST_FG, PCWSTR(fg_w.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, IDM_RELIEF_RAM, PCWSTR(relief_w.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, IDM_LAUNCH_MAGPIE, PCWSTR(fsr_w.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, IDM_SCALE_720P_FSR, PCWSTR(scale_720_w.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, IDM_DISPLAY_768P, PCWSTR(turbo_768_w.as_ptr()));
    let _ = AppendMenuW(menu, MF_STRING, IDM_CLEANUP, PCWSTR(clean_w.as_ptr()));
    let auto_flags = MF_STRING | if auto_on { MF_CHECKED } else { MF_UNCHECKED };
    let auto_768p_w = to_wide_null("Auto-Pilot 768p Turbo on Game");
    let auto_768p_flags = MF_STRING | if auto_768p_on { MF_CHECKED } else { MF_UNCHECKED };
    let _ = AppendMenuW(menu, auto_flags, IDM_TOGGLE_AUTO, PCWSTR(auto_w.as_ptr()));
    let _ = AppendMenuW(menu, auto_768p_flags, IDM_TOGGLE_AUTO_768P, PCWSTR(auto_768p_w.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, IDM_EXIT, PCWSTR(exit_w.as_ptr()));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        menu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
}

unsafe fn handle_tray_command(hwnd: HWND, cmd_id: usize) {
    match cmd_id {
        IDM_OPEN_HUD => launch_hud_detached(),
        IDM_FORCE_OVERDRIVE => DAEMON_CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                let _ = execute_daemon_command(ctx, DaemonCommand::ForceOverdrive);
            }
        }),
        IDM_RELEASE_STANDBY => DAEMON_CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                let _ = execute_daemon_command(ctx, DaemonCommand::ReleaseOverdrive);
            }
        }),
        IDM_WHITELIST_FG => handle_hotkey_boost_fg(),
        IDM_RELIEF_RAM => DAEMON_CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                let snap = execute_daemon_command(ctx, DaemonCommand::ReliefMemoryNow);
                if let Some(msg) = snap.last_action_message {
                    show_tray_balloon(hwnd, "Flex-Mode RAM Relief", &msg);
                }
            }
        }),
        IDM_LAUNCH_MAGPIE => DAEMON_CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                let snap = execute_daemon_command(ctx, DaemonCommand::LaunchMagpieFsr);
                if let Some(msg) = snap.last_action_message {
                    show_tray_balloon(hwnd, "Magpie FSR Upscaler", &msg);
                }
            }
        }),
        IDM_SCALE_720P_FSR => DAEMON_CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                let snap = execute_daemon_command(ctx, DaemonCommand::ScaleForegroundForFsr(720));
                if let Some(msg) = snap.last_action_message {
                    show_tray_balloon(hwnd, "GEANZ 720p + FSR", &msg);
                }
            }
        }),
        IDM_DISPLAY_768P => DAEMON_CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                let next = !is_display_768p_turbo();
                let snap = execute_daemon_command(ctx, DaemonCommand::ToggleDisplay768p(next));
                if let Some(msg) = snap.last_action_message {
                    show_tray_balloon(hwnd, "Display Hardware Turbo", &msg);
                }
            }
        }),
        IDM_CLEANUP => DAEMON_CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                let snap = execute_daemon_command(ctx, DaemonCommand::CleanSafeCaches);
                if let Some(msg) = snap.last_action_message {
                    show_tray_balloon(hwnd, "Safe Cache Cleanup", &msg);
                }
            }
        }),
        IDM_TOGGLE_AUTO => DAEMON_CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                let next = !ctx.config.auto_detect_enabled;
                let _ = execute_daemon_command(ctx, DaemonCommand::ToggleAutoDetect(next));
            }
        }),
        IDM_TOGGLE_AUTO_768P => DAEMON_CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                let next = !ctx.config.auto_display_768p_on_game;
                let _ = execute_daemon_command(ctx, DaemonCommand::ToggleAutoDisplay768p(next));
            }
        }),
        IDM_EXIT => {
            let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        _ => {}
    }
}

pub fn launch_hud_detached() {
    if let Ok(exe) = std::env::current_exe() {
        let _ = Command::new(exe)
            .arg("--hud")
            .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
            .spawn();
    }
}

fn copy_wide_fixed<const N: usize>(src: &str, dst: &mut [u16; N]) {
    dst.fill(0);
    for (i, ch) in src.encode_utf16().take(N.saturating_sub(1)).enumerate() {
        dst[i] = ch;
    }
}

fn add_tray_icon(hwnd: HWND, icon: HICON, tip: &str) {
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAYICON;
    nid.hIcon = icon;
    copy_wide_fixed(tip, &mut nid.szTip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

fn update_tray_tooltip(hwnd: HWND, tip: &str) {
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_TIP;
    copy_wide_fixed(tip, &mut nid.szTip);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn show_tray_balloon(hwnd: HWND, title: &str, body: &str) {
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_INFO;
    nid.dwInfoFlags = NIIF_WARNING;
    copy_wide_fixed(title, &mut nid.szInfoTitle);
    copy_wide_fixed(body, &mut nid.szInfo);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn remove_tray_icon(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = unsafe { zeroed() };
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

pub fn next_auto_display_transition(
    auto_enabled: bool,
    phase: &str,
    auto_engaged: bool,
    currently_768p: bool,
) -> Option<bool> {
    let want_auto = auto_enabled && phase == "OverdriveActive";
    if want_auto && !auto_engaged && !currently_768p {
        Some(true)
    } else if !want_auto && auto_engaged {
        Some(false)
    } else {
        None
    }
}

fn sync_autopilot_display(ctx: &mut DaemonContext, phase: &str) {
    let currently_768p = is_display_768p_turbo();
    if let Some(enable_768p) = next_auto_display_transition(
        ctx.config.auto_display_768p_on_game,
        phase,
        ctx.auto_768p_engaged,
        currently_768p,
    ) {
        if let Ok((dw, dh)) = set_display_768p_turbo(enable_768p) {
            ctx.auto_768p_engaged = enable_768p;
            ctx.last_action_msg = Some(if enable_768p {
                format!("Auto-Pilot: Game detected -> {dw}x{dh} Turbo (-50% GPU Pixel Load)")
            } else {
                "Auto-Pilot: Restored native 1920x1080 display.".to_string()
            });
        }
    }
}

pub fn probe_unused_fg_sanity() -> bool {
    probe_foreground_window().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autopilot_display_switches_only_for_games_and_respects_manual_768p() {
        // Real game starts -> auto switch to 768p
        assert_eq!(
            next_auto_display_transition(true, "OverdriveActive", false, false),
            Some(true)
        );
        // Desktop Focus Lock does not force 768p
        assert_eq!(
            next_auto_display_transition(true, "ManualForced", false, false),
            None
        );
        // Exiting game restores native 1080p
        assert_eq!(
            next_auto_display_transition(true, "Standby", true, true),
            Some(false)
        );
        // Manual 768p already set by user -> daemon does not hijack or reset it on Standby
        assert_eq!(
            next_auto_display_transition(true, "OverdriveActive", false, true),
            None
        );
        assert_eq!(
            next_auto_display_transition(true, "Standby", false, true),
            None
        );
    }
}
