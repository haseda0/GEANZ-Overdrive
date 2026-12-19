use crate::config::DUAL_CHANNEL_LIMIT_MB;
use crate::ipc::{send_pipe_command, DaemonCommand, DaemonSnapshot};
use crate::telemetry::{to_wide_null, FlexModeStatus};
use std::cell::RefCell;
use std::mem::{size_of, zeroed};
use std::os::windows::process::CommandExt;
use std::process::Command;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, InvalidateRect,
    RoundRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE,
    DT_VCENTER, FF_DONTCARE, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    FindWindowW, GetClientRect, GetMessageW, KillTimer, LoadCursorW, LoadIconW,
    PostQuitMessage, RegisterClassExW, SetForegroundWindow, SetTimer, ShowWindow,
    TranslateMessage, IDC_ARROW, IDI_APPLICATION, MSG, SW_RESTORE, WINDOW_EX_STYLE, WM_CLOSE,
    WM_DESTROY, WM_ERASEBKGND, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_TIMER, WNDCLASSEXW,
    WS_CAPTION, WS_MINIMIZEBOX, WS_OVERLAPPED, WS_SYSMENU, WS_VISIBLE,
};

const TIMER_HUD_REFRESH: usize = 10;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(((b as u32) << 16) | ((g as u32) << 8) | (r as u32))
}

const COL_BG: COLORREF = rgb(11, 14, 20);
const COL_CARD: COLORREF = rgb(20, 25, 35);
const COL_CARD_BORDER: COLORREF = rgb(36, 46, 66);
const COL_TEXT: COLORREF = rgb(238, 242, 248);
const COL_MUTED: COLORREF = rgb(148, 163, 184);
const COL_CYAN: COLORREF = rgb(0, 229, 255);
const COL_EMERALD: COLORREF = rgb(16, 185, 129);
const COL_AMBER: COLORREF = rgb(245, 158, 11);
const COL_RED: COLORREF = rgb(239, 68, 68);
const COL_BTN_IDLE: COLORREF = rgb(29, 37, 52);
const COL_BTN_HOVER: COLORREF = rgb(43, 56, 79);
const COL_BTN_ACCENT: COLORREF = rgb(12, 82, 102);
const COL_BTN_ACCENT_HOVER: COLORREF = rgb(18, 112, 138);

#[derive(Clone)]
struct HitButton {
    rect: RECT,
    command: DaemonCommand,
    enabled: bool,
}

struct HudState {
    snapshot: Option<DaemonSnapshot>,
    error_msg: Option<String>,
    buttons: Vec<HitButton>,
    hover_idx: Option<usize>,
    scale: f32,
}

thread_local! {
    static HUD_STATE: RefCell<Option<HudState>> = const { RefCell::new(None) };
}

pub fn run_hud() -> anyhow::Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let class_name = to_wide_null("GEANZOverdriveHudClass");
    let title = to_wide_null("GEANZ Overdrive — Engine Cockpit");

    // Focus existing HUD window if already open
    if let Ok(existing) = unsafe { FindWindowW(PCWSTR(class_name.as_ptr()), PCWSTR::null()) } {
        if !existing.0.is_null() {
            unsafe {
                let _ = ShowWindow(existing, SW_RESTORE);
                let _ = SetForegroundWindow(existing);
            }
            return Ok(());
        }
    }

    // Ensure background daemon is alive; prefer Scheduled Task so it outlives any caller shell
    let initial_snap = match send_pipe_command(&DaemonCommand::GetSnapshot) {
        Ok(s) => Ok(s),
        Err(_) => {
            let started_task = Command::new("schtasks")
                .args(["/Run", "/TN", "GEANZ_Overdrive_Daemon"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if !started_task {
                if let Ok(exe) = std::env::current_exe() {
                    let _ = Command::new(exe)
                        .arg("--daemon")
                        .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
                        .spawn();
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(900));
            send_pipe_command(&DaemonCommand::GetSnapshot)
        }
    };

    let hinstance = unsafe { GetModuleHandleW(None)? };
    let icon = unsafe { LoadIconW(None, IDI_APPLICATION)? };
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW)? };

    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(hud_wnd_proc),
        hInstance: hinstance.into(),
        hIcon: icon,
        hCursor: cursor,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..unsafe { zeroed() }
    };
    unsafe {
        RegisterClassExW(&wc);
    }

    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE;
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 900,
        bottom: 660,
    };
    unsafe {
        let _ = AdjustWindowRectEx(&mut rc, style, false, WINDOW_EX_STYLE(0));
    }

    HUD_STATE.with(|s| {
        *s.borrow_mut() = Some(HudState {
            snapshot: initial_snap.as_ref().ok().cloned(),
            error_msg: initial_snap.err().map(|e| e.to_string()),
            buttons: Vec::new(),
            hover_idx: None,
            scale: 1.0,
        });
    });

    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
            120,
            60,
            rc.right - rc.left,
            rc.bottom - rc.top,
            None,
            None,
            hinstance,
            None,
        )?
    };

    unsafe {
        let dpi = GetDpiForWindow(hwnd).max(96);
        let scale = dpi as f32 / 96.0;
        HUD_STATE.with(|s| {
            if let Some(st) = s.borrow_mut().as_mut() {
                st.scale = scale;
            }
        });
        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        let corner = DWMWCP_ROUND.0;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const i32).cast(),
            size_of::<i32>() as u32,
        );
        SetTimer(hwnd, TIMER_HUD_REFRESH, 1000, None);
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(hwnd, TIMER_HUD_REFRESH);
    }

    Ok(())
}

