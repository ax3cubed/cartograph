//! `~/.cartograph/config.toml`: this machine's settings (B1). Only the user writes it; nothing in a
//! repo can set these. A missing file is the defaults; keys this build doesn't know are ignored, so
//! a newer build's settings don't break an older one.
//!
//! ```toml
//! auto_sync = "never"   # or "background" (the default): reads start a sync when behind (D1)
//! ```

use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::DiscoveryError;

/// Whether a read that finds the index behind starts a sync (D1). Explicit syncs (the CLI, the
/// app's Sync button, the git hooks) run either way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AutoSync {
    /// A read that finds the index behind starts a sync in the background.
    #[default]
    Background,
    /// Only explicit syncs run.
    Never,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
#[schemars(
    title = "config.toml",
    description = "This machine's settings, in the data folder (~/.cartograph/config.toml). Only the user writes it; nothing in a repository can set these. A missing file means the defaults; keys this build doesn't know are ignored."
)]
pub struct Config {
    /// Whether a read that finds the index behind starts a sync. Explicit syncs (the CLI, the
    /// app's Sync button, the git hooks) run either way.
    pub auto_sync: AutoSync,
}

/// The JSON Schema of `config.toml`, for `cartograph schema config` and the docs.
pub fn schema_json() -> String {
    let mut s =
        serde_json::to_string_pretty(&schemars::schema_for!(Config)).expect("a schema serialises");
    s.push('\n');
    s
}

pub fn config_file(data: &Path) -> PathBuf {
    data.join("config.toml")
}

impl Config {
    pub fn load(data: &Path) -> Result<Self, DiscoveryError> {
        let path = config_file(data);
        let err = |why: String| DiscoveryError::Config {
            path: path.display().to_string(),
            why,
        };
        match std::fs::read_to_string(&path) {
            Ok(t) => toml::from_str(&t).map_err(|e| err(e.message().to_owned())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(err(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_values_and_errors() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            Config::load(d.path()).unwrap().auto_sync,
            AutoSync::Background
        );
        std::fs::write(
            config_file(d.path()),
            "auto_sync = \"never\"\n[providers]\nx = 1\n",
        )
        .unwrap();
        assert_eq!(Config::load(d.path()).unwrap().auto_sync, AutoSync::Never);
        std::fs::write(config_file(d.path()), "auto_sync = \"sometimes\"\n").unwrap();
        let e = Config::load(d.path()).unwrap_err();
        assert!(matches!(e, DiscoveryError::Config { .. }), "{e:?}");
    }
}
