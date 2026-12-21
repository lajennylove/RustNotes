//! In-memory vault index.
//!
//! [`Index::build`] reads and parses every note in parallel. After that the index
//! is kept current one file at a time ([`Index::update`], [`Index::remove`]) as
//! the watcher reports changes. Parsed links are cached, so when the set of files
//! changes only link resolution is redone, never parsing.
//! [`Index::open_cached`] starts from a cache of parsed notes kept in the OS
//! cache folder ([`cache`]); the index never writes into the vault.

pub mod cache;

use rayon::prelude::*;
use resolve::LinkTable;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// What the index keeps for one note.
#[derive(Debug, Clone)]
pub struct NoteMeta {
    pub path: String,
    pub etag: String,
    /// Size and modification time when the note was read (cache validation).
    pub len: u64,
    pub modified: Option<std::time::SystemTime>,
    pub doc: ofm::Document,
    /// Resolved target for each entry of `doc.links` (`None`: unresolved or same-note).
    pub resolved: Vec<Option<Arc<str>>>,
}

/// Time spent in each phase of [`Index::build_with_stats`].
#[derive(Debug, Clone, Copy)]
pub struct BuildStats {
    pub list: std::time::Duration,
    pub read_parse: std::time::Duration,
    pub assemble: std::time::Duration,
    pub link: std::time::Duration,
    /// Notes taken from the warm-start cache instead of being read and parsed.
    pub reused: usize,
    /// Reading and decoding the cache file.
    pub cache_load: std::time::Duration,
}

#[derive(Debug, Default)]
pub struct Index {
    notes: HashMap<Arc<str>, NoteMeta>,
    /// Every file in the vault, notes and attachments, sorted. Paths are shared
    /// (`Arc<str>`) between this set, `interned`, note keys and link maps.
    files: BTreeSet<Arc<str>>,
    interned: HashSet<Arc<str>>,
    table: LinkTable,
    /// Target → linking notes, sorted.
    backlinks: HashMap<Arc<str>, Vec<Arc<str>>>,
    /// Unresolved target text → notes that link to it.
    unresolved: BTreeMap<String, BTreeSet<String>>,
    /// Notes that could not be read or are not UTF-8.
    pub skipped: Vec<(String, String)>,
}

/// `(target id, source id)` for resolved links, `(target text, source id)` for unresolved ones.
type Edges<'a> = (Vec<(u32, u32)>, Vec<(&'a str, u32)>);

fn is_note(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".md")
}

fn resolve_links(
    table: &LinkTable,
    interned: &HashSet<Arc<str>>,
    path: &str,
    doc: &ofm::Document,
) -> Vec<Option<Arc<str>>> {
    doc.links
        .iter()
        .map(|l| {
            if l.target.is_empty() {
                None
            } else {
                let p = table.resolve(&l.target, path)?;
                interned.get(p).cloned()
            }
        })
        .collect()
}

/// Reads and parses one note. `len`/`modified` should come from a listing
/// taken *before* the read, so a later change always looks different.
fn parse_note(
    vault: &vault::Vault,
    path: &str,
    len: u64,
    modified: Option<std::time::SystemTime>,
) -> Result<NoteMeta, String> {
    let content = vault.read(path).map_err(|e| e.to_string())?;
    let text = std::str::from_utf8(&content.bytes).map_err(|_| "not valid UTF-8".to_string())?;
    Ok(NoteMeta {
        path: path.to_string(),
        etag: content.etag,
        len,
        modified,
        doc: ofm::parse(text),
        resolved: Vec::new(),
    })
}

fn stat_and_parse(vault: &vault::Vault, path: &str) -> Result<NoteMeta, String> {
    let meta = vault
        .resolve(path)
        .and_then(|p| Ok(std::fs::metadata(p)?))
        .map_err(|e| e.to_string())?;
    parse_note(vault, path, meta.len(), meta.modified().ok())
}

