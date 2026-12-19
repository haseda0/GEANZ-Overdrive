use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

pub const DUAL_CHANNEL_LIMIT_MB: u64 = 8192;
pub const FLEX_RELIEF_TRIGGER_MB: u64 = 6144; // ~6.0 GB: keep >2.0 GB dual-channel headroom free for UHD GPU + FG app
pub const FLEX_PRESSURE_HIGH_MB: u64 = 8192;
pub const DEFAULT_LAUNCH_GRACE_SECS: u64 = 15;
pub const DEFAULT_ALT_TAB_RESTORE_SECS: u64 = 3;
pub const DEFAULT_BROWSER_IDLE_SECS: u64 = 5;

const OS_NO_TOUCH_SYSTEM: &[&str] = &[
    "idle",
    "system",
    "registry",
    "smss",
    "csrss",
    "wininit",
    "services",
    "lsass",
    "svchost",
    "dwm",
    "explorer",
    "audiodg",
    "msmpeng",
    "securityhealthservice",
    "securityhealthsystray",
    "ctfmon",
    "conhost",
    "fontdrvhost",
    "winlogon",
    "runtimebroker",
    "sihost",
    "dashost",
    "wudfhost",
    "dllhost",
    "spoolsv",
    "geanz-overdrive",
    "geanz-ctl",
];

const WORKSPACE_PROTECTED_FROM_ISOLATION: &[&str] = &[
    "antigravity",
    "language_server",
    "language_server_windows_x64",
    "windowsterminal",
    "steam",
    "steamwebhelper",
    "rockstarservice",
    "launcher",
    "epicgameslauncher",
    "adb",
    "magpie",
];

const DESKTOP_BUILD_TOOLS: &[&str] = &[
    "cargo",
    "rustc",
    "rust-analyzer",
    "link",
    "lld-link",
    "clang",
    "java",
    "javaw",
    "gradle",
    "python",
    "node",
];

const DESKTOP_BLOAT_RESTRAINTS: &[&str] = &[
    "searchhost",
    "widgetservice",
    "widgets",
    "phoneexperiencehost",
    "crossdeviceresume",
    "igcctray",
    "igcc",
    "officeclicktorun",
    "copilot",
    "cortana",
    "gamingservices",
    "gamingservicesnet",
    "msedgewebview2",
    "gamebarpresencewriter",
    "microsoftedgeupdate",
    "googleupdate",
    "braveupdate",
    "lockapp",
    "compkgsrv",
    "onedrivesetup",
];

const BUILTIN_GAMES: &[&str] = &[
    "gta5",
    "playgta5",
    "gtaiv",
    "gta_sa",
    "gta-sa",
    "gtavc",
    "gta3",
    "pointblank",
    "robloxplayerbeta",
    "minecraft.windows",
    "dnplayer",
    "hd-player",
    "crosvm",
    "valorant-win64-shipping",
    "cs2",
    "dota2",
    "genshinimpact",
];

const KNOWN_GAME_PATH_MARKERS: &[&str] = &[
    "\\xboxgames\\",
    "\\steam\\steamapps\\",
    "\\epic games\\",
    "\\rockstar games\\",
    "\\zepetto\\",
    "\\riot games\\",
];

const FULLSCREEN_NON_GAME_EXCLUSIONS: &[&str] = &[
    "explorer",
    "brave",
    "chrome",
    "msedge",
    "firefox",
    "opera",
    "vlc",
    "mpv",
    "mpc-hc64",
    "mpc-hc",
    "powerpnt",
    "winword",
    "excel",
    "mstsc",
    "antigravity",
    "code",
    "windowsterminal",
    "powershell",
    "pwsh",
    "cmd",
    "photos",
    "microsoft.photos",
    "lockapp",
    "searchhost",
    "startmenuexperiencehost",
    "magpie",
    "notepad",
    "geanz-overdrive",
];

