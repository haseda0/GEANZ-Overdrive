use crate::audio;
use crate::config::{
    companion_headless_stems, is_arena_background_hog, is_browser_family, is_critical_process,
    is_desktop_bloat_restraint, is_desktop_build_tool, is_desktop_foreground_boost_eligible,
    is_os_no_touch_system, normalize_stem, BackgroundPolicy, OverdriveConfig,
};
use crate::session::{
    matches_process_identity, ActiveSessionJournal, GovernorStateMachine, IsolatedProcessRecord,
    OverdrivePhase, PhaseAction,
};
use crate::telemetry::to_wide_null;
use crate::timer::PrecisionTimerGuard;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use windows::core::PWSTR;
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};
use windows::Win32::System::Threading::{
    GetPriorityClass, GetProcessAffinityMask, GetProcessTimes, OpenProcess,
    ProcessPowerThrottling, QueryFullProcessImageNameW, SetPriorityClass, SetProcessAffinityMask,
    SetProcessInformation, ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS,
    HIGH_PRIORITY_CLASS, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, PROCESS_NAME_WIN32,
    PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
    PROCESS_POWER_THROTTLING_STATE, PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SET_INFORMATION, PROCESS_SET_QUOTA,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowRect, GetWindowThreadProcessId,
};

const PROCESS_SUSPEND_RESUME: u32 = 0x0800;
const PROCESS_IO_PRIORITY: i32 = 0x21;
const PROCESS_PAGE_PRIORITY: i32 = 0x27;

const IO_PRIORITY_LOW: u32 = 1;
const IO_PRIORITY_NORMAL: u32 = 2;
const IO_PRIORITY_HIGH: u32 = 3;

const PAGE_PRIORITY_LOW: u32 = 1;
const PAGE_PRIORITY_NORMAL: u32 = 5;

#[link(name = "ntdll")]
extern "system" {
    fn NtSetInformationProcess(
        process_handle: *mut c_void,
        process_information_class: i32,
        process_information: *const u32,
        process_information_length: u32,
    ) -> i32;
    fn NtSuspendProcess(process_handle: *mut c_void) -> i32;
    fn NtResumeProcess(process_handle: *mut c_void) -> i32;
}

pub struct OwnedHandle(HANDLE);

impl OwnedHandle {
    pub fn open(access: u32, pid: u32) -> Option<Self> {
        let h = unsafe { OpenProcess(windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS(access), false, pid) }
            .ok()?;
        if h.is_invalid() {
            None
        } else {
            Some(Self(h))
        }
    }

    pub fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[derive(Debug, Clone)]
pub struct ProcessSnapshotEntry {
    pub pid: u32,
    pub exe_name: String,
    pub stem: String,
    pub full_path: String,
    pub creation_time: u64,
}

#[derive(Debug, Clone)]
pub struct ForegroundInfo {
    pub pid: u32,
    pub stem: String,
    pub exe_name: String,
    pub full_path: String,
    pub is_fullscreen: bool,
}

#[derive(Debug, Clone, Default)]
pub struct GuardianStats {
    pub phase: String,
    pub active_game: Option<String>,
    pub desktop_fg_app: Option<String>,
    pub desktop_bloat_count: usize,
    pub desktop_boosts: u64,
    pub unknown_fullscreen_candidate: Option<String>,
    pub throttled_count: usize,
    pub suspended_count: usize,
    pub timer_engaged_ms: Option<f64>,
    pub total_boosts: u64,
    pub total_ram_relief_passes: u64,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Computes background-hog CPU affinity mask (Core 1 only on 4-logical-CPU Intel Core i3-1005G1)
/// so Core 0 stays clear for the active game render/input thread.
pub fn compute_background_affinity_mask(logical_cpus: u32, system_mask: usize) -> Option<usize> {
    if logical_cpus < 4 || system_mask == 0 {
        return None;
    }
    let half = logical_cpus / 2;
    if half >= (usize::BITS - 1) {
        return None;
    }
    let upper_half = ((1usize << half) - 1) << half;
    let masked = upper_half & system_mask;
    if masked == 0 || masked == system_mask {
        None
    } else {
        Some(masked)
    }
}

pub fn query_process_identity(pid: u32) -> Option<(u64, String)> {
    if pid <= 4 {
        return None;
    }
    let h = OwnedHandle::open(PROCESS_QUERY_LIMITED_INFORMATION.0, pid)?;
    let mut create_ft = FILETIME::default();
    let mut exit_ft = FILETIME::default();
    let mut kernel_ft = FILETIME::default();
    let mut user_ft = FILETIME::default();
    let ct = if unsafe {
        GetProcessTimes(
            h.raw(),
            &mut create_ft,
            &mut exit_ft,
            &mut kernel_ft,
            &mut user_ft,
        )
        .is_ok()
    } {
        ((create_ft.dwHighDateTime as u64) << 32) | (create_ft.dwLowDateTime as u64)
    } else {
        0
    };

    let mut buf = vec![0u16; 512];
    let mut size = buf.len() as u32;
    let path = if unsafe {
        QueryFullProcessImageNameW(
            h.raw(),
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        )
        .is_ok()
    } {
        String::from_utf16_lossy(&buf[..size as usize])
    } else {
        String::new()
    };

    Some((ct, path))
}

pub fn enumerate_processes() -> Vec<ProcessSnapshotEntry> {
    let mut out = Vec::new();
    let self_pid = std::process::id();
    let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return out;
    };
    let _snap_guard = OwnedHandle(snap);

    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    if unsafe { Process32FirstW(snap, &mut entry) }.is_err() {
        return out;
    }

