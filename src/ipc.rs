use crate::config::OverdriveConfig;
use crate::guardian::OwnedHandle;
use crate::system_ops::StartupEntry;
use crate::telemetry::{to_wide_null, TelemetrySnapshot};
use serde::{Deserialize, Serialize};
use std::sync::mpsc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW, PIPE_READMODE_BYTE,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};

pub const PIPE_NAME: &str = "\\\\.\\pipe\\geanz-overdrive-v1";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum DaemonCommand {
    GetSnapshot,
    ForceOverdrive,
    ReleaseOverdrive,
    ToggleDesktopFlow(bool),
    ToggleAutoDetect(bool),
    ToggleAutoSuspend(bool),
    ToggleSuspendBrowsers(bool),
    ToggleUnknownFullscreen(bool),
    ToggleInstantUiSnap(bool),
    AddCustomGame(String),
    BoostAndWhitelistForeground,
    DisableStartupItem(String),
    RestoreStartupItem(String),
    CleanSafeCaches,
    ReliefMemoryNow,
    LaunchMagpieFsr,
    ToggleDisplay768p(bool),
    ToggleAutoDisplay768p(bool),
    ScaleForegroundForFsr(u32),
    OptimizeGta5Preset,
    ShutdownDaemon,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonSnapshot {
    pub telemetry: TelemetrySnapshot,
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
    pub config: OverdriveConfig,
    pub startup_entries: Vec<StartupEntry>,
    pub startup_disabled_backup: Vec<String>,
    pub gta5_settings_found: bool,
    pub ui_snap_enabled: bool,
    #[serde(default)]
    pub magpie_installed: bool,
    #[serde(default)]
    pub magpie_running: bool,
    #[serde(default)]
    pub last_relief_trimmed: usize,
    #[serde(default)]
    pub display_width: u32,
    #[serde(default)]
    pub display_height: u32,
    #[serde(default)]
    pub display_768p_turbo: bool,
    #[serde(default)]
    pub restrained_browsers: usize,
    pub last_action_message: Option<String>,
    pub daemon_ram_mb: f64,
}

pub struct PipeRequest {
    pub command: DaemonCommand,
    pub reply_tx: mpsc::SyncSender<DaemonSnapshot>,
}

struct PipeOwnedHandle(HANDLE);
impl Drop for PipeOwnedHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn run_pipe_server_loop(tx: mpsc::Sender<PipeRequest>) {
    let pipe_w = to_wide_null(PIPE_NAME);
    loop {
        let pipe = unsafe {
            CreateNamedPipeW(
                PCWSTR(pipe_w.as_ptr()),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                8,
                65536,
                65536,
                1000,
                None,
            )
        };
        if pipe.is_invalid() {
            std::thread::sleep(std::time::Duration::from_millis(250));
            continue;
        }
        let _guard = PipeOwnedHandle(pipe);
        // ConnectNamedPipe returns Ok or Err(ERROR_PIPE_CONNECTED) if client connected before call
        let connected = unsafe { ConnectNamedPipe(pipe, None) };
        if connected.is_err() {
            let err = windows::core::Error::from_win32();
            if err.code() != windows::Win32::Foundation::ERROR_PIPE_CONNECTED.into() {
                continue;
            }
        }

        if let Some(cmd) = read_line_json::<DaemonCommand>(pipe) {
            let is_shutdown = matches!(cmd, DaemonCommand::ShutdownDaemon);
            let (reply_tx, reply_rx) = mpsc::sync_channel(1);
            if tx.send(PipeRequest { command: cmd, reply_tx }).is_ok() {
                if let Ok(snap) = reply_rx.recv_timeout(std::time::Duration::from_secs(4)) {
                    let _ = write_line_json(pipe, &snap);
                }
            }
            unsafe {
                let _ = FlushFileBuffers(pipe);
                let _ = DisconnectNamedPipe(pipe);
            }
            if is_shutdown {
                break;
            }
        } else {
            unsafe {
                let _ = DisconnectNamedPipe(pipe);
            }
        }
    }
}

pub fn send_pipe_command(cmd: &DaemonCommand) -> anyhow::Result<DaemonSnapshot> {
    let pipe_w = to_wide_null(PIPE_NAME);
    let mut handle_res = unsafe {
        CreateFileW(
            PCWSTR(pipe_w.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    if let Err(ref e) = handle_res {
        if e.code() == ERROR_PIPE_BUSY.into() {
            unsafe {
                let _ = WaitNamedPipeW(PCWSTR(pipe_w.as_ptr()), 1500);
            }
            handle_res = unsafe {
                CreateFileW(
                    PCWSTR(pipe_w.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            };
        }
    }
    let handle = handle_res.map_err(|e| anyhow::anyhow!("Daemon pipe unreachable: {e}"))?;
    let _guard = OwnedHandle::open(0, 0); // avoid unused import warning cleanly
    let _pipe_guard = PipeOwnedHandle(handle);

    write_line_json(handle, cmd)?;
    let snap = read_line_json::<DaemonSnapshot>(handle)
        .ok_or_else(|| anyhow::anyhow!("Failed to read response from daemon pipe"))?;
    Ok(snap)
}

fn write_line_json<T: Serialize>(handle: HANDLE, val: &T) -> anyhow::Result<()> {
    let mut payload = serde_json::to_vec(val)?;
    payload.push(b'\n');
    let mut written = 0u32;
    unsafe {
        WriteFile(handle, Some(&payload), Some(&mut written), None)?;
    }
    Ok(())
}

fn read_line_json<T: for<'de> Deserialize<'de>>(handle: HANDLE) -> Option<T> {
    let mut acc = Vec::with_capacity(4096);
    let mut buf = [0u8; 4096];
    loop {
        let mut read = 0u32;
        let ok = unsafe { ReadFile(handle, Some(&mut buf), Some(&mut read), None) };
        if ok.is_err() || read == 0 {
            break;
        }
        acc.extend_from_slice(&buf[..read as usize]);
        if acc.contains(&b'\n') || acc.len() > 262_144 {
            break;
        }
    }
    let line_end = acc.iter().position(|&b| b == b'\n').unwrap_or(acc.len());
    serde_json::from_slice(&acc[..line_end]).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_command_json_roundtrip_handles_variants() {
        let cmds = [
            DaemonCommand::GetSnapshot,
            DaemonCommand::ToggleAutoSuspend(false),
            DaemonCommand::AddCustomGame("GTA5.exe".to_string()),
            DaemonCommand::CleanSafeCaches,
            DaemonCommand::ReliefMemoryNow,
            DaemonCommand::LaunchMagpieFsr,
            DaemonCommand::ToggleDisplay768p(true),
            DaemonCommand::ToggleAutoDisplay768p(false),
            DaemonCommand::ScaleForegroundForFsr(720),
        ];
        for c in cmds {
            let s = serde_json::to_string(&c).unwrap();
            let decoded: DaemonCommand = serde_json::from_str(&s).unwrap();
            assert_eq!(c, decoded);
        }
    }
}
