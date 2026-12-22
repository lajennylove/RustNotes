//! App-wide settings (theme, the vault list in `vaults`), kept in
//! `settings.json` in the OS state folder (`session::default_state_dir`),
//! never inside a vault. Keys this version does not know are kept.

use serde_json::{Map, Value};
use std::io::Write as _;
use std::path::{Path, PathBuf};

pub const FILE: &str = "settings.json";

pub fn settings_file(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Settings {
    data: Map<String, Value>,
}

impl Settings {
    /// Parses settings; anything that is not a JSON object starts empty.
    pub fn parse(text: &str) -> Settings {
        match serde_json::from_str(text) {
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
}
