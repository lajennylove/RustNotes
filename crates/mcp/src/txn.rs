//! Journaled, all-or-nothing multi-file changes, compatible with obsidian-mcp@2.
//!
//! Layout under `<vault>/.obsidian-mcp/` (shared with obsidian-mcp):
//! - `locks/write/` + `owner.json`: cross-process write lock, so RustNotes and
//!   obsidian-mcp never interleave changes to the same vault.
//! - `transactions/<uuid>/manifest.json` + `<n>.bin`: a snapshot of every file a
//!   transaction touches, taken before anything is written.
//!
//! On startup, transactions left `preparing`/`committing` by a crash are rolled
//! back ([`recover_incomplete`]). Committed ones can be undone later with
//! [`restore`] (or `obsidian-mcp recovery restore`, which reads the same files),
//! and are pruned after 30 days or 1 GiB.
//!
//! Difference from obsidian-mcp: it rewrites the manifest twice per file; this
//! writes it twice per transaction (committing, committed). Every
//! entry is marked `applying` before the first write, and recovery compares file
//! contents with the recorded etags to decide what was applied, so a crash at any
//! point is still recoverable by either tool.

use crate::error::ToolFailure;
use crate::fs::{INTERNAL_DIRECTORY, sha256};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

pub const RECOVERY_DAYS: u64 = 30;
pub const RECOVERY_MAX_BYTES: u64 = 1024 * 1024 * 1024;
const LOCK_TIMEOUT: Duration = Duration::from_secs(10);
/// The wait on network shares and cloud-synced folders (iCloud, OneDrive...),
/// where the other writer's files can take long to arrive.
const SLOW_LOCK_TIMEOUT: Duration = Duration::from_secs(60);
/// A lock whose owner process is gone is only broken after this long without a
/// heartbeat, in case the owner runs on another machine sharing the vault.
const STALE_LOCK_AGE: Duration = Duration::from_secs(30);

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
        /// Keep the deleted bytes in the journal so the delete can be undone.
        retain_snapshot: bool,
    },
    Mkdir {
        path: PathBuf,
    },
    Rmdir {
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

    /// A recoverable delete.
    pub fn delete(path: &Path, expected_etag: &str) -> Self {
        Change::Delete {
            path: path.to_path_buf(),
            expected_etag: Some(expected_etag.to_string()),
            retain_snapshot: true,
        }
    }

    /// A delete whose bytes are scrubbed from the journal once committed.
    pub fn delete_permanently(path: &Path, expected_etag: &str) -> Self {
        Change::Delete {
            path: path.to_path_buf(),
            expected_etag: Some(expected_etag.to_string()),
            retain_snapshot: false,
        }
    }

    fn path(&self) -> &Path {
        match self {
            Change::Write { path, .. }
            | Change::Delete { path, .. }
            | Change::Mkdir { path }
            | Change::Rmdir { path } => path,
        }
    }

    fn operation(&self) -> &'static str {
        match self {
            Change::Write { .. } => "write",
            Change::Delete { .. } => "delete",
            Change::Mkdir { .. } => "mkdir",
            Change::Rmdir { .. } => "rmdir",
        }
    }
}

fn yes() -> bool {
    true
}

/// One entry of `manifest.json` (obsidian-mcp's field names).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    path: String,
    operation: String,
    entry_type: String,
    phase: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    planned_etag: Option<String>,
    #[serde(default = "yes")]
    recoverable: bool,
    existed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    snapshot: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    committed_etag: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    id: String,
    state: String,
    created_at: String,
    snapshots: Vec<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    completed_at: Option<String>,
}

enum Current {
    Missing,
    Dir { mode: u32 },
    File { data: Vec<u8>, mode: u32 },
}

/// File mode as Node reports it (`stat.mode`), so manifests match obsidian-mcp's.
fn mode_of(meta: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode()
    }
    #[cfg(not(unix))]
    {
        let perms = if meta.permissions().readonly() {
            0o444
        } else {
            0o666
        };
        (if meta.is_dir() { 0o040000 } else { 0o100000 }) | perms
    }
}

fn inspect(path: &Path) -> std::io::Result<Current> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => Ok(Current::Dir { mode: mode_of(&m) }),
        Ok(m) => Ok(Current::File {
            data: std::fs::read(path)?,
            mode: mode_of(&m),
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Current::Missing),
        Err(e) => Err(e),
    }
}

