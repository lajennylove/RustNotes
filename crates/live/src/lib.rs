//! A live, in-memory view of a vault.
//!
//! [`LiveVault`] keeps the vault's file list (with size and modification time)
//! and lazily caches note texts, so repeated searches never touch the disk.
//!
//! It stays current three ways:
//! - a native file watcher (ReadDirectoryChangesW / FSEvents / inotify),
//! - [`LiveVault::refresh_paths`] after the program's own writes, so they are
//!   visible immediately,
//! - a periodic full rescan for network shares, where change notifications can be
//!   lost, and whenever the watcher reports an overflow or fails to start.
//!
//! A cached entry is replaced whenever a file's size or modification time changes.
//! Callers that write must still compare the on-disk etag first: the cache makes
//! reads fast, never writes unsafe.

use notify::{RecursiveMode, Watcher};
use sha2::{Digest, Sha256};
use std::any::Any;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone)]
pub struct Options {
    /// Files larger than this are listed but never loaded.
    pub max_bytes: u64,
    /// Start a native file watcher.
    pub watch: bool,
    /// Full rescan interval. `None` picks 30 s for network paths and no rescans
    /// for local disks (the watcher is enough there).
    pub rescan_interval: Option<Duration>,
    /// List the vault on a background thread so `open` returns at once (an
    /// app can show its window while a network share is listed). Listing
    /// calls wait until that first scan is done, so they never see a
    /// partial vault.
    pub background_scan: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_bytes: 5 * 1024 * 1024,
            watch: true,
            rescan_interval: None,
            background_scan: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    TooLarge,
    NotUtf8,
    Io(std::io::ErrorKind),
}

/// A loaded note.
#[derive(Debug)]
pub struct NoteData {
    pub text: String,
    /// Lowercase hex SHA-256 of the bytes on disk.
    pub etag: String,
    /// Data derived from `text` by a caller (for example extracted tags),
    /// computed once per version of the note.
    pub derived: OnceLock<Arc<dyn Any + Send + Sync>>,
}

impl AsRef<str> for NoteData {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

type Slot = Arc<OnceLock<Result<Arc<NoteData>, LoadError>>>;

#[derive(Debug, Clone)]
struct FileState {
    len: u64,
    mtime: Option<SystemTime>,
    slot: Slot,
}

impl FileState {
    fn new(len: u64, mtime: Option<SystemTime>) -> Self {
        Self {
            len,
            mtime,
            slot: Arc::default(),
        }
    }
    fn same_as(&self, len: u64, mtime: Option<SystemTime>) -> bool {
        self.len == len && self.mtime == mtime
    }
}

/// One file in a snapshot from [`LiveVault::files`].
#[derive(Debug, Clone)]
pub struct FileRef {
    /// Vault-relative path with `/` separators.
    pub rel: String,
    pub len: u64,
    slot: Slot,
}

impl FileRef {
    pub fn is_markdown(&self) -> bool {
        self.rel.to_lowercase().ends_with(".md")
    }
}

/// Sort key: case-insensitive first, then exact (close to JavaScript `localeCompare`).
type Key = (String, String);

fn key(rel: &str) -> Key {
    (rel.to_lowercase(), rel.to_string())
}

struct Inner {
    root: PathBuf,
    options: Options,
    files: RwLock<BTreeMap<Key, FileState>>,
    /// Every visible folder (empty ones included).
    dirs: RwLock<std::collections::BTreeSet<Key>>,
    /// Every Markdown note, sorted; rebuilt lazily after any change.
    notes: Mutex<Option<Arc<[FileRef]>>>,
    /// Bumped whenever the file list (or a file's size or time) changes.
    generation: std::sync::atomic::AtomicU64,
    /// Set once the first full scan is done.
    ready: Mutex<bool>,
    ready_changed: std::sync::Condvar,
}

pub struct LiveVault {
    inner: Arc<Inner>,
    watcher: Mutex<Option<notify::RecommendedWatcher>>,
    rescan_every: Option<Duration>,
}

impl std::fmt::Debug for LiveVault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveVault")
            .field("root", &self.inner.root)
            .field("watching", &self.is_watching())
            .field("rescan_every", &self.rescan_every)
            .finish()
    }
}

