//! Obsidian's Templates: settings from `.obsidian/templates.json` (read
//! only) and filling in `{{title}}`, `{{date}}`, `{{time}}`,
//! `{{date:FORMAT}}` and `{{time:FORMAT}}`.

use crate::moment;
use jiff::civil::DateTime;
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateSettings {
    /// The templates folder, without slashes at either end; `None` when the
    /// setting is empty (Obsidian then has no templates to offer).
    pub folder: Option<String>,
    pub date_format: String,
    pub time_format: String,
}

impl Default for TemplateSettings {
    fn default() -> Self {
        Self {
            folder: None,
            date_format: "YYYY-MM-DD".into(),
            time_format: "HH:mm".into(),
        }
    }
}

impl TemplateSettings {
    pub fn parse(json: &str) -> Self {
        let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
        let text = |k: &str| {
            v[k].as_str()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        };
        let def = Self::default();
        Self {
            folder: text("folder")
                .map(|f| f.trim_matches('/').to_string())
                .filter(|f| !f.is_empty()),
            date_format: text("dateFormat").unwrap_or(def.date_format),
            time_format: text("timeFormat").unwrap_or(def.time_format),
        }
    }

    /// From `templates.json`; without a folder there, Templater's
    /// `templates_folder` (`.obsidian/plugins/templater-obsidian/data.json`).
    pub fn load(vault_root: &Path) -> Self {
        let mut s: Self = std::fs::read_to_string(vault_root.join(".obsidian/templates.json"))
            .map(|s| Self::parse(&s))
            .unwrap_or_default();
        if s.folder.is_none() {
            s.folder = std::fs::read_to_string(
                vault_root.join(".obsidian/plugins/templater-obsidian/data.json"),
            )
            .ok()
            .and_then(|j| templater_folder(&j));
        }
        s
    }

    /// The template notes among `paths` (Markdown files in the folder or
    /// below it).
    pub fn templates<'a>(&self, paths: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
        let Some(folder) = &self.folder else {
            return Vec::new();
        };
        let prefix = format!("{folder}/");
        paths
            .into_iter()
            .filter(|p| p.starts_with(&prefix) && p.to_ascii_lowercase().ends_with(".md"))
            .collect()
    }

    /// `template` with its variables filled in for a note titled `title`;
    /// `date` is the date and time to use (now, or a daily note's day).
    pub fn fill(&self, template: &str, title: &str, date: DateTime) -> String {
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(open) = rest.find("{{") {
            out.push_str(&rest[..open]);
            let after = &rest[open + 2..];
            let Some(close) = after.find("}}") else {
                out.push_str(&rest[open..]);
                return out;
            };
            let inner = &after[..close];
            let (name, fmt) = match inner.split_once(':') {
                Some((n, f)) => (n.trim(), Some(f)),
                None => (inner.trim(), None),
            };
            let value = match (name.to_ascii_lowercase().as_str(), fmt) {
                ("title", None) => Some(title.to_string()),
                ("date", f) => Some(moment::format(f.unwrap_or(&self.date_format), date)),
                ("time", f) => Some(moment::format(f.unwrap_or(&self.time_format), date)),
                _ => None,
            };
            match value {
                Some(v) => out.push_str(&v),
                // Unknown variables stay as written.
                None => out.push_str(&rest[open..open + 2 + close + 2]),
            }
            rest = &after[close + 2..];
        }
        out.push_str(rest);
        out
    }
}

/// Templater's template folder setting.
fn templater_folder(json: &str) -> Option<String> {
    let v: Value = serde_json::from_str(json).ok()?;
    let f = v["templates_folder"].as_str()?.trim().trim_matches('/');
    (!f.is_empty()).then(|| f.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn templater_folder_setting() {
        assert_eq!(
            super::templater_folder(r#"{"templates_folder": "/Meta/Templates/"}"#).as_deref(),
            Some("Meta/Templates")
        );
        assert_eq!(super::templater_folder(r#"{"templates_folder": ""}"#), None);
    }

    use super::*;
    use jiff::civil::date;

    #[test]
    fn variables_are_filled() {
        let s = TemplateSettings::parse(
            r#"{"folder":"Templates","dateFormat":"DD/MM/YYYY","timeFormat":""}"#,
        );
        assert_eq!(s.folder.as_deref(), Some("Templates"));
        assert_eq!(s.time_format, "HH:mm");
        let now = date(2026, 12, 20).at(14, 3, 0, 0);
        let out = s.fill(
            "# {{title}}\n{{date}} {{time}} {{date:dddd}} {{ Title }} {{other}} {{time:h a}} {{open",
            "My note",
            now,
        );
        assert_eq!(
            out,
            "# My note\n20/12/2026 14:03 Sunday My note {{other}} 2 pm {{open"
        );
    }

    #[test]
    fn templates_come_from_the_folder() {
        let s = TemplateSettings::parse(r#"{"folder":"/Templates/"}"#);
        let paths = [
            "Templates/Daily.md",
            "Templates/img.png",
            "Templatesish/x.md",
            "Notes.md",
        ];
        assert_eq!(s.templates(paths), ["Templates/Daily.md"]);
        assert!(TemplateSettings::default().templates(paths).is_empty());
    }
}
