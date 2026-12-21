//! Obsidian's Daily notes: settings from `.obsidian/daily-notes.json` (read
//! only) and where each day's note lives.

use crate::moment;
use jiff::civil::Date;
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DailySettings {
    /// Folder for new daily notes, without slashes at either end ("" is the
    /// vault root).
    pub folder: String,
    /// Moment.js format of the note's name; it may contain `/` for subfolders.
    pub format: String,
    /// Template note path (with `.md`), if set.
    pub template: Option<String>,
}

impl Default for DailySettings {
    fn default() -> Self {
        Self {
            folder: String::new(),
            format: "YYYY-MM-DD".into(),
            template: None,
        }
    }
}

impl DailySettings {
    pub fn parse(json: &str) -> Self {
        let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
        let text = |k: &str| {
            v[k].as_str()
                .map(|s| s.trim().trim_matches('/').to_string())
                .filter(|s| !s.is_empty())
        };
        Self {
            folder: text("folder").unwrap_or_default(),
            format: text("format").unwrap_or_else(|| "YYYY-MM-DD".into()),
            template: text("template").map(|t| {
                if t.to_ascii_lowercase().ends_with(".md") {
                    t
                } else {
                    format!("{t}.md")
                }
            }),
        }
    }

    /// The vault's settings; the defaults when the file is missing.
    pub fn load(vault_root: &Path) -> Self {
        std::fs::read_to_string(vault_root.join(".obsidian/daily-notes.json"))
            .map(|s| Self::parse(&s))
            .unwrap_or_default()
    }

    /// The vault path of the note for `date`.
    pub fn path_for(&self, date: Date) -> String {
        let name = moment::format(&self.format, date.at(0, 0, 0, 0));
        if self.folder.is_empty() {
            format!("{name}.md")
        } else {
            format!("{}/{name}.md", self.folder)
        }
    }

    /// The date of a daily note at `path`, if it is one.
    pub fn date_of(&self, path: &str) -> Option<Date> {
        let rest = if self.folder.is_empty() {
            path
        } else {
            path.strip_prefix(&self.folder)?.strip_prefix('/')?
        };
        let name = rest.strip_suffix(".md")?;
        moment::parse_date(&self.format, name)
    }

    /// The nearest daily note before (or after, `forward`) `date` among
    /// `paths`.
    pub fn adjacent<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a str>,
        date: Date,
        forward: bool,
    ) -> Option<&'a str> {
        paths
            .into_iter()
            .filter_map(|p| self.date_of(p).map(|d| (d, p)))
            .filter(|(d, _)| if forward { *d > date } else { *d < date })
            .min_by_key(|(d, _)| (*d - date).get_days().abs())
            .map(|(_, p)| p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn settings_and_paths() {
        let s = DailySettings::parse(
            r#"{"folder":"/Journal/","format":"YYYY/MM/YYYY-MM-DD","template":"Templates/Daily"}"#,
        );
        assert_eq!(s.folder, "Journal");
        assert_eq!(s.template.as_deref(), Some("Templates/Daily.md"));
        let d = date(2026, 12, 20);
        assert_eq!(s.path_for(d), "Journal/2026/12/2026-12-20.md");
        assert_eq!(s.date_of("Journal/2026/12/2026-12-20.md"), Some(d));
        assert_eq!(s.date_of("Other/2026-12-20.md"), None);

        let def = DailySettings::parse("{}");
        assert_eq!(def, DailySettings::default());
        assert_eq!(def.path_for(d), "2026-12-20.md");
    }

    #[test]
    fn previous_and_next() {
        let s = DailySettings::default();
        let paths = [
            "2026-12-01.md",
            "2026-12-18.md",
            "Notes.md",
            "2026-12-25.md",
        ];
        let today = date(2026, 12, 20);
        assert_eq!(s.adjacent(paths, today, false), Some("2026-12-18.md"));
        assert_eq!(s.adjacent(paths, today, true), Some("2026-12-25.md"));
        assert_eq!(s.adjacent(paths, date(2026, 12, 1), false), None);
    }
}
