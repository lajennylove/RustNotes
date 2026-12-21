//! Obsidian's Unique note creator: settings from `.obsidian/zk-prefixer.json`
//! (read only) and the new note's path.

use crate::moment;
use jiff::civil::DateTime;
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniqueSettings {
    /// Folder for new notes ("" is the vault root).
    pub folder: String,
    /// Moment.js format of the name.
    pub format: String,
    /// Template note path (with `.md`), if set.
    pub template: Option<String>,
}

impl Default for UniqueSettings {
    fn default() -> Self {
        Self {
            folder: String::new(),
            format: "YYYYMMDDHHmm".into(),
            template: None,
        }
    }
}

impl UniqueSettings {
    pub fn parse(json: &str) -> Self {
        let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
        let text = |k: &str| {
            v[k].as_str()
                .map(|s| s.trim().trim_matches('/').to_string())
                .filter(|s| !s.is_empty())
        };
        Self {
            folder: text("folder").unwrap_or_default(),
            format: text("format").unwrap_or_else(|| "YYYYMMDDHHmm".into()),
            template: text("template").map(|t| {
                if t.to_ascii_lowercase().ends_with(".md") {
                    t
                } else {
                    format!("{t}.md")
                }
            }),
        }
    }

    pub fn load(vault_root: &Path) -> Self {
        std::fs::read_to_string(vault_root.join(".obsidian/zk-prefixer.json"))
            .map(|s| Self::parse(&s))
            .unwrap_or_default()
    }

    /// The path of a new note made at `now`; `exists` says which paths are
    /// taken (a taken name gets ` 1`, ` 2`… like Obsidian's untitled notes).
    pub fn path_for(&self, now: DateTime, exists: &dyn Fn(&str) -> bool) -> String {
        let name = moment::format(&self.format, now);
        let join = |n: &str| {
            if self.folder.is_empty() {
                format!("{n}.md")
            } else {
                format!("{}/{n}.md", self.folder)
            }
        };
        let mut path = join(&name);
        let mut k = 1;
        while exists(&path) {
            path = join(&format!("{name} {k}"));
            k += 1;
        }
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_paths() {
        let s = UniqueSettings::parse(
            r#"{"folder":"/Inbox/","format":"YYYY-MM-DD HHmm","template":"T/zk"}"#,
        );
        assert_eq!(s.folder, "Inbox");
        assert_eq!(s.template.as_deref(), Some("T/zk.md"));
        let now = jiff::civil::date(2024, 3, 9).at(14, 5, 0, 0);
        assert_eq!(s.path_for(now, &|_| false), "Inbox/2024-03-09 1405.md");
        assert_eq!(
            s.path_for(now, &|p| p == "Inbox/2024-03-09 1405.md"),
            "Inbox/2024-03-09 1405 1.md"
        );
        let d = UniqueSettings::parse("not json");
        assert_eq!(d.path_for(now, &|_| false), "202403091405.md");
    }
}
