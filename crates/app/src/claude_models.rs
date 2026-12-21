//! Models offered in the model picker of a Claude terminal. Claude Code keeps the account's
//! catalog in `~/.claude/cache/model-catalog/<account>-cc.json` and refreshes it by itself, so
//! new versions show up here without touching Fragua.

use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct ClaudeModel {
    pub label: String,
    /// What `/model` receives.
    pub id: String,
}

/// Current models of the most recently refreshed catalog. Without a readable one, the aliases,
/// which Claude Code resolves to the latest version.
pub fn list() -> Vec<ClaudeModel> {
    let base = crate::claude_sessions::projects_dir();
    newest_catalog(&base.with_file_name("cache").join("model-catalog")).unwrap_or_else(|| {
        ["Opus", "Sonnet", "Haiku", "Fable"].iter().map(|n| ClaudeModel { label: n.to_string(), id: n.to_lowercase() }).collect()
    })
}

fn newest_catalog(dir: &Path) -> Option<Vec<ClaudeModel>> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with("-cc.json"))
        .filter_map(|e| {
            let v: serde_json::Value = serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()?;
            Some((v["fetchedAt"].as_u64().unwrap_or(0), parse(&v)?))
        })
        .max_by_key(|(at, _)| *at)
        .map(|(_, models)| models)
}

/// The "main" section; the rest are older versions.
fn parse(v: &serde_json::Value) -> Option<Vec<ClaudeModel>> {
    let models: Vec<_> = v
        .pointer("/catalog/config/models")?
        .as_array()?
        .iter()
        .filter(|m| m["section"] == "main")
        .filter_map(|m| Some(ClaudeModel { label: m["name"].as_str()?.to_string(), id: m["id"].as_str()?.to_string() }))
        .collect();
    (!models.is_empty()).then_some(models)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_catalog_wins_and_old_versions_are_left_out() {
        let dir = std::env::temp_dir().join(format!("fragua-models-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |file: &str, at: u64, main: &str| {
            let v = serde_json::json!({"fetchedAt": at, "catalog": {"config": {"models": [
                {"id": main, "name": main, "section": "main"},
                {"id": "claude-old", "name": "Old", "section": "overflow"},
            ]}}});
            std::fs::write(dir.join(file), v.to_string()).unwrap();
        };
        write("a-cc.json", 1, "stale");
        write("b-cc.json", 2, "fresh");
        write("b-cc.badges.json", 3, "badges");
        std::fs::write(dir.join("c-cc.json"), "{broken").unwrap();
        let got = newest_catalog(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(got, Some(vec![ClaudeModel { label: "fresh".into(), id: "fresh".into() }]));
        assert_eq!(newest_catalog(&dir), None);
    }
}
