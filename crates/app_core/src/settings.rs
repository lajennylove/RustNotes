//! App-wide settings (theme, the vault list in `vaults`), kept in
//! `settings.json` in the OS state folder (`session::default_state_dir`),
//! never inside a vault. Keys this version does not know are kept.

use serde_json::{Map, Value};
use std::io::Write as _;
use std::path::{Path, PathBuf};

pub const FILE: &str = "settings.json";

/// Chrome's zoom steps (Mod+= and Mod+- move between them, Mod+0 resets).
pub const ZOOM_LEVELS: [f32; 13] = [
    0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0,
];

/// The zoom level closest to `zoom`.
pub fn nearest_zoom(zoom: f32) -> f32 {
    ZOOM_LEVELS
        .iter()
        .copied()
        .min_by(|a, b| (a - zoom).abs().total_cmp(&(b - zoom).abs()))
        .unwrap_or(1.0)
}

/// The next zoom level in (`larger`) or out from `zoom`; stays at the ends.
pub fn zoom_step(zoom: f32, larger: bool) -> f32 {
    let i = ZOOM_LEVELS
        .iter()
        .position(|z| *z == nearest_zoom(zoom))
        .unwrap_or(5);
    let i = if larger {
        (i + 1).min(ZOOM_LEVELS.len() - 1)
    } else {
        i.saturating_sub(1)
    };
    ZOOM_LEVELS[i]
}

pub fn settings_file(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    data: Map<String, Value>,
}