impl Index {
    /// Reads and parses every note in parallel.
    pub fn build(vault: &vault::Vault) -> Self {
        Self::build_with_stats(vault).0
    }

    /// Like [`Index::build`], also reporting how long each phase took.
    pub fn build_with_stats(vault: &vault::Vault) -> (Self, BuildStats) {
        let t = std::time::Instant::now();
        let listing = vault.files_with_meta();
        let list = t.elapsed();
        let (index, mut stats) = Self::build_from(vault, listing, None);
        stats.list = list;
        (index, stats)
    }

    /// Builds the index, reusing notes from the cache file when their size and
    /// modification time are unchanged, then saves the cache if anything
    /// changed. A missing or unusable cache just means a full build; a failure
    /// to save is returned alongside the (complete) index.
    pub fn open_cached(
        vault: &vault::Vault,
        cache_file: &std::path::Path,
    ) -> (Self, BuildStats, std::io::Result<()>) {
        // Load the cache while the vault is being listed.
        let t = std::time::Instant::now();
        let ((cached, cache_load), (listing, list)) = rayon::join(
            || {
                let c = cache::load(cache_file, vault.root()).unwrap_or_default();
                (c, t.elapsed())
            },
            || (vault.files_with_meta(), t.elapsed()),
        );
        let had = cached.len();
        let (index, mut stats) = Self::build_from(vault, listing, Some(cached));
        stats.cache_load = cache_load;
        stats.list = list;
        let saved = if stats.reused == had && stats.reused == index.notes.len() {
            Ok(())
        } else {
            index.save_cache(vault, cache_file)
        };
        (index, stats, saved)
    }

    /// Writes the warm-start cache for this index.
    pub fn save_cache(
        &self,
        vault: &vault::Vault,
        cache_file: &std::path::Path,
    ) -> std::io::Result<()> {
        let entries: Vec<(String, cache::Entry)> = self
            .notes
            .values()
            .map(|m| {
                (
                    m.path.clone(),
                    cache::Entry {
                        len: m.len,
                        modified: m.modified,
                        etag: m.etag.clone(),
                        doc: m.doc.clone(),
                    },
                )
            })
            .collect();
        let bytes = cache::encode(vault.root(), entries.iter().map(|(p, e)| (p.as_str(), e)));
        cache::save(cache_file, vault.root(), &bytes)
    }

    fn build_from(
        vault: &vault::Vault,
        listing: Vec<vault::FileMeta>,
        mut cached: Option<HashMap<String, cache::Entry>>,
    ) -> (Self, BuildStats) {
        let t = std::time::Instant::now();
        // Cached entries that still match are moved out (no copy); the rest
        // are read and parsed in parallel.
        let mut reused = Vec::new();
        let mut to_parse = Vec::new();
        for f in listing.iter().filter(|f| is_note(&f.path)) {
            let hit = cached.as_mut().and_then(|c| {
                let e = c.get(&f.path)?;
                if e.len == f.len && e.modified.is_some() && e.modified == f.modified {
                    c.remove(&f.path)
                } else {
                    None
                }
            });
            match hit {
                Some(e) => reused.push((
                    f.path.clone(),
                    Ok(NoteMeta {
                        path: f.path.clone(),
                        etag: e.etag,
                        len: e.len,
                        modified: e.modified,
                        doc: e.doc,
                        resolved: Vec::new(),
                    }),
                )),
                None => to_parse.push(f),
            }
        }
        drop(cached);
        let reused_count = reused.len();
        let read_all = || -> Vec<_> {
            to_parse
                .par_iter()
                .map(|f| {
                    (
                        f.path.clone(),
                        parse_note(vault, &f.path, f.len, f.modified),
                    )
                })
                .collect()
        };
        // On a network file system each read mostly waits for the server:
        // more threads than the CPU has keep more reads in flight.
        let threads = vault.io_threads();
        let mut parsed = match rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("index-read-{i}"))
            .build()
        {
            Ok(pool) if threads > rayon::current_num_threads() && to_parse.len() > 1 => {
                pool.install(read_all)
            }
            _ => read_all(),
        };
        parsed.extend(reused);
        let read_parse = t.elapsed();

