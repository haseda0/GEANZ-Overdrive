use crate::config::is_critical_process;
use crate::guardian::query_process_identity;
use crate::telemetry::to_wide_null;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsW, EnumDisplaySettingsW, CDS_FULLSCREEN, DEVMODEW,
    DISP_CHANGE_SUCCESSFUL, DM_BITSPERPEL, DM_DISPLAYFREQUENCY, DM_PELSHEIGHT, DM_PELSWIDTH,
    ENUM_CURRENT_SETTINGS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_OPTION_NON_VOLATILE,
    REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
    VK_LSHIFT, VK_LWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetSystemMetrics, GetWindowThreadProcessId, SetForegroundWindow,
    SetWindowPos, ShowWindow, SystemParametersInfoW, ANIMATIONINFO, SM_CXSCREEN, SM_CYSCREEN,
    SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETANIMATION, SWP_FRAMECHANGED, SWP_NOZORDER,
    SW_RESTORE,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;
const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const WINDOW_METRICS_SUBKEY: &str = "Control Panel\\Desktop\\WindowMetrics";
const GPU_PREFS_SUBKEY: &str = "Software\\Microsoft\\DirectX\\UserGpuPreferences";
pub const STARTUP_VALUE_NAME: &str = "GEANZOverdrive";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StartupEntry {
    pub name: String,
    pub command: String,
    pub is_bloat_candidate: bool,
    pub is_protected: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct StartupBackupStore {
    pub disabled_entries: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct DewaMigrationBackup {
    pub dewa_task_existed: bool,
    pub dewa_task_was_enabled: bool,
    pub migrated_at_epoch_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct CleanupSummary {
    pub files_removed: usize,
    pub mb_freed: f64,
    pub dns_flushed: bool,
}

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("GEANZ-Overdrive")
}

pub fn is_startup_bloat_candidate(name: &str, cmd: &str) -> bool {
    let low_n = name.to_ascii_lowercase();
    let low_c = cmd.to_ascii_lowercase();
    low_n.contains("googlechromeautolaunch")
        || low_n == "gemini"
        || low_c.contains("geminiapplauncher")
        || low_n.contains("onedrive")
        || low_c.contains("onedrive")
        || low_c.contains("googledrivefs")
}

pub fn is_protected_startup(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    low == "geanzoverdrive" || low.contains("dewacolor") || low.contains("securityhealth")
}

pub fn list_hkcu_run_entries() -> Vec<StartupEntry> {
    let mut entries = Vec::new();
    let sub_w = to_wide_null(RUN_SUBKEY);
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub_w.as_ptr()), 0, KEY_READ, &mut hkey) }
        .is_err()
    {
        return entries;
    }

    let mut index = 0u32;
    loop {
        let mut name_buf = vec![0u16; 260];
        let mut name_len = name_buf.len() as u32;
        let mut val_type = 0u32;
        let mut data_buf = vec![0u8; 2048];
        let mut data_len = data_buf.len() as u32;

        let res = unsafe {
            RegEnumValueW(
                hkey,
                index,
                windows::core::PWSTR(name_buf.as_mut_ptr()),
                &mut name_len,
                None,
                Some(&mut val_type),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        if res.is_err() {
            break;
        }
        index += 1;
        if val_type != REG_SZ.0 {
            continue;
        }
        let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        let u16_slice: Vec<u16> = data_buf[..data_len as usize]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let end = u16_slice
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(u16_slice.len());
        let command = String::from_utf16_lossy(&u16_slice[..end]);
        let is_protected = is_protected_startup(&name);
        let is_bloat_candidate = !is_protected && is_startup_bloat_candidate(&name, &command);
        entries.push(StartupEntry {
            name,
            command,
            is_bloat_candidate,
            is_protected,
        });
    }

    unsafe {
        let _ = RegCloseKey(hkey);
    }
    entries
}

pub fn load_startup_backup(path: &Path) -> StartupBackupStore {
    if let Ok(raw) = std::fs::read_to_string(path) {
        if let Ok(store) = serde_json::from_str::<StartupBackupStore>(&raw) {
            return store;
        }
    }
    StartupBackupStore::default()
}

pub fn save_startup_backup(path: &Path, store: &StartupBackupStore) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(store)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn disable_startup_entry(name: &str, backup_path: &Path) -> anyhow::Result<bool> {
    if is_protected_startup(name) {
        return Ok(false);
    }
    let entries = list_hkcu_run_entries();
    let Some(entry) = entries.into_iter().find(|e| e.name.eq_ignore_ascii_case(name)) else {
        return Ok(false);
    };

    let mut store = load_startup_backup(backup_path);
    store
        .disabled_entries
        .insert(entry.name.clone(), entry.command);
    save_startup_backup(backup_path, &store)?;
    delete_reg_sz(HKEY_CURRENT_USER, RUN_SUBKEY, &entry.name)?;
    Ok(true)
}

pub fn restore_startup_entry(name: &str, backup_path: &Path) -> anyhow::Result<bool> {
    let mut store = load_startup_backup(backup_path);
    let Some(cmd) = store.disabled_entries.remove(name) else {
        return Ok(false);
    };
    set_reg_sz(HKEY_CURRENT_USER, RUN_SUBKEY, name, &cmd)?;
    save_startup_backup(backup_path, &store)?;
    Ok(true)
}

pub fn ensure_high_perf_gpu_preference(exe_path: &str, backup_path: &Path) {
    if exe_path.trim().is_empty() {
        return;
    }
    let cur = read_reg_sz_hkcu(GPU_PREFS_SUBKEY, exe_path);
    if let Some(ref val) = cur {
        if val.contains("GpuPreference=2;") {
            return;
        }
    }
    let mut backups: HashMap<String, Option<String>> = std::fs::read_to_string(backup_path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    backups.entry(exe_path.to_string()).or_insert(cur);
    if let Some(parent) = backup_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(&backups) {
        let _ = std::fs::write(backup_path, json);
    }
    let _ = set_reg_sz(
        HKEY_CURRENT_USER,
        GPU_PREFS_SUBKEY,
        exe_path,
        "GpuPreference=2;SwapEffectUpgradeEnable=1;",
    );
}

pub fn install_autostart_and_migrate_dewa(exe_path: &Path) -> anyhow::Result<String> {
    let data_dir = app_data_dir();
    std::fs::create_dir_all(&data_dir)?;
    let exe_str = exe_path.to_string_lossy();
    // Register battery-safe, unlimited-runtime Scheduled Task detached from any terminal Job Object
    // alongside HKCU Run fallback cleanly (prefer Scheduled Task so no duplicate process launches)
    let _ = delete_reg_sz(HKEY_CURRENT_USER, RUN_SUBKEY, STARTUP_VALUE_NAME);
    register_daemon_scheduled_task(&exe_str)?;

    // Check & migrate Dewa_Foreground_Governor safely
    let task_query = Command::new("schtasks")
        .args(["/Query", "/TN", "Dewa_Foreground_Governor", "/FO", "LIST"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let mut migrated = false;
    if let Ok(out) = task_query {
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let backup = DewaMigrationBackup {
                dewa_task_existed: true,
                dewa_task_was_enabled: !stdout.contains("Disabled"),
                migrated_at_epoch_secs: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            };
            let _ = std::fs::write(
                data_dir.join("dewa_migration_backup.json"),
                serde_json::to_string_pretty(&backup)?,
            );
            let _ = Command::new("schtasks")
                .args(["/Change", "/TN", "Dewa_Foreground_Governor", "/DISABLE"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            migrated = true;
        }
    }

    for proc_img in ["DewaGovernor.exe", "SetTimerResolution.exe"] {
        let _ = Command::new("taskkill")
            .args(["/F", "/IM", proc_img])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    create_desktop_shortcut(&exe_str)?;
    Ok(if migrated {
        "Installed startup entry, desktop shortcut, and migrated Dewa_Foreground_Governor safely."
            .to_string()
    } else {
        "Installed startup entry and desktop shortcut cleanly.".to_string()
    })
}

pub fn uninstall_autostart(restore_dewa: bool) -> anyhow::Result<String> {
    let _ = delete_reg_sz(HKEY_CURRENT_USER, RUN_SUBKEY, STARTUP_VALUE_NAME);
    let _ = Command::new("schtasks")
        .args(["/Delete", "/TN", "GEANZ_Overdrive_Daemon", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    if let Some(desktop) = desktop_shortcut_path() {
        let _ = std::fs::remove_file(desktop);
    }
    let _ = Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "Remove-Item (Join-Path ([Environment]::GetFolderPath('Desktop')) 'GEANZ Overdrive.lnk') -Force -ErrorAction SilentlyContinue",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    if restore_dewa {
        let backup_path = app_data_dir().join("dewa_migration_backup.json");
        if let Ok(raw) = std::fs::read_to_string(&backup_path) {
            if let Ok(b) = serde_json::from_str::<DewaMigrationBackup>(&raw) {
                if b.dewa_task_existed && b.dewa_task_was_enabled {
                    let _ = Command::new("schtasks")
                        .args(["/Change", "/TN", "Dewa_Foreground_Governor", "/ENABLE"])
                        .creation_flags(CREATE_NO_WINDOW)
                        .output();
                    let _ = Command::new("schtasks")
                        .args(["/Run", "/TN", "Dewa_Foreground_Governor"])
                        .creation_flags(CREATE_NO_WINDOW)
                        .output();
                }
            }
        }
        return Ok("Removed GEANZOverdrive startup and restored Dewa_Foreground_Governor.".to_string());
    }
    Ok("Removed GEANZOverdrive from Windows startup.".to_string())
}

fn register_daemon_scheduled_task(exe_str: &str) -> anyhow::Result<()> {
    let exe_esc = exe_str.replace('\'', "''");
    let ps_script = format!(
        "$act = New-ScheduledTaskAction -Execute '{exe_esc}' -Argument '--daemon'; \
         $trg = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME; \
         $pri = New-ScheduledTaskPrincipal -UserId $env:USERNAME -LogonType Interactive -RunLevel Limited; \
         $set = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Seconds 0) -MultipleInstances IgnoreNew; \
         Register-ScheduledTask -TaskName 'GEANZ_Overdrive_Daemon' -Action $act -Trigger $trg -Principal $pri -Settings $set -Force | Out-Null"
    );
    let out = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if !out.status.success() {
        let run_cmd = format!("\"{exe_str}\" --daemon");
        set_reg_sz(HKEY_CURRENT_USER, RUN_SUBKEY, STARTUP_VALUE_NAME, &run_cmd)?;
    }
    Ok(())
}

fn desktop_shortcut_path() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(|u| PathBuf::from(u).join("Desktop").join("GEANZ Overdrive.lnk"))
}

fn create_desktop_shortcut(exe_str: &str) -> anyhow::Result<()> {
    let exe_esc = exe_str.replace('\'', "''");
    let ps_script = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $desk = $ws.SpecialFolders('Desktop'); \
         $lnk = Join-Path $desk 'GEANZ Overdrive.lnk'; \
         $s = $ws.CreateShortcut($lnk); \
         $s.TargetPath = '{exe_esc}'; \
         $s.Arguments = '--hud'; \
         $s.Description = 'GEANZ Overdrive Native Gaming Cockpit'; \
         $s.Save()"
    );
    let _ = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps_script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    Ok(())
}

pub fn clean_safe_caches_and_flush_dns() -> CleanupSummary {
    let mut dirs = Vec::new();
    if let Some(t) = std::env::var_os("TEMP") {
        dirs.push(PathBuf::from(t));
    }
    dirs.push(PathBuf::from("C:\\Windows\\Temp"));
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let l = PathBuf::from(local);
        dirs.push(l.join("CrashDumps"));
        dirs.push(l.join("D3DSCache"));
        dirs.push(l.join("pip").join("Cache"));
    }
    dirs.push(PathBuf::from("O:\\Cache\\D3DSCache"));
    dirs.push(PathBuf::from("O:\\Cache\\pip"));
    dirs.push(PathBuf::from("O:\\Cache\\npm"));

    let mut summary = clean_unlocked_files_in_dirs(&dirs);
    summary.dns_flushed = Command::new("ipconfig")
        .arg("/flushdns")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    summary
}

pub fn clean_unlocked_files_in_dirs(dirs: &[PathBuf]) -> CleanupSummary {
    let mut removed = 0usize;
    let mut freed_bytes = 0u64;
    for dir in dirs {
        if !dir.exists() {
            continue;
        }
        clean_dir_recursive(dir, false, &mut removed, &mut freed_bytes);
    }
    CleanupSummary {
        files_removed: removed,
        mb_freed: ((freed_bytes as f64 / (1024.0 * 1024.0)) * 10.0).round() / 10.0,
        dns_flushed: false,
    }
}

fn clean_dir_recursive(dir: &Path, remove_empty_self: bool, removed: &mut usize, freed: &mut u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            clean_dir_recursive(&path, true, removed, freed);
        } else if meta.is_file() {
            let sz = meta.len();
            if std::fs::remove_file(&path).is_ok() {
                *removed += 1;
                *freed += sz;
            }
        }
    }
    if remove_empty_self {
        let _ = std::fs::remove_dir(dir);
    }
}

pub fn is_ui_snap_enabled() -> bool {
    read_reg_sz_hkcu(WINDOW_METRICS_SUBKEY, "MinAnimate")
        .map(|v| v.trim() == "0")
        .unwrap_or(false)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UiSnapBackup {
    pub prev_min_animate: String,
}

pub fn set_instant_ui_snap(enable: bool, backup_path: &Path) -> anyhow::Result<()> {
    if !backup_path.exists() {
        let prev = read_reg_sz_hkcu(WINDOW_METRICS_SUBKEY, "MinAnimate")
            .unwrap_or_else(|| "1".to_string());
        if let Some(parent) = backup_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bak = UiSnapBackup {
            prev_min_animate: prev,
        };
        std::fs::write(backup_path, serde_json::to_string_pretty(&bak)?)?;
    }

    let val = if enable { "0" } else { "1" };
    set_reg_sz(HKEY_CURRENT_USER, WINDOW_METRICS_SUBKEY, "MinAnimate", val)?;
    let mut anim = ANIMATIONINFO {
        cbSize: std::mem::size_of::<ANIMATIONINFO>() as u32,
        iMinAnimate: if enable { 0 } else { 1 },
    };
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_SETANIMATION,
            anim.cbSize,
            Some((&mut anim as *mut ANIMATIONINFO).cast()),
            SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
        );
    }
    Ok(())
}

pub fn default_gta5_settings_path() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").map(|u| {
        PathBuf::from(u)
            .join("Documents")
            .join("Rockstar Games")
            .join("GTA V")
            .join("settings.xml")
    })
}