fn read_optional(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(d) => Ok(Some(d)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn io_fail(e: std::io::Error) -> ToolFailure {
    ToolFailure::from_io(&e, "apply the transaction")
}

/// Writes `data` to `target` through a temporary file in the same folder.
/// Existing files keep their permissions.
fn atomic_write(
    target: &Path,
    data: &[u8],
    replace: bool,
    mode: Option<u32>,
) -> std::io::Result<()> {
    let dir = target.parent().unwrap_or(Path::new("."));
    let base = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut tmp = tempfile::Builder::new()
        .prefix(&format!(".{base}."))
        .suffix(".tmp")
        .tempfile_in(dir)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = mode.map_or(0o644, |m| m & 0o7777);
        tmp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(m))?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    if replace {
        tmp.persist(target).map_err(|e| e.error)?;
    } else {
        tmp.persist_noclobber(target).map_err(|e| e.error)?;
    }
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

fn write_manifest(tx_root: &Path, m: &Manifest) -> Result<(), ToolFailure> {
    let body = serde_json::to_vec_pretty(m).expect("manifest serializes");
    atomic_write(&tx_root.join("manifest.json"), &body, true, Some(0o600)).map_err(io_fail)
}

fn read_manifest(tx_root: &Path) -> Option<Manifest> {
    serde_json::from_slice(&std::fs::read(tx_root.join("manifest.json")).ok()?).ok()
}

/// Current UTC time as `YYYY-MM-DDTHH:MM:SS.mmmZ` (JavaScript's `toISOString`).
pub fn iso_now() -> String {
    iso_time(SystemTime::now())
}

fn iso_time(t: SystemTime) -> String {
    let now = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs() as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        now.subsec_millis()
    )
}

/// Parses `toISOString` output back into a time (for pruning).
fn parse_iso(s: &str) -> Option<SystemTime> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hh, mm, ss) = (num(11..13)?, num(14..16)?, num(17..19)?);
    // Days-from-civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hh * 3600 + mm * 60 + ss;
    u64::try_from(secs)
        .ok()
        .map(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s))
}

// ---------------------------------------------------------------------------
// Locking

/// One mutex per vault inside this process; the lock folder covers other processes.
/// How long to wait for the vault's write lock: longer on slow vaults
/// (`vault::is_slow_path`, checked once per vault).
fn lock_timeout(vault_root: &Path) -> Duration {
    static SLOW: OnceLock<Mutex<HashMap<PathBuf, bool>>> = OnceLock::new();
    let known = SLOW
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .get(vault_root)
        .copied();
    let slow = known.unwrap_or_else(|| {
        let slow = vault::is_slow_path(vault_root);
        SLOW.get()
            .unwrap()
            .lock()
            .unwrap()
            .insert(vault_root.to_path_buf(), slow);
        slow
    });
    if slow {
        SLOW_LOCK_TIMEOUT
    } else {
        LOCK_TIMEOUT
    }
}

/// Whether a background recovery of the vault is still running, and a
/// signal for when it ends.
type Gate = Arc<(Mutex<bool>, std::sync::Condvar)>;

fn recovery_gate(vault_root: &Path) -> Gate {
    static GATES: OnceLock<Mutex<HashMap<PathBuf, Gate>>> = OnceLock::new();
    GATES
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .entry(vault_root.to_path_buf())
        .or_default()
        .clone()
}

/// Runs [`recover_incomplete`] on its own thread and hands the result to
/// `done`. Writes ([`run`]) to the vault wait until it has finished.
pub fn recover_in_background(
    vault_root: PathBuf,
    done: impl FnOnce(Result<Vec<String>, ToolFailure>) + Send + 'static,
) {
    let gate = recovery_gate(&vault_root);
    *gate.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    std::thread::spawn(move || {
        let result = recover_incomplete(&vault_root);
        *gate.0.lock().unwrap_or_else(|e| e.into_inner()) = false;
        gate.1.notify_all();
        done(result);
    });
}

fn wait_for_recovery(vault_root: &Path) {
    let gate = recovery_gate(vault_root);
    let mut pending = gate.0.lock().unwrap_or_else(|e| e.into_inner());
    while *pending {
        pending = gate.1.wait(pending).unwrap_or_else(|e| e.into_inner());
    }
}

fn process_lock(vault_root: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .entry(vault_root.to_path_buf())
        .or_default()
        .clone()
}

struct WriteLock {
    dir: PathBuf,
    stop: Arc<AtomicBool>,
}

impl Drop for WriteLock {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn pid_alive(pid: u32) -> bool {
    if pid == std::process::id() {
        return true;
    }
    #[cfg(windows)]
    {
        std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&format!("\"{pid}\"")))
            .unwrap_or(true)
    }
    #[cfg(not(windows))]
    {
        if Path::new("/proc").is_dir() {
            return Path::new(&format!("/proc/{pid}")).exists();
        }
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(true)
    }
}

fn newest_mtime(dir: &Path) -> Option<SystemTime> {
    let a = std::fs::metadata(dir).and_then(|m| m.modified()).ok();
    let b = std::fs::metadata(dir.join("owner.json"))
        .and_then(|m| m.modified())
        .ok();
    a.max(b)
}

/// True when the lock's owner process is gone and nothing has refreshed the
/// lock for `stale_after`.
fn lock_is_stale(dir: &Path, stale_after: Duration) -> bool {
    let quiet = newest_mtime(dir)
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age >= stale_after);
    if !quiet {
        return false;
    }
    let owner: Option<serde_json::Value> = std::fs::read(dir.join("owner.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    match owner.and_then(|o| o["pid"].as_u64()) {
        Some(pid) => !pid_alive(pid as u32),
        // Half-created lock that nobody finished: stale once quiet.
        None => true,
    }
}

