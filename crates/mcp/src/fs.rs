//! Path rules and file reads, matching obsidian-mcp's `VaultFs`.

use crate::error::ToolFailure;
use live::{FileRef, LiveVault, LoadError, NoteData};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;

pub const MAX_CONTENT_BYTES: usize = 5 * 1024 * 1024;
pub const INTERNAL_DIRECTORY: &str = ".obsidian-mcp";
pub const RESERVED_ROOTS: &[&str] = &[".obsidian", INTERNAL_DIRECTORY, ".git", ".backup", ".trash"];

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// A path checked against the vault rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Normalized vault-relative path with `/` separators.
    pub relative: String,
    pub absolute: PathBuf,
}

pub struct ReadText {
    pub bytes: Vec<u8>,
    pub text: String,
    pub etag: String,
}

#[derive(Debug, Clone)]
pub struct VaultFs {
    pub id: String,
    pub root: PathBuf,
    /// Watched file list and cached note texts.
    pub live: Arc<LiveVault>,
}

fn rejected(msg: impl Into<String>) -> ToolFailure {
    ToolFailure::new("PATH_REJECTED", msg)
}

fn is_windows_absolute(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'/' || b[2] == b'\\'))
        || s.starts_with("\\\\")
        || s.starts_with("//")
}

/// Validates a portable vault-relative path. With `markdown`, `.md` is added
/// when missing.
pub fn normalize_path(input: &str, markdown: bool) -> Result<String, ToolFailure> {
    if input.contains('\0')
        || input.contains('\\')
        || input.starts_with('/')
        || is_windows_absolute(input)
    {
        return Err(rejected("Path must be a portable vault-relative path."));
    }
    let mut value = input.to_string();
    if markdown && !value.to_lowercase().ends_with(".md") {
        value.push_str(".md");
    }
    let parts: Vec<&str> = value.split('/').collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || *p == "." || *p == "..")
    {
        return Err(rejected("Path cannot be empty or contain dot segments."));
    }
    let first = parts[0].to_lowercase();
    if RESERVED_ROOTS.contains(&first.as_str()) {
        return Err(rejected(format!("The '{first}' directory is reserved.")));
    }
    Ok(parts.join("/"))
}

impl VaultFs {
    pub fn state_root(&self) -> PathBuf {
        self.root.join(INTERNAL_DIRECTORY)
    }

    pub fn normalize(&self, input: &str, markdown: bool) -> Result<String, ToolFailure> {
        normalize_path(input, markdown)
    }

    fn absolute(&self, normalized: &str) -> PathBuf {
        let mut p = self.root.clone();
        p.extend(normalized.split('/'));
        p
    }

    /// A path that must exist.
    pub fn resolve_existing(&self, input: &str, markdown: bool) -> Result<Entry, ToolFailure> {
        let relative = self.normalize(input, markdown)?;
        let absolute = self.absolute(&relative);
        self.check_components(&relative, true)?;
        Ok(Entry { relative, absolute })
    }

    /// A path that may not exist yet.
    pub fn resolve_new(&self, input: &str, markdown: bool) -> Result<Entry, ToolFailure> {
        let relative = self.normalize(input, markdown)?;
        let absolute = self.absolute(&relative);
        self.check_components(&relative, false)?;
        Ok(Entry { relative, absolute })
    }

    /// Rejects symlinks and junctions anywhere on the path.
    fn check_components(&self, relative: &str, require_target: bool) -> Result<(), ToolFailure> {
        let mut current = self.root.clone();
        for part in relative.split('/') {
            current.push(part);
            match std::fs::symlink_metadata(&current) {
                Ok(m) if m.file_type().is_symlink() => {
                    return Err(ToolFailure::new(
                        "SYMLINK_NOT_ALLOWED",
                        "Symlinks and junctions are not allowed in tool paths.",
                    ));
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if require_target {
                        return Err(ToolFailure::new(
                            "NOTE_NOT_FOUND",
                            "The requested path does not exist.",
                        ));
                    }
                    return Ok(());
                }
                Err(e) => return Err(ToolFailure::from_io(&e, "inspect the path")),
            }
        }
        Ok(())
    }

    pub fn read_text(&self, entry: &Entry) -> Result<ReadText, ToolFailure> {
        let bytes = std::fs::read(&entry.absolute)
            .map_err(|e| ToolFailure::from_io(&e, "read the note"))?;
        if bytes.len() > MAX_CONTENT_BYTES {
            return Err(ToolFailure::new(
                "INPUT_TOO_LARGE",
                "Note exceeds the 5 MiB read limit.",
            ));
        }
        let text = String::from_utf8(bytes.clone())
            .map_err(|_| ToolFailure::new("INVALID_ENCODING", "The note is not valid UTF-8."))?;
        let etag = sha256(&bytes);
        Ok(ReadText { bytes, text, etag })
    }

    /// Markdown notes under `scope` (whole vault when empty), from the live
    /// file list, sorted case-insensitively. Hidden entries and symlinks are skipped.
    pub fn notes(&self, scope: &str) -> Result<Arc<[FileRef]>, ToolFailure> {
        let folder = if scope.is_empty() {
            String::new()
        } else {
            self.resolve_existing(scope, false)?.relative
        };
        Ok(self.live.markdown_under(&folder))
    }

    /// A note's text from the cache (read from disk on first use).
    pub fn load(&self, file: &FileRef) -> Result<Arc<NoteData>, ToolFailure> {
        self.live.load(file).map_err(|e| load_failure(&e))
    }

    pub fn absolute_of(&self, relative: &str) -> PathBuf {
        self.absolute(relative)
    }
}

pub fn load_failure(e: &LoadError) -> ToolFailure {
    match e {
        LoadError::TooLarge => {
            ToolFailure::new("INPUT_TOO_LARGE", "Note exceeds the 5 MiB read limit.")
        }
        LoadError::NotUtf8 => ToolFailure::new("INVALID_ENCODING", "The note is not valid UTF-8."),
        LoadError::Io(kind) => ToolFailure::from_io(&std::io::Error::from(*kind), "read the note"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_matches_obsidian_mcp_rules() {
        assert_eq!(normalize_path("A/B", true).unwrap(), "A/B.md");
        assert_eq!(normalize_path("A/B.MD", true).unwrap(), "A/B.MD");
        assert_eq!(normalize_path("img.png", false).unwrap(), "img.png");
        for (bad, msg) in [
            ("a\\b.md", "portable"),
            ("/abs.md", "portable"),
            ("C:/x.md", "portable"),
            ("//server/x", "portable"),
            ("../x.md", "dot segments"),
            ("a//b.md", "dot segments"),
            ("./a.md", "dot segments"),
            (".Obsidian/app.json", "'.obsidian' directory is reserved"),
        ] {
            let err = normalize_path(bad, false).unwrap_err();
            assert_eq!(err.code, "PATH_REJECTED");
            assert!(err.message.contains(msg), "{bad}: {}", err.message);
        }
    }
}
