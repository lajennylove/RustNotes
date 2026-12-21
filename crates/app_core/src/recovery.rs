//! File recovery (Obsidian's core plugin of that name): snapshots of notes
//! kept in the OS state folder, never in the vault. A note gets a snapshot
//! when it is opened and when it is saved, at most one per interval, and
//! snapshots older than the history length are removed.
//!
//! Layout: `<state>/recovery/<vault hash>/<note hash>/` holds `path` (the
//! note's vault path) and one `<unix ms>.md` file per snapshot.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Obsidian's defaults: a snapshot every 5 minutes at most, kept 7 days.
pub const INTERVAL_MS: i64 = 5 * 60 * 1000;
pub const HISTORY_MS: i64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone)]
pub struct Recovery {
    dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapshot {
    /// When it was taken, in Unix milliseconds.
    pub ms: i64,
    pub len: u64,
}

fn hash(s: &str) -> String {
    let digest = Sha256::digest(s.as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

impl Recovery {
    /// The store for the vault at `vault_root`; fails if it would be inside
    /// the vault.
    pub fn new(state_dir: &Path, vault_root: &Path) -> std::io::Result<Self> {
        let root = std::fs::canonicalize(vault_root).unwrap_or_else(|_| vault_root.into());
        let dir = state_dir
            .join("recovery")
            .join(hash(&root.to_string_lossy()));
        crate::session::outside_vault(&dir, vault_root)?;
        Ok(Self { dir })
    }

    fn note_dir(&self, rel: &str) -> PathBuf {
        self.dir.join(hash(rel))
    }

    /// Snapshots `text` of note `rel` unless the newest snapshot has the
    /// same text, or is less than `interval_ms` old. Returns whether one was
    /// taken.
    pub fn snapshot(
        &self,
        rel: &str,
        text: &str,
        now_ms: i64,
        interval_ms: i64,
    ) -> std::io::Result<bool> {
        if let Some(last) = self.list(rel).first() {
            if now_ms - last.ms < interval_ms {
                return Ok(false);
            }
            if self.read(rel, last.ms).is_ok_and(|t| t == text) {
                return Ok(false);
            }
        }
        let dir = self.note_dir(rel);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("path"), rel)?;
        let mut ms = now_ms;
        while dir.join(format!("{ms}.md")).exists() {
            ms += 1;
        }
        let tmp = dir.join(format!("{ms}.tmp"));
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, dir.join(format!("{ms}.md")))?;
        Ok(true)
    }

    /// Snapshots of `rel`, newest first.
    pub fn list(&self, rel: &str) -> Vec<Snapshot> {
        let dir = self.note_dir(rel);
        if std::fs::read_to_string(dir.join("path")).ok().as_deref() != Some(rel) {
            return Vec::new();
        }
        let mut out: Vec<Snapshot> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let ms = name.strip_suffix(".md")?.parse().ok()?;
                Some(Snapshot {
                    ms,
                    len: e.metadata().ok()?.len(),
                })
            })
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.ms));
        out
    }

    pub fn read(&self, rel: &str, ms: i64) -> std::io::Result<String> {
        std::fs::read_to_string(self.note_dir(rel).join(format!("{ms}.md")))
    }

    /// Moves a note's snapshots with it when it is renamed or moved.
    pub fn rename(&self, from: &str, to: &str) -> std::io::Result<()> {
        let old = self.note_dir(from);
        if !old.exists() {
            return Ok(());
        }
        let new = self.note_dir(to);
        if new.exists() {
            std::fs::remove_dir_all(&new)?;
        }
        std::fs::rename(&old, &new)?;
        std::fs::write(new.join("path"), to)
    }

    /// Moves the snapshots of every note inside folder `from` with it when
    /// the folder is renamed or moved to `to`. Returns how many notes'
    /// snapshots moved.
    pub fn rename_folder(&self, from: &str, to: &str) -> std::io::Result<usize> {
        let prefix = format!("{}/", from.trim_end_matches('/'));
        let to = to.trim_end_matches('/');
        let mut moved = 0;
        for note in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let Ok(rel) = std::fs::read_to_string(note.path().join("path")) else {
                continue;
            };
            if let Some(rest) = rel.strip_prefix(&prefix) {
                self.rename(&rel, &format!("{to}/{rest}"))?;
                moved += 1;
            }
        }
        Ok(moved)
    }

    /// Removes snapshots older than `history_ms` (and emptied folders).
    pub fn prune(&self, now_ms: i64, history_ms: i64) {
        for note in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let mut left = 0;
            for e in std::fs::read_dir(note.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                let name = e.file_name().to_string_lossy().into_owned();
                let Some(ms) = name.strip_suffix(".md").and_then(|m| m.parse::<i64>().ok()) else {
                    continue;
                };
                if now_ms - ms > history_ms {
                    let _ = std::fs::remove_file(e.path());
                } else {
                    left += 1;
                }
            }
            if left == 0 {
                let _ = std::fs::remove_dir_all(note.path());
            }
        }
    }
}

