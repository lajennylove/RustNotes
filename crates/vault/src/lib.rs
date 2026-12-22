//! Safe access to a vault on disk.
//!
//! The vault folder is the source of truth. Other programs (Obsidian, obsidian-mcp,
//! git, sync tools) may change files at any time, so every write can be guarded by
//! an etag: the SHA-256 of the bytes the caller last read. This matches the etags
//! that obsidian-mcp returns, so both tools detect each other's changes.

use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use thiserror::Error;

pub mod network;
pub mod walk;

pub use network::{is_cloud_path, is_network_path, is_slow_path};

/// Folders at the vault root that RustNotes must never list or modify through note APIs.
pub const RESERVED_DIRS: &[&str] = &[".obsidian", ".obsidian-mcp", ".git", ".trash", ".backup"];

#[derive(Debug, Error)]
pub enum VaultError {
    #[error("not a vault (no .obsidian folder): {0}")]
    NotAVault(PathBuf),
    #[error("invalid or reserved vault path: {0}")]
    InvalidPath(String),
    #[error("file changed on disk (expected etag {expected}, found {actual})")]
    Conflict { expected: String, actual: String },
    #[error("file already exists: {0}")]
    AlreadyExists(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, VaultError>;

/// Lowercase hex SHA-256 of `bytes`.
pub fn etag(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// A file found by [`Vault::files_with_meta`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMeta {
    pub path: String,
    pub len: u64,
    pub modified: Option<std::time::SystemTime>,
}

/// The bytes of a file and their etag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileContent {
    pub bytes: Vec<u8>,
    pub etag: String,
}

#[derive(Debug, Clone)]
pub struct Vault {
    root: PathBuf,
    /// Whether the vault is on a network file system, checked once.
    network: std::sync::OnceLock<bool>,
}

impl Vault {
    /// Opens a vault. Like Obsidian and obsidian-mcp, a vault is a folder with `.obsidian/`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        if !root.join(".obsidian").is_dir() {
            return Err(VaultError::NotAVault(root));
        }
        Ok(Self {
            root,
            network: std::sync::OnceLock::new(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Turns a vault-relative path (`/` or `\` separators) into an absolute path.
    /// Rejects absolute paths, `..`, and anything inside a reserved folder.
    pub fn resolve(&self, rel: &str) -> Result<PathBuf> {
        let normalized = rel.replace('\\', "/");
        let path = Path::new(&normalized);
        let mut out = self.root.clone();
        let mut first = true;
        for component in path.components() {
            match component {
                Component::Normal(part) => {
                    if first && RESERVED_DIRS.iter().any(|r| part == *r) {
                        return Err(VaultError::InvalidPath(rel.to_string()));
                    }
                    first = false;
                    out.push(part);
                }
                Component::CurDir => {}
                _ => return Err(VaultError::InvalidPath(rel.to_string())),
            }
        }
        if first {
            return Err(VaultError::InvalidPath(rel.to_string()));
        }
        Ok(out)
    }

    /// Whether the vault is on a network file system (checked once).
    pub fn is_network(&self) -> bool {
        *self
            .network
            .get_or_init(|| network::is_network_path(&self.root))
    }

    /// Threads to use for listing or reading many files of this vault.
    pub fn io_threads(&self) -> usize {
        walk::io_threads(self.is_network())
    }

    /// Every visible file and folder, listed with several threads.
    pub fn listing(&self) -> walk::Listing {
        walk::walk(&self.root, self.io_threads())
    }

    /// All user files in the vault, as sorted vault-relative paths with `/` separators.
    /// Hidden folders (including every reserved one) and symlinks are skipped.
    pub fn files(&self) -> Vec<String> {
        self.listing().files.into_iter().map(|f| f.path).collect()
    }

    /// Like [`Vault::files`], with each file's size and modification time
    /// (taken from the directory listing, so no extra reads).
    pub fn files_with_meta(&self) -> Vec<FileMeta> {
        self.listing().files
    }

    /// Markdown notes only.
    pub fn notes(&self) -> Vec<String> {
        self.files()
            .into_iter()
            .filter(|p| p.to_ascii_lowercase().ends_with(".md"))
            .collect()
    }

    pub fn read(&self, rel: &str) -> Result<FileContent> {
        let bytes = fs::read(self.resolve(rel)?)?;
        let etag = etag(&bytes);
        Ok(FileContent { bytes, etag })
    }

    /// Replaces (or creates) a file atomically and returns the new etag.
    /// With `if_match`, the write fails with [`VaultError::Conflict`] unless the file
    /// on disk still has that etag (a missing file counts as a mismatch).
    pub fn write(&self, rel: &str, bytes: &[u8], if_match: Option<&str>) -> Result<String> {
        let path = self.resolve(rel)?;
        if let Some(expected) = if_match {
            let actual = match fs::read(&path) {
                Ok(current) => etag(&current),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => "missing".to_string(),
                Err(e) => return Err(e.into()),
            };
            if actual != expected {
                return Err(VaultError::Conflict {
                    expected: expected.to_string(),
                    actual,
                });
            }
        }
        let tmp = self.temp_file_for(&path, bytes)?;
        tmp.persist(&path).map_err(|e| e.error)?;
        Ok(etag(bytes))
    }

    /// Creates a new file atomically; fails if it already exists.
    pub fn create(&self, rel: &str, bytes: &[u8]) -> Result<String> {
        let path = self.resolve(rel)?;
        if path.exists() {
            return Err(VaultError::AlreadyExists(rel.to_string()));
        }
        let tmp = self.temp_file_for(&path, bytes)?;
        tmp.persist_noclobber(&path).map_err(|e| {
            if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                VaultError::AlreadyExists(rel.to_string())
            } else {
                e.error.into()
            }
        })?;
        Ok(etag(bytes))
    }

    /// The path of an Obsidian settings file such as `bookmarks.json`. Only
    /// plain `.json` names directly in `.obsidian/`; `workspace.json` and
    /// `workspace-mobile.json` belong to Obsidian and are refused.
    fn config_path(&self, name: &str) -> Result<PathBuf> {
        let plain = !name.is_empty()
            && name.ends_with(".json")
            && !name.starts_with('.')
            && !name.contains(['/', '\\', ':']);
        if !plain || name.starts_with("workspace") {
            return Err(VaultError::InvalidPath(format!(".obsidian/{name}")));
        }
        Ok(self.root.join(".obsidian").join(name))
    }

    /// Reads `.obsidian/<name>`; `None` when it does not exist.
    pub fn read_config(&self, name: &str) -> Result<Option<FileContent>> {
        match fs::read(self.config_path(name)?) {
            Ok(bytes) => {
                let etag = etag(&bytes);
                Ok(Some(FileContent { bytes, etag }))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Names of the themes installed in `.obsidian/themes/` (folders
    /// holding a `theme.css`), sorted. Read only.
    pub fn theme_names(&self) -> Vec<String> {
        let Ok(dir) = fs::read_dir(self.root.join(".obsidian").join("themes")) else {
            return Vec::new();
        };
        let mut names: Vec<String> = dir
            .flatten()
            .filter(|e| e.path().join("theme.css").is_file())
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !n.starts_with('.'))
            .collect();
        names.sort();
        names
    }

    /// `.obsidian/themes/<name>/theme.css`, for a name from
    /// [`Vault::theme_names`]. Read only.
    pub fn read_theme_css(&self, name: &str) -> Result<String> {
        if name.is_empty()
            || name.starts_with('.')
            || name.contains(['/', '\\', ':'])
            || name.contains("..")
        {
            return Err(VaultError::InvalidPath(format!("theme {name}")));
        }
        let path = self
            .root
            .join(".obsidian")
            .join("themes")
            .join(name)
            .join("theme.css");
        Ok(String::from_utf8_lossy(&fs::read(path)?).into_owned())
    }

    /// Replaces `.obsidian/<name>` atomically if it still has etag
    /// `if_match` (`None`: it must not exist yet). Returns the new etag.
    pub fn write_config(&self, name: &str, bytes: &[u8], if_match: Option<&str>) -> Result<String> {
        let path = self.config_path(name)?;
        let actual = match fs::read(&path) {
            Ok(current) => Some(etag(&current)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if actual.as_deref() != if_match {
            return Err(VaultError::Conflict {
                expected: if_match.unwrap_or("missing").to_string(),
                actual: actual.unwrap_or_else(|| "missing".to_string()),
            });
        }
        let tmp = self.temp_file_for(&path, bytes)?;
        tmp.persist(&path).map_err(|e| e.error)?;
        Ok(etag(bytes))
    }

    /// Writes `bytes` to a temporary file next to `path`, so the final rename is atomic.
    fn temp_file_for(&self, path: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile> {
        let dir = path.parent().unwrap_or(&self.root);
        fs::create_dir_all(dir)?;
        let mut tmp = tempfile::Builder::new()
            .prefix(".rustnotes-")
            .suffix(".tmp")
            .tempfile_in(dir)?;
        tmp.write_all(bytes)?;
        tmp.as_file().sync_all()?;
        Ok(tmp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_vault() -> (tempfile::TempDir, Vault) {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join(".obsidian")).unwrap();
        let vault = Vault::open(dir.path()).unwrap();
        (dir, vault)
    }

    #[test]
    fn config_files_are_checked() {
        let d = tempfile::tempdir().unwrap();
        fs::create_dir(d.path().join(".obsidian")).unwrap();
        let v = Vault::open(d.path()).unwrap();
        assert!(v.read_config("bookmarks.json").unwrap().is_none());
        for bad in ["workspace.json", "../x.json", "a/b.json", "x.txt", ".json"] {
            assert!(v.write_config(bad, b"{}", None).is_err(), "{bad}");
        }
        let tag = v.write_config("bookmarks.json", b"{}", None).unwrap();
        assert!(v.write_config("bookmarks.json", b"{1}", None).is_err());
        assert!(v.write_config("bookmarks.json", b"[]", Some(&tag)).is_ok());
        let now = v.read_config("bookmarks.json").unwrap().unwrap();
        assert_eq!(now.bytes, b"[]");
        assert!(v.write_config("bookmarks.json", b"{}", Some(&tag)).is_err());
    }

    #[test]
    fn rejects_folder_without_obsidian_dir() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            Vault::open(dir.path()),
            Err(VaultError::NotAVault(_))
        ));
    }

    #[test]
    fn resolve_rejects_escapes_and_reserved() {
        let (_d, v) = temp_vault();
        for bad in [
            "../x.md",
            "/etc/passwd",
            ".obsidian/app.json",
            ".obsidian-mcp/t",
            ".git\\HEAD",
            "",
        ] {
            assert!(v.resolve(bad).is_err(), "{bad} should be rejected");
        }
        assert!(v.resolve("Folder/Note.md").is_ok());
        assert!(v.resolve("Folder\\Note.md").is_ok());
    }

    #[test]
    fn write_preserves_bytes_and_checks_etag() {
        let (_d, v) = temp_vault();
        let original = b"---\r\ntags: [a]\r\n---\r\nBody  \r\n";
        let tag = v.create("n.md", original).unwrap();
        let read = v.read("n.md").unwrap();
        assert_eq!(read.bytes, original);
        assert_eq!(read.etag, tag);

        // Someone else edits the file: our stale etag must be refused.
        v.write("n.md", b"changed elsewhere", None).unwrap();
        let err = v.write("n.md", b"mine", Some(&tag)).unwrap_err();
        assert!(matches!(err, VaultError::Conflict { .. }));

        let fresh = v.read("n.md").unwrap().etag;
        v.write("n.md", b"mine", Some(&fresh)).unwrap();
        assert_eq!(v.read("n.md").unwrap().bytes, b"mine");
    }

    #[test]
    fn create_refuses_to_overwrite() {
        let (_d, v) = temp_vault();
        v.create("a/b.md", b"x").unwrap();
        assert!(matches!(
            v.create("a/b.md", b"y"),
            Err(VaultError::AlreadyExists(_))
        ));
    }

    #[test]
    fn listing_skips_hidden_and_reserved() {
        let (d, v) = temp_vault();
        v.create("Top.md", b"").unwrap();
        v.create("Sub/Deep.md", b"").unwrap();
        v.create("Sub/image.png", b"").unwrap();
        fs::write(d.path().join(".obsidian/app.json"), "{}").unwrap();
        fs::create_dir_all(d.path().join(".trash")).unwrap();
        fs::write(d.path().join(".trash/old.md"), "").unwrap();
        assert_eq!(v.files(), vec!["Sub/Deep.md", "Sub/image.png", "Top.md"]);
        assert_eq!(v.notes(), vec!["Sub/Deep.md", "Top.md"]);
    }
}
