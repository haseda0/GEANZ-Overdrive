use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OverdrivePhase {
    Standby,
    OverdriveActive,
    ManualForced,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IsolatedProcessRecord {
    pub pid: u32,
    pub creation_time: u64,
    pub image_name: String,
    pub orig_priority: u32,
    pub orig_affinity: usize,
    pub was_suspended: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveSessionJournal {
    pub active_game: Option<String>,
    pub timer_active_100ns: Option<u32>,
    pub isolated: Vec<IsolatedProcessRecord>,
    pub boosted_games: Vec<IsolatedProcessRecord>,
}

impl ActiveSessionJournal {
    pub fn load(path: &Path) -> Self {
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(j) = serde_json::from_str::<Self>(&raw) {
                return j;
            }
        }
        Self::default()
    }

    pub fn save_atomic(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn clear(path: &Path) {
        let _ = std::fs::remove_file(path);
    }
}

/// Anti-PID-reuse verification before restoring or resuming any process from a crash journal.
pub fn matches_process_identity(record: &IsolatedProcessRecord, live_creation_time: Option<u64>) -> bool {
    match live_creation_time {
        Some(ct) if record.creation_time != 0 => ct == record.creation_time,
        _ => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseAction {
    StayStandby,
    EnterOverdrive,
    KeepOverdrive,
    ReturnStandby,
}

#[derive(Debug, Clone)]
pub struct GovernorStateMachine {
    pub phase: OverdrivePhase,
    pub active_game_stem: Option<String>,
    pub launch_grace_until_ms: u64,
    pub focus_lost_since_ms: Option<u64>,
    pub browser_last_focused_ms: HashMap<String, u64>,
}

impl Default for GovernorStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl GovernorStateMachine {
    pub fn new() -> Self {
        Self {
            phase: OverdrivePhase::Standby,
            active_game_stem: None,
            launch_grace_until_ms: 0,
            focus_lost_since_ms: None,
            browser_last_focused_ms: HashMap::new(),
        }
    }

    pub fn record_foreground_browser(&mut self, browser_stem: &str, now_ms: u64) {
        self.browser_last_focused_ms
            .insert(browser_stem.to_ascii_lowercase(), now_ms);
    }

    pub fn is_browser_idle_long_enough(
        &self,
        browser_stem: &str,
        now_ms: u64,
        idle_threshold_secs: u64,
        audio_active_stems: &HashSet<String>,
        fg_stem: Option<&str>,
    ) -> bool {
        let low = browser_stem.to_ascii_lowercase();
        if audio_active_stems.contains(&low) {
            return false;
        }
        if fg_stem.map(|s| s.eq_ignore_ascii_case(&low)).unwrap_or(false) {
            return false;
        }
        let last = self.browser_last_focused_ms.get(&low).copied().unwrap_or(0);
        now_ms.saturating_sub(last) >= idle_threshold_secs * 1000
    }

    pub fn force_overdrive(&mut self, label: Option<String>) {
        self.phase = OverdrivePhase::ManualForced;
        self.active_game_stem = label;
        self.focus_lost_since_ms = None;
    }

    pub fn release_manual(&mut self) {
        self.phase = OverdrivePhase::Standby;
        self.active_game_stem = None;
        self.focus_lost_since_ms = None;
        self.launch_grace_until_ms = 0;
    }

    /// Evaluates focus + running game state with launch grace (15s) and Alt-Tab hysteresis (3s).
    pub fn step(
        &mut self,
        now_ms: u64,
        focused_game: Option<&str>,
        running_tracked_game: Option<&str>,
        launch_grace_secs: u64,
        alt_tab_restore_secs: u64,
    ) -> PhaseAction {
        if self.phase == OverdrivePhase::ManualForced {
            if let Some(g) = focused_game.or(running_tracked_game) {
                self.active_game_stem = Some(g.to_string());
            }
            return PhaseAction::KeepOverdrive;
        }

        if let Some(fg_game) = focused_game {
            self.focus_lost_since_ms = None;
            if self.phase == OverdrivePhase::Standby {
                self.phase = OverdrivePhase::OverdriveActive;
                self.active_game_stem = Some(fg_game.to_string());
                self.launch_grace_until_ms = now_ms.saturating_add(launch_grace_secs * 1000);
                return PhaseAction::EnterOverdrive;
            }
            self.active_game_stem = Some(fg_game.to_string());
            return PhaseAction::KeepOverdrive;
        }

        // Foreground window is NOT a tracked game
        match self.phase {
            OverdrivePhase::Standby => {
                // Only auto-start on launcher detection if newly seen running; keep tracking
                if let Some(running) = running_tracked_game {
                    if self.active_game_stem.as_deref() != Some(running) {
                        self.phase = OverdrivePhase::OverdriveActive;
                        self.active_game_stem = Some(running.to_string());
                        self.launch_grace_until_ms =
                            now_ms.saturating_add(launch_grace_secs * 1000);
                        self.focus_lost_since_ms = None;
                        return PhaseAction::EnterOverdrive;
                    }
                }
                PhaseAction::StayStandby
            }
            OverdrivePhase::OverdriveActive => {
                // If no tracked game is running at all, exit immediately without waiting Alt-Tab delay
                if running_tracked_game.is_none() {
                    self.phase = OverdrivePhase::Standby;
                    self.active_game_stem = None;
                    self.focus_lost_since_ms = None;
                    self.launch_grace_until_ms = 0;
                    return PhaseAction::ReturnStandby;
                }

                // Honor 15s launch grace period for splash screens / Rockstar Launcher handoff
                if now_ms < self.launch_grace_until_ms {
                    return PhaseAction::KeepOverdrive;
                }

                let lost_since = *self.focus_lost_since_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(lost_since) >= alt_tab_restore_secs * 1000 {
                    self.phase = OverdrivePhase::Standby;
                    // Keep active_game_stem remembered so Alt-Tab back re-boosts, not launcher loop
                    self.focus_lost_since_ms = None;
                    PhaseAction::ReturnStandby
                } else {
                    PhaseAction::KeepOverdrive
                }
            }
            OverdrivePhase::ManualForced => PhaseAction::KeepOverdrive,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_grace_holds_overdrive_for_15s_despite_alt_tab() {
        let mut sm = GovernorStateMachine::new();
        assert_eq!(
            sm.step(1_000, None, Some("gta5"), 15, 3),
            PhaseAction::EnterOverdrive
        );
        // 5s later, launcher still loading without game foreground -> stays boosted in grace window
        assert_eq!(
            sm.step(6_000, None, Some("gta5"), 15, 3),
            PhaseAction::KeepOverdrive
        );
        // At 17s (past 15s grace), first non-focused tick marks lost time, waits 3s
        assert_eq!(
            sm.step(17_000, None, Some("gta5"), 15, 3),
            PhaseAction::KeepOverdrive
        );
        assert_eq!(
            sm.step(20_100, None, Some("gta5"), 15, 3),
            PhaseAction::ReturnStandby
        );
    }

    #[test]
    fn alt_tab_restores_standby_only_after_3s_continuous_away() {
        let mut sm = GovernorStateMachine::new();
        assert_eq!(
            sm.step(0, Some("pointblank"), Some("pointblank"), 15, 3),
            PhaseAction::EnterOverdrive
        );
        // Immediate exit clears without waiting 3s
        assert_eq!(
            sm.step(1_000, None, None, 15, 3),
            PhaseAction::ReturnStandby
        );

        assert_eq!(
            sm.step(20_000, Some("pointblank"), Some("pointblank"), 15, 3),
            PhaseAction::EnterOverdrive
        );
        // Move past 15s grace (35_000 ms)
        assert_eq!(
            sm.step(36_000, None, Some("pointblank"), 15, 3),
            PhaseAction::KeepOverdrive
        );
        // Alt-Tab back within 2s resets timer
        assert_eq!(
            sm.step(38_000, Some("pointblank"), Some("pointblank"), 15, 3),
            PhaseAction::KeepOverdrive
        );
        assert_eq!(
            sm.step(39_000, None, Some("pointblank"), 15, 3),
            PhaseAction::KeepOverdrive
        );
        // Continuous 3s away -> restores Standby
        assert_eq!(
            sm.step(42_000, None, Some("pointblank"), 15, 3),
            PhaseAction::ReturnStandby
        );
    }

    #[test]
    fn browser_requires_10s_non_focus_and_zero_audio_before_suspend() {
        let mut sm = GovernorStateMachine::new();
        sm.record_foreground_browser("brave", 10_000);

        let empty_audio = HashSet::new();
        // Only 5s idle -> cannot suspend
        assert!(!sm.is_browser_idle_long_enough("brave", 15_000, 10, &empty_audio, None));
        // Still focused -> cannot suspend
        assert!(!sm.is_browser_idle_long_enough("brave", 25_000, 10, &empty_audio, Some("brave")));
        // 11s idle, unfocused, silent -> safe to suspend
        assert!(sm.is_browser_idle_long_enough("brave", 21_000, 10, &empty_audio, Some("gta5")));

        // Active WASAPI audio -> blocked even after 60s
        let mut active_audio = HashSet::new();
        active_audio.insert("brave".to_string());
        assert!(!sm.is_browser_idle_long_enough("brave", 70_000, 10, &active_audio, Some("gta5")));
    }

    #[test]
    fn crash_recovery_skips_reused_pid_with_different_creation_time() {
        let rec = IsolatedProcessRecord {
            pid: 4321,
            creation_time: 133800000000000000,
            image_name: "brave.exe".to_string(),
            orig_priority: 0x20,
            orig_affinity: 0xF,
            was_suspended: true,
        };
        assert!(matches_process_identity(&rec, Some(133800000000000000)));
        assert!(!matches_process_identity(&rec, Some(133800000099999999)));
        assert!(!matches_process_identity(&rec, None));
    }

    #[test]
    fn crash_journal_roundtrips_atomically() {
        let dir = std::env::temp_dir().join("geanz_overdrive_journal_test");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("active_session.json");

        let journal = ActiveSessionJournal {
            active_game: Some("gta5".to_string()),
            timer_active_100ns: Some(5000),
            isolated: vec![IsolatedProcessRecord {
                pid: 9001,
                creation_time: 123456,
                image_name: "OneDrive.exe".to_string(),
                orig_priority: 0x20,
                orig_affinity: 0xF,
                was_suspended: true,
            }],
            boosted_games: Vec::new(),
        };
        journal.save_atomic(&path).expect("save journal");
        let loaded = ActiveSessionJournal::load(&path);
        assert_eq!(loaded, journal);
        ActiveSessionJournal::clear(&path);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