pub fn optimize_gta5_settings_xml(path: &Path) -> anyhow::Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    let bak = path.with_extension("xml.geanz.bak");
    if !bak.exists() {
        std::fs::copy(path, &bak)?;
    }
    let mut xml = std::fs::read_to_string(path)?;
    let patches = [
        ("MSAA", "0"),
        ("ShadowQuality", "0"),
        ("GrassQuality", "0"),
        ("ReflectionQuality", "0"),
        ("ReflectionMSAA", "0"),
        ("PostFX", "0"),
        ("WaterQuality", "0"),
        ("ParticlesQuality", "0"),
        ("ScreenWidth", "1280"),
        ("ScreenHeight", "720"),
        ("DX_Version", "1"),
    ];
    for (tag, val) in patches {
        xml = replace_xml_value_tag(&xml, tag, val);
    }
    std::fs::write(path, xml)?;
    Ok(true)
}

fn replace_xml_value_tag(xml: &str, tag: &str, new_val: &str) -> String {
    let needle = format!("<{tag} value=\"");
    if let Some(start) = xml.find(&needle) {
        let val_start = start + needle.len();
        if let Some(rel_end) = xml[val_start..].find('"') {
            let mut out = String::with_capacity(xml.len());
            out.push_str(&xml[..val_start]);
            out.push_str(new_val);
            out.push_str(&xml[val_start + rel_end..]);
            return out;
        }
    }
    xml.to_string()
}

