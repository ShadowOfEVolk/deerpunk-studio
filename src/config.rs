//! Persistent studio settings (`studio.toml` in the OS config dir):
//! last opened project + recents list.

use std::collections::BTreeMap;
use std::path::PathBuf;

/// Last launch selection for one project: profile + scenario ids.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LastRun {
    pub profile: String,
    pub scenario: String,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct StudioConfig {
    pub last_project: Option<String>,
    #[serde(default)]
    pub recents: Vec<String>,
    /// Per project root (path string): last selected launch profile + scenario.
    #[serde(default)]
    pub last_run: BTreeMap<String, LastRun>,
}

impl StudioConfig {
    pub fn path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("deerpunk-studio")
            .join("studio.toml")
    }

    pub fn load() -> StudioConfig {
        match std::fs::read_to_string(Self::path()) {
            Ok(text) => toml::from_str(&text).unwrap_or_default(),
            Err(_) => StudioConfig::default(),
        }
    }

    pub fn save(&self) {
        if let Some(dir) = Self::path().parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(text) = toml::to_string_pretty(self) {
            let _ = std::fs::write(Self::path(), text);
        }
    }

    /// Pin the last selected profile/scenario for a project root (path string).
    pub fn record_run(&mut self, project: &str, profile: &str, scenario: &str) {
        self.last_run.insert(
            project.to_string(),
            LastRun {
                profile: profile.to_string(),
                scenario: scenario.to_string(),
            },
        );
    }

    /// Last selection recorded for this project, if any.
    pub fn last_run(&self, project: &str) -> Option<&LastRun> {
        self.last_run.get(project)
    }

    /// Record an opened project: becomes `last_project`, deduped at recents head.
    pub fn record_open(&mut self, path: &str) {
        self.last_project = Some(path.to_string());
        self.recents.retain(|p| p != path);
        self.recents.insert(0, path.to_string());
        self.recents.truncate(10);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_open_dedupes_and_pins_last() {
        let mut cfg = StudioConfig::default();
        cfg.record_open("/games/a");
        cfg.record_open("/games/b");
        cfg.record_open("/games/a");
        assert_eq!(cfg.last_project.as_deref(), Some("/games/a"));
        assert_eq!(cfg.recents, vec!["/games/a", "/games/b"]);
        assert!(cfg.recents.len() <= 10);
    }

    #[test]
    fn toml_roundtrip() {
        let mut cfg = StudioConfig::default();
        cfg.record_open("/games/ohmyblock");
        let text = toml::to_string_pretty(&cfg).unwrap();
        let back: StudioConfig = toml::from_str(&text).unwrap();
        assert_eq!(back.last_project.as_deref(), Some("/games/ohmyblock"));
        assert_eq!(back.recents.len(), 1);
    }

    #[test]
    fn record_run_upserts_and_last_run_reads_back() {
        let mut cfg = StudioConfig::default();
        assert!(cfg.last_run("/games/a").is_none());
        cfg.record_run("/games/a", "dev", "default");
        cfg.record_run("/games/a", "tracy", "smoke");
        let run = cfg.last_run("/games/a").unwrap();
        assert_eq!(run.profile, "tracy");
        assert_eq!(run.scenario, "smoke");
        assert!(cfg.last_run("/games/b").is_none());
    }

    #[test]
    fn last_run_toml_roundtrip_and_default_for_old_files() {
        let mut cfg = StudioConfig::default();
        cfg.record_run("/games/ohmyblock", "dev", "smoke");
        let text = toml::to_string_pretty(&cfg).unwrap();
        let back: StudioConfig = toml::from_str(&text).unwrap();
        let run = back.last_run("/games/ohmyblock").unwrap();
        assert_eq!(
            *run,
            LastRun {
                profile: "dev".into(),
                scenario: "smoke".into(),
            }
        );
        // Configs written before `last_run` existed must still parse.
        let old: StudioConfig = toml::from_str("last_project = \"/games/a\"\n").unwrap();
        assert!(old.last_run.is_empty());
    }
}