    loop {
        let pid = entry.th32ProcessID;
        if pid > 4 && pid != self_pid {
            let end = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let exe_name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            let stem = normalize_stem(&exe_name);
            out.push(ProcessSnapshotEntry {
                pid,
                exe_name,
                stem,
                full_path: String::new(),
                creation_time: 0,
            });
        }
        if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
            break;
        }
    }
    out
}

pub fn probe_foreground_window() -> Option<ForegroundInfo> {
    let hwnd: HWND = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return None;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    if pid <= 4 {
        return None;
    }
    let (_, full_path) = query_process_identity(pid)?;
    let exe_name = full_path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .to_string();
    let stem = normalize_stem(&exe_name);
    if stem.is_empty() {
        return None;
    }
    let is_fullscreen = is_window_fullscreen(hwnd);
    Some(ForegroundInfo {
        pid,
        exe_name,
        stem,
        full_path,
        is_fullscreen,
    })
}

fn is_window_fullscreen(hwnd: HWND) -> bool {
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return false;
    }
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if hmon.0.is_null() {
        return false;
    }
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool() {
        return false;
    }
    let m = mi.rcMonitor;
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    w >= 640
        && h >= 480
        && rect.left <= m.left
        && rect.top <= m.top
        && rect.right >= m.right
        && rect.bottom >= m.bottom
}