pub fn magpie_exe_path() -> PathBuf {
    app_data_dir().join("magpie").join("Magpie.exe")
}

pub fn is_magpie_installed() -> bool {
    magpie_exe_path().exists()
}

pub fn magpie_config_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("Magpie")
        .join("config")
        .join("v5")
        .join("config.json")
}

/// Ensures Magpie uses instant 0s countdown and AMD FSR (scalingMode index 1) cleanly.
pub fn ensure_magpie_fsr_config(cfg_path: &Path) -> anyhow::Result<bool> {
    if !cfg_path.exists() {
        return Ok(false);
    }
    let raw = std::fs::read_to_string(cfg_path)?;
    let mut root: serde_json::Value = serde_json::from_str(&raw)?;
    if let Some(obj) = root.as_object_mut() {
        obj.insert("countdownSeconds".to_string(), serde_json::json!(0));
        obj.insert("showNotifyIcon".to_string(), serde_json::json!(true));
        if let Some(profiles) = obj.get_mut("profiles").and_then(|p| p.as_array_mut()) {
            if let Some(first) = profiles.first_mut().and_then(|p| p.as_object_mut()) {
                // Index 1 in Magpie v0.13 default scalingModes = FSR (EASU + RCAS)
                first.insert("scalingMode".to_string(), serde_json::json!(1));
            }
        }
    }
    let tmp = cfg_path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&root)?)?;
    std::fs::rename(&tmp, cfg_path)?;
    Ok(true)
}

