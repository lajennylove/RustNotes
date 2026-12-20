//! In-memory vault index.
//!
//! [`Index::build`] reads and parses every note in parallel. After that the index
//! is kept current one file at a time ([`Index::update`], [`Index::remove`]) as
//! the watcher reports changes. Parsed links are cached, so when the set of files
//! changes only link resolution is redone, never parsing.
//! A persistent cache in the OS app-data folder comes later; the index never
//! writes into the vault.

use rayon::prelude::*;
use resolve::LinkTable;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// What the index keeps for one note.
#[derive(Debug, Clone)]
pub struct NoteMeta {
    pub path: String,
    pub etag: String,
    pub doc: ofm::Document,
    /// Resolved target for each entry of `doc.links` (`None`: unresolved or same-note).
    pub resolved: Vec<Option<String>>,
}

/// Time spent in each phase of [`Index::build_with_stats`].
#[derive(Debug, Clone, Copy)]
pub struct BuildStats {
    pub list: std::time::Duration,
    pub read_parse: std::time::Duration,
    pub assemble: std::time::Duration,
    pub link: std::time::Duration,
}

#[derive(Debug, Default)]
pub struct Index {
    notes: HashMap<String, NoteMeta>,
    /// Every file in the vault, notes and attachments.
    files: BTreeSet<String>,
    table: LinkTable,
    backlinks: HashMap<String, BTreeSet<String>>,
    /// Unresolved target text → notes that link to it.
    unresolved: BTreeMap<String, BTreeSet<String>>,
    /// Notes that could not be read or are not UTF-8.
    pub skipped: Vec<(String, String)>,
}

fn is_note(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".md")
}

fn resolve_links(table: &LinkTable, path: &str, doc: &ofm::Document) -> Vec<Option<String>> {
    doc.links
        .iter()
        .map(|l| {
            if l.target.is_empty() {
                None
            } else {
                table.resolve(&l.target, path).map(str::to_string)
            }
        })
        .collect()
}

fn parse_note(vault: &vault::Vault, path: &str) -> Result<NoteMeta, String> {
    let content = vault.read(path).map_err(|e| e.to_string())?;
    let text = std::str::from_utf8(&content.bytes).map_err(|_| "not valid UTF-8".to_string())?;
    Ok(NoteMeta {
        path: path.to_string(),
        etag: content.etag,
        doc: ofm::parse(text),
        resolved: Vec::new(),
    })
}

impl Index {
    /// Reads and parses every note in parallel.
    pub fn build(vault: &vault::Vault) -> Self {
        Self::build_with_stats(vault).0
    }

    /// Like [`Index::build`], also reporting how long each phase took.
    pub fn build_with_stats(vault: &vault::Vault) -> (Self, BuildStats) {
        let t = std::time::Instant::now();
        let files = vault.files();
        let list = t.elapsed();

        let t = std::time::Instant::now();
        let parsed: Vec<_> = files
            .par_iter()
            .filter(|p| is_note(p))
            .map(|p| (p.clone(), parse_note(vault, p)))
            .collect();
        let read_parse = t.elapsed();

        let t = std::time::Instant::now();
        let mut index = Index {
            table: LinkTable::new(files.iter().cloned()),
            files: files.into_iter().collect(),
            ..Default::default()
        };
        for (path, result) in parsed {
            match result {
                Ok(meta) => {
                    index.notes.insert(path, meta);
                }
                Err(e) => index.skipped.push((path, e)),
            }
        }
        let assemble = t.elapsed();

        let t = std::time::Instant::now();
        index.relink_all();
        let link = t.elapsed();
        (
            index,
            BuildStats {
                list,
                read_parse,
                assemble,
                link,
            },
        )
    }

    /// Re-reads one file after it was created or changed on disk.
    pub fn update(&mut self, vault: &vault::Vault, path: &str) {
        let is_new = self.files.insert(path.to_string());
        if is_new {
            self.table.insert(path.to_string());
        }
        self.skipped.retain(|(p, _)| p != path);
        if is_note(path) {
            match parse_note(vault, path) {
                Ok(meta) => {
                    self.notes.insert(path.to_string(), meta);
                }
                Err(e) => {
                    self.notes.remove(path);
                    self.skipped.push((path.to_string(), e));
                }
            }
        }
        if is_new {
            // A new file can resolve links elsewhere or change which candidate wins.
            self.relink_all();
        } else {
            self.unlink_note(path);
            self.link_note(path);
        }
    }

    /// Forgets a file after it was deleted (or moved away) on disk.
    pub fn remove(&mut self, path: &str) {
        if !self.files.remove(path) {
            return;
        }
        self.table.remove(path);
        self.notes.remove(path);
        self.skipped.retain(|(p, _)| p != path);
        self.relink_all();
    }

    /// Resolves every note's links (in parallel; the link table is read-only)
    /// and rebuilds the backlink and unresolved maps.
    fn relink_all(&mut self) {
        let table = &self.table;
        self.notes
            .par_iter_mut()
            .for_each(|(path, meta)| meta.resolved = resolve_links(table, path, &meta.doc));
        self.backlinks.clear();
        self.unresolved.clear();
        let notes = std::mem::take(&mut self.notes);
        for (path, meta) in &notes {
            self.add_edges(path, meta);
        }
        self.notes = notes;
    }

