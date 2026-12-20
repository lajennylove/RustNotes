//! Path rules and file reads, matching obsidian-mcp's `VaultFs`.

use crate::error::ToolFailure;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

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

impl VaultFs {
    pub fn state_root(&self) -> PathBuf {
        self.root.join(INTERNAL_DIRECTORY)
    }

    /// Validates a portable vault-relative path. With `markdown`, `.md` is added
    /// when missing.
    pub fn normalize(&self, input: &str, markdown: bool) -> Result<String, ToolFailure> {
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

    /// Markdown notes under `scope` (whole vault when empty), sorted like
    /// JavaScript's `localeCompare` for typical names. Hidden entries and
    /// symlinks are skipped.
    pub fn list_markdown(&self, scope: &str) -> Result<Vec<Entry>, ToolFailure> {
        let start = if scope.is_empty() {
            self.root.clone()
        } else {
            self.resolve_existing(scope, false)?.absolute
        };
        let mut out = Vec::new();
        self.walk(&start, &mut out)
            .map_err(|e| ToolFailure::from_io(&e, "list notes"))?;
        out.sort_by(|a: &Entry, b: &Entry| {
            a.relative
                .to_lowercase()
                .cmp(&b.relative.to_lowercase())
                .then_with(|| a.relative.cmp(&b.relative))
        });
        Ok(out)
    }

    fn walk(&self, dir: &Path, out: &mut Vec<Entry>) -> std::io::Result<()> {
        for item in std::fs::read_dir(dir)? {
            let item = item?;
            let name = item.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            let ft = item.file_type()?;
            if ft.is_symlink() {
                continue;
            }
            let path = item.path();
            if ft.is_dir() {
                self.walk(&path, out)?;
            } else if ft.is_file() && name.to_lowercase().ends_with(".md") {
                let rel = path
                    .strip_prefix(&self.root)
                    .unwrap_or(&path)
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push(Entry {
                    relative: rel,
                    absolute: path,
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_matches_obsidian_mcp_rules() {
        let fs = VaultFs {
            id: "v".into(),
            root: PathBuf::from("."),
        };
        assert_eq!(fs.normalize("A/B", true).unwrap(), "A/B.md");
        assert_eq!(fs.normalize("A/B.MD", true).unwrap(), "A/B.MD");
        assert_eq!(fs.normalize("img.png", false).unwrap(), "img.png");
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
            let err = fs.normalize(bad, false).unwrap_err();
            assert_eq!(err.code, "PATH_REJECTED");
            assert!(err.message.contains(msg), "{bad}: {}", err.message);
        }
    }
}
