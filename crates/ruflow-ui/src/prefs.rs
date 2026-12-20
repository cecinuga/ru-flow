//! UI preferences that survive a restart (charts per row, chart order).
//!
//! Stored as a small JSON file in the user's config directory:
//! `$RUFLOW_CONFIG_DIR`, else `$XDG_CONFIG_HOME/ruflow`, `~/.config/ruflow`
//! (Linux), `~/Library/Application Support/ruflow` (macOS) or
//! `%APPDATA%\ruflow` (Windows). A missing or unreadable file just means
//! defaults: preferences are a convenience, never a reason not to start.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const CHARTS_PER_ROW_DEFAULT: usize = 3;
pub const CHARTS_PER_ROW_MAX: usize = 6;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Chart cards per row on the metric pages (1..=CHARTS_PER_ROW_MAX).
    pub charts_per_row: usize,
    /// Chart layout per experiment id: metric keys in the order the user
    /// dragged them into. Per experiment (like MLflow) because its runs log
    /// the same metrics, so one layout serves every run page and the runs
    /// chart view of that experiment.
    pub chart_order: BTreeMap<String, Vec<String>>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            charts_per_row: CHARTS_PER_ROW_DEFAULT,
            chart_order: BTreeMap::new(),
        }
    }
}

impl Prefs {
    /// Sort chart `keys` into the saved layout of experiment `exp`; charts
    /// that were never moved follow, alphabetically.
    pub fn order_charts(&self, exp: &str, keys: &mut [String]) {
        let order = self.chart_order.get(exp);
        let pos = |k: &String| {
            order
                .and_then(|o| o.iter().position(|x| x == k))
                .unwrap_or(usize::MAX)
        };
        keys.sort_by(|a, b| pos(a).cmp(&pos(b)).then_with(|| a.cmp(b)));
    }

    /// Record a drag: chart `key` now sits right before `before`, or after
    /// the last of `shown` when `before` is `None`. `shown` is the grid as it
    /// was displayed (in layout order); charts of other grids (e.g. system
    /// metrics) or hidden by a search keep their places.
    pub fn move_chart(&mut self, exp: &str, shown: &[String], key: &str, before: Option<&str>) {
        let order = self.chart_order.entry(exp.to_string()).or_default();
        for k in shown {
            if !order.contains(k) {
                order.push(k.clone());
            }
        }
        order.retain(|k| k != key);
        let at = match before {
            Some(b) => order.iter().position(|k| k == b).unwrap_or(order.len()),
            None => shown
                .iter()
                .rev()
                .filter(|k| *k != key)
                .find_map(|last| order.iter().position(|k| k == last))
                .map_or(order.len(), |i| i + 1),
        };
        order.insert(at, key.to_string());
    }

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

    fn keys(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn chart_order_defaults_to_alphabetical_then_follows_drags() {
        let mut p = Prefs::default();
        let mut shown = keys(&["loss", "acc", "lr"]);
        p.order_charts("1", &mut shown);
        assert_eq!(shown, keys(&["acc", "loss", "lr"]));

        // drag "lr" before "acc"
        p.move_chart("1", &shown, "lr", Some("acc"));
        p.order_charts("1", &mut shown);
        assert_eq!(shown, keys(&["lr", "acc", "loss"]));

        // drag "lr" to the end
        p.move_chart("1", &shown, "lr", None);
        p.order_charts("1", &mut shown);
        assert_eq!(shown, keys(&["acc", "loss", "lr"]));

        // a metric logged later goes after the arranged ones
        let mut more = keys(&["lr", "zeta", "acc", "beta", "loss"]);
        p.order_charts("1", &mut more);
        assert_eq!(more, keys(&["acc", "loss", "lr", "beta", "zeta"]));

        // other experiments are unaffected
        let mut other = keys(&["lr", "acc"]);
        p.order_charts("2", &mut other);
        assert_eq!(other, keys(&["acc", "lr"]));
    }

    #[test]
    fn moving_within_a_filtered_grid_keeps_hidden_charts_in_place() {
        let mut p = Prefs::default();
        let all = keys(&["a", "b", "c", "d"]);
        p.move_chart("1", &all, "a", None); // b c d a
                                            // only "b" and "a" are shown (search); drag "a" before "b"
        p.move_chart("1", &keys(&["b", "a"]), "a", Some("b"));
        assert_eq!(p.chart_order["1"], keys(&["a", "b", "c", "d"]));
        // shown = [c, d] (say, another grid); drag c after d
        p.move_chart("1", &keys(&["c", "d"]), "c", None);
        assert_eq!(p.chart_order["1"], keys(&["a", "b", "d", "c"]));
    }
}
