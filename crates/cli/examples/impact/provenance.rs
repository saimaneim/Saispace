//! What a result needs for somebody else to repeat it: the exact versions, the
//! commit, the seed and the hour. Every line of a results file carries it.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::rival::Rival;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Provenance {
    /// When the run ended, UTC.
    pub at: String,
    /// Of this repository. Ends in `-dirty` with changes not committed.
    pub commit: String,
    pub seed: u64,
    /// Version of each program that took part.
    pub versions: BTreeMap<String, String>,
}

impl Provenance {
    pub fn read<'r>(
        programs: &Path,
        rivals: impl IntoIterator<Item = &'r Rival>,
        seed: u64,
    ) -> Self {
        let repository = env!("CARGO_MANIFEST_DIR");
        let mut commit = said("git", &["-C", repository, "rev-parse", "HEAD"]);
        let changes = ["-C", repository, "status", "--porcelain", "-uno"];
        if !said("git", &changes).is_empty() {
            commit.push_str("-dirty");
        }
        let sai = programs.join("sai");
        let mut versions = BTreeMap::from([
            ("sai".to_string(), said(sai, &["--version"])),
            ("claude".to_string(), said("claude", &["--version"])),
        ]);
        for rival in rivals {
            let version = if rival.name.starts_with("engram") {
                said("engram", &["version"])
            } else {
                installed_plugin(rival.home(), &rival.name)
            };
            versions.insert(rival.name.clone(), version);
        }
        Self {
            at: String::new(),
            commit,
            seed,
            versions,
        }
    }

    #[must_use]
    pub fn now(&self) -> Self {
        Self {
            at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            ..self.clone()
        }
    }
}

/// The first line that `program` prints, or nothing.
fn said(program: impl AsRef<std::ffi::OsStr>, arguments: &[&str]) -> String {
    Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|done| {
            let text = String::from_utf8_lossy(&done.stdout).into_owned();
            text.lines().next().map(|line| line.trim().to_string())
        })
        .unwrap_or_default()
}

/// The version that Claude Code wrote down when it installed the plugin.
fn installed_plugin(home: &Path, name: &str) -> String {
    let list = home.join(".claude/plugins/installed_plugins.json");
    std::fs::read(list)
        .ok()
        .and_then(|text| version_of(&serde_json::from_slice(&text).ok()?, name))
        .unwrap_or_default()
}

fn version_of(installed: &Value, name: &str) -> Option<String> {
    let plugins = installed["plugins"].as_object()?;
    let (_, installs) = plugins
        .iter()
        .find(|(id, _)| id.split('@').next() == Some(name))?;
    Some(installs[0]["version"].as_str()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_is_found_by_its_name() {
        let installed = serde_json::json!({ "version": 2, "plugins": {
            "claude-mem@thedotmack": [{ "scope": "user", "version": "17.20.1" }],
        } });
        assert_eq!(
            version_of(&installed, "claude-mem").as_deref(),
            Some("17.20.1")
        );
        assert_eq!(version_of(&installed, "claude"), None);
    }

    #[test]
    fn this_repository_has_a_commit_and_the_hour_is_of_each_run() {
        let read = Provenance::read(Path::new("/nowhere"), [], 7);
        assert_eq!(read.seed, 7);
        assert_eq!(read.versions["sai"], "");
        assert!(read.at.is_empty() && !read.now().at.is_empty());
    }
}
