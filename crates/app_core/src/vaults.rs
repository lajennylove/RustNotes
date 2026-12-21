//! The list of known vaults (kept in the app-wide `settings.json` under
//! `vaults`, never inside a vault) and the file operations of the vault
//! manager: create a vault, rename its folder, and read the vaults Obsidian
//! knows (its `obsidian.json`, read only).
//!
//! Removing a vault from the list never touches its files.

use crate::settings::Settings;
use serde_json::{Map, Value, json};
use std::io;
use std::path::{Path, PathBuf};

/// One known vault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    /// When it was last opened, in milliseconds since the Unix epoch.
    pub opened: Option<u64>,
}

impl Entry {
    /// The vault's name: its folder name.
    pub fn name(&self) -> String {
        name(&self.path)
    }
}

pub fn name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Whether two paths name the same vault (case-insensitive on Windows and
/// macOS, whose usual file systems are; trailing separators ignored).
pub fn same(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy();
        let s = s.trim_end_matches(['/', '\\']);
        if cfg!(any(windows, target_os = "macos")) {
            s.to_lowercase().replace('\\', "/")
        } else {
            s.to_string()
        }
    };
    norm(a) == norm(b)
}

/// The absolute form of a path as the list keeps it: no `\\?\` prefix and
/// no symlink resolution, so network paths stay as the user typed them.
pub fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether a folder looks like an Obsidian vault (has `.obsidian/`).
pub fn is_vault(path: &Path) -> bool {
    path.join(".obsidian").is_dir()
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Settings {
    fn vault_items(&self) -> &[Value] {
        self.data()
            .get("vaults")
            .and_then(Value::as_array)
            .map_or(&[], Vec::as_slice)
    }

    fn vault_items_mut(&mut self) -> &mut Vec<Value> {
        let data = self.data_mut();
        if !data.get("vaults").is_some_and(Value::is_array) {
            data.insert("vaults".into(), Value::Array(Vec::new()));
        }
        data.get_mut("vaults")
            .and_then(Value::as_array_mut)
            .expect("just made an array")
    }

    /// The known vaults, most recently opened first, then never-opened ones
    /// in the order they were added.
    pub fn vaults(&self) -> Vec<Entry> {
        let mut list: Vec<Entry> = self
            .vault_items()
            .iter()
            .filter_map(|v| {
                Some(Entry {
                    path: PathBuf::from(v.get("path")?.as_str()?),
                    opened: v.get("opened").and_then(Value::as_u64),
                })
            })
            .collect();
        // Stable: never-opened ones keep their order.
        list.sort_by_key(|e| std::cmp::Reverse(e.opened));
        list
    }

    /// The vault opened most recently.
    pub fn last_vault(&self) -> Option<PathBuf> {
        self.vaults()
            .into_iter()
            .find(|e| e.opened.is_some())
            .map(|e| e.path)
    }

    fn position(&self, path: &Path) -> Option<usize> {
        self.vault_items().iter().position(|v| {
            v.get("path")
                .and_then(Value::as_str)
                .is_some_and(|p| same(Path::new(p), path))
        })
    }

    /// Adds a vault unless it is listed already. True when it was added.
    pub fn add_vault(&mut self, path: &Path) -> bool {
        if self.position(path).is_some() {
            return false;
        }
        let item = json!({ "path": path.to_string_lossy() });
        self.vault_items_mut().push(item);
        true
    }

    /// Records that a vault was opened now, adding it if needed.
    pub fn touch_vault(&mut self, path: &Path, now_ms: u64) {
        self.add_vault(path);
        let i = self.position(path).expect("just added");
        if let Some(item) = self.vault_items_mut()[i].as_object_mut() {
            item.insert("opened".into(), json!(now_ms));
        }
    }

    /// Takes a vault off the list; its files are not touched. True when it
    /// was listed.
    pub fn remove_vault(&mut self, path: &Path) -> bool {
        match self.position(path) {
            Some(i) => {
                self.vault_items_mut().remove(i);
                true
            }
            None => false,
        }
    }

    /// Points a listed vault at its new folder after a rename.
    pub fn rename_vault(&mut self, from: &Path, to: &Path) {
        if let Some(i) = self.position(from)
            && let Some(item) = self.vault_items_mut()[i].as_object_mut()
        {
            item.insert("path".into(), json!(to.to_string_lossy()));
        }
    }
}

/// Checks a vault (folder) name: not empty, no path separators or
/// characters Windows refuses, no leading dot (hidden), no trailing dot or
/// space, not a reserved device name.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("Enter a name.".into());
    }
    if name != name.trim() {
        return Err("A name cannot start or end with a space.".into());
    }
    if let Some(c) = name.chars().find(|c| {
        matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') || c.is_control()
    }) {
        return Err(format!("A name cannot contain {c:?}."));
    }
    if name.starts_with('.') {
        return Err("A name cannot start with a dot.".into());
    }
    if name.ends_with('.') {
        return Err("A name cannot end with a dot.".into());
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        return Err(format!("{name} is a reserved name on Windows."));
    }
    Ok(())
}

/// Creates a new, empty vault `name` inside `parent`: the folder and its
/// `.obsidian/` folder (empty; Obsidian fills it on first open).
pub fn create(parent: &Path, name: &str) -> Result<PathBuf, String> {
    check_name(name)?;
    if !parent.is_dir() {
        return Err(format!("{} is not a folder.", parent.display()));
    }
    let path = parent.join(name);
    if path.exists() {
        return Err(format!("{} already exists.", path.display()));
    }
    std::fs::create_dir(&path).map_err(|e| format!("Cannot create {}: {e}", path.display()))?;
    std::fs::create_dir(path.join(".obsidian"))
        .map_err(|e| format!("Cannot create {}: {e}", path.join(".obsidian").display()))?;
    Ok(path)
}

