use geanz_overdrive::guardian::ProcessGuardian;
use geanz_overdrive::ipc::{send_pipe_command, DaemonCommand};
use geanz_overdrive::system_ops::{
    app_data_dir, clean_safe_caches_and_flush_dns, install_autostart_and_migrate_dewa,
    run_quick_system_benchmark, uninstall_autostart,
};
use std::os::windows::process::CommandExt;
use std::process::Command;

const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("--status");

    match cmd {
        "--status" => {
            let snap = send_pipe_command(&DaemonCommand::GetSnapshot)?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--force-boost" => {
            let snap = send_pipe_command(&DaemonCommand::ForceOverdrive)?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--standby" => {
            let snap = send_pipe_command(&DaemonCommand::ReleaseOverdrive)?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--cleanup-now" => {
            let sum = clean_safe_caches_and_flush_dns();
            println!("{}", serde_json::to_string_pretty(&sum)?);
        }
        "--relief-now" => {
            let snap = send_pipe_command(&DaemonCommand::ReliefMemoryNow)?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--launch-magpie" => {
            let snap = send_pipe_command(&DaemonCommand::LaunchMagpieFsr)?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--display-768p" => {
            let snap = send_pipe_command(&DaemonCommand::ToggleDisplay768p(true))?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--display-1080p" => {
            let snap = send_pipe_command(&DaemonCommand::ToggleDisplay768p(false))?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--auto-768p-on" => {
            let snap = send_pipe_command(&DaemonCommand::ToggleAutoDisplay768p(true))?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--auto-768p-off" => {
            let snap = send_pipe_command(&DaemonCommand::ToggleAutoDisplay768p(false))?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--auto-fullscreen-on" => {
            let snap = send_pipe_command(&DaemonCommand::ToggleUnknownFullscreen(true))?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--scale-720p" => {
            let snap = send_pipe_command(&DaemonCommand::ScaleForegroundForFsr(720))?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--scale-540p" => {
            let snap = send_pipe_command(&DaemonCommand::ScaleForegroundForFsr(540))?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--gta5-preset" => {
            let snap = send_pipe_command(&DaemonCommand::OptimizeGta5Preset)?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
        }
        "--bench" => {
            let res = run_quick_system_benchmark();
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
        "--ui-snap-on" => {
            let snap = send_pipe_command(&DaemonCommand::ToggleInstantUiSnap(true))?;
            println!("UI Snap enabled: {}", snap.ui_snap_enabled);
        }
        "--disable-startup-bloat" => {
            let snap = send_pipe_command(&DaemonCommand::GetSnapshot)?;
            let mut disabled = Vec::new();
            for e in snap.startup_entries {
                if e.is_bloat_candidate && !e.is_protected {
                    let _ = send_pipe_command(&DaemonCommand::DisableStartupItem(e.name.clone()));
                    disabled.push(e.name);
                }
            }
            println!("{}", serde_json::to_string_pretty(&disabled)?);
        }
        "--restore-startup" => {
            let snap = send_pipe_command(&DaemonCommand::GetSnapshot)?;
            let mut restored = Vec::new();
            for name in snap.startup_disabled_backup {
                let _ = send_pipe_command(&DaemonCommand::RestoreStartupItem(name.clone()));
                restored.push(name);
            }
            println!("{}", serde_json::to_string_pretty(&restored)?);
        }
        "--install-startup" => {
            let exe = std::env::current_exe()?
                .with_file_name("geanz-overdrive.exe");
            let msg = install_autostart_and_migrate_dewa(&exe)?;
            println!("{msg}");
        }
        "--start-daemon" => {
            let task_run = Command::new("schtasks")
                .args(["/Run", "/TN", "GEANZ_Overdrive_Daemon"])
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            if task_run.as_ref().map(|o| o.status.success()).unwrap_or(false) {
                println!("Launched daemon safely via Scheduled Task (GEANZ_Overdrive_Daemon).");
            } else {
                let exe = std::env::current_exe()?
                    .with_file_name("geanz-overdrive.exe");
                let spawned = Command::new(&exe)
                    .arg("--daemon")
                    .creation_flags(CREATE_BREAKAWAY_FROM_JOB | DETACHED_PROCESS | CREATE_NO_WINDOW)
                    .spawn()
                    .or_else(|_| {
                        Command::new(&exe)
                            .arg("--daemon")
                            .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
                            .spawn()
                    })?;
                println!("Launched daemon PID {} ({})", spawned.id(), exe.display());
            }
        }
        "--uninstall" => {
            let _ = send_pipe_command(&DaemonCommand::ShutdownDaemon);
            let msg = uninstall_autostart(false)?;
            println!("{msg}");
        }
        "--restore-dewa" => {
            let _ = send_pipe_command(&DaemonCommand::ShutdownDaemon);
            let msg = uninstall_autostart(true)?;
            println!("{msg}");
        }
        "--force-restore" => {
            let _ = send_pipe_command(&DaemonCommand::ReleaseOverdrive);
            let mut guardian = ProcessGuardian::new(app_data_dir().join("active_session.json"));
            guardian.release_overdrive();
            println!("All active session journal locks and priorities restored.");
        }
        "--shutdown" => {
            let snap = send_pipe_command(&DaemonCommand::ShutdownDaemon)?;
            println!("Shutdown OK (RAM {:.1} MB)", snap.daemon_ram_mb);
        }
        _ => {
            println!("Usage: geanz-ctl [--status|--force-boost|--standby|--relief-now|--launch-magpie|--display-768p|--display-1080p|--auto-768p-on|--auto-768p-off|--auto-fullscreen-on|--scale-720p|--scale-540p|--gta5-preset|--bench|--cleanup-now|--ui-snap-on|--disable-startup-bloat|--restore-startup|--install-startup|--start-daemon|--uninstall|--restore-dewa|--force-restore|--shutdown]");
        }
    }
    Ok(())
}
