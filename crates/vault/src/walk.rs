//! Lists a vault's files and folders with several threads at once.
//!
//! Listing a folder on a file server costs a network round trip, and a walk
//! that lists one folder after another pays for each in turn (hundreds of
//! folders took minutes on a real share). Here idle threads take the next
//! folder from a shared stack, so many requests are in flight together.
//!
//! Rules (the same everywhere): names starting with `.` are skipped (that
//! covers every reserved folder), symlinks are skipped, and unreadable
//! folders are left out rather than failing the listing.

use crate::FileMeta;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};

/// What a walk found, each list sorted by path (`/` separators, relative to
/// the root).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Listing {
    pub files: Vec<FileMeta>,
    pub dirs: Vec<String>,
}

/// Threads for a walk or for reading many files: many for network folders
/// (they wait, they do not compute), the CPU count (at most 8) otherwise.
pub fn io_threads(network: bool) -> usize {
    if network {
        32
    } else {
        std::thread::available_parallelism()
            .map_or(4, |n| n.get())
            .clamp(2, 8)
    }
}

struct Work {
    /// Folders still to list: absolute path and path relative to the root
    /// (empty for the root itself).
    stack: Vec<(PathBuf, String)>,
    /// Folders being listed right now.
    busy: usize,
}

fn join(rel: &str, name: &str) -> String {
    if rel.is_empty() {
        name.to_string()
    } else {
        format!("{rel}/{name}")
    }
}

/// Lists one folder; subfolders go to `subdirs`.
fn list_one(dir: &Path, rel: &str, found: &mut Listing, subdirs: &mut Vec<(PathBuf, String)>) {
    let Ok(items) = std::fs::read_dir(dir) else {
        return;
    };
    for item in items.flatten() {
        let name = item.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = item.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let child = join(rel, &name);
        if ft.is_dir() {
            found.dirs.push(child.clone());
            subdirs.push((item.path(), child));
        } else if ft.is_file() {
            // On Windows the size and time come with the listing: no extra I/O.
            if let Ok(meta) = item.metadata() {
                found.files.push(FileMeta {
                    path: child,
                    len: meta.len(),
                    modified: meta.modified().ok(),
                });
            }
        }
    }
}

/// Lists everything under `root` with `threads` threads (1 lists in turn).
pub fn walk(root: &Path, threads: usize) -> Listing {
    let threads = threads.max(1);
    let work = Mutex::new(Work {
        stack: vec![(root.to_path_buf(), String::new())],
        busy: 0,
    });
    let changed = Condvar::new();
    let worker = || {
        let mut found = Listing::default();
        let mut subdirs = Vec::new();
        loop {
            let next = {
                let mut w = work.lock().unwrap();
                loop {
                    if let Some(next) = w.stack.pop() {
                        w.busy += 1;
                        break Some(next);
                    }
                    if w.busy == 0 {
                        break None;
                    }
                    w = changed.wait(w).unwrap();
                }
            };
            let Some((dir, rel)) = next else {
                // Nothing left anywhere: wake the others so they stop too.
                changed.notify_all();
                return found;
            };
            list_one(&dir, &rel, &mut found, &mut subdirs);
            let mut w = work.lock().unwrap();
            w.stack.append(&mut subdirs);
            w.busy -= 1;
            drop(w);
            changed.notify_all();
        }
    };
    let parts: Vec<Listing> = if threads == 1 {
        vec![worker()]
    } else {
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads)
                .map(|_| {
                    std::thread::Builder::new()
                        .name("vault-walk".into())
                        .spawn_scoped(s, worker)
                })
                .collect();
            let mut parts: Vec<Listing> = handles
                .into_iter()
                .flatten()
                .map(|h| h.join().unwrap_or_default())
                .collect();
            // No thread could start: list on this one.
            if parts.is_empty() {
                parts.push(worker());
            }
            parts
        })
    };
    let mut all = Listing::default();
    for p in parts {
        all.files.extend(p.files);
        all.dirs.extend(p.dirs);
    }
    all.files.sort_by(|a, b| a.path.cmp(&b.path));
    all.dirs.sort();
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_matches_sequential() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for a in 0..6 {
            for b in 0..5 {
                let d = root.join(format!("f{a}")).join(format!("g{b}"));
                std::fs::create_dir_all(&d).unwrap();
                std::fs::write(d.join("n.md"), format!("{a}{b}")).unwrap();
            }
        }
        std::fs::create_dir_all(root.join("empty/inner")).unwrap();
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        std::fs::write(root.join(".obsidian/app.json"), "{}").unwrap();
        std::fs::write(root.join("f0/.hidden.md"), "x").unwrap();
        std::fs::write(root.join("Top.md"), "top").unwrap();

        let one = walk(root, 1);
        let many = walk(root, 16);
        assert_eq!(one, many);
        assert_eq!(one.files.len(), 31);
        assert_eq!(one.files[0].path, "Top.md");
        assert!(
            one.files
                .iter()
                .all(|f| !f.path.contains('.') || f.path.ends_with(".md"))
        );
        assert!(one.dirs.contains(&"empty/inner".to_string()));
        assert!(!one.dirs.iter().any(|d| d.starts_with('.')));
        assert_eq!(
            one.files
                .iter()
                .find(|f| f.path == "f2/g3/n.md")
                .unwrap()
                .len,
            2
        );
    }

    #[test]
    fn missing_root_is_empty() {
        let l = walk(Path::new("/definitely/not/here/rn"), 4);
        assert!(l.files.is_empty() && l.dirs.is_empty());
    }
}