fn acquire_lock(
    state_root: &Path,
    timeout: Duration,
    stale_after: Duration,
) -> Result<WriteLock, ToolFailure> {
    let locks = state_root.join("locks");
    std::fs::create_dir_all(&locks).map_err(io_fail)?;
    let dir = locks.join("write");
    let started = Instant::now();
    loop {
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                let owner = json!({ "pid": std::process::id(), "started_at": iso_now(), "tool": "rustnotes" });
                let owner_path = dir.join("owner.json");
                std::fs::write(&owner_path, owner.to_string()).map_err(io_fail)?;
                let stop = Arc::new(AtomicBool::new(false));
                let flag = stop.clone();
                let body = owner.to_string();
                // Heartbeat: long transactions keep the lock visibly alive.
                std::thread::spawn(move || {
                    while !flag.load(Ordering::Relaxed) {
                        std::thread::sleep(Duration::from_millis(500));
                        if started.elapsed().as_secs().is_multiple_of(5)
                            && !flag.load(Ordering::Relaxed)
                        {
                            let _ = std::fs::write(&owner_path, &body);
                        }
                    }
                });
                return Ok(WriteLock { dir, stop });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if lock_is_stale(&dir, stale_after) {
                    let _ = std::fs::remove_dir_all(&dir);
                    continue;
                }
                if started.elapsed() >= timeout {
                    return Err(ToolFailure::new(
                        "LOCK_TIMEOUT",
                        "Another process is modifying this vault. Try again shortly.",
                    )
                    .retryable());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(io_fail(e)),
        }
    }
}

// ---------------------------------------------------------------------------
// Transactions

fn relative(vault_root: &Path, path: &Path) -> Result<String, ToolFailure> {
    let rel = path.strip_prefix(vault_root).map_err(|_| {
        ToolFailure::new(
            "PATH_REJECTED",
            "Transaction path is outside the managed vault content.",
        )
    })?;
    Ok(rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/"))
}

fn check_managed(vault_root: &Path, path: &Path) -> Result<String, ToolFailure> {
    let rel = relative(vault_root, path)?;
    let internal = rel == INTERNAL_DIRECTORY || rel.starts_with(&format!("{INTERNAL_DIRECTORY}/"));
    let trash = rel.starts_with(&format!("{INTERNAL_DIRECTORY}/trash/"));
    if rel.is_empty() || (internal && !trash) {
        return Err(ToolFailure::new(
            "PATH_REJECTED",
            "Transaction path is outside the managed vault content.",
        ));
    }
    Ok(rel)
}

fn check_no_symlinks(vault_root: &Path, rel: &str) -> Result<(), ToolFailure> {
    let mut current = vault_root.to_path_buf();
    for part in rel.split('/') {
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(ToolFailure::new(
                    "SYMLINK_NOT_ALLOWED",
                    "A path component became a symlink before the transaction committed.",
                ));
            }
            Ok(_) => {}
            Err(_) => return Ok(()),
        }
    }
    Ok(())
}

/// Applies `changes` to the vault at `vault_root` and returns the transaction id.
pub fn run(vault_root: &Path, changes: Vec<Change>) -> Result<String, ToolFailure> {
    run_with(
        vault_root,
        changes,
        lock_timeout(vault_root),
        STALE_LOCK_AGE,
    )
}

fn run_with(
    vault_root: &Path,
    changes: Vec<Change>,
    timeout: Duration,
    stale_after: Duration,
) -> Result<String, ToolFailure> {
    if changes.is_empty() {
        return Err(ToolFailure::new(
            "INVALID_ARGUMENT",
            "No changes were requested.",
        ));
    }
    wait_for_recovery(vault_root);
    let state_root = vault_root.join(INTERNAL_DIRECTORY);
    let in_process = process_lock(vault_root);
    let _guard = in_process.lock().unwrap_or_else(|e| e.into_inner());
    for d in ["transactions", "trash", "locks"] {
        std::fs::create_dir_all(state_root.join(d)).map_err(io_fail)?;
    }
    let _lock = acquire_lock(&state_root, timeout, stale_after)?;
    execute(vault_root, &state_root, changes)
}