    fn link_note(&mut self, path: &str) {
        let Some(mut meta) = self.notes.remove(path) else {
            return;
        };
        meta.resolved = resolve_links(&self.table, path, &meta.doc);
        self.add_edges(path, &meta);
        self.notes.insert(path.to_string(), meta);
    }

    fn add_edges(&mut self, path: &str, meta: &NoteMeta) {
        for (link, dest) in meta.doc.links.iter().zip(&meta.resolved) {
            match dest {
                Some(d) => {
                    if let Some(set) = self.backlinks.get_mut(d) {
                        if !set.contains(path) {
                            set.insert(path.to_string());
                        }
                    } else {
                        self.backlinks
                            .insert(d.clone(), BTreeSet::from([path.to_string()]));
                    }
                }
                None if !link.target.is_empty() => {
                    self.unresolved
                        .entry(link.target.clone())
                        .or_default()
                        .insert(path.to_string());
                }
                None => {}
            }
        }
    }

    fn unlink_note(&mut self, path: &str) {
        for sources in self.backlinks.values_mut() {
            sources.remove(path);
        }
        self.backlinks.retain(|_, s| !s.is_empty());
        for sources in self.unresolved.values_mut() {
            sources.remove(path);
        }
        self.unresolved.retain(|_, s| !s.is_empty());
    }

    pub fn note(&self, path: &str) -> Option<&NoteMeta> {
        self.notes.get(path)
    }

    pub fn notes(&self) -> impl Iterator<Item = &NoteMeta> {
        self.notes.values()
    }

    pub fn note_count(&self) -> usize {
        self.notes.len()
    }

    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.files.iter().map(String::as_str)
    }

    pub fn link_table(&self) -> &LinkTable {
        &self.table
    }

    /// Notes that link to `path`, sorted.
    pub fn backlinks(&self, path: &str) -> Vec<&str> {
        self.backlinks
            .get(path)
            .map(|s| s.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    /// Unresolved link targets and the notes that use them.
    pub fn unresolved(&self) -> &BTreeMap<String, BTreeSet<String>> {
        &self.unresolved
    }

    /// Lowercased tag → number of notes using it (each note counted once per tag).
    pub fn tag_counts(&self) -> BTreeMap<String, usize> {
        let mut counts = BTreeMap::new();
        for meta in self.notes.values() {
            let tags: BTreeSet<String> = meta
                .doc
                .all_tags()
                .into_iter()
                .map(str::to_lowercase)
                .collect();
            for t in tags {
                *counts.entry(t).or_default() += 1;
            }
        }
        counts
    }

    /// Notes tagged `tag` or a child of it (`#a` matches `#a/b`), case-insensitive.
    pub fn notes_with_tag(&self, tag: &str) -> Vec<&str> {
        let tag = tag.trim_start_matches('#').to_lowercase();
        let child = format!("{tag}/");
        let mut out: Vec<&str> = self
            .notes
            .values()
            .filter(|m| {
                m.doc.all_tags().into_iter().any(|t| {
                    let t = t.to_lowercase();
                    t == tag || t.starts_with(&child)
                })
            })
            .map(|m| m.path.as_str())
            .collect();
        out.sort_unstable();
        out
    }

    /// Total number of links, counting unresolved ones but not same-note links.
    pub fn link_count(&self) -> usize {
        self.notes
            .values()
            .map(|m| m.doc.links.iter().filter(|l| !l.target.is_empty()).count())
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/vaults/basic")
    }

    #[test]
    fn builds_from_fixture_vault() {
        let vault = vault::Vault::open(fixture()).unwrap();
        let index = Index::build(&vault);
        assert_eq!(index.note_count(), 3);
        assert_eq!(index.link_count(), 6);
        assert_eq!(
            index.backlinks("Ideas.md"),
            vec!["Home.md", "Projects/Project Alpha.md"]
        );
        assert_eq!(index.backlinks("Home.md"), vec!["Ideas.md"]);
        assert_eq!(
            index.unresolved().keys().collect::<Vec<_>>(),
            vec!["Does Not Exist"]
        );
        assert_eq!(index.notes_with_tag("#IDEA"), vec!["Ideas.md"]);
        assert_eq!(index.tag_counts().len(), 5);
    }

    #[test]
    fn incremental_updates() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".obsidian")).unwrap();
        let vault = vault::Vault::open(dir.path()).unwrap();
        vault.create("A.md", b"[[B]] #x").unwrap();
        let mut index = Index::build(&vault);
        assert!(index.unresolved().contains_key("B"));

        // Creating B resolves A's link.
        vault.create("Sub/B.md", b"back to [[A]]").unwrap();
        index.update(&vault, "Sub/B.md");
        assert!(index.unresolved().is_empty());
        assert_eq!(index.backlinks("Sub/B.md"), vec!["A.md"]);
        assert_eq!(index.backlinks("A.md"), vec!["Sub/B.md"]);

        // Editing A drops the link.
        vault.write("A.md", b"no links", None).unwrap();
        index.update(&vault, "A.md");
        assert!(index.backlinks("Sub/B.md").is_empty());
        assert!(index.notes_with_tag("x").is_empty());

        // Deleting A makes B's link unresolved.
        std::fs::remove_file(dir.path().join("A.md")).unwrap();
        index.remove("A.md");
        assert!(index.unresolved().contains_key("A"));
        assert_eq!(index.note_count(), 1);
    }
}
