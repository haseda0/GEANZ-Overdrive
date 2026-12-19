#![windows_subsystem = "windows"]

use geanz_overdrive::guardian::ProcessGuardian;
use geanz_overdrive::hud::run_hud;
use geanz_overdrive::ipc::{send_pipe_command, DaemonCommand};
use geanz_overdrive::system_ops::{
    app_data_dir, clean_safe_caches_and_flush_dns, install_autostart_and_migrate_dewa,
    uninstall_autostart,
};
use geanz_overdrive::tray::run_daemon;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(|s| s.as_str()).unwrap_or("--auto");

    match mode {
        "--daemon" => run_daemon(),
        "--hud" => run_hud(),
        "--install-startup" => {
            let exe = std::env::current_exe()?;
            let _ = install_autostart_and_migrate_dewa(&exe)?;
            Ok(())
        }
        "--uninstall" => {
            let _ = send_pipe_command(&DaemonCommand::ShutdownDaemon);
            let _ = uninstall_autostart(false)?;
            Ok(())
        }
        "--restore-dewa" => {
            let _ = send_pipe_command(&DaemonCommand::ShutdownDaemon);
            let _ = uninstall_autostart(true)?;
            Ok(())
        }
        "--cleanup-now" => {
            let _ = clean_safe_caches_and_flush_dns();
            Ok(())
        }
        "--force-restore" => {
            let _ = send_pipe_command(&DaemonCommand::ReleaseOverdrive);
            let mut guardian = ProcessGuardian::new(app_data_dir().join("active_session.json"));
            guardian.release_overdrive();
            Ok(())
        }
        _ => {
            // Double-clicked directly without args -> ensure daemon is running & show Cockpit HUD
            run_hud()
        }
    }
}