impl Settings {
    /// Parses settings; anything that is not a JSON object starts empty. A
    /// byte-order mark (Windows editors add one) is skipped.
    pub fn parse(text: &str) -> Settings {
        match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
            Ok(Value::Object(data)) => Settings { data },
            _ => Settings::default(),
        }
    }

    /// Reads the file; a missing or unreadable file gives empty settings.
    pub fn load(file: &Path) -> Settings {
        std::fs::read_to_string(file)
            .map(|t| Settings::parse(&t))
            .unwrap_or_default()
    }

    pub(crate) fn data(&self) -> &Map<String, Value> {
        &self.data
    }

    pub(crate) fn data_mut(&mut self) -> &mut Map<String, Value> {
        &mut self.data
    }

    /// The chosen theme's name; `None` follows the system appearance.
    pub fn theme(&self) -> Option<&str> {
        self.data.get("theme").and_then(Value::as_str)
    }

    pub fn set_theme(&mut self, name: Option<&str>) {
        match name {
            Some(n) => self.data.insert("theme".into(), Value::String(n.into())),
            None => self.data.remove("theme"),
        };
    }

    /// The interface zoom (`"zoom"`, 1.0 when unset), one of [`ZOOM_LEVELS`].
    pub fn zoom(&self) -> f32 {
        self.data
            .get("zoom")
            .and_then(Value::as_f64)
            .map(|z| nearest_zoom(z as f32))
            .unwrap_or(1.0)
    }

    /// Saves a zoom level; 100 % removes the key.
    pub fn set_zoom(&mut self, zoom: f32) {
        let zoom = nearest_zoom(zoom);
        if zoom == 1.0 {
            self.data.remove("zoom");
        } else if let Some(n) = serde_json::Number::from_f64(f64::from(zoom)) {
            self.data.insert("zoom".into(), Value::Number(n));
        }
    }

    /// Whether to look for new versions (`"updates": "off"` turns it off).
    pub fn updates_enabled(&self) -> bool {
        self.data.get("updates").and_then(Value::as_str) != Some("off")
    }

    pub fn set_updates_enabled(&mut self, on: bool) {
        self.data.insert(
            "updates".into(),
            Value::String(if on { "check" } else { "off" }.into()),
        );
    }

    /// Whether the reading view shows a note's properties (tags included)
    /// above the text (`"readingProperties": "hidden"` hides them).
    pub fn show_properties(&self) -> bool {
        self.data.get("readingProperties").and_then(Value::as_str) != Some("hidden")
    }

    /// Whether exported PDFs use A4 pages (`"pdfPaper": "a4"`) rather than
    /// US Letter.
    pub fn pdf_a4(&self) -> bool {
        self.data
            .get("pdfPaper")
            .and_then(Value::as_str)
            .is_some_and(|p| p.eq_ignore_ascii_case("a4"))
    }

    pub fn set_show_properties(&mut self, show: bool) {
        self.data.insert(
            "readingProperties".into(),
            Value::String(if show { "shown" } else { "hidden" }.into()),
        );
    }

    /// When updates were last looked for, in Unix milliseconds.
    pub fn last_update_check(&self) -> Option<i64> {
        self.data.get("lastUpdateCheck").and_then(Value::as_i64)
    }

    pub fn set_last_update_check(&mut self, ms: i64) {
        self.data.insert("lastUpdateCheck".into(), Value::from(ms));
    }

    /// Whether to ask about sending crash reports (`"crashReports":
    /// "never"` stops asking).
    pub fn ask_about_crashes(&self) -> bool {
        self.data.get("crashReports").and_then(Value::as_str) != Some("never")
    }

    pub fn set_never_ask_about_crashes(&mut self) {
        self.data
            .insert("crashReports".into(), Value::String("never".into()));
    }

    /// Ids of installed plugins that are turned off (`"disabledPlugins"`).
    pub fn disabled_plugins(&self) -> Vec<String> {
        self.data
            .get("disabledPlugins")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn set_plugin_enabled(&mut self, id: &str, enabled: bool) {
        let mut ids = self.disabled_plugins();
        ids.retain(|x| x != id);
        if !enabled {
            ids.push(id.to_string());
        }
        if ids.is_empty() {
            self.data.remove("disabledPlugins");
        } else {
            let list = ids.into_iter().map(Value::String).collect();
            self.data
                .insert("disabledPlugins".into(), Value::Array(list));
        }
    }

    pub fn to_json(&self) -> String {
        let mut s = serde_json::to_string_pretty(&self.data).unwrap_or_else(|_| "{}".into());
        s.push('\n');
        s
    }

    /// Writes the file atomically (temporary file, then rename).
    pub fn save(&self, file: &Path) -> std::io::Result<()> {
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = file.with_extension("json.tmp");
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(self.to_json().as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, file)
    }

    /// Rereads the file, applies `change` and writes it back, so other
    /// windows' changes to other keys survive.
    pub fn update(file: &Path, change: impl FnOnce(&mut Settings)) -> std::io::Result<Settings> {
        let mut settings = Settings::load(file);
        change(&mut settings);
        settings.save(file)?;
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn properties_shown_by_default() {
        let mut s = Settings::parse("{}");
        assert!(s.show_properties());
        s.set_show_properties(false);
        assert!(!Settings::parse(&s.to_json()).show_properties());
        s.set_show_properties(true);
        assert!(s.show_properties());
        let bom = Settings::parse("\u{feff}{\"readingProperties\":\"hidden\"}");
        assert!(!bom.show_properties());
    }

    #[test]
    fn turns_plugins_off_and_on() {
        let mut s = Settings::parse(r#"{"theme":"x"}"#);
        assert!(s.disabled_plugins().is_empty());
        s.set_plugin_enabled("cover-image", false);
        s.set_plugin_enabled("other", false);
        s.set_plugin_enabled("other", false);
        assert_eq!(s.disabled_plugins(), ["cover-image", "other"]);
        s.set_plugin_enabled("cover-image", true);
        s.set_plugin_enabled("other", true);
        assert!(s.disabled_plugins().is_empty());
        assert_eq!(s.to_json(), "{\n  \"theme\": \"x\"\n}\n");
    }

    #[test]
    fn theme_round_trips_and_unknown_keys_survive() {
        let mut s = Settings::parse(r#"{"future": [1, 2], "theme": "Default Dark"}"#);
        assert_eq!(s.theme(), Some("Default Dark"));
        s.set_theme(Some("Catppuccin Mocha"));
        let again = Settings::parse(&s.to_json());
        assert_eq!(again.theme(), Some("Catppuccin Mocha"));
        assert!(again.to_json().contains("\"future\""));
        s.set_theme(None);
        assert_eq!(Settings::parse(&s.to_json()).theme(), None);
        assert_eq!(Settings::parse("not json").theme(), None);
    }

    #[test]
    fn update_rereads_the_file() {
        let dir = std::env::temp_dir().join(format!("rn-settings-{}", std::process::id()));
        let file = settings_file(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&file, r#"{"other": true}"#).unwrap();
        Settings::update(&file, |s| s.set_theme(Some("Catppuccin Latte"))).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("\"other\": true") && text.contains("Catppuccin Latte"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn zoom_levels() {
        assert_eq!(zoom_step(1.0, true), 1.1);
        assert_eq!(zoom_step(1.0, false), 0.9);
        assert_eq!(zoom_step(3.0, true), 3.0);
        assert_eq!(zoom_step(0.5, false), 0.5);
        assert_eq!(nearest_zoom(1.3), 1.25);
        let mut s = Settings::parse("{\"theme\": \"x\"}");
        assert_eq!(s.zoom(), 1.0);
        s.set_zoom(1.25);
        assert_eq!(Settings::parse(&s.to_json()).zoom(), 1.25);
        s.set_zoom(1.0);
        assert!(!s.to_json().contains("zoom"));
    }
}