unsafe extern "system" fn hud_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_TIMER => {
            if wparam.0 == TIMER_HUD_REFRESH {
                let res = send_pipe_command(&DaemonCommand::GetSnapshot);
                HUD_STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        match res {
                            Ok(snap) => {
                                st.snapshot = Some(snap);
                                st.error_msg = None;
                            }
                            Err(e) => {
                                st.error_msg = Some(e.to_string());
                            }
                        }
                    }
                });
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = ((lparam.0 & 0xFFFF) as i16) as i32;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as i32;
            let mut changed = false;
            HUD_STATE.with(|s| {
                if let Some(st) = s.borrow_mut().as_mut() {
                    let hit = st.buttons.iter().position(|b| {
                        b.enabled
                            && x >= b.rect.left
                            && x <= b.rect.right
                            && y >= b.rect.top
                            && y <= b.rect.bottom
                    });
                    if hit != st.hover_idx {
                        st.hover_idx = hit;
                        changed = true;
                    }
                }
            });
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = ((lparam.0 & 0xFFFF) as i16) as i32;
            let y = (((lparam.0 >> 16) & 0xFFFF) as i16) as i32;
            let cmd_opt = HUD_STATE.with(|s| {
                let borrow = s.borrow();
                let st = borrow.as_ref()?;
                st.buttons
                    .iter()
                    .find(|b| {
                        b.enabled
                            && x >= b.rect.left
                            && x <= b.rect.right
                            && y >= b.rect.top
                            && y <= b.rect.bottom
                    })
                    .map(|b| b.command.clone())
            });
            if let Some(cmd) = cmd_opt {
                let res = send_pipe_command(&cmd);
                HUD_STATE.with(|s| {
                    if let Some(st) = s.borrow_mut().as_mut() {
                        match res {
                            Ok(snap) => {
                                st.snapshot = Some(snap);
                                st.error_msg = None;
                            }
                            Err(e) => {
                                st.error_msg = Some(e.to_string());
                            }
                        }
                    }
                });
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_hud(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn paint_hud(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    let w = (client.right - client.left).max(1);
    let h = (client.bottom - client.top).max(1);

    let mem_dc = CreateCompatibleDC(hdc);
    let bmp = CreateCompatibleBitmap(hdc, w, h);
    let old_bmp = SelectObject(mem_dc, HGDIOBJ(bmp.0));

    let bg_brush = CreateSolidBrush(COL_BG);
    FillRect(mem_dc, &client, bg_brush);
    let _ = DeleteObject(HGDIOBJ(bg_brush.0));
    SetBkMode(mem_dc, TRANSPARENT);

    let f_title = make_font(20, true, false);
    let f_head = make_font(14, true, false);
    let f_body = make_font(13, false, false);
    let f_mono = make_font(13, true, true);
    let f_small = make_font(11, false, false);

    HUD_STATE.with(|cell| {
        let mut borrow = cell.borrow_mut();
        let Some(st) = borrow.as_mut() else {
            return;
        };
        st.buttons.clear();

        // Top Header Bar
        draw_text(
            mem_dc,
            f_title,
            COL_TEXT,
            RECT {
                left: 22,
                top: 16,
                right: w - 22,
                bottom: 44,
            },
            "GEANZ OVERDRIVE v1.5  //  AUTO-PILOT ENGINE (ZERO-TOUCH)",
        );

        let Some(snap) = st.snapshot.clone() else {
            draw_card(mem_dc, 22, 60, w - 22, 160, COL_CARD, COL_CARD_BORDER);
            let msg = st
                .error_msg
                .as_deref()
                .unwrap_or("Menghubungkan ke background daemon...");
            draw_text(
                mem_dc,
                f_body,
                COL_AMBER,
                RECT {
                    left: 38,
                    top: 86,
                    right: w - 38,
                    bottom: 130,
                },
                msg,
            );
            return;
        };

        let is_boost = snap.phase != "Standby";
        let phase_col = if is_boost {
            COL_EMERALD
        } else if snap.config.desktop_flow_enabled {
            COL_CYAN
        } else {
            COL_MUTED
        };
        let phase_label = match snap.phase.as_str() {
            "OverdriveActive" => format!(
                "GAME OVERDRIVE: {}",
                snap.active_game.as_deref().unwrap_or("Game")
            ),
            "ManualForced" => "FOCUS LOCK / OVERDRIVE ACTIVE (All-Workload Boost)".to_string(),
            _ if snap.config.desktop_flow_enabled
                && snap.config.auto_display_768p_on_game
                && snap.config.auto_boost_unknown_fullscreen =>
            {
                format!(
                    "AUTO-PILOT ACTIVE ({} | Desk 1080p <-> Game 768p)",
                    snap.desktop_fg_app.as_deref().unwrap_or("ready")
                )
            }
            _ if snap.config.desktop_flow_enabled => format!(
                "DESKTOP FLOW ACTIVE ({})",
                snap.desktop_fg_app.as_deref().unwrap_or("ready")
            ),
            _ => "STANDBY — AUTO-DETECT SIAP".to_string(),
        };
        draw_text(
            mem_dc,
            f_mono,
            phase_col,
            RECT {
                left: 22,
                top: 42,
                right: w - 22,
                bottom: 62,
            },
            &format!(
                "{}   |   Daemon RAM: {:.1} MB   |   Timer: {:.2} ms   |   Power: {}",
                phase_label,
                snap.daemon_ram_mb,
                snap.telemetry.timer_res_ms,
                if snap.telemetry.power.on_ac {
                    "AC CHARGER"
                } else {
                    "BATTERY (Colok Charger!)"
                }
            ),
        );

        // Row 1: Two Cards side by side (CPU/GPU + Flex-Mode RAM/Storage)
        let mid = w / 2;
        draw_card(mem_dc, 22, 74, mid - 8, 224, COL_CARD, COL_CARD_BORDER);
        draw_card(mem_dc, mid + 8, 74, w - 22, 224, COL_CARD, COL_CARD_BORDER);

        // Left Card: CPU & Scheduler
        draw_text(
            mem_dc,
            f_head,
            COL_CYAN,
            RECT {
                left: 38,
                top: 86,
                right: mid - 20,
                bottom: 108,
            },
            "CPU CORE ISOLATION & SCHEDULER",
        );
        draw_text(
            mem_dc,
            f_mono,
            COL_TEXT,
            RECT {
                left: 38,
                top: 114,
                right: mid - 20,
                bottom: 136,
            },
            &format!(
                "Clock: {} MHz (Base {} MHz)   Load: {:.1}%",
                snap.telemetry.cpu.current_mhz,
                snap.telemetry.cpu.base_mhz,
                snap.telemetry.cpu.load_pct
            ),
        );
        draw_text(
            mem_dc,
            f_body,
            COL_MUTED,
            RECT {
                left: 38,
                top: 140,
                right: mid - 20,
                bottom: 162,
            },
            &format!(
                "Boosts: {} | Bloat Park: {} | Bg Browsers: {} | Iso: {}",
                snap.desktop_boosts,
                snap.desktop_bloat_count,
                snap.restrained_browsers,
                snap.throttled_count
            ),
        );
        let gpu_col = if snap.telemetry.gpu.is_outdated_2023_or_older {
            COL_AMBER
        } else {
            COL_EMERALD
        };
        draw_text(
            mem_dc,
            f_small,
            gpu_col,
            RECT {
                left: 38,
                top: 168,
                right: mid - 20,
                bottom: 190,
            },
            &format!(
                "GPU: {} ({}, {})",
                snap.telemetry.gpu.name,
                snap.telemetry.gpu.driver_version,
                snap.telemetry.gpu.driver_date
            ),
        );
        if snap.telemetry.gpu.is_outdated_2023_or_older {
            draw_text(
                mem_dc,
                f_small,
                COL_AMBER,
                RECT {
                    left: 38,
                    top: 192,
                    right: mid - 20,
                    bottom: 214,
                },
                "Tip: Driver UHD 2023 — update driver Intel terbaru bisa naikkan FPS DX11",
            );
        }

        // Right Card: Flex-Mode 8 GB Dual-Channel Meter & Optane
        draw_text(
            mem_dc,
            f_head,
            COL_CYAN,
            RECT {
                left: mid + 24,
                top: 86,
                right: w - 36,
                bottom: 108,
            },
            "8 GB DUAL-CHANNEL FLEX-MODE & OPTANE O:\\",
        );
        let flex_col = match snap.telemetry.memory.flex_status {
            FlexModeStatus::OptimalDualChannel => COL_EMERALD,
            FlexModeStatus::WarningCrossing => COL_AMBER,
            FlexModeStatus::SingleChannelPressure => COL_RED,
        };
        let flex_txt = match snap.telemetry.memory.flex_status {
            FlexModeStatus::OptimalDualChannel => "OPTIMAL < 7.2 GB",
            FlexModeStatus::WarningCrossing => "DEKAT BATAS 8 GB",
            FlexModeStatus::SingleChannelPressure => "SINGLE-CHANNEL!",
        };
        draw_text(
            mem_dc,
            f_mono,
            flex_col,
            RECT {
                left: mid + 24,
                top: 114,
                right: w - 36,
                bottom: 136,
            },
            &format!(
                "RAM: {} / {} MB   [{}]",
                snap.telemetry.memory.used_mb, snap.telemetry.memory.total_mb, flex_txt
            ),
        );

        // RAM Progress bar with 8 GB vertical threshold marker
        let bar_l = mid + 24;
        let bar_r = w - 36;
        let bar_w = (bar_r - bar_l).max(100);
        draw_card(
            mem_dc,
            bar_l,
            142,
            bar_r,
            160,
            rgb(13, 17, 25),
            COL_CARD_BORDER,
        );
        let total = snap.telemetry.memory.total_mb.max(1) as f64;
        let used_frac = (snap.telemetry.memory.used_mb as f64 / total).clamp(0.0, 1.0);
        let fill_r = bar_l + ((bar_w as f64) * used_frac) as i32;
        if fill_r > bar_l + 2 {
            draw_card(mem_dc, bar_l + 1, 143, fill_r - 1, 159, flex_col, flex_col);
        }
        let dc_x = bar_l + ((bar_w as f64) * ((DUAL_CHANNEL_LIMIT_MB as f64) / total).clamp(0.0, 1.0)) as i32;
        draw_card(mem_dc, dc_x, 138, dc_x + 2, 164, COL_TEXT, COL_TEXT);

        draw_text(
            mem_dc,
            f_small,
            COL_MUTED,
            RECT {
                left: mid + 24,
                top: 170,
                right: w - 36,
                bottom: 192,
            },
            &format!(
                "Commit: {}/{} MB   |   Free: C:\\ {:.1} GB  |  O:\\ Optane {:.1} GB",
                snap.telemetry.memory.commit_used_mb,
                snap.telemetry.memory.commit_limit_mb,
                snap.telemetry.storage.c_free_gb,
                snap.telemetry.storage.o_free_gb
            ),
        );
        draw_text(
            mem_dc,
            f_small,
            COL_MUTED,
            RECT {
                left: mid + 24,
                top: 194,
                right: w - 36,
                bottom: 214,
            },
            &format!(
                "Res: {}x{} {} | Auto-Trim: {} | Garis = 8GB Cliff",
                snap.display_width,
                snap.display_height,
                if snap.display_768p_turbo { "(TURBO)" } else { "" },
                snap.total_ram_relief_passes
            ),
        );

        // Row 2: Engine Controls Card
        draw_card(mem_dc, 22, 236, w - 22, 396, COL_CARD, COL_CARD_BORDER);
        draw_text(
            mem_dc,
            f_head,
            COL_CYAN,
            RECT {
                left: 38,
                top: 248,
                right: w - 38,
                bottom: 270,
            },
            "ENGINE CONTROLS & QUICK OPTIMIZATIONS",
        );

        let bh = 36;
        let mut add_btn = |x: i32, y: i32, bw_custom: i32, label: &str, cmd: DaemonCommand, accent: bool, enabled: bool| {
            let rect = RECT {
                left: x,
                top: y,
                right: x + bw_custom,
                bottom: y + bh,
            };
            let idx = st.buttons.len();
            let hovered = st.hover_idx == Some(idx) && enabled;
            let fill = if !enabled {
                rgb(22, 26, 34)
            } else if accent {
                if hovered {
                    COL_BTN_ACCENT_HOVER
                } else {
                    COL_BTN_ACCENT
                }
            } else if hovered {
                COL_BTN_HOVER
            } else {
                COL_BTN_IDLE
            };
            let border = if hovered { COL_CYAN } else { COL_CARD_BORDER };
            draw_card(mem_dc, rect.left, rect.top, rect.right, rect.bottom, fill, border);
            let tcol = if enabled { COL_TEXT } else { COL_MUTED };
            draw_text(
                mem_dc,
                f_body,
                tcol,
                RECT {
                    left: rect.left + 10,
                    top: rect.top,
                    right: rect.right - 8,
                    bottom: rect.bottom,
                },
                label,
            );
            st.buttons.push(HitButton {
                rect,
                command: cmd,
                enabled,
            });
        };

        // Control grid Row A (6 x 130px buttons across 820px)
        let bw_col = 130;
        if is_boost {
            add_btn(
                38,
                278,
                bw_col,
                "Release (^Alt+O)",
                DaemonCommand::ReleaseOverdrive,
                true,
                true,
            );
        } else {
            add_btn(
                38,
                278,
                bw_col,
                "Focus Lock (^O)",
                DaemonCommand::ForceOverdrive,
                true,
                true,
            );
        }
        add_btn(
            176,
            278,
            bw_col,
            &format!(
                "Desktop Flow: {}",
                if snap.config.desktop_flow_enabled {
                    "ON"
                } else {
                    "OFF"
                }
            ),
            DaemonCommand::ToggleDesktopFlow(!snap.config.desktop_flow_enabled),
            snap.config.desktop_flow_enabled,
            true,
        );
        add_btn(
            314,
            278,
            bw_col,
            &format!(
                "Suspend Hog: {}",
                if snap.config.auto_suspend_enabled { "ON" } else { "OFF" }
            ),
            DaemonCommand::ToggleAutoSuspend(!snap.config.auto_suspend_enabled),
            snap.config.auto_suspend_enabled,
            true,
        );
        add_btn(
            452,
            278,
            bw_col,
            &format!(
                "Idle Browsr: {}",
                if snap.config.auto_suspend_idle_browsers {
                    "ON"
                } else {
                    "OFF"
                }
            ),
            DaemonCommand::ToggleSuspendBrowsers(!snap.config.auto_suspend_idle_browsers),
            snap.config.auto_suspend_idle_browsers,
            true,
        );
        add_btn(
            590,
            278,
            bw_col,
            &format!(
                "Fullscr: {}",
                if snap.config.auto_boost_unknown_fullscreen {
                    "AUTO"
                } else {
                    "PROMPT"
                }
            ),
            DaemonCommand::ToggleUnknownFullscreen(!snap.config.auto_boost_unknown_fullscreen),
            snap.config.auto_boost_unknown_fullscreen,
            true,
        );
        let auto768_label = if snap.display_768p_turbo && !snap.config.auto_display_768p_on_game {
            "Res: 768p -> 1080p".to_string()
        } else {
            format!(
                "Auto 768p: {}",
                if snap.config.auto_display_768p_on_game {
                    "ON"
                } else {
                    "OFF"
                }
            )
        };
        let auto768_cmd = if snap.display_768p_turbo && !snap.config.auto_display_768p_on_game {
            DaemonCommand::ToggleDisplay768p(false)
        } else {
            DaemonCommand::ToggleAutoDisplay768p(!snap.config.auto_display_768p_on_game)
        };
        add_btn(
            728,
            278,
            134,
            &auto768_label,
            auto768_cmd,
            snap.config.auto_display_768p_on_game || snap.display_768p_turbo,
            true,
        );

        // Control grid Row B (6 x 130px crisp buttons across 820px)
        add_btn(
            38,
            326,
            bw_col,
            "Clean Temp+DNS",
            DaemonCommand::CleanSafeCaches,
            false,
            true,
        );
        add_btn(
            176,
            326,
            bw_col,
            "Trim RAM (<6G)",
            DaemonCommand::ReliefMemoryNow,
            false,
            true,
        );
        let fsr_label = if snap.magpie_running {
            "FSR: ACTIVE"
        } else if snap.magpie_installed {
            "FSR: Magpie"
        } else {
            "FSR: None"
        };
        add_btn(
            314,
            326,
            bw_col,
            fsr_label,
            DaemonCommand::LaunchMagpieFsr,
            snap.magpie_running,
            snap.magpie_installed,
        );
        add_btn(
            452,
            326,
            bw_col,
            "720p+FSR (^S)",
            DaemonCommand::ScaleForegroundForFsr(720),
            false,
            snap.magpie_installed,
        );
        add_btn(
            590,
            326,
            bw_col,
            &format!(
                "UI Snap: {}",
                if snap.ui_snap_enabled { "ON" } else { "OFF" }
            ),
            DaemonCommand::ToggleInstantUiSnap(!snap.ui_snap_enabled),
            snap.ui_snap_enabled,
            true,
        );
        add_btn(
            728,
            326,
            134,
            "Boost App ^Alt+G",
            DaemonCommand::BoostAndWhitelistForeground,
            false,
            true,
        );

        let fsr_status_txt = if snap.magpie_running {
            "ACTIVE (Win+Shift+A)"
        } else if snap.magpie_installed {
            "Ready (Win+Shift+A)"
        } else {
            "Not Installed"
        };
        draw_text(
            mem_dc,
            f_small,
            COL_MUTED,
            RECT {
                left: 38,
                top: 370,
                right: w - 38,
                bottom: 390,
            },
            &format!(
                "FSR: {}  |  Whitelist: {}  |  Fullscr: {}",
                fsr_status_txt,
                if snap.config.custom_games.is_empty() {
                    "(Ctrl+Alt+G)".to_string()
                } else {
                    snap.config.custom_games.join(", ")
                },
                snap.unknown_fullscreen_candidate
                    .as_deref()
                    .unwrap_or("-")
            ),
        );

        // Row 3: Startup Bloat Manager Card (1-click Disable/Restore with backup)
        draw_card(mem_dc, 22, 408, w - 22, 588, COL_CARD, COL_CARD_BORDER);
        draw_text(
            mem_dc,
            f_head,
            COL_CYAN,
            RECT {
                left: 38,
                top: 420,
                right: w - 38,
                bottom: 442,
            },
            "STARTUP BLOAT MANAGER (HKCU Run — 1-Klik Matikan / Pulihkan Aman)",
        );

        let mut btn_x = 38;
        let mut btn_y = 448;
        let mut shown = 0;

        for entry in &snap.startup_entries {
            if entry.is_protected || shown >= 6 {
                continue;
            }
            let tag = if entry.is_bloat_candidate {
                "[BLOAT - Matikan]"
            } else {
                "[Matikan]"
            };
            let short_name = if entry.name.to_ascii_lowercase().starts_with("googlechromeautolaunch") {
                "ChromeAutoLaunch"
            } else {
                entry.name.as_str()
            };
            let label = format!("{} {}", short_name, tag);
            add_btn(
                btn_x,
                btn_y,
                262,
                &label,
                DaemonCommand::DisableStartupItem(entry.name.clone()),
                entry.is_bloat_candidate,
                true,
            );
            shown += 1;
            btn_x += 272;
            if btn_x + 262 > w - 30 {
                btn_x = 38;
                btn_y += 46;
            }
        }

        for backed in &snap.startup_disabled_backup {
            if shown >= 6 {
                break;
            }
            let short_backed = if backed.to_ascii_lowercase().starts_with("googlechromeautolaunch")
            {
                "ChromeAutoLaunch"
            } else {
                backed.as_str()
            };
            let label = format!("Restore: {}", short_backed);
            add_btn(
                btn_x,
                btn_y,
                262,
                &label,
                DaemonCommand::RestoreStartupItem(backed.clone()),
                false,
                true,
            );
            shown += 1;
            btn_x += 272;
            if btn_x + 262 > w - 30 {
                btn_x = 38;
                btn_y += 46;
            }
        }

        if shown == 0 {
            draw_text(
                mem_dc,
                f_body,
                COL_EMERALD,
                RECT {
                    left: 38,
                    top: 460,
                    right: w - 38,
                    bottom: 490,
                },
                "Tidak ada bloat startup non-sistem yang perlu dibersihkan.",
            );
        }

        // Footer Action Log Bar
        draw_card(mem_dc, 22, 600, w - 22, 642, COL_CARD, COL_CARD_BORDER);
        draw_text(
            mem_dc,
            f_mono,
            COL_EMERALD,
            RECT {
                left: 38,
                top: 608,
                right: w - 38,
                bottom: 634,
            },
            &format!(
                "Log: {}",
                snap.last_action_message
                    .as_deref()
                    .unwrap_or("Siap.")
            ),
        );
    });

    let _ = DeleteObject(HGDIOBJ(f_title.0));
    let _ = DeleteObject(HGDIOBJ(f_head.0));
    let _ = DeleteObject(HGDIOBJ(f_body.0));
    let _ = DeleteObject(HGDIOBJ(f_mono.0));
    let _ = DeleteObject(HGDIOBJ(f_small.0));

    let _ = BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
    SelectObject(mem_dc, old_bmp);
    let _ = DeleteObject(HGDIOBJ(bmp.0));
    let _ = DeleteDC(mem_dc);
    let _ = EndPaint(hwnd, &ps);
}

unsafe fn draw_card(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    l: i32,
    t: i32,
    r: i32,
    b: i32,
    fill: COLORREF,
    border: COLORREF,
) {
    let brush = CreateSolidBrush(fill);
    let pen = CreatePen(PS_SOLID, 1, border);
    let old_b = SelectObject(hdc, HGDIOBJ(brush.0));
    let old_p = SelectObject(hdc, HGDIOBJ(pen.0));
    let _ = RoundRect(hdc, l, t, r, b, 10, 10);
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_p);
    let _ = DeleteObject(HGDIOBJ(brush.0));
    let _ = DeleteObject(HGDIOBJ(pen.0));
}

unsafe fn draw_text(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    font: HFONT,
    color: COLORREF,
    mut rect: RECT,
    text: &str,
) {
    let old_f = SelectObject(hdc, HGDIOBJ(font.0));
    SetTextColor(hdc, color);
    let mut wtext: Vec<u16> = text.encode_utf16().collect();
    let _ = DrawTextW(
        hdc,
        &mut wtext,
        &mut rect,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    SelectObject(hdc, old_f);
}

unsafe fn make_font(px: i32, bold: bool, mono: bool) -> HFONT {
    let face = to_wide_null(if mono { "Consolas" } else { "Segoe UI" });
    CreateFontW(
        -px,
        0,
        0,
        0,
        if bold { 700 } else { 400 },
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        DEFAULT_PITCH.0 as u32 | FF_DONTCARE.0 as u32,
        PCWSTR(face.as_ptr()),
    )
}
