//! Test scenarios (`.deerpunk/scenarios.toml` in the project folder):
//! named extra-engine-arg sets, lighter than a launch profile.

use std::path::Path;

/// Test scenario: extra engine args, e.g. ["--inspector-port", "9000"].
#[derive(Debug, Clone)]
pub struct Scenario {
    pub id: String,
    pub label: String,
    /// Extra engine args, e.g. ["--inspector-port", "9000"].
    pub args: Vec<String>,
}

/// Load `.deerpunk/scenarios.toml` — `[scenario.<id>] label = "…"; args = […]`.
/// Missing file yields the built-in empty `default` scenario.
pub fn load_scenarios(project_root: &Path) -> Vec<Scenario> {
    let fallback = || {
        vec![Scenario {
            id: "default".into(),
            label: "Default".into(),
            args: Vec::new(),
        }]
    };
    let Ok(text) = std::fs::read_to_string(project_root.join(".deerpunk/scenarios.toml")) else {
        return fallback();
    };
    let Ok(value) = toml::from_str::<toml::Value>(&text) else {
        return fallback();
    };
    let Some(table) = value.get("scenario").and_then(|v| v.as_table()) else {
        return fallback();
    };
    let mut out = Vec::new();
    for (id, value) in table {
        let label = value
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or(id)
            .to_string();
        let args = value
            .get("args")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        out.push(Scenario {
            id: id.clone(),
            label,
            args,
        });
    }
    if out.is_empty() { fallback() } else { out }
}

/// Write the full scenario list back to `.deerpunk/scenarios.toml`, ids
/// sorted for deterministic output. Creates the `.deerpunk` dir if missing.
pub fn save_scenarios(project_root: &Path, scenarios: &[Scenario]) -> std::io::Result<()> {
    let dir = project_root.join(".deerpunk");
    std::fs::create_dir_all(&dir)?;
    let mut table = std::collections::BTreeMap::new();
    for scenario in scenarios {
        table.insert(
            scenario.id.as_str(),
            ScenarioToml {
                label: scenario.label.as_str(),
                args: &scenario.args,
            },
        );
    }
    let text = toml::to_string_pretty(&ScenariosToml { scenario: table })
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    std::fs::write(dir.join("scenarios.toml"), text)
}

#[derive(serde::Serialize)]
struct ScenarioToml<'a> {
    label: &'a str,
    args: &'a [String],
}

#[derive(serde::Serialize)]
struct ScenariosToml<'a> {
    scenario: std::collections::BTreeMap<&'a str, ScenarioToml<'a>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str, body: Option<&str>) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("studio_scenarios_{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".deerpunk")).unwrap();
        if let Some(body) = body {
            std::fs::write(dir.join(".deerpunk/scenarios.toml"), body).unwrap();
        }
        dir
    }

    #[test]
    fn missing_file_yields_default() {
        let dir = temp_root("missing", None);
        let scenarios = load_scenarios(&dir);
        assert_eq!(scenarios.len(), 1);
        assert_eq!(scenarios[0].id, "default");
        assert_eq!(scenarios[0].label, "Default");
        assert!(scenarios[0].args.is_empty());
    }

    #[test]
    fn invalid_file_yields_default() {
        for (tag, body) in [
            ("garbage", "this line has no toml structure"),
            ("no_scenarios", "[profile.dev]\nlabel = \"Dev\"\n"),
            ("empty_table", "[scenario]\n"),
        ] {
            let dir = temp_root(tag, Some(body));
            let scenarios = load_scenarios(&dir);
            assert_eq!(scenarios.len(), 1, "{tag}");
            assert_eq!(scenarios[0].id, "default", "{tag}");
        }
    }

    #[test]
    fn parses_scenario_sections() {
        let dir = temp_root(
            "full",
            Some(
                "[scenario.smoke]\nlabel = \"Smoke\"\nargs = [\"--inspector-port\", \"9000\"]\n\n[scenario.default]\nlabel = \"Default\"\n",
            ),
        );
        let scenarios = load_scenarios(&dir);
        assert_eq!(scenarios.len(), 2);
        let smoke = scenarios.iter().find(|s| s.id == "smoke").unwrap();
        assert_eq!(smoke.label, "Smoke");
        assert_eq!(smoke.args, vec!["--inspector-port", "9000"]);
    }

    #[test]
    fn save_load_roundtrip_and_sorted_ids() {
        let dir = temp_root("roundtrip", None);
        let scenarios = vec![
            Scenario {
                id: "zeta".into(),
                label: "Zeta".into(),
                args: vec!["--fast".into()],
            },
            Scenario {
                id: "alpha".into(),
                label: "Alpha".into(),
                args: Vec::new(),
            },
        ];
        save_scenarios(&dir, &scenarios).unwrap();
        let loaded = load_scenarios(&dir);
        let ids: Vec<&str> = loaded.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, vec!["alpha", "zeta"]);
        assert_eq!(loaded[0].label, "Alpha");
        assert!(loaded[0].args.is_empty());
        assert_eq!(loaded[1].label, "Zeta");
        assert_eq!(loaded[1].args, vec!["--fast"]);
    }

    #[test]
    fn save_creates_missing_deerpunk_dir() {
        let dir = std::env::temp_dir().join("studio_scenarios_newdir");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        save_scenarios(
            &dir,
            &[Scenario {
                id: "default".into(),
                label: "Default".into(),
                args: Vec::new(),
            }],
        )
        .unwrap();
        let loaded = load_scenarios(&dir);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "default");
    }
}