fn execute(
    vault_root: &Path,
    state_root: &Path,
    changes: Vec<Change>,
) -> Result<String, ToolFailure> {
    let id = uuid::Uuid::new_v4().to_string();
    let tx_root = state_root.join("transactions").join(&id);
    std::fs::create_dir(&tx_root).map_err(io_fail)?;

    let prepared = prepare(vault_root, &tx_root, &changes);
    let snapshots = match prepared {
        Ok(s) => s,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tx_root);
            return Err(e);
        }
    };
    // Written straight as `committing` (obsidian-mcp first writes `preparing`;
    // recovery treats both the same), with every entry `applying`: recovery
    // compares contents with the recorded etags to see what was applied.
    let mut manifest = Manifest {
        id: id.clone(),
        state: "committing".into(),
        created_at: iso_now(),
        snapshots,
        completed_at: None,
    };
    for s in &mut manifest.snapshots {
        s.phase = "applying".into();
    }
    if let Err(e) = write_manifest(&tx_root, &manifest) {
        let _ = std::fs::remove_dir_all(&tx_root);
        return Err(e);
    }

    let mut created_dirs: Vec<PathBuf> = Vec::new();
    // Entries before `started` began writing (the last of them may be partly
    // applied); later ones never touched the disk.
    let mut started = 0;
    let applied = (|| -> Result<(), ToolFailure> {
        for (change, snap) in changes.iter().zip(manifest.snapshots.iter_mut()) {
            verify(vault_root, change.path(), snap)?;
            started += 1;
            apply(vault_root, change, snap, &mut created_dirs)?;
        }
        Ok(())
    })();
    if applied.is_err() {
        for s in manifest.snapshots.iter_mut().skip(started) {
            s.phase = "pending".into();
        }
    }

    match applied {
        Ok(()) => {
            for s in &mut manifest.snapshots {
                s.phase = "applied".into();
                if !s.recoverable {
                    if let Some(name) = s.snapshot.take() {
                        let _ = std::fs::remove_file(tx_root.join(name));
                    }
                    s.existed = false;
                    s.etag = None;
                    s.mode = None;
                }
            }
            manifest.state = "committed".into();
            manifest.completed_at = Some(iso_now());
            // The changes are in place; a failure to record that is not a failed edit.
            let _ = write_manifest(&tx_root, &manifest);
            Ok(id)
        }
        Err(err) => {
            let rolled_back = restore_changed(vault_root, &tx_root, &mut manifest.snapshots);
            for d in created_dirs.iter().rev() {
                let _ = std::fs::remove_dir(d);
            }
            match rolled_back {
                Ok(()) => {
                    manifest.state = "rolled_back".into();
                    manifest.completed_at = Some(iso_now());
                    let _ = write_manifest(&tx_root, &manifest);
                    if err.code == "FILESYSTEM_ERROR" {
                        Err(ToolFailure::new(
                            "TRANSACTION_FAILED",
                            format!("Transaction {id} was rolled back."),
                        )
                        .retryable()
                        .detail("transaction_id", json!(id)))
                    } else {
                        Err(err)
                    }
                }
                Err(_) => Err(ToolFailure::new(
                    "TRANSACTION_FAILED",
                    format!("Transaction {id} failed and requires recovery."),
                )
                .detail("transaction_id", json!(id))),
            }
        }
    }
}

/// Validates every change and snapshots current contents. Nothing is modified.
fn prepare(
    vault_root: &Path,
    tx_root: &Path,
    changes: &[Change],
) -> Result<Vec<Snapshot>, ToolFailure> {
    let mut seen = HashSet::new();
    let mut snapshots = Vec::with_capacity(changes.len());
    for (index, change) in changes.iter().enumerate() {
        let rel = check_managed(vault_root, change.path())?;
        check_no_symlinks(vault_root, &rel)?;
        if !seen.insert(rel.to_lowercase()) {
            return Err(ToolFailure::new(
                "INVALID_ARGUMENT",
                "A transaction targets one path more than once.",
            ));
        }
        let current = inspect(change.path()).map_err(io_fail)?;
        match (change, &current) {
            (Change::Write { .. }, Current::Dir { .. }) => {
                return Err(ToolFailure::new(
                    "ALREADY_EXISTS",
                    "A directory exists at the file destination.",
                ));
            }
            (
                Change::Write {
                    require_missing: true,
                    ..
                },
                c,
            ) if !matches!(c, Current::Missing) => {
                return Err(ToolFailure::new(
                    "ALREADY_EXISTS",
                    "The destination already exists.",
                ));
            }
            (Change::Delete { .. }, c) if !matches!(c, Current::File { .. }) => {
                return Err(ToolFailure::new(
                    "NOTE_NOT_FOUND",
                    "The requested note does not exist.",
                ));
            }
            (Change::Mkdir { .. }, c) if !matches!(c, Current::Missing) => {
                return Err(ToolFailure::new(
                    "ALREADY_EXISTS",
                    "The directory destination already exists.",
                ));
            }
            (Change::Rmdir { .. }, c) if !matches!(c, Current::Dir { .. }) => {
                return Err(ToolFailure::new(
                    "NOTE_NOT_FOUND",
                    "The requested directory does not exist.",
                ));
            }
            _ => {}
        }
        let expected = match change {
            Change::Write { expected_etag, .. } | Change::Delete { expected_etag, .. } => {
                expected_etag.as_deref()
            }
            _ => None,
        };
        if let Some(expected) = expected {
            let ok = matches!(&current, Current::File { data, .. } if sha256(data) == expected);
            if !ok {
                return Err(ToolFailure::revision_conflict());
            }
        }
        let directory = matches!(change, Change::Mkdir { .. } | Change::Rmdir { .. });
        let mut snap = Snapshot {
            path: rel,
            operation: change.operation().into(),
            entry_type: if directory { "directory" } else { "file" }.into(),
            phase: "pending".into(),
            planned_etag: match change {
                Change::Write { data, .. } => Some(sha256(data)),
                _ => None,
            },
            recoverable: !matches!(
                change,
                Change::Delete {
                    retain_snapshot: false,
                    ..
                }
            ),
            existed: !matches!(current, Current::Missing),
            mode: None,
            etag: None,
            snapshot: None,
            committed_etag: None,
        };
        match current {
            Current::Missing => {}
            Current::Dir { mode } => snap.mode = Some(mode),
            Current::File { data, mode } => {
                let name = format!("{index}.bin");
                atomic_write(&tx_root.join(&name), &data, true, Some(0o600)).map_err(io_fail)?;
                snap.mode = Some(mode);
                snap.etag = Some(sha256(&data));
                snap.snapshot = Some(name);
            }
        }
        snapshots.push(snap);
    }
    Ok(snapshots)
}

