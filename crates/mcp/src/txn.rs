//! All-or-nothing multi-file changes.
//!
//! Every expectation (file missing, file still has the etag we read) is checked
//! before anything is written. Changes are then applied in order, each one
//! atomically, and undone in reverse order if a later one fails.
//!
//! obsidian-mcp also writes a journal under `.obsidian-mcp/transactions/` so a
//! crash part-way through can be recovered. That journal is not implemented yet;
//! the in-process rollback covers ordinary failures.

use crate::error::ToolFailure;
use crate::fs::sha256;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub enum Change {
    Write {
        path: PathBuf,
        data: Vec<u8>,
        require_missing: bool,
        expected_etag: Option<String>,
    },
    Delete {
        path: PathBuf,
        expected_etag: Option<String>,
    },
    Mkdir {
        path: PathBuf,
    },
}

impl Change {
    pub fn write(path: &Path, data: impl Into<Vec<u8>>, expected_etag: Option<&str>) -> Self {
        Change::Write {
            path: path.to_path_buf(),
            data: data.into(),
            require_missing: false,
            expected_etag: expected_etag.map(str::to_string),
        }
    }

    pub fn create(path: &Path, data: impl Into<Vec<u8>>) -> Self {
        Change::Write {
            path: path.to_path_buf(),
            data: data.into(),
            require_missing: true,
            expected_etag: None,
        }
    }

    pub fn delete(path: &Path, expected_etag: &str) -> Self {
        Change::Delete {
            path: path.to_path_buf(),
            expected_etag: Some(expected_etag.to_string()),
        }
    }
}

enum Undo {
    Restore(PathBuf, Vec<u8>),
    Remove(PathBuf),
    RemoveDir(PathBuf),
}

fn check_etag(path: &Path, expected: &Option<String>) -> Result<(), ToolFailure> {
    let Some(expected) = expected else {
        return Ok(());
    };
    match std::fs::read(path) {
        Ok(bytes) if &sha256(&bytes) == expected => Ok(()),
        Ok(_) => Err(ToolFailure::revision_conflict()),
        Err(e) => Err(ToolFailure::from_io(&e, "check the note revision")),
    }
}

fn atomic_write(path: &Path, data: &[u8], no_clobber: bool) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".rustnotes-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    if no_clobber {
        tmp.persist_noclobber(path).map_err(|e| e.error)?;
    } else {
        tmp.persist(path).map_err(|e| e.error)?;
    }
    Ok(())
}

/// Applies `changes` and returns a new transaction id (a UUID).
pub fn run(changes: Vec<Change>) -> Result<String, ToolFailure> {
    for change in &changes {
        match change {
            Change::Write {
                path,
                require_missing,
                expected_etag,
                ..
            } => {
                if *require_missing && path.exists() {
                    return Err(ToolFailure::new(
                        "ALREADY_EXISTS",
                        "The destination already exists.",
                    ));
                }
                check_etag(path, expected_etag)?;
            }
            Change::Delete {
                path,
                expected_etag,
            } => check_etag(path, expected_etag)?,
            Change::Mkdir { .. } => {}
        }
    }

    let mut undo: Vec<Undo> = Vec::new();
    for change in &changes {
        if let Err(e) = apply(change, &mut undo) {
            rollback(undo);
            return Err(ToolFailure::from_io(&e, "apply the transaction"));
        }
    }
    Ok(uuid::Uuid::new_v4().to_string())
}

fn apply(change: &Change, undo: &mut Vec<Undo>) -> std::io::Result<()> {
    match change {
        Change::Write {
            path,
            data,
            require_missing,
            ..
        } => {
            let previous = std::fs::read(path).ok();
            let mut created_dirs = Vec::new();
            let mut dir = path.parent();
            while let Some(d) = dir {
                if d.exists() {
                    break;
                }
                created_dirs.push(d.to_path_buf());
                dir = d.parent();
            }
            atomic_write(path, data, *require_missing)?;
            for d in created_dirs.into_iter().rev() {
                undo.push(Undo::RemoveDir(d));
            }
            undo.push(match previous {
                Some(bytes) => Undo::Restore(path.clone(), bytes),
                None => Undo::Remove(path.clone()),
            });
        }
        Change::Delete { path, .. } => {
            let previous = std::fs::read(path)?;
            std::fs::remove_file(path)?;
            undo.push(Undo::Restore(path.clone(), previous));
        }
        Change::Mkdir { path } => {
            std::fs::create_dir(path)?;
            undo.push(Undo::RemoveDir(path.clone()));
        }
    }
    Ok(())
}

fn rollback(undo: Vec<Undo>) {
    for step in undo.into_iter().rev() {
        // Best effort: the original error is what gets reported.
        let _ = match step {
            Undo::Restore(path, bytes) => atomic_write(&path, &bytes, false),
            Undo::Remove(path) => std::fs::remove_file(path),
            Undo::RemoveDir(path) => std::fs::remove_dir(path),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_everything_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.md");
        let b = dir.path().join("b.md");
        std::fs::write(&a, "A").unwrap();
        std::fs::write(&b, "B").unwrap();
        let err = run(vec![
            Change::write(&a, "A2", Some(&sha256(b"A"))),
            Change::write(&b, "B2", Some(&sha256(b"stale"))),
        ])
        .unwrap_err();
        assert_eq!(err.code, "REVISION_CONFLICT");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "A");
    }

    #[test]
    fn rolls_back_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.md");
        std::fs::write(&a, "A").unwrap();
        let new_note = dir.path().join("sub/new.md");
        // The mkdir fails because the folder already exists after the write created it.
        let err = run(vec![
            Change::write(&a, "A2", None),
            Change::create(&new_note, "N"),
            Change::Mkdir {
                path: dir.path().join("sub"),
            },
        ])
        .unwrap_err();
        assert_eq!(err.code, "ALREADY_EXISTS");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "A");
        assert!(!new_note.exists());
        assert!(!dir.path().join("sub").exists());
    }

    #[test]
    fn returns_uuid() {
        let dir = tempfile::tempdir().unwrap();
        let id = run(vec![Change::create(&dir.path().join("x.md"), "x")]).unwrap();
        assert_eq!(id.len(), 36);
    }
}