/// A short description of how `old` differs from `new` by lines:
/// `+3 −1 lines`, or `same text`.
pub fn line_delta(old: &str, new: &str) -> String {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suf = a[pre..]
        .iter()
        .rev()
        .zip(b[pre..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let removed = a.len() - pre - suf;
    let added = b.len() - pre - suf;
    if removed == 0 && added == 0 {
        if old == new {
            "same text".into()
        } else {
            "whitespace only".into()
        }
    } else {
        format!("+{added} −{removed} lines")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_list_rename_and_prune() {
        let tmp = tempfile::tempdir().unwrap();
        let vault = tmp.path().join("vault");
        std::fs::create_dir_all(&vault).unwrap();
        assert!(Recovery::new(&vault.join(".state"), &vault).is_err());
        let r = Recovery::new(&tmp.path().join("state"), &vault).unwrap();
        assert!(r.snapshot("A.md", "one", 1_000, INTERVAL_MS).unwrap());
        // Same text, or too soon: no new snapshot.
        assert!(
            !r.snapshot("A.md", "one", 1_000 + INTERVAL_MS, INTERVAL_MS)
                .unwrap()
        );
        assert!(!r.snapshot("A.md", "two", 2_000, INTERVAL_MS).unwrap());
        assert!(r.snapshot("A.md", "two", 2_000, 0).unwrap());
        let list = r.list("A.md");
        assert_eq!(
            list.iter().map(|s| s.ms).collect::<Vec<_>>(),
            [2_000, 1_000]
        );
        assert_eq!(r.read("A.md", 1_000).unwrap(), "one");
        r.rename("A.md", "B/A.md").unwrap();
        assert!(r.list("A.md").is_empty());
        assert_eq!(r.list("B/A.md").len(), 2);
        // Folder moves take the notes inside, deeper ones too, and only them.
        assert!(r.snapshot("B/C/D.md", "d", 1_000, 0).unwrap());
        assert!(r.snapshot("Bee.md", "e", 1_000, 0).unwrap());
        assert_eq!(r.rename_folder("B", "X/Y").unwrap(), 2);
        assert!(r.list("B/A.md").is_empty());
        assert_eq!(r.list("X/Y/C/D.md").len(), 1);
        assert_eq!(r.list("Bee.md").len(), 1);
        r.rename_folder("X/Y", "B").unwrap();
        r.prune(1_500 + HISTORY_MS, HISTORY_MS);
        assert_eq!(r.list("B/A.md").len(), 1);
        r.prune(10_000 + HISTORY_MS, HISTORY_MS);
        assert!(r.list("B/A.md").is_empty());
        assert!(!vault.join(".state").exists());
    }

    #[test]
    fn deltas() {
        assert_eq!(line_delta("a\nb\nc", "a\nx\ny\nc"), "+2 −1 lines");
        assert_eq!(line_delta("a", "a"), "same text");
        assert_eq!(line_delta("a\n", "a"), "whitespace only");
    }
}
