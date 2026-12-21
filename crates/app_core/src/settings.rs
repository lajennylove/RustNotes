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