/// True for UNC paths (`\\server\share`, `\\?\UNC\...`), where change
/// notifications are less reliable.
pub fn is_network_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with(r"\\?\UNC\")
        || (s.starts_with(r"\\") && !s.starts_with(r"\\?\"))
        || s.starts_with("//")
}

fn hidden(rel: &str) -> bool {
    rel.split('/').any(|part| part.starts_with('.'))
}

fn relative(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The folders above `rel`, outermost first.
fn ancestors(rel: &str) -> impl Iterator<Item = &str> {
    rel.match_indices('/').map(move |(i, _)| &rel[..i])
}

/// What a walk found: files with size and modification time, and folders.
#[derive(Default)]
struct Found {
    files: Vec<(String, u64, Option<SystemTime>)>,
    dirs: Vec<String>,
}

/// Lists every visible file and folder under `dir`.
fn walk(root: &Path, dir: &Path, out: &mut Found) {
    let Ok(items) = std::fs::read_dir(dir) else {
        return;
    };
    for item in items.flatten() {
        if item.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let Ok(ft) = item.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let path = item.path();
        if ft.is_dir() {
            if let Some(rel) = relative(root, &path) {
                out.dirs.push(rel);
            }
            walk(root, &path, out);
        } else if ft.is_file() {
            // On Windows this comes from the directory listing itself: no extra I/O.
            if let (Ok(meta), Some(rel)) = (item.metadata(), relative(root, &path)) {
                out.files.push((rel, meta.len(), meta.modified().ok()));
            }
        }
    }
}

impl Inner {
    fn rescan(&self) {
        let mut found = Found::default();
        walk(&self.root, &self.root, &mut found);
        *self.dirs.write().unwrap() = found.dirs.iter().map(|d| key(d)).collect();
        let mut files = self.files.write().unwrap();
        let mut next = BTreeMap::new();
        for (rel, len, mtime) in found.files {
            let k = key(&rel);
            let state = match files.remove(&k) {
                Some(old) if old.same_as(len, mtime) => old,
                _ => FileState::new(len, mtime),
            };
            next.insert(k, state);
        }
        *files = next;
        self.invalidate();
    }

    fn wait_ready(&self) {
        let mut ready = self.ready.lock().unwrap();
        while !*ready {
            ready = self.ready_changed.wait(ready).unwrap();
        }
    }

    fn mark_ready(&self) {
        *self.ready.lock().unwrap() = true;
        self.ready_changed.notify_all();
    }

    fn invalidate(&self) {
        *self.notes.lock().unwrap() = None;
        self.generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Re-checks one path (file or folder) after a change notification.
    fn refresh(&self, rel: &str) {
        if hidden(rel) {
            return;
        }
        self.refresh_inner(rel);
        self.invalidate();
    }

    fn refresh_inner(&self, rel: &str) {
        let abs = self.root.join(rel);
        let prefix = format!("{rel}/");
        match std::fs::symlink_metadata(&abs) {
            Ok(meta) if meta.is_file() => {
                self.add_dirs(crate::ancestors(rel));
                let (len, mtime) = (meta.len(), meta.modified().ok());
                let mut files = self.files.write().unwrap();
                let k = key(rel);
                if !files.get(&k).is_some_and(|s| s.same_as(len, mtime)) {
                    files.insert(k, FileState::new(len, mtime));
                }
            }
            Ok(meta) if meta.is_dir() => {
                let mut found = Found::default();
                walk(&self.root, &abs, &mut found);
                {
                    let mut dirs = self.dirs.write().unwrap();
                    dirs.retain(|(_, r)| !r.starts_with(&prefix));
                    dirs.extend(found.dirs.iter().map(|d| key(d)));
                }
                self.add_dirs(crate::ancestors(rel).chain([rel]));
                let mut files = self.files.write().unwrap();
                files.retain(|(_, r), _| !r.starts_with(&prefix));
                for (r, len, mtime) in found.files {
                    files.insert(key(&r), FileState::new(len, mtime));
                }
            }
            // Gone (or became a symlink): drop it and anything below it.
            _ => {
                {
                    let mut dirs = self.dirs.write().unwrap();
                    dirs.remove(&key(rel));
                    dirs.retain(|(_, r)| !r.starts_with(&prefix));
                }
                let mut files = self.files.write().unwrap();
                files.remove(&key(rel));
                files.retain(|(_, r), _| !r.starts_with(&prefix));
            }
        }
    }

    fn add_dirs<'a>(&self, dirs: impl Iterator<Item = &'a str>) {
        let mut set = self.dirs.write().unwrap();
        for d in dirs {
            if !set.contains(&key(d)) {
                set.insert(key(d));
            }
        }
    }

    fn handle(&self, event: notify::Result<notify::Event>) {
        match event {
            Ok(e) if !e.need_rescan() => {
                for p in &e.paths {
                    match relative(&self.root, p) {
                        Some(rel) => self.refresh(&rel),
                        None if p == &self.root => self.rescan(),
                        None => {}
                    }
                }
            }
            _ => self.rescan(),
        }
    }
}

impl LiveVault {
    /// Lists the vault and starts watching it.
    pub fn open(root: impl Into<PathBuf>, options: Options) -> std::io::Result<Self> {
        let root = root.into();
        if !root.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{} is not a folder", root.display()),
            ));
        }
        let network = is_network_path(&root);
        let watch = options.watch;
        let mut rescan_every = options
            .rescan_interval
            .or_else(|| network.then_some(Duration::from_secs(30)));
        let inner = Arc::new(Inner {
            root,
            options,
            files: RwLock::new(BTreeMap::new()),
            dirs: RwLock::default(),
            notes: Mutex::new(None),
            generation: Default::default(),
            ready: Mutex::new(false),
            ready_changed: Default::default(),
        });
        if inner.options.background_scan {
            let scanner = inner.clone();
            std::thread::Builder::new()
                .name("live-first-scan".into())
                .spawn(move || {
                    scanner.rescan();
                    scanner.mark_ready();
                })?;
        } else {
            inner.rescan();
            inner.mark_ready();
        }

        let mut watcher = None;
        if watch {
            let weak = Arc::downgrade(&inner);
            let started = notify::recommended_watcher(move |event| {
                if let Some(inner) = weak.upgrade() {
                    inner.handle(event);
                }
            })
            .and_then(|mut w| w.watch(&inner.root, RecursiveMode::Recursive).map(|()| w));
            match started {
                Ok(w) => watcher = Some(w),
                // No watcher (for example the inotify limit): poll instead.
                Err(_) => rescan_every = rescan_every.or(Some(Duration::from_secs(10))),
            }
        }
        if let Some(every) = rescan_every {
            spawn_rescanner(Arc::downgrade(&inner), every);
        }
        Ok(Self {
            inner,
            watcher: Mutex::new(watcher),
            rescan_every,
        })
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    /// Every visible folder, empty ones included, sorted like [`LiveVault::files`].
    pub fn folders(&self) -> Vec<String> {
        self.inner.wait_ready();
        self.inner
            .dirs
            .read()
            .unwrap()
            .iter()
            .map(|(_, r)| r.clone())
            .collect()
    }

    /// `false` while a background first scan is still running.
    pub fn is_ready(&self) -> bool {
        *self.inner.ready.lock().unwrap()
    }

    pub fn is_watching(&self) -> bool {
        self.watcher.lock().unwrap().is_some()
    }

    pub fn rescan_interval(&self) -> Option<Duration> {
        self.rescan_every
    }

    /// Changes whenever the file list, or a file on it, changes: a cheap
    /// way for a UI to know when to refresh.
    pub fn generation(&self) -> u64 {
        self.inner
            .generation
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Every visible file, sorted case-insensitively.
    pub fn files(&self) -> Vec<FileRef> {
        self.snapshot(|_| true)
    }

    /// Markdown notes under `folder` (`""` for the whole vault), sorted
    /// case-insensitively. The whole-vault list is cached until a file changes.
    pub fn markdown_under(&self, folder: &str) -> Arc<[FileRef]> {
        // Wait before taking the cache lock: the first scan takes it too.
        self.inner.wait_ready();
        let all = {
            let mut cached = self.inner.notes.lock().unwrap();
            cached
                .get_or_insert_with(|| {
                    self.snapshot(|rel| rel.to_lowercase().ends_with(".md"))
                        .into()
                })
                .clone()
        };
        if folder.is_empty() {
            return all;
        }
        let prefix = format!("{}/", folder.trim_end_matches('/'));
        all.iter()
            .filter(|f| f.rel.starts_with(&prefix))
            .cloned()
            .collect()
    }

    fn snapshot(&self, keep: impl Fn(&str) -> bool) -> Vec<FileRef> {
        self.inner.wait_ready();
        let files = self.inner.files.read().unwrap();
        files
            .iter()
            .filter(|((_, rel), _)| keep(rel))
            .map(|((_, rel), s)| FileRef {
                rel: rel.clone(),
                len: s.len,
                slot: s.slot.clone(),
            })
            .collect()
    }

    /// The note's text, read from disk the first time and cached after that.
    pub fn load(&self, file: &FileRef) -> Result<Arc<NoteData>, LoadError> {
        file.slot
            .get_or_init(|| {
                if file.len > self.inner.options.max_bytes {
                    return Err(LoadError::TooLarge);
                }
                let bytes = std::fs::read(self.inner.root.join(&file.rel))
                    .map_err(|e| LoadError::Io(e.kind()))?;
                if bytes.len() as u64 > self.inner.options.max_bytes {
                    return Err(LoadError::TooLarge);
                }
                let etag = format!("{:x}", Sha256::digest(&bytes));
                let text = String::from_utf8(bytes).map_err(|_| LoadError::NotUtf8)?;
                Ok(Arc::new(NoteData {
                    text,
                    etag,
                    derived: OnceLock::new(),
                }))
            })
            .clone()
    }

    /// Loads every note in parallel, so the first search is fast too.
    pub fn warm(&self) {
        use rayon::prelude::*;
        let notes = self.markdown_under("");
        notes.par_iter().for_each(|f| {
            let _ = self.load(f);
        });
    }

    /// Re-checks paths now (vault-relative), e.g. right after writing them.
    pub fn refresh_paths<S: AsRef<str>>(&self, rels: &[S]) {
        for r in rels {
            self.inner.refresh(r.as_ref());
        }
    }

    /// Re-lists the whole vault, keeping cached texts of unchanged files.
    pub fn rescan(&self) {
        self.inner.rescan();
    }
}

fn spawn_rescanner(inner: Weak<Inner>, every: Duration) {
    std::thread::Builder::new()
        .name("vault-rescan".into())
        .spawn(move || {
            loop {
                std::thread::sleep(every);
                match inner.upgrade() {
                    Some(i) => i.rescan(),
                    None => return,
                }
            }
        })
        .ok();
}

/// Is `needle` (already lowercase ASCII) in `hay`, ignoring ASCII case?
pub fn contains_ascii_ci(hay: &[u8], needle: &[u8]) -> bool {
    let Some(&first) = needle.first() else {
        return true;
    };
    if hay.len() < needle.len() {
        return false;
    }
    let last_start = hay.len() - needle.len();
    let check = |i: usize| hay[i..i + needle.len()].eq_ignore_ascii_case(needle);
    if first.is_ascii_alphabetic() {
        memchr::memchr2_iter(first, first.to_ascii_uppercase(), &hay[..=last_start]).any(check)
    } else {
        memchr::memchr_iter(first, &hay[..=last_start]).any(check)
    }
}

/// Exact substring search.
pub fn contains(hay: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(hay, needle).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn vault() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join(".obsidian")).unwrap();
        std::fs::write(root.join("A.md"), "alpha").unwrap();
        std::fs::create_dir(root.join("Sub")).unwrap();
        std::fs::write(root.join("Sub/b.md"), "beta").unwrap();
        std::fs::write(root.join("Sub/pic.png"), [0u8, 159]).unwrap();
        (dir, root)
    }

    fn rels(v: &[FileRef]) -> Vec<&str> {
        v.iter().map(|f| f.rel.as_str()).collect()
    }

    fn wait_for(mut cond: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn lists_and_caches() {
        let (_d, root) = vault();
        let live = LiveVault::open(
            &root,
            Options {
                watch: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(rels(&live.files()), vec!["A.md", "Sub/b.md", "Sub/pic.png"]);
        assert_eq!(rels(&live.markdown_under("Sub")), vec!["Sub/b.md"]);
        let f = &live.markdown_under("")[0];
        let first = live.load(f).unwrap();
        assert_eq!(first.text, "alpha");
        // Cached: same allocation on the second load.
        assert!(Arc::ptr_eq(&first, &live.load(f).unwrap()));
        let png = live
            .files()
            .into_iter()
            .find(|f| f.rel.ends_with(".png"))
            .unwrap();
        assert_eq!(live.load(&png).unwrap_err(), LoadError::NotUtf8);
    }

    #[test]
    fn background_first_scan_is_never_seen_half_done() {
        let (_d, root) = vault();
        for i in 0..200 {
            std::fs::write(root.join(format!("n{i:03}.md")), "x").unwrap();
        }
        let live = LiveVault::open(
            &root,
            Options {
                background_scan: true,
                watch: false,
                ..Options::default()
            },
        )
        .unwrap();
        // Listing waits for the scan, so it is complete whenever it returns.
        let notes = live.markdown_under("");
        assert!(live.is_ready());
        assert_eq!(notes.len(), 202, "200 + A.md + Sub/b.md");
        assert_eq!(live.files().len(), 203, "and Sub/pic.png");
    }

    #[test]
    fn folders_include_empty_ones_and_follow_changes() {
        let (_d, root) = vault();
        std::fs::create_dir_all(root.join("Empty/Deeper")).unwrap();
        let live = LiveVault::open(
            &root,
            Options {
                watch: false,
                ..Options::default()
            },
        )
        .unwrap();
        assert_eq!(live.folders(), ["Empty", "Empty/Deeper", "Sub"]);
        std::fs::create_dir(root.join("New")).unwrap();
        std::fs::remove_dir_all(root.join("Empty")).unwrap();
        live.refresh_paths(&["New", "Empty"]);
        assert_eq!(live.folders(), ["New", "Sub"]);
        std::fs::create_dir_all(root.join("A/B")).unwrap();
        std::fs::write(root.join("A/B/n.md"), "x").unwrap();
        live.refresh_paths(&["A/B/n.md"]);
        assert_eq!(live.folders(), ["A", "A/B", "New", "Sub"]);
    }

    #[test]
    fn refresh_after_own_writes() {
        let (_d, root) = vault();
        let live = LiveVault::open(
            &root,
            Options {
                watch: false,
                ..Default::default()
            },
        )
        .unwrap();
        let _ = live.load(&live.markdown_under("")[0]);
        std::fs::write(root.join("A.md"), "alpha two").unwrap();
        std::fs::write(root.join("New.md"), "new").unwrap();
        std::fs::remove_file(root.join("Sub/b.md")).unwrap();
        live.refresh_paths(&["A.md", "New.md", "Sub/b.md"]);
        assert_eq!(rels(&live.markdown_under("")), vec!["A.md", "New.md"]);
        assert_eq!(
            live.load(&live.markdown_under("")[0]).unwrap().text,
            "alpha two"
        );

        // A folder rename shows up as remove + add of the folder.
        std::fs::rename(root.join("Sub"), root.join("Moved")).unwrap();
        live.refresh_paths(&["Sub", "Moved"]);
        assert_eq!(rels(&live.files()), vec!["A.md", "Moved/pic.png", "New.md"]);
    }

    #[test]
    fn watcher_picks_up_outside_changes() {
        let (_d, root) = vault();
        let live = LiveVault::open(&root, Options::default()).unwrap();
        assert!(live.is_watching());
        std::fs::create_dir(root.join("Later")).unwrap();
        std::fs::write(root.join("Later/c.md"), "gamma").unwrap();
        assert!(wait_for(
            || rels(&live.markdown_under("Later")) == vec!["Later/c.md"]
        ));
        std::fs::write(root.join("A.md"), "changed by someone else").unwrap();
        assert!(wait_for(|| {
            live.load(&live.markdown_under("")[0])
                .map(|n| n.text.clone())
                .as_deref()
                == Ok("changed by someone else")
        }));
        std::fs::remove_file(root.join("Later/c.md")).unwrap();
        assert!(wait_for(|| live.markdown_under("Later").is_empty()));
    }

    #[test]
    fn hidden_and_network_paths() {
        assert!(hidden(".obsidian/app.json"));
        assert!(hidden("a/.git/x"));
        assert!(!hidden("a/b.md"));
        assert!(is_network_path(Path::new(r"\\?\UNC\server\share\kb")));
        assert!(is_network_path(Path::new(r"\\server\share")));
        assert!(!is_network_path(Path::new(r"\\?\C:\Users")));
    }

    #[test]
    fn ascii_case_insensitive_search() {
        assert!(contains_ascii_ci(b"Hello World", b"world"));
        assert!(contains_ascii_ci(b"x-1", b"-1"));
        assert!(!contains_ascii_ci(b"Hello", b"help"));
        assert!(!contains_ascii_ci(b"ab", b"abc"));
        assert!(contains(b"Caf\xc3\xa9", "é".as_bytes()));
    }
}