pub fn launch_magpie_fsr() -> anyhow::Result<bool> {
    let exe = magpie_exe_path();
    if !exe.exists() {
        return Ok(false);
    }
    let _ = ensure_magpie_fsr_config(&magpie_config_path());
    Command::new(&exe)
        .arg("-t")
        .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
        .spawn()?;
    Ok(true)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MicroBenchResult {
    pub cpu_threads: usize,
    pub cpu_mops_per_sec: f64,
    pub mem_stream_gb_per_sec: f64,
    pub optane_temp_dir: String,
    pub optane_write_mb_per_sec: f64,
    pub optane_read_mb_per_sec: f64,
}

pub fn run_quick_system_benchmark() -> MicroBenchResult {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    // 1. Multi-thread CPU integer throughput (~500ms window)
    let total_iters = Arc::new(AtomicU64::new(0));
    let cpu_start = Instant::now();
    let handles: Vec<_> = (0..threads)
        .map(|tid| {
            let acc = Arc::clone(&total_iters);
            std::thread::spawn(move || {
                let mut x = (tid as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1);
                let mut ops = 0u64;
                let deadline = Instant::now() + std::time::Duration::from_millis(500);
                while Instant::now() < deadline {
                    for _ in 0..100_000u32 {
                        x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                        x ^= x >> 27;
                    }
                    ops += 100_000;
                }
                std::hint::black_box(x);
                acc.fetch_add(ops, Ordering::Relaxed);
            })
        })
        .collect();
    for h in handles {
        let _ = h.join();
    }
    let cpu_secs = cpu_start.elapsed().as_secs_f64().max(0.001);
    let cpu_mops_per_sec = ((total_iters.load(Ordering::Relaxed) as f64 / 1_000_000.0) / cpu_secs * 10.0).round() / 10.0;

    // 2. Dual-channel memory bandwidth probe (32 MB sequential fill + checksum scan)
    let bytes = 32 * 1024 * 1024;
    let words = bytes / 8;
    let mut buf = vec![0u64; words];
    let mem_start = Instant::now();
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = (i as u64).wrapping_mul(0x517cc1b727220a95);
    }
    let mut sum = 0u64;
    for &v in &buf {
        sum = sum.wrapping_add(v);
    }
    std::hint::black_box(sum);
    let mem_secs = mem_start.elapsed().as_secs_f64().max(0.0001);
    let mem_stream_gb_per_sec = ((((bytes * 2) as f64) / (1024.0 * 1024.0 * 1024.0)) / mem_secs * 100.0).round() / 100.0;

    // 3. Optane O:\Temp (or system temp) 16 MB sync write + read speed
    let bench_dir = if Path::new("O:\\Temp").exists() {
        PathBuf::from("O:\\Temp")
    } else {
        std::env::temp_dir()
    };
    let tmp_file = bench_dir.join(format!(".geanz_bench_{}.bin", std::process::id()));
    let io_chunk = vec![0xA5u8; 16 * 1024 * 1024];
    let w_start = Instant::now();
    if let Ok(mut f) = std::fs::File::create(&tmp_file) {
        let _ = f.write_all(&io_chunk);
        let _ = f.sync_all();
    }
    let w_secs = w_start.elapsed().as_secs_f64().max(0.001);
    let optane_write_mb_per_sec = ((16.0 / w_secs) * 10.0).round() / 10.0;

    let mut read_buf = Vec::with_capacity(io_chunk.len());
    let r_start = Instant::now();
    if let Ok(mut f) = std::fs::File::open(&tmp_file) {
        let _ = f.read_to_end(&mut read_buf);
    }
    let r_secs = r_start.elapsed().as_secs_f64().max(0.0001);
    let optane_read_mb_per_sec = ((16.0 / r_secs) * 10.0).round() / 10.0;
    let _ = std::fs::remove_file(&tmp_file);

    MicroBenchResult {
        cpu_threads: threads,
        cpu_mops_per_sec,
        mem_stream_gb_per_sec,
        optane_temp_dir: bench_dir.to_string_lossy().to_string(),
        optane_write_mb_per_sec,
        optane_read_mb_per_sec,
    }
}

