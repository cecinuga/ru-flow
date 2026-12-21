//! UI preferences that survive a restart (how many charts per row, ...).
//!
//! Stored as a small JSON file in the user's config directory:
//! `$RUFLOW_CONFIG_DIR`, else `$XDG_CONFIG_HOME/ruflow`, `~/.config/ruflow`
//! (Linux), `~/Library/Application Support/ruflow` (macOS) or
//! `%APPDATA%\ruflow` (Windows). A missing or unreadable file just means
//! defaults: preferences are a convenience, never a reason not to start.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub const CHARTS_PER_ROW_DEFAULT: usize = 3;
pub const CHARTS_PER_ROW_MAX: usize = 6;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Chart cards per row on the metric pages (1..=CHARTS_PER_ROW_MAX).
    pub charts_per_row: usize,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            charts_per_row: CHARTS_PER_ROW_DEFAULT,
        }
    }
}

impl Prefs {
    pub fn load() -> Prefs {
        let Some(path) = path() else {
            return Prefs::default();
        };
        let mut p: Prefs = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        p.charts_per_row = p.charts_per_row.clamp(1, CHARTS_PER_ROW_MAX);
        p
    }

    /// Write the file (via a temp file + rename, so a crash mid-write can't
    /// leave half a JSON document behind). Errors are logged, not fatal.
    pub fn save(&self) {
        let Some(path) = path() else {
            return;
        };
        let res = (|| -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
            std::fs::rename(&tmp, &path)
        })();
        if let Err(e) = res {
            log::warn!("could not save UI preferences to {}: {e}", path.display());
        }
    }
}

fn path() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if let Some(d) = env("RUFLOW_CONFIG_DIR") {
        d
    } else if cfg!(windows) {
        env("APPDATA")?.join("ruflow")
    } else if cfg!(target_os = "macos") {
        env("HOME")?.join("Library/Application Support/ruflow")
    } else {
        env("XDG_CONFIG_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".config")))?
            .join("ruflow")
    };
    Some(dir.join("ui.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_or_missing_fields_fall_back_to_defaults() {
        let p: Prefs = serde_json::from_str("{}").unwrap();
        assert_eq!(p, Prefs::default());
        let p: Prefs = serde_json::from_str(r#"{"charts_per_row": 2, "future": 1}"#).unwrap();
        assert_eq!(p.charts_per_row, 2);
    }
}