fn set_eco_qos(h: HANDLE, enable_eco: bool) -> bool {
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enable_eco {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };
    unsafe {
        SetProcessInformation(
            h,
            ProcessPowerThrottling,
            (&state as *const PROCESS_POWER_THROTTLING_STATE).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
        .is_ok()
    }
}

fn set_nt_uint(h: HANDLE, info_class: i32, val: u32) -> bool {
    unsafe { NtSetInformationProcess(h.0, info_class, &val, size_of::<u32>() as u32) == 0 }
}

pub struct ProcessGuardian {
    pub state_machine: GovernorStateMachine,
    pub timer: PrecisionTimerGuard,
    pub journal: ActiveSessionJournal,
    pub journal_path: PathBuf,
    pub last_ram_relief_ms: u64,
    pub last_desktop_scan_ms: u64,
    pub desktop_fg_boosted: Vec<IsolatedProcessRecord>,
    pub desktop_fg_primary_pid: u32,
    pub desktop_restrained: HashMap<u32, IsolatedProcessRecord>,
    pub desktop_boosted_builders: HashMap<u32, IsolatedProcessRecord>,
    pub desktop_boosts: u64,
    pub unknown_fullscreen_candidate: Option<String>,
    pub total_boosts: u64,
    pub total_ram_relief_passes: u64,
    logical_cpus: u32,
}

impl ProcessGuardian {
    pub fn new(journal_path: PathBuf) -> Self {
        let mut sys = SYSTEM_INFO::default();
        unsafe { GetSystemInfo(&mut sys) };
        let mut instance = Self {
            state_machine: GovernorStateMachine::new(),
            timer: PrecisionTimerGuard::default(),
            journal: ActiveSessionJournal::default(),
            journal_path,
            last_ram_relief_ms: 0,
            last_desktop_scan_ms: 0,
            desktop_fg_boosted: Vec::new(),
            desktop_fg_primary_pid: 0,
            desktop_restrained: HashMap::new(),
            desktop_boosted_builders: HashMap::new(),
            desktop_boosts: 0,
            unknown_fullscreen_candidate: None,
            total_boosts: 0,
            total_ram_relief_passes: 0,
            logical_cpus: sys.dwNumberOfProcessors.max(1),
        };
        instance.recover_crashed_session();
        instance
    }

    pub fn recover_crashed_session(&mut self) {
        let saved = ActiveSessionJournal::load(&self.journal_path);
        if !saved.isolated.is_empty() || !saved.boosted_games.is_empty() {
            restore_journal_records(&saved);
        }
        ActiveSessionJournal::clear(&self.journal_path);
        self.journal = ActiveSessionJournal::default();
    }

    pub fn tick(
        &mut self,
        cfg: &mut OverdriveConfig,
        mem_used_mb: u64,
        on_gpu_pref: &mut dyn FnMut(&str),
    ) -> GuardianStats {
        let now = now_ms();
        let fg = probe_foreground_window();
        let procs = enumerate_processes();

        // Track browser foreground activity for idle cooldown calculations
        if let Some(ref info) = fg {
            if matches!(info.stem.as_str(), "brave" | "chrome" | "msedge") {
                self.state_machine
                    .record_foreground_browser(&info.stem, now);
            }
        }

        // Check unknown fullscreen prompt candidate
        self.unknown_fullscreen_candidate = None;
        let focused_game = fg.as_ref().and_then(|info| {
            if cfg.is_tracked_game(&info.exe_name, &info.full_path) {
                Some(info.stem.clone())
            } else if info.is_fullscreen {
                if cfg.should_treat_unknown_fullscreen_as_game(&info.exe_name) {
                    Some(info.stem.clone())
                } else if !is_critical_process(&info.stem)
                    && !crate::config::is_fullscreen_non_game(&info.exe_name)
                {
                    self.unknown_fullscreen_candidate = Some(info.exe_name.clone());
                    None
                } else {
                    None
                }
            } else {
                None
            }
        });

        let running_tracked_game = find_running_tracked_game(cfg, &procs);

        let action = if cfg.auto_detect_enabled {
            self.state_machine.step(
                now,
                focused_game.as_deref(),
                running_tracked_game.as_deref(),
                cfg.launch_grace_secs,
                cfg.alt_tab_restore_secs,
            )
        } else if self.state_machine.phase == OverdrivePhase::ManualForced {
            PhaseAction::KeepOverdrive
        } else {
            PhaseAction::StayStandby
        };

        match action {
            PhaseAction::EnterOverdrive => {
                self.release_desktop_flow();
                self.total_boosts += 1;
                self.engage_overdrive(cfg, &procs, fg.as_ref(), mem_used_mb, on_gpu_pref);
            }
            PhaseAction::KeepOverdrive => {
                self.maintain_overdrive(cfg, &procs, fg.as_ref(), mem_used_mb, on_gpu_pref);
            }
            PhaseAction::ReturnStandby => {
                self.release_overdrive();
                if cfg.desktop_flow_enabled {
                    self.maintain_desktop_flow(cfg, &procs, fg.as_ref(), mem_used_mb, now);
                }
            }
            PhaseAction::StayStandby => {
                if cfg.desktop_flow_enabled {
                    self.maintain_desktop_flow(cfg, &procs, fg.as_ref(), mem_used_mb, now);
                } else {
                    self.release_desktop_flow();
                }
            }
        }

        self.snapshot_stats()
    }

    pub fn force_overdrive_now(
        &mut self,
        cfg: &OverdriveConfig,
        mem_used_mb: u64,
        on_gpu_pref: &mut dyn FnMut(&str),
    ) {
        self.release_desktop_flow();
        let fg = probe_foreground_window();
        let label = fg
            .as_ref()
            .filter(|f| !is_critical_process(&f.stem))
            .map(|f| f.stem.clone())
            .or_else(|| Some("manual-overdrive".to_string()));
        self.state_machine.force_overdrive(label);
        let procs = enumerate_processes();
        self.total_boosts += 1;
        self.engage_overdrive(cfg, &procs, fg.as_ref(), mem_used_mb, on_gpu_pref);
    }

    pub fn release_overdrive(&mut self) {
        self.timer.release();
        restore_journal_records(&self.journal);
        self.journal = ActiveSessionJournal::default();
        ActiveSessionJournal::clear(&self.journal_path);
        if self.state_machine.phase == OverdrivePhase::ManualForced {
            self.state_machine.release_manual();
        }
        self.release_desktop_flow();
    }

    pub fn release_desktop_flow(&mut self) {
        for prev in self.desktop_fg_boosted.drain(..) {
            restore_single_priority(&prev);
        }
        self.desktop_fg_primary_pid = 0;
        for (_, rec) in self.desktop_restrained.drain() {
            restore_single_priority(&rec);
        }
        for (_, rec) in self.desktop_boosted_builders.drain() {
            restore_single_priority(&rec);
        }
    }

    fn maintain_desktop_flow(
        &mut self,
        cfg: &OverdriveConfig,
        procs: &[ProcessSnapshotEntry],
        fg: Option<&ForegroundInfo>,
        mem_used_mb: u64,
        now: u64,
    ) {
        // 1. Instant foreground family elevation (main window + active non-Idle sibling helpers/GPU)
        if let Some(info) = fg {
            if self.desktop_fg_primary_pid != info.pid {
                for prev in self.desktop_fg_boosted.drain(..) {
                    restore_single_priority(&prev);
                }
                // Immediately un-restrain this app family if it was previously parked (e.g. Brave clicked active)
                let release_pids: Vec<u32> = self
                    .desktop_restrained
                    .iter()
                    .filter(|(_, rec)| normalize_stem(&rec.image_name) == info.stem)
                    .map(|(pid, _)| *pid)
                    .collect();
                for pid in release_pids {
                    if let Some(rec) = self.desktop_restrained.remove(&pid) {
                        restore_single_priority(&rec);
                    }
                }
                self.desktop_fg_primary_pid = info.pid;
                if is_desktop_foreground_boost_eligible(&info.exe_name) {
                    let family = select_desktop_family_pids(info.pid, &info.stem, procs, 5);
                    for pid in family {
                        let is_sibling = pid != info.pid;
                        if let Some(rec) = promote_desktop_pid(pid, &info.exe_name, is_sibling) {
                            self.desktop_fg_boosted.push(rec);
                        }
                    }
                    if !self.desktop_fg_boosted.is_empty() {
                        self.desktop_boosts += 1;
                    }
                }
            }
        }

        // 2. Periodic Core-1 bloat + silent browser TDP restraint + build tool boost + 6GB Dual-Ch guard (~every 5s)
        if now.saturating_sub(self.last_desktop_scan_ms) < 5_000 {
            return;
        }
        self.last_desktop_scan_ms = now;

        let fg_pid = fg.map(|f| f.pid).unwrap_or(0);
        let fg_stem = fg.map(|f| f.stem.as_str());
        let live_pids: HashSet<u32> = procs.iter().map(|p| p.pid).collect();
        self.desktop_restrained.retain(|pid, _| live_pids.contains(pid));
        self.desktop_boosted_builders
            .retain(|pid, _| live_pids.contains(pid));

        let audio_pids = audio::active_audio_pids();
        let audio_stems: HashSet<String> = procs
            .iter()
            .filter(|p| audio_pids.contains(&p.pid))
            .map(|p| p.stem.clone())
            .collect();

        // Release restrained browsers if they started playing audio
        let audio_unpark_pids: Vec<u32> = self
            .desktop_restrained
            .iter()
            .filter(|(_, rec)| {
                let s = normalize_stem(&rec.image_name);
                fg_stem == Some(s.as_str()) || audio_stems.contains(&s)
            })
            .map(|(pid, _)| *pid)
            .collect();
        for pid in audio_unpark_pids {
            if let Some(rec) = self.desktop_restrained.remove(&pid) {
                restore_single_priority(&rec);
            }
        }

        let need_relief = mem_used_mb >= cfg.flex_relief_trigger_mb
            && now.saturating_sub(self.last_ram_relief_ms) >= 15_000;
        if need_relief {
            self.last_ram_relief_ms = now;
            self.total_ram_relief_passes += 1;
        }

        for p in procs {
            if p.pid == fg_pid {
                continue;
            }
            let silent_bg_browser = is_browser_family(&p.exe_name)
                && fg_stem != Some(p.stem.as_str())
                && !audio_stems.contains(&p.stem);
            if is_desktop_bloat_restraint(&p.exe_name) || silent_bg_browser {
                if let std::collections::hash_map::Entry::Vacant(e) =
                    self.desktop_restrained.entry(p.pid)
                {
                    if let Some(rec) =
                        restrain_desktop_bloat_pid(p.pid, &p.exe_name, self.logical_cpus)
                    {
                        e.insert(rec);
                    }
                }
                if need_relief && should_trim_on_relief(&p.stem, fg_stem, &audio_stems) {
                    trim_working_set(p.pid);
                }
            } else if is_desktop_build_tool(&p.exe_name) {
                if let std::collections::hash_map::Entry::Vacant(e) =
                    self.desktop_boosted_builders.entry(p.pid)
                {
                    if let Some(rec) = promote_desktop_pid(p.pid, &p.exe_name, false) {
                        e.insert(rec);
                    }
                }
            } else if need_relief
                && should_trim_on_relief(&p.stem, fg_stem, &audio_stems)
                && (is_arena_background_hog(&p.stem) || p.stem == "explorer")
            {
                trim_working_set(p.pid);
            }
        }
    }

    pub fn relief_memory_now(&mut self, _cfg: &OverdriveConfig) -> usize {
        let fg = probe_foreground_window();
        let fg_pid = fg.as_ref().map(|f| f.pid).unwrap_or(0);
        let fg_stem = fg.as_ref().map(|f| f.stem.as_str());
        let procs = enumerate_processes();
        let audio_pids = audio::active_audio_pids();
        let audio_stems: HashSet<String> = procs
            .iter()
            .filter(|p| audio_pids.contains(&p.pid))
            .map(|p| p.stem.clone())
            .collect();

        let mut trimmed = 0usize;
        for p in &procs {
            if p.pid == fg_pid {
                continue;
            }
            if should_trim_on_relief(&p.stem, fg_stem, &audio_stems) {
                trim_working_set(p.pid);
                trimmed += 1;
            }
        }
        self.last_ram_relief_ms = now_ms();
        self.total_ram_relief_passes += 1;
        trimmed
    }

    pub fn boost_and_whitelist_foreground(
        &mut self,
        cfg: &mut OverdriveConfig,
        config_path: &std::path::Path,
        mem_used_mb: u64,
        on_gpu_pref: &mut dyn FnMut(&str),
    ) -> Option<String> {
        let fg = probe_foreground_window()?;
        if is_critical_process(&fg.stem) {
            return None;
        }
        let added = cfg.add_custom_game(&fg.exe_name);
        if added {
            let _ = cfg.save_atomic(config_path);
        }
        if !fg.full_path.is_empty() {
            on_gpu_pref(&fg.full_path);
        }
        let procs = enumerate_processes();
        self.state_machine.phase = OverdrivePhase::OverdriveActive;
        self.state_machine.active_game_stem = Some(fg.stem.clone());
        self.total_boosts += 1;
        self.engage_overdrive(cfg, &procs, Some(&fg), mem_used_mb, on_gpu_pref);
        Some(fg.exe_name)
    }

    fn engage_overdrive(
        &mut self,
        cfg: &OverdriveConfig,
        procs: &[ProcessSnapshotEntry],
        fg: Option<&ForegroundInfo>,
        mem_used_mb: u64,
        on_gpu_pref: &mut dyn FnMut(&str),
    ) {
        let actual_timer = self.timer.engage(cfg.timer_resolution_100ns);
        self.journal.active_game = self.state_machine.active_game_stem.clone();
        self.journal.timer_active_100ns = actual_timer;
        self.maintain_overdrive(cfg, procs, fg, mem_used_mb, on_gpu_pref);
    }

    fn maintain_overdrive(
        &mut self,
        cfg: &OverdriveConfig,
        procs: &[ProcessSnapshotEntry],
        fg: Option<&ForegroundInfo>,
        mem_used_mb: u64,
        on_gpu_pref: &mut dyn FnMut(&str),
    ) {
        if let Some(t_actual) = self.timer.engage(cfg.timer_resolution_100ns) {
            self.journal.timer_active_100ns = Some(t_actual);
        }

        let mut active_game_stems = HashSet::new();
        if let Some(ref s) = self.state_machine.active_game_stem {
            active_game_stems.insert(s.clone());
            for comp in companion_headless_stems(s) {
                active_game_stems.insert((*comp).to_string());
            }
        }
        if let Some(f) = fg {
            if cfg.is_tracked_game(&f.exe_name, &f.full_path)
                || self.state_machine.phase == OverdrivePhase::ManualForced
            {
                active_game_stems.insert(f.stem.clone());
                for comp in companion_headless_stems(&f.stem) {
                    active_game_stems.insert((*comp).to_string());
                }
            }
        }

        let mut tracked_game_pids: HashSet<u32> = HashSet::new();
        for p in procs {
            if active_game_stems.contains(&p.stem) && !is_critical_process(&p.stem) {
                tracked_game_pids.insert(p.pid);
            }
        }

        // 1. Elevate active game + companion VM processes
        for pid in &tracked_game_pids {
            if self
                .journal
                .boosted_games
                .iter()
                .any(|b| b.pid == *pid)
            {
                continue;
            }
            if let Some(rec) = elevate_game_pid(*pid, on_gpu_pref) {
                self.journal.boosted_games.push(rec);
            }
        }

        // 2. Collect WASAPI active audio families so playing audio is never suspended
        let audio_pids = audio::active_audio_pids();
        let mut audio_active_stems = HashSet::new();
        for p in procs {
            if audio_pids.contains(&p.pid) {
                audio_active_stems.insert(p.stem.clone());
            }
        }

        let now = now_ms();
        let fg_stem = fg.map(|f| f.stem.as_str());
        let mut need_ram_relief = false;
        if mem_used_mb >= cfg.flex_relief_trigger_mb
            && now.saturating_sub(self.last_ram_relief_ms) >= 10_000
        {
            need_ram_relief = true;
            self.last_ram_relief_ms = now;
            self.total_ram_relief_passes += 1;
        }

        let mut journal_dirty = false;
        for p in procs {
            if tracked_game_pids.contains(&p.pid) {
                continue;
            }
            let policy = cfg.should_isolate_background(&p.exe_name, &active_game_stems);
            if policy == BackgroundPolicy::LeaveUntouched {
                continue;
            }

            let want_suspend = match policy {
                BackgroundPolicy::ThrottleAndSuspend => cfg.auto_suspend_enabled,
                BackgroundPolicy::BrowserFamilyCandidate => {
                    cfg.auto_suspend_enabled
                        && cfg.auto_suspend_idle_browsers
                        && self.state_machine.is_browser_idle_long_enough(
                            &p.stem,
                            now,
                            cfg.browser_idle_secs,
                            &audio_active_stems,
                            fg_stem,
                        )
                }
                BackgroundPolicy::ThrottleOnly | BackgroundPolicy::LeaveUntouched => false,
            };

            let existing_idx = self
                .journal
                .isolated
                .iter()
                .position(|r| r.pid == p.pid);

            match existing_idx {
                Some(idx) => {
                    let was_suspended = self.journal.isolated[idx].was_suspended;
                    if need_ram_relief && !was_suspended {
                        trim_working_set(p.pid);
                    }
                    if want_suspend && !was_suspended {
                        self.journal.isolated[idx].was_suspended = true;
                        let _ = self.journal.save_atomic(&self.journal_path);
                        if !suspend_pid(p.pid) {
                            self.journal.isolated[idx].was_suspended = false;
                        }
                        journal_dirty = true;
                    } else if !want_suspend && was_suspended {
                        // Browser woke up or audio started -> resume cleanly
                        resume_pid(p.pid);
                        self.journal.isolated[idx].was_suspended = false;
                        journal_dirty = true;
                    }
                }
                None => {
                    if let Some(mut rec) =
                        throttle_background_pid(p.pid, &p.exe_name, self.logical_cpus)
                    {
                        if need_ram_relief {
                            trim_working_set(p.pid);
                        }
                        if want_suspend {
                            rec.was_suspended = true;
                            self.journal.isolated.push(rec);
                            // Write-ahead persistence before NtSuspendProcess
                            let _ = self.journal.save_atomic(&self.journal_path);
                            if !suspend_pid(p.pid) {
                                if let Some(last) = self.journal.isolated.last_mut() {
                                    last.was_suspended = false;
                                }
                            }
                        } else {
                            self.journal.isolated.push(rec);
                        }
                        journal_dirty = true;
                    }
                }
            }
        }

        if journal_dirty {
            let _ = self.journal.save_atomic(&self.journal_path);
        }
    }

    pub fn restrained_browsers_count(&self) -> usize {
        self.desktop_restrained
            .values()
            .filter(|rec| is_browser_family(&rec.image_name))
            .count()
    }

    pub fn snapshot_stats(&self) -> GuardianStats {
        let suspended_count = self
            .journal
            .isolated
            .iter()
            .filter(|r| r.was_suspended)
            .count();
        GuardianStats {
            phase: match self.state_machine.phase {
                OverdrivePhase::Standby => "Standby".to_string(),
                OverdrivePhase::OverdriveActive => "OverdriveActive".to_string(),
                OverdrivePhase::ManualForced => "ManualForced".to_string(),
            },
            active_game: self.state_machine.active_game_stem.clone(),
            desktop_fg_app: self
                .desktop_fg_boosted
                .first()
                .map(|r| normalize_stem(&r.image_name)),
            desktop_bloat_count: self.desktop_restrained.len(),
            desktop_boosts: self.desktop_boosts,
            unknown_fullscreen_candidate: self.unknown_fullscreen_candidate.clone(),
            throttled_count: self.journal.isolated.len(),
            suspended_count,
            timer_engaged_ms: self.journal.timer_active_100ns.map(|v| v as f64 / 10_000.0),
            total_boosts: self.total_boosts,
            total_ram_relief_passes: self.total_ram_relief_passes,
        }
    }
}

impl Drop for ProcessGuardian {
    fn drop(&mut self) {
        self.release_overdrive();
    }
}

fn find_running_tracked_game(
    cfg: &OverdriveConfig,
    procs: &[ProcessSnapshotEntry],
) -> Option<String> {
    let mut path_cache: HashMap<u32, String> = HashMap::new();
    for p in procs {
        if cfg.is_tracked_game(&p.exe_name, "") {
            return Some(p.stem.clone());
        }
        // Only query full path for non-critical non-exclusion candidates to stay ultra-lightweight
        if !is_critical_process(&p.stem)
            && !crate::config::is_fullscreen_non_game(&p.exe_name)
        {
            let full = path_cache
                .entry(p.pid)
                .or_insert_with(|| {
                    query_process_identity(p.pid)
                        .map(|(_, path)| path)
                        .unwrap_or_default()
                });
            if cfg.is_tracked_game(&p.exe_name, full) {
                return Some(p.stem.clone());
            }
        }
    }
    None
}

pub fn select_desktop_family_pids(
    fg_pid: u32,
    fg_stem: &str,
    procs: &[ProcessSnapshotEntry],
    max_total: usize,
) -> Vec<u32> {
    let mut out = Vec::with_capacity(max_total.max(1));
    if fg_pid > 4 {
        out.push(fg_pid);
    }
    let stem_low = normalize_stem(fg_stem);
    for p in procs {
        if out.len() >= max_total {
            break;
        }
        if p.pid != fg_pid && p.stem == stem_low {
            out.push(p.pid);
        }
    }
    out
}

pub fn should_skip_desktop_promotion(orig_priority: u32, is_sibling: bool) -> bool {
    if orig_priority == HIGH_PRIORITY_CLASS.0 {
        return true;
    }
    is_sibling
        && (orig_priority == IDLE_PRIORITY_CLASS.0
            || orig_priority == BELOW_NORMAL_PRIORITY_CLASS.0)
}

fn promote_desktop_pid(
    pid: u32,
    exe_name: &str,
    is_sibling: bool,
) -> Option<IsolatedProcessRecord> {
    let (creation_time, _) = query_process_identity(pid)?;
    let h = OwnedHandle::open(
        PROCESS_SET_INFORMATION.0 | PROCESS_QUERY_LIMITED_INFORMATION.0,
        pid,
    )?;
    let orig_priority = unsafe { GetPriorityClass(h.raw()) };
    if should_skip_desktop_promotion(orig_priority, is_sibling) {
        return None;
    }
    unsafe {
        let _ = SetPriorityClass(h.raw(), ABOVE_NORMAL_PRIORITY_CLASS);
    }
    set_eco_qos(h.raw(), false);
    let _ = set_nt_uint(h.raw(), PROCESS_IO_PRIORITY, IO_PRIORITY_NORMAL);
    let _ = set_nt_uint(h.raw(), PROCESS_PAGE_PRIORITY, PAGE_PRIORITY_NORMAL);
    Some(IsolatedProcessRecord {
        pid,
        creation_time,
        image_name: exe_name.to_string(),
        orig_priority: if orig_priority == 0 {
            NORMAL_PRIORITY_CLASS.0
        } else {
            orig_priority
        },
        orig_affinity: 0,
        was_suspended: false,
    })
}

fn restrain_desktop_bloat_pid(
    pid: u32,
    exe_name: &str,
    logical_cpus: u32,
) -> Option<IsolatedProcessRecord> {
    let (creation_time, _) = query_process_identity(pid)?;
    let h = OwnedHandle::open(
        PROCESS_SET_INFORMATION.0 | PROCESS_QUERY_INFORMATION.0,
        pid,
    )
    .or_else(|| {
        OwnedHandle::open(
            PROCESS_SET_INFORMATION.0 | PROCESS_QUERY_LIMITED_INFORMATION.0,
            pid,
        )
    })?;
    let orig_priority = unsafe { GetPriorityClass(h.raw()) };
    let mut proc_mask = 0usize;
    let mut sys_mask = 0usize;
    let has_aff = unsafe { GetProcessAffinityMask(h.raw(), &mut proc_mask, &mut sys_mask) }.is_ok();

    unsafe {
        let _ = SetPriorityClass(h.raw(), BELOW_NORMAL_PRIORITY_CLASS);
    }
    set_eco_qos(h.raw(), true);
    let _ = set_nt_uint(h.raw(), PROCESS_IO_PRIORITY, IO_PRIORITY_LOW);
    let _ = set_nt_uint(h.raw(), PROCESS_PAGE_PRIORITY, PAGE_PRIORITY_LOW);
    if has_aff {
        if let Some(bg_mask) = compute_background_affinity_mask(logical_cpus, sys_mask) {
            unsafe {
                let _ = SetProcessAffinityMask(h.raw(), bg_mask);
            }
        }
    }
    Some(IsolatedProcessRecord {
        pid,
        creation_time,
        image_name: exe_name.to_string(),
        orig_priority: if orig_priority == 0 {
            NORMAL_PRIORITY_CLASS.0
        } else {
            orig_priority
        },
        orig_affinity: proc_mask,
        was_suspended: false,
    })
}

fn restore_single_priority(rec: &IsolatedProcessRecord) {
    let live_ct = query_process_identity(rec.pid).map(|(ct, _)| ct);
    if !matches_process_identity(rec, live_ct) {
        return;
    }
    if let Some(h) = OwnedHandle::open(
        PROCESS_SET_INFORMATION.0 | PROCESS_QUERY_LIMITED_INFORMATION.0,
        rec.pid,
    ) {
        unsafe {
            let _ = SetPriorityClass(
                h.raw(),
                windows::Win32::System::Threading::PROCESS_CREATION_FLAGS(rec.orig_priority),
            );
        }
        set_eco_qos(h.raw(), false);
        let _ = set_nt_uint(h.raw(), PROCESS_IO_PRIORITY, IO_PRIORITY_NORMAL);
        let _ = set_nt_uint(h.raw(), PROCESS_PAGE_PRIORITY, PAGE_PRIORITY_NORMAL);
        if rec.orig_affinity != 0 {
            unsafe {
                let _ = SetProcessAffinityMask(h.raw(), rec.orig_affinity);
            }
        }
    }
}

fn elevate_game_pid(
    pid: u32,
    on_gpu_pref: &mut dyn FnMut(&str),
) -> Option<IsolatedProcessRecord> {
    let (creation_time, full_path) = query_process_identity(pid)?;
    if !full_path.is_empty() {
        on_gpu_pref(&full_path);
    }
    let h = OwnedHandle::open(
        PROCESS_SET_INFORMATION.0 | PROCESS_QUERY_LIMITED_INFORMATION.0,
        pid,
    )?;
    let orig_priority = unsafe { GetPriorityClass(h.raw()) };
    let mut proc_mask = 0usize;
    let mut sys_mask = 0usize;
    let _ = unsafe { GetProcessAffinityMask(h.raw(), &mut proc_mask, &mut sys_mask) };

    unsafe {
        let _ = SetPriorityClass(h.raw(), HIGH_PRIORITY_CLASS);
    }
    set_eco_qos(h.raw(), false);
    if !set_nt_uint(h.raw(), PROCESS_IO_PRIORITY, IO_PRIORITY_HIGH) {
        let _ = set_nt_uint(h.raw(), PROCESS_IO_PRIORITY, IO_PRIORITY_NORMAL);
    }
    let _ = set_nt_uint(h.raw(), PROCESS_PAGE_PRIORITY, PAGE_PRIORITY_NORMAL);
    if sys_mask != 0 {
        unsafe {
            let _ = SetProcessAffinityMask(h.raw(), sys_mask);
        }
    }

    let exe_name = full_path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("game.exe")
        .to_string();

    Some(IsolatedProcessRecord {
        pid,
        creation_time,
        image_name: exe_name,
        orig_priority: if orig_priority == 0 {
            NORMAL_PRIORITY_CLASS.0
        } else {
            orig_priority
        },
        orig_affinity: proc_mask,
        was_suspended: false,
    })
}

fn throttle_background_pid(
    pid: u32,
    exe_name: &str,
    logical_cpus: u32,
) -> Option<IsolatedProcessRecord> {
    let (creation_time, _) = query_process_identity(pid)?;
    let h = OwnedHandle::open(
        PROCESS_SET_INFORMATION.0 | PROCESS_QUERY_INFORMATION.0,
        pid,
    )
    .or_else(|| {
        OwnedHandle::open(
            PROCESS_SET_INFORMATION.0 | PROCESS_QUERY_LIMITED_INFORMATION.0,
            pid,
        )
    })?;

    let orig_priority = unsafe { GetPriorityClass(h.raw()) };
    let mut proc_mask = 0usize;
    let mut sys_mask = 0usize;
    let has_aff = unsafe { GetProcessAffinityMask(h.raw(), &mut proc_mask, &mut sys_mask) }.is_ok();

    unsafe {
        let _ = SetPriorityClass(h.raw(), IDLE_PRIORITY_CLASS);
    }
    set_eco_qos(h.raw(), true);
    let _ = set_nt_uint(h.raw(), PROCESS_IO_PRIORITY, IO_PRIORITY_LOW);
    let _ = set_nt_uint(h.raw(), PROCESS_PAGE_PRIORITY, PAGE_PRIORITY_LOW);

    if has_aff {
        if let Some(bg_mask) = compute_background_affinity_mask(logical_cpus, sys_mask) {
            unsafe {
                let _ = SetProcessAffinityMask(h.raw(), bg_mask);
            }
        }
    }

    Some(IsolatedProcessRecord {
        pid,
        creation_time,
        image_name: exe_name.to_string(),
        orig_priority: if orig_priority == 0 {
            NORMAL_PRIORITY_CLASS.0
        } else {
            orig_priority
        },
        orig_affinity: proc_mask,
        was_suspended: false,
    })
}

fn trim_working_set(pid: u32) {
    if let Some(h) = OwnedHandle::open(PROCESS_SET_QUOTA.0 | PROCESS_QUERY_LIMITED_INFORMATION.0, pid)
    {
        unsafe {
            let _ = EmptyWorkingSet(h.raw());
        }
    }
}

fn suspend_pid(pid: u32) -> bool {
    if let Some(h) = OwnedHandle::open(PROCESS_SUSPEND_RESUME, pid) {
        unsafe { NtSuspendProcess(h.raw().0) == 0 }
    } else {
        false
    }
}

fn resume_pid(pid: u32) -> bool {
    if let Some(h) = OwnedHandle::open(PROCESS_SUSPEND_RESUME, pid) {
        unsafe { NtResumeProcess(h.raw().0) == 0 }
    } else {
        false
    }
}

fn restore_journal_records(journal: &ActiveSessionJournal) {
    for rec in &journal.isolated {
        let live_ct = query_process_identity(rec.pid).map(|(ct, _)| ct);
        if !matches_process_identity(rec, live_ct) {
            continue;
        }
        if rec.was_suspended {
            resume_pid(rec.pid);
        }
        if let Some(h) = OwnedHandle::open(
            PROCESS_SET_INFORMATION.0 | PROCESS_QUERY_LIMITED_INFORMATION.0,
            rec.pid,
        ) {
            unsafe {
                let _ = SetPriorityClass(
                    h.raw(),
                    windows::Win32::System::Threading::PROCESS_CREATION_FLAGS(rec.orig_priority),
                );
            }
            set_eco_qos(h.raw(), false);
            let _ = set_nt_uint(h.raw(), PROCESS_IO_PRIORITY, IO_PRIORITY_NORMAL);
            let _ = set_nt_uint(h.raw(), PROCESS_PAGE_PRIORITY, PAGE_PRIORITY_NORMAL);
            if rec.orig_affinity != 0 {
                unsafe {
                    let _ = SetProcessAffinityMask(h.raw(), rec.orig_affinity);
                }
            }
        }
    }

    for rec in &journal.boosted_games {
        let live_ct = query_process_identity(rec.pid).map(|(ct, _)| ct);
        if !matches_process_identity(rec, live_ct) {
            continue;
        }
        if let Some(h) = OwnedHandle::open(
            PROCESS_SET_INFORMATION.0 | PROCESS_QUERY_LIMITED_INFORMATION.0,
            rec.pid,
        ) {
            unsafe {
                let _ = SetPriorityClass(
                    h.raw(),
                    windows::Win32::System::Threading::PROCESS_CREATION_FLAGS(rec.orig_priority),
                );
            }
            let _ = set_nt_uint(h.raw(), PROCESS_IO_PRIORITY, IO_PRIORITY_NORMAL);
        }
    }
}

pub fn wide_str_from_slice(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..end])
}