pub fn current_display_resolution() -> (u32, u32) {
    let mut dm = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let ok = unsafe { EnumDisplaySettingsW(PCWSTR::null(), ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool();
    if ok && dm.dmPelsWidth > 0 && dm.dmPelsHeight > 0 {
        (dm.dmPelsWidth, dm.dmPelsHeight)
    } else {
        (1920, 1080)
    }
}

pub fn is_display_768p_turbo() -> bool {
    let (w, h) = current_display_resolution();
    w <= 1366 && h <= 768
}

/// Switches panel hardware output cleanly to 1366x768@60Hz (50.6% pixel load) using
/// non-persistent CDS_FULLSCREEN, or restores native 1080p desktop resolution.
pub fn set_display_768p_turbo(enable: bool) -> anyhow::Result<(u32, u32)> {
    if !enable {
        let res = unsafe { ChangeDisplaySettingsW(None, windows::Win32::Graphics::Gdi::CDS_TYPE(0)) };
        if res != DISP_CHANGE_SUCCESSFUL {
            anyhow::bail!("Restore native display failed with code {}", res.0);
        }
        return Ok(current_display_resolution());
    }

    let dm = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        dmFields: DM_PELSWIDTH | DM_PELSHEIGHT | DM_BITSPERPEL | DM_DISPLAYFREQUENCY,
        dmBitsPerPel: 32,
        dmPelsWidth: 1366,
        dmPelsHeight: 768,
        dmDisplayFrequency: 60,
        ..Default::default()
    };
    let res = unsafe { ChangeDisplaySettingsW(Some(&dm), CDS_FULLSCREEN) };
    if res != DISP_CHANGE_SUCCESSFUL {
        anyhow::bail!("Switch 1366x768@60Hz failed with code {}", res.0);
    }
    Ok(current_display_resolution())
}

pub fn compute_centered_fsr_window_rect(
    screen_w: i32,
    screen_h: i32,
    target_h: u32,
) -> (i32, i32, i32, i32) {
    let (ideal_w, ideal_h) = match target_h {
        540 => (960, 540),
        _ => (1280, 720),
    };
    let w = ideal_w.min((screen_w - 16).max(320));
    let h = ideal_h.min((screen_h - 16).max(240));
    let x = ((screen_w - w) / 2).max(0);
    let y = ((screen_h - h) / 2).max(0);
    (x, y, w, h)
}

pub fn trigger_magpie_hotkey_win_shift_a() {
    let make_key = |vk: VIRTUAL_KEY, key_up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        make_key(VK_LWIN, false),
        make_key(VK_LSHIFT, false),
        make_key(VIRTUAL_KEY(0x41), false), // 'A'
        make_key(VIRTUAL_KEY(0x41), true),
        make_key(VK_LSHIFT, true),
        make_key(VK_LWIN, true),
    ];
    unsafe {
        let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn scale_foreground_for_fsr(target_h: u32, magpie_already_running: bool) -> anyhow::Result<String> {
    if !is_magpie_installed() {
        anyhow::bail!("Magpie FSR executable not installed");
    }
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        anyhow::bail!("No active foreground window to resize/upscale");
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    let Some((_, exe_path)) = query_process_identity(pid) else {
        anyhow::bail!("Cannot inspect foreground window PID {pid}");
    };
    let stem = crate::config::normalize_stem(&exe_path);
    if is_critical_process(&stem) || stem == "explorer" || stem == "magpie" {
        anyhow::bail!("Skipped critical/system window '{stem}' — focus a game or app first");
    }

    if !magpie_already_running {
        let _ = launch_magpie_fsr()?;
        std::thread::sleep(std::time::Duration::from_millis(500));
    } else {
        let _ = ensure_magpie_fsr_config(&magpie_config_path());
    }

    let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(800);
    let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(600);
    let (x, y, w, h) = compute_centered_fsr_window_rect(screen_w, screen_h, target_h);

    unsafe {
        let _ = ShowWindow(hwnd, SW_RESTORE);
        let _ = SetWindowPos(
            hwnd,
            HWND::default(),
            x,
            y,
            w,
            h,
            SWP_NOZORDER | SWP_FRAMECHANGED,
        );
        let _ = SetForegroundWindow(hwnd);
    }
    std::thread::sleep(std::time::Duration::from_millis(140));
    trigger_magpie_hotkey_win_shift_a();
    Ok(format!(
        "Resized {stem} to {w}x{h} & triggered Magpie FSR (Win+Shift+A)"
    ))
}

fn read_reg_sz_hkcu(subkey: &str, value_name: &str) -> Option<String> {
    let sub_w = to_wide_null(subkey);
    let val_w = to_wide_null(value_name);
    let mut hkey = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(sub_w.as_ptr()), 0, KEY_READ, &mut hkey) }
        .is_err()
    {
        return None;
    }
    let mut ty = REG_VALUE_TYPE::default();
    let mut bytes = 0u32;
    let ok1 = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut bytes),
        )
    };
    if ok1.is_err() || ty != REG_SZ || bytes < 2 {
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        return None;
    }
    let mut buf = vec![0u16; (bytes as usize) / 2 + 1];
    let ok2 = unsafe {
        RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if ok2.is_err() {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

fn set_reg_sz(root: HKEY, subkey: &str, value_name: &str, value: &str) -> anyhow::Result<()> {
    let sub_w = to_wide_null(subkey);
    let val_w = to_wide_null(value_name);
    let data_w = to_wide_null(value);
    let mut hkey = HKEY::default();
    let res = unsafe {
        RegCreateKeyExW(
            root,
            PCWSTR(sub_w.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    if res.is_err() {
        anyhow::bail!("RegCreateKeyExW failed: {:?}", res);
    }
    let bytes: &[u8] =
        unsafe { std::slice::from_raw_parts(data_w.as_ptr().cast(), data_w.len() * 2) };
    let set_res = unsafe { RegSetValueExW(hkey, PCWSTR(val_w.as_ptr()), 0, REG_SZ, Some(bytes)) };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if set_res.is_err() {
        anyhow::bail!("RegSetValueExW failed: {:?}", set_res);
    }
    Ok(())
}

fn delete_reg_sz(root: HKEY, subkey: &str, value_name: &str) -> anyhow::Result<()> {
    let sub_w = to_wide_null(subkey);
    let val_w = to_wide_null(value_name);
    let mut hkey = HKEY::default();
    let res = unsafe { RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), 0, KEY_WRITE, &mut hkey) };
    if res.is_err() {
        anyhow::bail!("RegOpenKeyExW failed: {:?}", res);
    }
    let del_res = unsafe { RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr())) };
    unsafe {
        let _ = RegCloseKey(hkey);
    }
    if del_res.is_err() {
        anyhow::bail!("RegDeleteValueW failed: {:?}", del_res);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_temp_cleaner_skips_nonexistent_and_deletes_unlocked_files_only() {
        let base = std::env::temp_dir().join("geanz_overdrive_cleaner_test");
        let _ = std::fs::remove_dir_all(&base);
        let sub = base.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let file1 = sub.join("cache1.bin");
        std::fs::write(&file1, vec![1u8; 2048]).unwrap();

        let summary = clean_unlocked_files_in_dirs(&[
            base.clone(),
            base.join("does_not_exist_dir"),
        ]);
        assert_eq!(summary.files_removed, 1);
        assert!(!file1.exists());
        assert!(base.exists()); // root folder preserved
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn gta5_settings_xml_preset_backs_up_and_patches_dx_resolution_and_msaa() {
        let dir = std::env::temp_dir().join("geanz_overdrive_gta_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let xml_path = dir.join("settings.xml");
        std::fs::write(
            &xml_path,
            "<Settings>\n  <video>\n    <MSAA value=\"4\" />\n    <ShadowQuality value=\"2\" />\n    <ScreenWidth value=\"1920\" />\n    <ScreenHeight value=\"1080\" />\n    <DX_Version value=\"2\" />\n  </video>\n</Settings>",
        )
        .unwrap();

        assert!(optimize_gta5_settings_xml(&xml_path).unwrap());
        assert!(dir.join("settings.xml.geanz.bak").exists());
        let patched = std::fs::read_to_string(&xml_path).unwrap();
        assert!(patched.contains("<MSAA value=\"0\" />"));
        assert!(patched.contains("<ShadowQuality value=\"0\" />"));
        assert!(patched.contains("<ScreenWidth value=\"1280\" />"));
        assert!(patched.contains("<ScreenHeight value=\"720\" />"));
        assert!(patched.contains("<DX_Version value=\"1\" />"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ui_snap_backup_roundtrips_json() {
        let dir = std::env::temp_dir().join("geanz_overdrive_uisnap_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("ui_snap_backup.json");
        let bak = UiSnapBackup {
            prev_min_animate: "1".to_string(),
        };
        std::fs::write(&path, serde_json::to_string_pretty(&bak).unwrap()).unwrap();
        let loaded: UiSnapBackup =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(loaded, bak);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_backup_roundtrips_registry_entries() {
        let dir = std::env::temp_dir().join("geanz_overdrive_startup_test");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("startup_backup.json");
        let mut store = StartupBackupStore::default();
        store.disabled_entries.insert(
            "Gemini".to_string(),
            "\"C:\\GeminiAppLauncher.exe\"".to_string(),
        );
        save_startup_backup(&path, &store).unwrap();
        let loaded = load_startup_backup(&path);
        assert_eq!(loaded, store);
        assert!(is_startup_bloat_candidate("Gemini", "C:\\GeminiAppLauncher.exe"));
        assert!(is_protected_startup("GEANZOverdrive"));
        assert!(is_protected_startup("DewaColorLUT"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn magpie_fsr_config_sets_instant_countdown_and_fsr_mode_preserving_extras() {
        let dir = std::env::temp_dir().join("geanz_overdrive_magpie_cfg_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = dir.join("config.json");
        std::fs::write(
            &cfg,
            r#"{"language":"","countdownSeconds":3,"showNotifyIcon":false,"profiles":[{"scalingMode":0,"3DGameMode":false}]}"#,
        )
        .unwrap();

        assert!(ensure_magpie_fsr_config(&cfg).unwrap());
        let val: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(val["countdownSeconds"], 0);
        assert_eq!(val["showNotifyIcon"], true);
        assert_eq!(val["profiles"][0]["scalingMode"], 1);
        assert_eq!(val["profiles"][0]["3DGameMode"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn centered_fsr_window_rect_centers_720p_and_540p_cleanly() {
        assert_eq!(
            compute_centered_fsr_window_rect(1920, 1080, 720),
            (320, 180, 1280, 720)
        );
        assert_eq!(
            compute_centered_fsr_window_rect(1920, 1080, 540),
            (480, 270, 960, 540)
        );
        let (x, y, w, h) = compute_centered_fsr_window_rect(1024, 600, 720);
        assert!(w <= 1008 && h <= 584 && x >= 0 && y >= 0);
    }
}