/// Renames a vault's folder within its parent folder.
pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    check_name(new_name)?;
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent folder.", path.display()))?;
    let to = parent.join(new_name);
    if same(&to, path) && to.file_name() == path.file_name() {
        return Ok(to);
    }
    // A change of case only is a rename of the same folder on Windows.
    if to.exists() && !same(&to, path) {
        return Err(format!("{} already exists.", to.display()));
    }
    std::fs::rename(path, &to).map_err(|e| match e.kind() {
        io::ErrorKind::PermissionDenied => format!(
            "Cannot rename {}: it is in use (close programs that have files open in it).",
            path.display()
        ),
        _ => format!("Cannot rename {}: {e}", path.display()),
    })?;
    Ok(to)
}

/// Obsidian's own settings file, which lists the vaults it knows:
/// `%APPDATA%\obsidian`, `~/Library/Application Support/obsidian` or
/// `$XDG_CONFIG_HOME/obsidian` (`~/.config/obsidian`).
pub fn obsidian_config_file() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(windows) {
        env("APPDATA")?.join("obsidian")
    } else if cfg!(target_os = "macos") {
        env("HOME")?.join("Library/Application Support/obsidian")
    } else {
        env("XDG_CONFIG_HOME")
            .or_else(|| env("HOME").map(|h| h.join(".config")))?
            .join("obsidian")
    };
    Some(dir.join("obsidian.json"))
}

/// The vault paths in Obsidian's `obsidian.json` text, most recently
/// opened first.
pub fn parse_obsidian_vaults(text: &str) -> Vec<PathBuf> {
    let Ok(Value::Object(root)) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let Some(Value::Object(vaults)) = root.get("vaults") else {
        return Vec::new();
    };
    let mut list: Vec<(u64, PathBuf)> = vaults
        .values()
        .filter_map(Value::as_object)
        .filter_map(|v: &Map<String, Value>| {
            let path = v.get("path")?.as_str()?;
            Some((
                v.get("ts").and_then(Value::as_u64).unwrap_or(0),
                PathBuf::from(path),
            ))
        })
        .collect();
    list.sort_by_key(|a| std::cmp::Reverse(a.0));
    list.into_iter().map(|(_, p)| p).collect()
}

/// The vaults Obsidian knows, read from its settings (never written).
pub fn obsidian_vaults() -> Vec<PathBuf> {
    obsidian_config_file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .map(|t| parse_obsidian_vaults(&t))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_keeps_order_and_unknown_keys() {
        let mut s = Settings::parse(
            r#"{"theme": "x", "vaults": [{"path": "C:/a", "pinned": true}, {"path": "C:/b"}]}"#,
        );
        assert!(!s.add_vault(Path::new("C:/a/")));
        assert!(s.add_vault(Path::new("C:/c")));
        let names: Vec<_> = s.vaults().iter().map(Entry::name).collect();
        assert_eq!(names, ["a", "b", "c"]);
        s.touch_vault(Path::new("C:/b"), 10);
        s.touch_vault(Path::new("C:/c"), 20);
        let names: Vec<_> = s.vaults().iter().map(Entry::name).collect();
        assert_eq!(names, ["c", "b", "a"]);
        assert_eq!(s.last_vault(), Some(PathBuf::from("C:/c")));
        s.rename_vault(Path::new("C:/a"), Path::new("C:/z"));
        assert!(s.remove_vault(Path::new("C:/b")));
        assert!(!s.remove_vault(Path::new("C:/b")));
        let again = Settings::parse(&s.to_json());
        let names: Vec<_> = again.vaults().iter().map(Entry::name).collect();
        assert_eq!(names, ["c", "z"]);
        assert!(again.to_json().contains("\"pinned\": true"));
        assert_eq!(again.theme(), Some("x"));
    }

    #[test]
    fn names_are_checked() {
        assert!(check_name("Notes 2024").is_ok());
        for bad in [
            "", " x", "x ", "a/b", "a\\b", "a:b", ".hidden", "end.", "CON", "com1.txt",
        ] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(check_name("Console").is_ok());
    }

    #[test]
    fn create_and_rename() {
        let dir = std::env::temp_dir().join(format!("rn-vaults-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let v = create(&dir, "Work").unwrap();
        assert!(is_vault(&v));
        assert!(create(&dir, "Work").is_err());
        create(&dir, "Taken").unwrap();
        assert!(rename(&v, "Taken").is_err());
        let r = rename(&v, "Projects").unwrap();
        assert!(is_vault(&r) && !v.exists());
        let r = rename(&r, "projects").unwrap();
        assert!(is_vault(&r));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn reads_obsidian_list() {
        let text = r#"{"vaults": {
            "a1": {"path": "C:\\Old", "ts": 1},
            "b2": {"path": "\\\\server\\share\\kb", "ts": 5, "open": true},
            "c3": {"nopath": 1}
        }, "frame": "hidden"}"#;
        assert_eq!(
            parse_obsidian_vaults(text),
            [
                PathBuf::from("\\\\server\\share\\kb"),
                PathBuf::from("C:\\Old")
            ]
        );
        assert!(parse_obsidian_vaults("[]").is_empty());
    }
}
