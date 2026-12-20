//! Hotkeys: defaults from [`crate::commands`], overridden by the vault's
//! `.obsidian/hotkeys.json` (read only; RustNotes never rewrites it).
//!
//! `hotkeys.json` maps a command id to a list of `{"modifiers": [...],
//! "key": "..."}`; an empty list removes the default hotkey.

use crate::commands::COMMANDS;
use std::collections::HashMap;

/// A key combination, platform-neutral: `Mod` is resolved when matching.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Hotkey {
    pub mod_key: bool,
    pub ctrl: bool,
    pub meta: bool,
    pub alt: bool,
    pub shift: bool,
    /// Key name, normalised: single characters lowercase, names like
    /// `arrowleft`, `tab`, `enter`, `f5` lowercase too.
    pub key: String,
}

impl Hotkey {
    pub fn new(modifiers: &[&str], key: &str) -> Self {
        let has = |m: &str| modifiers.iter().any(|x| x.eq_ignore_ascii_case(m));
        Hotkey {
            mod_key: has("Mod"),
            ctrl: has("Ctrl"),
            meta: has("Meta"),
            alt: has("Alt"),
            shift: has("Shift"),
            key: key.to_lowercase(),
        }
    }

    /// Text for menus, e.g. `Ctrl+Shift+F` (or `⌘⇧F`-style names on macOS
    /// are left to the UI).
    pub fn label(&self, mac: bool) -> String {
        let mut parts = Vec::new();
        let (ctrl, meta) = self.resolve(mac);
        if ctrl {
            parts.push("Ctrl".to_string());
        }
        if meta {
            parts.push(if mac { "Cmd" } else { "Win" }.to_string());
        }
        if self.alt {
            parts.push(if mac { "Option" } else { "Alt" }.to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        let key = match self.key.as_str() {
            "arrowleft" => "←".to_string(),
            "arrowright" => "→".to_string(),
            "arrowup" => "↑".to_string(),
            "arrowdown" => "↓".to_string(),
            k if k.chars().count() == 1 => k.to_uppercase(),
            k => {
                let mut c = k.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or_default()
            }
        };
        parts.push(key);
        parts.join("+")
    }

    /// `(ctrl, meta)` with `Mod` resolved for the platform.
    fn resolve(&self, mac: bool) -> (bool, bool) {
        if mac {
            (self.ctrl, self.meta || self.mod_key)
        } else {
            (self.ctrl || self.mod_key, self.meta)
        }
    }
}

/// A key press as reported by the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPress {
    pub ctrl: bool,
    pub meta: bool,
    pub alt: bool,
    pub shift: bool,
    /// Same normalisation as [`Hotkey::key`].
    pub key: String,
}

#[derive(Debug, Clone)]
pub struct Keymap {
    mac: bool,
    bindings: HashMap<&'static str, Vec<Hotkey>>,
}

impl Keymap {
    /// Defaults, then the overrides in a `hotkeys.json` text (if any). A
    /// malformed file is ignored as a whole and reported.
    pub fn new(hotkeys_json: Option<&str>, mac: bool) -> (Self, Option<String>) {
        let mut bindings: HashMap<&'static str, Vec<Hotkey>> = COMMANDS
            .iter()
            .map(|c| (c.id, c.default_hotkeys()))
            .collect();
        let mut warning = None;
        if let Some(text) = hotkeys_json {
            match serde_json::from_str::<serde_json::Value>(text) {
                Ok(serde_json::Value::Object(map)) => {
                    for c in COMMANDS {
                        let Some(list) = map.get(c.id).and_then(|v| v.as_array()) else {
                            continue;
                        };
                        let keys = list
                            .iter()
                            .filter_map(|h| {
                                let key = h["key"].as_str()?;
                                let mods: Vec<&str> = h["modifiers"]
                                    .as_array()
                                    .map(|m| m.iter().filter_map(|x| x.as_str()).collect())
                                    .unwrap_or_default();
                                Some(Hotkey::new(&mods, key))
                            })
                            .collect();
                        bindings.insert(c.id, keys);
                    }
                }
                _ => warning = Some("hotkeys.json is not a JSON object; using defaults".into()),
            }
        }
        (Keymap { mac, bindings }, warning)
    }

    pub fn hotkeys(&self, command: &str) -> &[Hotkey] {
        self.bindings.get(command).map_or(&[], Vec::as_slice)
    }

    /// The command bound to a key press, if any.
    pub fn lookup(&self, press: &KeyPress) -> Option<&'static str> {
        COMMANDS.iter().map(|c| c.id).find(|id| {
            self.hotkeys(id).iter().any(|h| {
                let (ctrl, meta) = h.resolve(self.mac);
                ctrl == press.ctrl
                    && meta == press.meta
                    && h.alt == press.alt
                    && h.shift == press.shift
                    && h.key == press.key
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(ctrl: bool, meta: bool, shift: bool, key: &str) -> KeyPress {
        KeyPress {
            ctrl,
            meta,
            alt: false,
            shift,
            key: key.into(),
        }
    }

    #[test]
    fn defaults_and_mod_per_platform() {
        let (win, _) = Keymap::new(None, false);
        assert_eq!(
            win.lookup(&press(true, false, false, "o")),
            Some("switcher:open")
        );
        assert_eq!(win.lookup(&press(false, true, false, "o")), None);
        let (mac, _) = Keymap::new(None, true);
        assert_eq!(
            mac.lookup(&press(false, true, false, "o")),
            Some("switcher:open")
        );
        assert_eq!(
            win.lookup(&press(true, false, true, "tab")),
            Some("workspace:previous-tab")
        );
        assert_eq!(
            win.hotkeys("global-search:open")[0].label(false),
            "Ctrl+Shift+F"
        );
        assert_eq!(win.hotkeys("app:go-back")[0].label(false), "Ctrl+Alt+←");
    }

    #[test]
    fn hotkeys_json_overrides_and_removes() {
        let json = r#"{
            "switcher:open": [{"modifiers": ["Mod", "Shift"], "key": "K"}],
            "command-palette:open": [],
            "unknown:command": [{"modifiers": [], "key": "X"}]
        }"#;
        let (k, warning) = Keymap::new(Some(json), false);
        assert!(warning.is_none());
        assert_eq!(
            k.lookup(&press(true, false, true, "k")),
            Some("switcher:open")
        );
        assert_eq!(k.lookup(&press(true, false, false, "o")), None);
        assert_eq!(k.lookup(&press(true, false, false, "p")), None);
        assert_eq!(
            k.lookup(&press(true, false, false, "s")),
            Some("editor:save-file")
        );

        let (k, warning) = Keymap::new(Some("[1,2]"), false);
        assert!(warning.is_some());
        assert_eq!(
            k.lookup(&press(true, false, false, "o")),
            Some("switcher:open")
        );
    }
}