        let t = std::time::Instant::now();
        let files: Vec<String> = listing.into_iter().map(|f| f.path).collect();
        let shared: Vec<Arc<str>> = files.iter().map(|f| Arc::from(f.as_str())).collect();
        let mut index = Index {
            table: LinkTable::new(files),
            interned: shared.iter().cloned().collect(),
            files: shared.into_iter().collect(),
            ..Default::default()
        };
        for (path, result) in parsed {
            match result {
                Ok(meta) => {
                    let key = index.intern(&path);
                    index.notes.insert(key, meta);
                }
                Err(e) => index.skipped.push((path, e)),
            }
        }
        index.skipped.sort();
        let assemble = t.elapsed();

        let t = std::time::Instant::now();
        index.relink_all();
        let link = t.elapsed();
        (
            index,
            BuildStats {
                list: std::time::Duration::ZERO,
                read_parse,
                assemble,
                link,
                reused: reused_count,
                cache_load: std::time::Duration::ZERO,
            },
        )
    }

    /// Re-reads one file after it was created or changed on disk.
    pub fn update(&mut self, vault: &vault::Vault, path: &str) {
        let is_new = !self.interned.contains(path);
        if is_new {
            let shared: Arc<str> = Arc::from(path);
            self.files.insert(shared.clone());
            self.interned.insert(shared);
            self.table.insert(path.to_string());
        }
        self.skipped.retain(|(p, _)| p != path);
        if is_note(path) {
            match stat_and_parse(vault, path) {
                Ok(meta) => {
                    let key = self.intern(path);
                    self.notes.insert(key, meta);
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
        self.interned.remove(path);
        self.table.remove(path);
        self.notes.remove(path);
        self.skipped.retain(|(p, _)| p != path);
        self.relink_all();
    }

    /// The shared copy of a known path.
    fn intern(&self, path: &str) -> Arc<str> {
        self.interned
            .get(path)
            .cloned()
            .unwrap_or_else(|| Arc::from(path))
    }

    /// Resolves every note's links (in parallel; the link table is read-only)
    /// and rebuilds the backlink and unresolved maps.
    fn relink_all(&mut self) {
        let (table, interned) = (&self.table, &self.interned);
        self.notes.par_iter_mut().for_each(|(path, meta)| {
            meta.resolved = resolve_links(table, interned, path, &meta.doc)
        });

        // Number paths in sorted order, keyed by their shared allocation, so
        // edges sort as integer pairs instead of strings.
        let order: Vec<&Arc<str>> = self.files.iter().collect();
        let id_of: HashMap<usize, u32> = order
            .iter()
            .enumerate()
            .map(|(i, p)| (p.as_ptr() as usize, i as u32))
            .collect();
        let id = |p: &Arc<str>| id_of.get(&(p.as_ptr() as usize)).copied();

        let (mut resolved, mut unresolved): Edges<'_> = self
            .notes
            .par_iter()
            .fold(
                || (Vec::new(), Vec::new()),
                |(mut r, mut u), (path, meta)| {
                    let Some(src) = id(path) else {
                        return (r, u);
                    };
                    for (link, dest) in meta.doc.links.iter().zip(&meta.resolved) {
                        match dest.as_ref().and_then(id) {
                            Some(d) => r.push((d, src)),
                            None if dest.is_none() && !link.target.is_empty() => {
                                u.push((link.target.as_str(), src))
                            }
                            None => {}
                        }
                    }
                    (r, u)
                },
            )
            .reduce(
                || (Vec::new(), Vec::new()),
                |(mut r1, mut u1), (r2, u2)| {
                    r1.extend(r2);
                    u1.extend(u2);
                    (r1, u1)
                },
            );
        resolved.par_sort_unstable();
        resolved.dedup();
        unresolved.par_sort_unstable();
        unresolved.dedup();

        let backlinks = resolved
            .chunk_by(|a, b| a.0 == b.0)
            .map(|run| {
                let sources = run.iter().map(|e| order[e.1 as usize].clone()).collect();
                (order[run[0].0 as usize].clone(), sources)
            })
            .collect();
        let unresolved_map = unresolved
            .chunk_by(|a, b| a.0 == b.0)
            .map(|run| {
                let sources = run
                    .iter()
                    .map(|e| order[e.1 as usize].to_string())
                    .collect();
                (run[0].0.to_string(), sources)
            })
            .collect();
        self.backlinks = backlinks;
        self.unresolved = unresolved_map;
    }

    fn link_note(&mut self, path: &str) {
        let Some((key, mut meta)) = self.notes.remove_entry(path) else {
            return;
        };
        meta.resolved = resolve_links(&self.table, &self.interned, path, &meta.doc);
        for (link, dest) in meta.doc.links.iter().zip(&meta.resolved) {
            match dest {
                Some(d) => {
                    let sources = self.backlinks.entry(d.clone()).or_default();
                    if let Err(at) = sources.binary_search(&key) {
                        sources.insert(at, key.clone());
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
        self.notes.insert(key, meta);
    }

    fn unlink_note(&mut self, path: &str) {
        for sources in self.backlinks.values_mut() {
            if let Ok(at) = sources.binary_search_by(|p| (**p).cmp(path)) {
                sources.remove(at);
            }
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
        self.files.iter().map(|f| &**f)
    }

    pub fn link_table(&self) -> &LinkTable {
        &self.table
    }

    /// Notes that link to `path`, sorted.
    pub fn backlinks(&self, path: &str) -> Vec<&str> {
        self.backlinks
            .get(path)
            .map(|s| s.iter().map(|p| &**p).collect())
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

    #[test]
    fn warm_start_reuses_unchanged_notes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("vault");
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        let cache_file = dir.path().join("cache/index.bin");
        let vault = vault::Vault::open(&root).unwrap();
        vault.create("A.md", b"[[B]] #x").unwrap();
        vault.create("B.md", b"[[A]]").unwrap();
        vault.create("C.md", b"plain").unwrap();

        let (cold, stats, saved) = Index::open_cached(&vault, &cache_file);
        saved.unwrap();
        assert_eq!(stats.reused, 0);
        let (warm, stats, saved) = Index::open_cached(&vault, &cache_file);
        saved.unwrap();
        assert_eq!(stats.reused, 3);
        assert_eq!(warm.backlinks("A.md"), cold.backlinks("A.md"));
        assert_eq!(
            warm.note("A.md").unwrap().doc,
            cold.note("A.md").unwrap().doc
        );

        // Changed, deleted and added notes are picked up.
        std::fs::write(root.join("A.md"), b"no links now, longer text").unwrap();
        std::fs::remove_file(root.join("C.md")).unwrap();
        vault.create("D.md", b"[[B]]").unwrap();
        let (index, stats, _) = Index::open_cached(&vault, &cache_file);
        assert_eq!(stats.reused, 1);
        assert_eq!(index.note_count(), 3);
        assert_eq!(index.backlinks("B.md"), vec!["D.md"]);
        assert!(index.note("C.md").is_none());

        // A corrupt cache is ignored.
        std::fs::write(&cache_file, b"garbage").unwrap();
        let (index, stats, saved) = Index::open_cached(&vault, &cache_file);
        saved.unwrap();
        assert_eq!((stats.reused, index.note_count()), (0, 3));
        // The cache never lands in the vault.
        assert!(!vault.files().iter().any(|f| f.contains("index")));
    }
}