/// Re-checks one path against its snapshot just before it is changed.
fn verify(vault_root: &Path, path: &Path, snap: &Snapshot) -> Result<(), ToolFailure> {
    check_no_symlinks(vault_root, &snap.path)?;
    let concurrent = |msg: &str| ToolFailure::new("REVISION_CONFLICT", msg).retryable();
    if snap.entry_type == "directory" {
        let is_dir = path.is_dir();
        if !snap.existed && path.exists() {
            return Err(concurrent("A directory was created concurrently."));
        }
        if snap.existed && !is_dir {
            return Err(concurrent("A directory changed concurrently."));
        }
    } else {
        let current = read_optional(path).map_err(io_fail)?;
        match (&current, snap.existed) {
            (Some(_), false) => {
                return Err(concurrent("A destination was created concurrently."));
            }
            (None, true) => {
                return Err(concurrent(
                    "A note changed while the transaction was being prepared.",
                ));
            }
            (Some(d), true) if Some(sha256(d)) != snap.etag => {
                return Err(concurrent(
                    "A note changed while the transaction was being prepared.",
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Applies one verified change.
fn apply(
    vault_root: &Path,
    change: &Change,
    snap: &mut Snapshot,
    created_dirs: &mut Vec<PathBuf>,
) -> Result<(), ToolFailure> {
    let path = change.path();
    match change {
        Change::Delete { .. } => {
            std::fs::remove_file(path).map_err(io_fail)?;
            snap.committed_etag = None;
        }
        Change::Write { data, .. } => {
            let mut missing = Vec::new();
            let mut dir = path.parent();
            while let Some(d) = dir {
                if d.exists() {
                    break;
                }
                missing.push(d.to_path_buf());
                dir = d.parent();
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(io_fail)?;
            }
            created_dirs.extend(missing.into_iter().rev());
            check_no_symlinks(vault_root, &snap.path)?;
            atomic_write(path, data, snap.existed, snap.mode).map_err(io_fail)?;
            snap.committed_etag = Some(sha256(data));
        }
        Change::Mkdir { .. } => std::fs::create_dir(path).map_err(io_fail)?,
        Change::Rmdir { .. } => std::fs::remove_dir(path).map_err(io_fail)?,
    }
    Ok(())
}

/// Did this entry's change reach the disk? Errors when the path holds neither the
/// original nor the planned content (someone else changed it).
fn was_applied(target: &Path, s: &Snapshot) -> Result<bool, ToolFailure> {
    if s.phase == "pending" {
        return Ok(false);
    }
    let conflict = || {
        ToolFailure::new(
            "REVISION_CONFLICT",
            "A transaction path changed outside the MCP during recovery; refusing to overwrite it.",
        )
        .detail("path", json!(s.path))
    };
    if s.entry_type == "directory" {
        let is_dir = target.is_dir();
        let exists = target.exists();
        let original = if s.existed { is_dir } else { !exists };
        if original {
            return Ok(false);
        }
        let applied = if s.operation == "mkdir" {
            is_dir
        } else {
            !exists
        };
        return if applied { Ok(true) } else { Err(conflict()) };
    }
    let current = read_optional(target).map_err(io_fail)?;
    let etag = current.as_deref().map(sha256);
    let original = if s.existed {
        etag == s.etag
    } else {
        current.is_none()
    };
    if original {
        return Ok(false);
    }
    let applied = if s.operation == "delete" {
        current.is_none()
    } else {
        etag == s.planned_etag
    };
    if applied { Ok(true) } else { Err(conflict()) }
}

/// Undoes every applied entry, newest first.
fn restore_changed(
    vault_root: &Path,
    tx_root: &Path,
    snapshots: &mut [Snapshot],
) -> Result<(), ToolFailure> {
    for s in snapshots.iter_mut().rev() {
        let target = vault_root.join(s.path.replace('/', std::path::MAIN_SEPARATOR_STR));
        if !was_applied(&target, s)? {
            s.phase = "pending".into();
            continue;
        }
        if s.entry_type == "directory" {
            if s.existed {
                std::fs::create_dir(&target).map_err(io_fail)?;
            } else {
                std::fs::remove_dir(&target).map_err(io_fail)?;
            }
        } else if !s.existed {
            match std::fs::remove_file(&target) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io_fail(e)),
                _ => {}
            }
        } else {
            let name = s.snapshot.as_ref().ok_or_else(|| {
                ToolFailure::new("TRANSACTION_FAILED", "Recovery snapshot is missing.")
            })?;
            let bytes = std::fs::read(tx_root.join(name)).map_err(io_fail)?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(io_fail)?;
            }
            atomic_write(&target, &bytes, true, s.mode).map_err(io_fail)?;
        }
        s.phase = "pending".into();
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Startup recovery, pruning, and undo

/// Rolls back transactions a crash left half-done (by this program or by
/// obsidian-mcp), then prunes old journal entries. Returns the ids rolled back.
/// Does nothing if the vault has no journal.
pub fn recover_incomplete(vault_root: &Path) -> Result<Vec<String>, ToolFailure> {
    let state_root = vault_root.join(INTERNAL_DIRECTORY);
    let tx_dir = state_root.join("transactions");
    if !tx_dir.is_dir() {
        return Ok(Vec::new());
    }
    let in_process = process_lock(vault_root);
    let _guard = in_process.lock().unwrap_or_else(|e| e.into_inner());
    let _lock = acquire_lock(&state_root, lock_timeout(vault_root), STALE_LOCK_AGE)?;
    let mut recovered = Vec::new();
    for entry in std::fs::read_dir(&tx_dir).map_err(io_fail)?.flatten() {
        let root = entry.path();
        let Some(mut m) = read_manifest(&root) else {
            continue;
        };
        if m.state != "preparing" && m.state != "committing" {
            continue;
        }
        restore_changed(vault_root, &root, &mut m.snapshots)?;
        m.state = "rolled_back".into();
        m.completed_at = Some(iso_now());
        write_manifest(&root, &m)?;
        recovered.push(m.id);
    }
    prune(&tx_dir, RECOVERY_DAYS, RECOVERY_MAX_BYTES);
    Ok(recovered)
}

fn dir_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|it| {
            it.flatten()
                .map(|e| match e.metadata() {
                    Ok(m) if m.is_dir() => dir_size(&e.path()),
                    Ok(m) => m.len(),
                    Err(_) => 0,
                })
                .sum()
        })
        .unwrap_or(0)
}

/// Removes finished journal entries older than `days`, then the oldest ones
/// until the journal is under `max_bytes`.
fn prune(tx_dir: &Path, days: u64, max_bytes: u64) {
    let Ok(items) = std::fs::read_dir(tx_dir) else {
        return;
    };
    let mut entries: Vec<(SystemTime, u64, PathBuf)> = items
        .flatten()
        .filter_map(|e| {
            let root = e.path();
            let done = parse_iso(read_manifest(&root)?.completed_at.as_deref()?)?;
            Some((done, dir_size(&root), root))
        })
        .collect();
    entries.sort_by_key(|e| e.0);
    let mut total: u64 = entries.iter().map(|e| e.1).sum();
    let cutoff = SystemTime::now() - Duration::from_secs(days * 86_400);
    for (done, size, root) in entries {
        if (done < cutoff || total > max_bytes) && std::fs::remove_dir_all(&root).is_ok() {
            total -= size;
        }
    }
}

/// Journal entries, newest first, as obsidian-mcp's `recovery list` shows them.
pub fn list(vault_root: &Path) -> Vec<serde_json::Value> {
    let tx_dir = vault_root.join(INTERNAL_DIRECTORY).join("transactions");
    let mut out: Vec<serde_json::Value> = std::fs::read_dir(tx_dir)
        .map(|it| {
            it.flatten()
                .filter_map(|e| read_manifest(&e.path()))
                .map(|m| {
                    let mut v = json!({
                        "id": m.id, "state": m.state, "created_at": m.created_at,
                    });
                    if let Some(c) = &m.completed_at {
                        v["completed_at"] = json!(c);
                    }
                    v["files"] = json!(m.snapshots.len());
                    v
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by(|a, b| b["created_at"].as_str().cmp(&a["created_at"].as_str()));
    out
}

/// Undoes a committed transaction (as a new transaction), refusing if any file
/// it touched has changed since.
pub fn restore(vault_root: &Path, id: &str) -> Result<String, ToolFailure> {
    let well_formed = id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
    if !well_formed {
        return Err(ToolFailure::new(
            "INVALID_ARGUMENT",
            "Recovery id is malformed.",
        ));
    }
    let root = vault_root
        .join(INTERNAL_DIRECTORY)
        .join("transactions")
        .join(id);
    let m = read_manifest(&root)
        .filter(|m| m.state == "committed")
        .ok_or_else(|| {
            ToolFailure::new(
                "INVALID_ARGUMENT",
                "Recovery entry is unavailable or incomplete.",
            )
        })?;
    let mut changes = Vec::new();
    for s in m.snapshots.iter().rev() {
        let target = vault_root.join(s.path.replace('/', std::path::MAIN_SEPARATOR_STR));
        check_managed(vault_root, &target)?;
        if s.entry_type == "directory" {
            match s.operation.as_str() {
                "mkdir" if target.is_dir() => changes.push(Change::Rmdir { path: target }),
                "mkdir" => {
                    return Err(ToolFailure::new(
                        "REVISION_CONFLICT",
                        "A recovered directory changed since the transaction completed.",
                    ));
                }
                "rmdir" if !target.exists() => changes.push(Change::Mkdir { path: target }),
                "rmdir" => {
                    return Err(ToolFailure::new(
                        "REVISION_CONFLICT",
                        "A recovery destination now exists; refusing to replace it.",
                    ));
                }
                _ => {}
            }
            continue;
        }
        let current = read_optional(&target).map_err(io_fail)?;
        match (&s.committed_etag, &current) {
            (None, Some(_)) => {
                return Err(ToolFailure::new(
                    "REVISION_CONFLICT",
                    "A recovery destination now exists; refusing to overwrite it.",
                ));
            }
            (Some(e), c) if c.as_deref().map(sha256).as_ref() != Some(e) => {
                return Err(ToolFailure::new(
                    "REVISION_CONFLICT",
                    "A recovered file has changed since the transaction completed.",
                ));
            }
            _ => {}
        }
        if s.existed {
            let name = s.snapshot.as_ref().ok_or_else(|| {
                ToolFailure::new("TRANSACTION_FAILED", "Recovery snapshot is missing.")
            })?;
            let data = std::fs::read(root.join(name)).map_err(io_fail)?;
            changes.push(match &current {
                None => Change::create(&target, data),
                Some(c) => Change::write(&target, data, Some(&sha256(c))),
            });
        } else if let Some(c) = &current {
            changes.push(Change::delete(&target, &sha256(c)));
        }
    }
    if changes.is_empty() {
        return Err(ToolFailure::new(
            "INVALID_ARGUMENT",
            "Recovery entry has no restorable changes.",
        ));
    }
    run(vault_root, changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::create_dir(root.join(".obsidian")).unwrap();
        (dir, root)
    }

    fn manifest(root: &Path, id: &str) -> Manifest {
        read_manifest(&root.join(".obsidian-mcp/transactions").join(id)).unwrap()
    }

    #[test]
    fn checks_everything_before_writing() {
        let (_d, root) = vault();
        let a = root.join("a.md");
        let b = root.join("b.md");
        std::fs::write(&a, "A").unwrap();
        std::fs::write(&b, "B").unwrap();
        let err = run(
            &root,
            vec![
                Change::write(&a, "A2", Some(&sha256(b"A"))),
                Change::write(&b, "B2", Some(&sha256(b"stale"))),
            ],
        )
        .unwrap_err();
        assert_eq!(err.code, "REVISION_CONFLICT");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "A");
        // A failed preparation leaves no journal entry behind.
        assert!(list(&root).is_empty());
        assert!(!root.join(".obsidian-mcp/locks/write").exists());
    }

    #[test]
    fn journals_and_rolls_back_on_failure() {
        let (_d, root) = vault();
        let a = root.join("a.md");
        std::fs::write(&a, "A").unwrap();
        let new_note = root.join("sub/new.md");
        // The mkdir fails at apply time: the earlier write created the folder.
        let err = run(
            &root,
            vec![
                Change::write(&a, "A2", None),
                Change::create(&new_note, "N"),
                Change::Mkdir {
                    path: root.join("sub"),
                },
            ],
        )
        .unwrap_err();
        assert_eq!(err.code, "REVISION_CONFLICT");
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "A");
        assert!(!new_note.exists());
        assert!(!root.join("sub").exists());
        let entries = list(&root);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["state"], "rolled_back");
    }

    #[test]
    fn committed_manifest_matches_obsidian_mcp_format() {
        let (_d, root) = vault();
        let a = root.join("a.md");
        std::fs::write(&a, "old").unwrap();
        let gone = root.join("gone.md");
        std::fs::write(&gone, "bye").unwrap();
        let id = run(
            &root,
            vec![
                Change::write(&a, "new", Some(&sha256(b"old"))),
                Change::delete_permanently(&gone, &sha256(b"bye")),
            ],
        )
        .unwrap();
        let m = manifest(&root, &id);
        assert_eq!(m.state, "committed");
        assert!(m.completed_at.is_some());
        let json: serde_json::Value = serde_json::to_value(&m).unwrap();
        let first = &json["snapshots"][0];
        assert_eq!(first["path"], "a.md");
        assert_eq!(first["operation"], "write");
        assert_eq!(first["entryType"], "file");
        assert_eq!(first["phase"], "applied");
        assert_eq!(first["etag"], sha256(b"old"));
        assert_eq!(first["plannedEtag"], sha256(b"new"));
        assert_eq!(first["committedEtag"], sha256(b"new"));
        assert_eq!(first["snapshot"], "0.bin");
        // Permanently deleted bytes are scrubbed from the journal.
        let second = &json["snapshots"][1];
        assert_eq!(second["recoverable"], false);
        assert!(second.get("snapshot").is_none());
        assert!(
            !root
                .join(".obsidian-mcp/transactions")
                .join(&id)
                .join("1.bin")
                .exists()
        );
    }

    #[test]
    fn restore_undoes_a_committed_transaction() {
        let (_d, root) = vault();
        let a = root.join("a.md");
        std::fs::write(&a, "v1").unwrap();
        let id = run(
            &root,
            vec![
                Change::write(&a, "v2", None),
                Change::create(&root.join("b.md"), "B"),
            ],
        )
        .unwrap();
        restore(&root, &id).unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "v1");
        assert!(!root.join("b.md").exists());
        // Restoring twice is refused: the files no longer match.
        assert_eq!(restore(&root, &id).unwrap_err().code, "REVISION_CONFLICT");
    }

    #[test]
    fn recovers_after_a_crash_mid_commit() {
        let (_d, root) = vault();
        let a = root.join("a.md");
        let b = root.join("b.md");
        std::fs::write(&a, "A").unwrap();
        std::fs::write(&b, "B").unwrap();
        let id = run(
            &root,
            vec![Change::write(&a, "A2", None), Change::write(&b, "B2", None)],
        )
        .unwrap();
        // Simulate a crash after the first file was written: manifest still
        // `committing`, a.md has the new content, b.md the old.
        let tx = root.join(".obsidian-mcp/transactions").join(&id);
        let mut m = read_manifest(&tx).unwrap();
        m.state = "committing".into();
        for s in &mut m.snapshots {
            s.phase = "applying".into();
        }
        write_manifest(&tx, &m).unwrap();
        std::fs::write(&b, "B").unwrap();

        assert_eq!(recover_incomplete(&root).unwrap(), vec![id.clone()]);
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "A");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "B");
        assert_eq!(manifest(&root, &id).state, "rolled_back");
    }

    #[test]
    fn recovery_refuses_to_overwrite_outside_edits() {
        let (_d, root) = vault();
        let a = root.join("a.md");
        std::fs::write(&a, "A").unwrap();
        let id = run(&root, vec![Change::write(&a, "A2", None)]).unwrap();
        let tx = root.join(".obsidian-mcp/transactions").join(&id);
        let mut m = read_manifest(&tx).unwrap();
        m.state = "committing".into();
        write_manifest(&tx, &m).unwrap();
        std::fs::write(&a, "someone else").unwrap();
        assert_eq!(
            recover_incomplete(&root).unwrap_err().code,
            "REVISION_CONFLICT"
        );
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "someone else");
    }

    #[test]
    fn waits_for_and_breaks_locks() {
        let (_d, root) = vault();
        let lock = root.join(".obsidian-mcp/locks/write");
        std::fs::create_dir_all(&lock).unwrap();
        // A live owner (this process) holds it: time out.
        std::fs::write(
            lock.join("owner.json"),
            json!({"pid": std::process::id()}).to_string(),
        )
        .unwrap();
        let note = root.join("x.md");
        let err = run_with(
            &root,
            vec![Change::create(&note, "x")],
            Duration::from_millis(200),
            Duration::ZERO,
        )
        .unwrap_err();
        assert_eq!(err.code, "LOCK_TIMEOUT");
        assert!(err.retryable);
        // A dead owner (no such pid): the stale lock is removed.
        std::fs::write(
            lock.join("owner.json"),
            json!({"pid": 4_000_000_000u32}).to_string(),
        )
        .unwrap();
        run_with(
            &root,
            vec![Change::create(&note, "x")],
            Duration::from_millis(200),
            Duration::ZERO,
        )
        .unwrap();
        assert!(!lock.exists());
    }

    #[test]
    fn prunes_old_entries() {
        let (_d, root) = vault();
        let id = run(&root, vec![Change::create(&root.join("a.md"), "a")]).unwrap();
        let tx_dir = root.join(".obsidian-mcp/transactions");
        let mut m = manifest(&root, &id);
        m.completed_at = Some("2020-01-01T00:00:00.000Z".into());
        write_manifest(&tx_dir.join(&id), &m).unwrap();
        prune(&tx_dir, RECOVERY_DAYS, RECOVERY_MAX_BYTES);
        assert!(list(&root).is_empty());
    }

    #[test]
    fn iso_round_trip() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_766_000_000);
        let s = iso_time(t);
        assert_eq!(s, "2025-12-17T19:33:20.000Z");
        assert_eq!(parse_iso(&s), Some(t));
    }

    #[test]
    fn rejects_paths_outside_managed_content() {
        let (_d, root) = vault();
        for bad in [
            root.join(".obsidian-mcp/transactions/x"),
            root.join(".obsidian-mcp"),
        ] {
            let err = run(&root, vec![Change::create(&bad, "x")]).unwrap_err();
            assert_eq!(err.code, "PATH_REJECTED");
        }
        run(
            &root,
            vec![Change::create(&root.join(".obsidian-mcp/trash/t.md"), "x")],
        )
        .unwrap();
        let dup = root.join("d.md");
        let err = run(
            &root,
            vec![Change::create(&dup, "1"), Change::create(&dup, "2")],
        )
        .unwrap_err();
        assert_eq!(err.code, "INVALID_ARGUMENT");
    }
}