pub fn should_trim_on_relief(
    stem: &str,
    fg_stem: Option<&str>,
    audio_stems: &HashSet<String>,
) -> bool {
    if stem == "explorer" {
        // Working-set trim cleanly releases stale Explorer shell cache without freezing or throttling Shell
        return fg_stem != Some("explorer");
    }
    !(stem.is_empty()
        || is_os_no_touch_system(stem)
        || is_desktop_build_tool(stem)
        || stem == "magpie"
        || fg_stem == Some(stem)
        || audio_stems.contains(stem))
}

pub fn unused_wide_helper(s: &str) -> Vec<u16> {
    to_wide_null(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_affinity_masks_background_to_core1_when_4_logical_cpus() {
        // 4 logical CPUs (Core 0 = 0b0011, Core 1 = 0b1100)
        assert_eq!(compute_background_affinity_mask(4, 0b1111), Some(0b1100));
        // Fewer than 4 logical CPUs -> no masking
        assert_eq!(compute_background_affinity_mask(2, 0b0011), None);
        // If OS system mask only exposes Core 0 -> returns None safely
        assert_eq!(compute_background_affinity_mask(4, 0b0011), None);
    }

    #[test]
    fn desktop_family_selector_caps_siblings_and_includes_fg_pid() {
        let procs = (100u32..112u32)
            .map(|pid| ProcessSnapshotEntry {
                pid,
                exe_name: "Antigravity.exe".to_string(),
                stem: "antigravity".to_string(),
                full_path: String::new(),
                creation_time: 1,
            })
            .collect::<Vec<_>>();
        let selected = select_desktop_family_pids(105, "Antigravity.exe", &procs, 5);
        assert_eq!(selected.len(), 5);
        assert_eq!(selected[0], 105);
        assert!(should_skip_desktop_promotion(IDLE_PRIORITY_CLASS.0, true));
        assert!(!should_skip_desktop_promotion(NORMAL_PRIORITY_CLASS.0, true));
        assert!(should_skip_desktop_promotion(HIGH_PRIORITY_CLASS.0, false));
    }

    #[test]
    fn enumerate_processes_contains_nonempty_stems_and_excludes_self() {
        let procs = enumerate_processes();
        let self_pid = std::process::id();
        assert!(!procs.is_empty());
        assert!(procs.iter().all(|p| p.pid != self_pid && !p.stem.is_empty()));
    }

    #[test]
    fn relief_filter_spares_foreground_audio_os_and_magpie_while_trimming_bg_hogs() {
        let mut audio = HashSet::new();
        audio.insert("brave".to_string());

        assert!(!should_trim_on_relief("dwm", Some("code"), &audio));
        assert!(!should_trim_on_relief("audiodg", Some("code"), &audio));
        assert!(!should_trim_on_relief("rustc", Some("code"), &audio));
        assert!(!should_trim_on_relief("magpie", Some("gta5"), &audio));
        assert!(!should_trim_on_relief("code", Some("code"), &audio));
        assert!(!should_trim_on_relief("brave", Some("code"), &audio));
        assert!(should_trim_on_relief("explorer", Some("code"), &audio));
        assert!(!should_trim_on_relief("explorer", Some("explorer"), &audio));
        assert!(should_trim_on_relief("onedrive", Some("code"), &audio));
        assert!(should_trim_on_relief("translucenttb", Some("code"), &audio));
        assert!(should_trim_on_relief("msedge", Some("code"), &audio));
    }
}
