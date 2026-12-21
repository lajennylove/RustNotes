//! What the window showed last time (tabs, panes, expanded folders), kept
//! per vault in the OS app-data folder. Never written inside the vault:
//! Obsidian's own `.obsidian/workspace.json` is left alone.

use crate::workspace::Workspace;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Write as _;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub workspace: Workspace,
    pub expanded: Vec<String>,
    pub sidebar: bool,
    pub search_side: bool,
    /// The right sidebar's pane ("outline", "backlinks" or "links"), when shown.
    pub right: Option<String>,
}

const FORMAT: u64 = 1;

/// `%LOCALAPPDATA%\RustNotes\state`, `~/Library/Application Support/RustNotes`
/// or `$XDG_STATE_HOME/rustnotes` (`~/.local/state/rustnotes`).
pub fn default_state_dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        env("LOCALAPPDATA").map(|d| d.join("RustNotes").join("state"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support/RustNotes"))
    } else {
        env("XDG_STATE_HOME")
            .map(|d| d.join("rustnotes"))
            .or_else(|| env("HOME").map(|h| h.join(".local/state/rustnotes")))
    }
}

/// The session file for a vault, named by a hash of its path.
pub fn session_file(state_dir: &Path, vault_root: &Path) -> PathBuf {
    let digest = Sha256::digest(vault_root.to_string_lossy().as_bytes());
    let name: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    state_dir.join(format!("session-{name}.json"))
}

impl Session {
    pub fn to_json(&self) -> String {
        json!({
            "format": FORMAT,
            "workspace": self.workspace.snapshot(),
            "expanded": self.expanded,
            "sidebar": self.sidebar,
            "side": if self.search_side { "search" } else { "files" },
            "right": self.right,
        })
        .to_string()
    }

    /// Reads a saved session, dropping tabs whose note no longer `exists`.
    pub fn from_json(text: &str, exists: impl Fn(&str) -> bool) -> Option<Session> {
        let v: Value = serde_json::from_str(text).ok()?;
        if v["format"].as_u64() != Some(FORMAT) {
            return None;
        }
        Some(Session {
            workspace: Workspace::restore(&v["workspace"], &exists),
            expanded: v["expanded"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            sidebar: v["sidebar"].as_bool().unwrap_or(true),
            search_side: v["side"] == "search",
            right: v["right"].as_str().map(String::from),
        })
    }
}

/// Fails when `dir` is, or would be created, inside the vault.
pub(crate) fn outside_vault(dir: &Path, vault_root: &Path) -> std::io::Result<()> {
    // Check before creating anything: resolve the deepest existing ancestor.
    let mut existing = dir.to_path_buf();
    let mut rest = Vec::new();
    while !existing.exists() {
        match (existing.file_name(), existing.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_os_string());
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }
    let mut resolved = std::fs::canonicalize(&existing).unwrap_or(existing);
    resolved.extend(rest.iter().rev());
    let root = std::fs::canonicalize(vault_root).unwrap_or_else(|_| vault_root.into());
    if resolved.starts_with(&root) {
        return Err(std::io::Error::other(
            "refusing to keep app state inside the vault",
        ));
    }
    Ok(())
}

/// Writes `json` to `file` atomically; refuses a path inside the vault.
pub fn save(file: &Path, json: &str, vault_root: &Path) -> std::io::Result<()> {
    let dir = file
        .parent()
        .ok_or_else(|| std::io::Error::other("no folder"))?;
    outside_vault(dir, vault_root)?;
    std::fs::create_dir_all(dir)?;
    let tmp = file.with_extension("json.tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_drops_missing_notes() {
        let mut w = Workspace::default();
        w.open("A.md");
        w.open_in_new_tab("Gone.md");
        w.toggle_pin();
        w.split_right();
        w.open("B.md");
        let s = Session {
            workspace: w,
            expanded: vec!["Projects".into()],
            sidebar: false,
            search_side: true,
            right: Some("backlinks".into()),
        };
        let back = Session::from_json(&s.to_json(), |p| p != "Gone.md").unwrap();
        assert_eq!(back.expanded, ["Projects"]);
        assert!(!back.sidebar && back.search_side);
        assert_eq!(back.right.as_deref(), Some("backlinks"));
        let ws = &back.workspace;
        assert_eq!(ws.panes.len(), 2);
        assert_eq!(ws.active_pane, 1);
        assert_eq!(ws.active_path(), Some("B.md"));
        let first: Vec<_> = ws.panes[0].tabs.iter().map(|t| t.path.clone()).collect();
        assert_eq!(first, [Some("A.md".to_string())]);
        assert!(Session::from_json("{}", |_| true).is_none());
    }

    #[test]
    fn never_saves_inside_the_vault() {
        let vault = tempfile::tempdir().unwrap();
        let inside = vault.path().join("state/session.json");
        assert!(save(&inside, "{}", vault.path()).is_err());
        assert!(
            !vault.path().join("state").exists(),
            "nothing created in the vault"
        );
        let other = tempfile::tempdir().unwrap();
        let file = other.path().join("s/session.json");
        save(&file, "{\"a\":1}", vault.path()).unwrap();
        assert_eq!(std::fs::read_to_string(file).unwrap(), "{\"a\":1}");
    }
}