const DEFAULT_ARENA_BACKGROUND_HOGS: &[&str] = &[
    "onedrive",
    "onedrivesetup",
    "googledrivefs",
    "gemini",
    "geminiapplauncher",
    "translucenttb",
    "crossdeviceresume",
    "igcctray",
    "igcc",
    "officeclicktorun",
    "microsoft.cmdpal.ui",
    "microsoft.cmdpal.ext.powertoys",
    "powertoys.quickaccess",
    "powertoys.colorpickerui",
    "powertoys.peek.ui",
    "powertoys.cropandlock",
    "powertoys.alwaysontop",
    "searchhost",
    "widgetservice",
    "widgets",
    "phoneexperiencehost",
    "msedgewebview2",
    "gamebarpresencewriter",
    "microsoftedgeupdate",
    "googleupdate",
    "braveupdate",
];

const BROWSER_FAMILY_NAMES: &[&str] = &["brave", "chrome", "msedge"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverdriveConfig {
    #[serde(default = "default_true")]
    pub desktop_flow_enabled: bool,
    pub auto_detect_enabled: bool,
    pub auto_suspend_enabled: bool,
    pub auto_suspend_idle_browsers: bool,
    pub auto_boost_unknown_fullscreen: bool,
    #[serde(default = "default_true")]
    pub auto_display_768p_on_game: bool,
    #[serde(default = "default_true")]
    pub auto_launch_magpie: bool,
    #[serde(default)]
    pub config_version: u32,
    pub custom_games: Vec<String>,
    pub custom_exclusions: Vec<String>,
    pub timer_resolution_100ns: u32,
    pub launch_grace_secs: u64,
    pub alt_tab_restore_secs: u64,
    pub browser_idle_secs: u64,
    pub flex_relief_trigger_mb: u64,
}

fn default_true() -> bool {
    true
}

pub const CURRENT_CONFIG_VERSION: u32 = 2;

impl Default for OverdriveConfig {
    fn default() -> Self {
        Self {
            desktop_flow_enabled: true,
            auto_detect_enabled: true,
            auto_suspend_enabled: true,
            auto_suspend_idle_browsers: true,
            auto_boost_unknown_fullscreen: true,
            auto_display_768p_on_game: true,
            auto_launch_magpie: true,
            config_version: CURRENT_CONFIG_VERSION,
            custom_games: Vec::new(),
            custom_exclusions: Vec::new(),
            timer_resolution_100ns: 5000, // 0.5 ms
            launch_grace_secs: DEFAULT_LAUNCH_GRACE_SECS,
            alt_tab_restore_secs: DEFAULT_ALT_TAB_RESTORE_SECS,
            browser_idle_secs: DEFAULT_BROWSER_IDLE_SECS,
            flex_relief_trigger_mb: FLEX_RELIEF_TRIGGER_MB,
        }
    }
}

impl OverdriveConfig {
    pub fn load_or_default(path: &Path) -> Self {
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(mut cfg) = serde_json::from_str::<Self>(&raw) {
                if cfg.config_version < CURRENT_CONFIG_VERSION {
                    cfg.auto_boost_unknown_fullscreen = true;
                    cfg.auto_display_768p_on_game = true;
                    cfg.auto_launch_magpie = true;
                    cfg.flex_relief_trigger_mb = FLEX_RELIEF_TRIGGER_MB;
                    cfg.browser_idle_secs = DEFAULT_BROWSER_IDLE_SECS;
                    cfg.config_version = CURRENT_CONFIG_VERSION;
                }
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save_atomic(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let payload = serde_json::to_string_pretty(self)?;
        std::fs::write(&tmp, payload)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn add_custom_game(&mut self, exe_or_stem: &str) -> bool {
        let stem = normalize_stem(exe_or_stem);
        if stem.is_empty() || is_critical_process(&stem) {
            return false;
        }
        if self.custom_games.iter().any(|g| normalize_stem(g) == stem) {
            return false;
        }
        self.custom_games.push(stem);
        true
    }

    pub fn is_tracked_game(&self, exe_name: &str, full_path: &str) -> bool {
        let stem = normalize_stem(exe_name);
        if stem.is_empty() || is_critical_process(&stem) || self.is_user_excluded(&stem) {
            return false;
        }
        if BUILTIN_GAMES.contains(&stem.as_str()) {
            return true;
        }
        if self
            .custom_games
            .iter()
            .any(|g| normalize_stem(g) == stem)
        {
            return true;
        }
        let path_low = full_path.to_ascii_lowercase();
        KNOWN_GAME_PATH_MARKERS
            .iter()
            .any(|marker| path_low.contains(marker))
            && !is_fullscreen_non_game(&stem)
    }

    pub fn is_user_excluded(&self, exe_or_stem: &str) -> bool {
        let stem = normalize_stem(exe_or_stem);
        self.custom_exclusions
            .iter()
            .any(|e| normalize_stem(e) == stem)
    }

    pub fn should_treat_unknown_fullscreen_as_game(&self, exe_name: &str) -> bool {
        let stem = normalize_stem(exe_name);
        if !self.auto_boost_unknown_fullscreen {
            return false;
        }
        !stem.is_empty()
            && !is_critical_process(&stem)
            && !is_fullscreen_non_game(&stem)
            && !self.is_user_excluded(&stem)
    }

    pub fn should_isolate_background(
        &self,
        exe_name: &str,
        active_game_stems: &HashSet<String>,
    ) -> BackgroundPolicy {
        let stem = normalize_stem(exe_name);
        if stem.is_empty() || is_critical_process(&stem) || active_game_stems.contains(&stem) {
            return BackgroundPolicy::LeaveUntouched;
        }
        if BROWSER_FAMILY_NAMES.contains(&stem.as_str()) {
            if self.auto_suspend_idle_browsers {
                return BackgroundPolicy::BrowserFamilyCandidate;
            }
            return BackgroundPolicy::ThrottleOnly;
        }
        if DEFAULT_ARENA_BACKGROUND_HOGS.contains(&stem.as_str()) {
            return if self.auto_suspend_enabled {
                BackgroundPolicy::ThrottleAndSuspend
            } else {
                BackgroundPolicy::ThrottleOnly
            };
        }
        BackgroundPolicy::LeaveUntouched
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundPolicy {
    LeaveUntouched,
    ThrottleOnly,
    ThrottleAndSuspend,
    BrowserFamilyCandidate,
}

pub fn normalize_stem(exe_or_path: &str) -> String {
    let base = exe_or_path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(exe_or_path)
        .trim()
        .to_ascii_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_string()
}

pub fn is_critical_process(exe_name: &str) -> bool {
    let stem = normalize_stem(exe_name);
    OS_NO_TOUCH_SYSTEM.contains(&stem.as_str())
        || WORKSPACE_PROTECTED_FROM_ISOLATION.contains(&stem.as_str())
}

/// True if the process may safely receive ABOVE_NORMAL boost when active in Desktop Flow
/// (user apps & IDEs like Antigravity/browsers/editors are eligible; core Windows/OS daemons are not).
pub fn is_desktop_foreground_boost_eligible(exe_name: &str) -> bool {
    let stem = normalize_stem(exe_name);
    !stem.is_empty()
        && !OS_NO_TOUCH_SYSTEM.contains(&stem.as_str())
        && !DESKTOP_BLOAT_RESTRAINTS.contains(&stem.as_str())
}

pub fn is_desktop_build_tool(exe_name: &str) -> bool {
    let stem = normalize_stem(exe_name);
    DESKTOP_BUILD_TOOLS.contains(&stem.as_str())
}

pub fn is_os_no_touch_system(exe_name: &str) -> bool {
    let stem = normalize_stem(exe_name);
    OS_NO_TOUCH_SYSTEM.contains(&stem.as_str())
}

pub fn is_browser_family(exe_name: &str) -> bool {
    let stem = normalize_stem(exe_name);
    BROWSER_FAMILY_NAMES.contains(&stem.as_str())
}

pub fn is_arena_background_hog(exe_name: &str) -> bool {
    let stem = normalize_stem(exe_name);
    DEFAULT_ARENA_BACKGROUND_HOGS.contains(&stem.as_str())
}

pub fn is_desktop_bloat_restraint(exe_name: &str) -> bool {
    let stem = normalize_stem(exe_name);
    !stem.is_empty()
        && !OS_NO_TOUCH_SYSTEM.contains(&stem.as_str())
        && !WORKSPACE_PROTECTED_FROM_ISOLATION.contains(&stem.as_str())
        && DESKTOP_BLOAT_RESTRAINTS.contains(&stem.as_str())
}

pub fn is_fullscreen_non_game(exe_name: &str) -> bool {
    let stem = normalize_stem(exe_name);
    FULLSCREEN_NON_GAME_EXCLUSIONS.contains(&stem.as_str())
}

pub fn companion_headless_stems(frontend_exe: &str) -> &'static [&'static str] {
    match normalize_stem(frontend_exe).as_str() {
        "dnplayer" => &["ld9boxheadless", "ldvboxheadless"],
        "hd-player" => &["bstksvc"],
        "client" | "googleplaygames" | "service" => &["crosvm"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn critical_denylist_blocks_os_and_ide_processes() {
        assert!(is_critical_process("System"));
        assert!(is_critical_process("C:\\Windows\\System32\\svchost.exe"));
        assert!(is_critical_process("dwm.exe"));
        assert!(is_critical_process("Antigravity.exe"));
        assert!(is_critical_process("language_server_windows_x64.exe"));
        assert!(is_critical_process("audiodg.exe"));
        assert!(is_critical_process("MsMpEng.exe"));
        assert!(!is_critical_process("OneDrive.exe"));
        assert!(is_critical_process("Magpie.exe"));
        assert!(is_fullscreen_non_game("Magpie.exe"));
    }

    #[test]
    fn arena_isolates_overlay_and_telemetry_bloat_while_sparing_magpie() {
        let cfg = OverdriveConfig::default();
        let active = HashSet::new();
        assert_eq!(
            cfg.should_isolate_background("TranslucentTB.exe", &active),
            BackgroundPolicy::ThrottleAndSuspend
        );
        assert_eq!(
            cfg.should_isolate_background("CrossDeviceResume.exe", &active),
            BackgroundPolicy::ThrottleAndSuspend
        );
        assert_eq!(
            cfg.should_isolate_background("Magpie.exe", &active),
            BackgroundPolicy::LeaveUntouched
        );
    }

    #[test]
    fn game_matcher_detects_known_exe_companion_and_install_paths() {
        let mut cfg = OverdriveConfig::default();
        assert!(cfg.is_tracked_game("GTA5.exe", "D:\\Games\\GTA V\\GTA5.exe"));
        assert!(cfg.is_tracked_game("PointBlank.exe", "C:\\Zepetto\\PointBlank ID\\PointBlank.exe"));
        assert!(cfg.is_tracked_game("crosvm.exe", "C:\\Program Files\\Google\\Play Games\\current\\emulator\\crosvm.exe"));
        assert!(cfg.is_tracked_game("UnknownHero.exe", "D:\\XboxGames\\Hero\\Content\\UnknownHero.exe"));
        assert!(!cfg.is_tracked_game("brave.exe", "C:\\Program Files\\BraveSoftware\\brave.exe"));
        assert!(cfg.add_custom_game("MyCustomGame.exe"));
        assert!(cfg.is_tracked_game("mycustomgame.exe", "D:\\Indie\\mycustomgame.exe"));
        assert_eq!(companion_headless_stems("dnplayer.exe"), &["ld9boxheadless", "ldvboxheadless"]);
    }

    #[test]
    fn unknown_fullscreen_excludes_media_browsers_and_ides() {
        let mut cfg = OverdriveConfig::default();
        assert!(cfg.should_treat_unknown_fullscreen_as_game("SomeUnrealGame.exe"));
        cfg.auto_boost_unknown_fullscreen = false;
        assert!(!cfg.should_treat_unknown_fullscreen_as_game("SomeUnrealGame.exe"));
        cfg.auto_boost_unknown_fullscreen = true;
        assert!(cfg.should_treat_unknown_fullscreen_as_game("SomeUnrealGame.exe"));
        assert!(!cfg.should_treat_unknown_fullscreen_as_game("vlc.exe"));
        assert!(!cfg.should_treat_unknown_fullscreen_as_game("POWERPNT.EXE"));
        assert!(!cfg.should_treat_unknown_fullscreen_as_game("chrome.exe"));
        assert!(!cfg.should_treat_unknown_fullscreen_as_game("Antigravity.exe"));
    }

    #[test]
    fn config_v1_migrates_to_autopilot_defaults_once_preserving_later_user_toggles() {
        let dir = std::env::temp_dir().join("geanz_overdrive_migrate_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(
            &path,
            r#"{
              "desktop_flow_enabled": true,
              "auto_detect_enabled": true,
              "auto_suspend_enabled": true,
              "auto_suspend_idle_browsers": true,
              "auto_boost_unknown_fullscreen": false,
              "custom_games": ["GTA5.exe"],
              "custom_exclusions": [],
              "timer_resolution_100ns": 5000,
              "launch_grace_secs": 15,
              "alt_tab_restore_secs": 3,
              "browser_idle_secs": 10,
              "flex_relief_trigger_mb": 7372
            }"#,
        )
        .unwrap();

        let mut loaded = OverdriveConfig::load_or_default(&path);
        assert!(loaded.auto_boost_unknown_fullscreen);
        assert!(loaded.auto_display_768p_on_game);
        assert_eq!(loaded.flex_relief_trigger_mb, 6144);
        assert_eq!(loaded.config_version, CURRENT_CONFIG_VERSION);

        // Subsequent manual toggle OFF is respected
        loaded.auto_display_768p_on_game = false;
        loaded.save_atomic(&path).unwrap();
        let reloaded = OverdriveConfig::load_or_default(&path);
        assert!(!reloaded.auto_display_768p_on_game);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn arena_target_excludes_audio_and_game_processes() {
        let cfg = OverdriveConfig::default();
        let mut active = HashSet::new();
        active.insert("gta5".to_string());

        assert_eq!(
            cfg.should_isolate_background("GTA5.exe", &active),
            BackgroundPolicy::LeaveUntouched
        );
        assert_eq!(
            cfg.should_isolate_background("audiodg.exe", &active),
            BackgroundPolicy::LeaveUntouched
        );
        assert_eq!(
            cfg.should_isolate_background("Antigravity.exe", &active),
            BackgroundPolicy::LeaveUntouched
        );
        assert_eq!(
            cfg.should_isolate_background("OneDrive.exe", &active),
            BackgroundPolicy::ThrottleAndSuspend
        );
        assert_eq!(
            cfg.should_isolate_background("brave.exe", &active),
            BackgroundPolicy::BrowserFamilyCandidate
        );
    }

    #[test]
    fn desktop_flow_boosts_user_apps_while_sparing_system_critical_processes() {
        assert!(!is_desktop_foreground_boost_eligible("svchost.exe"));
        assert!(!is_desktop_foreground_boost_eligible("explorer.exe"));
        assert!(!is_desktop_foreground_boost_eligible("SearchHost.exe"));
        assert!(is_desktop_foreground_boost_eligible("Antigravity.exe"));
        assert!(is_desktop_foreground_boost_eligible("brave.exe"));
        assert!(is_desktop_build_tool("rustc.exe"));
        assert!(is_desktop_build_tool("cargo.exe"));
        assert!(is_desktop_bloat_restraint("SearchHost.exe"));
        assert!(!is_desktop_bloat_restraint("Antigravity.exe"));
    }

    #[test]
    fn config_roundtrips_json_preserving_custom_games() {
        let dir = std::env::temp_dir().join("geanz_overdrive_cfg_test");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.json");

        let mut cfg = OverdriveConfig::default();
        assert!(cfg.add_custom_game("C:\\Games\\Palworld\\Palworld.exe"));
        assert!(!cfg.add_custom_game("explorer.exe"));
        cfg.save_atomic(&path).expect("save config");

        let loaded = OverdriveConfig::load_or_default(&path);
        assert_eq!(loaded, cfg);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
