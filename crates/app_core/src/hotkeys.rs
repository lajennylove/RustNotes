//! Hotkeys: defaults from [`crate::commands`], overridden by the vault's
//! `.obsidian/hotkeys.json`, the same file Obsidian uses, so both apps share
//! the user's hotkeys.
//!
//! `hotkeys.json` maps a command id to a list of `{"modifiers": [...],
//! "key": "..."}`; an empty list removes the default hotkey. `Mod` is Ctrl
//! on Windows and Linux and Cmd on macOS, so one file works everywhere;
//! [`Hotkey::from_press`] records keys that way. [`write_override`] edits
//! the file for the hotkeys editor: only the changed command's entry.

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
            " " => "Space".to_string(),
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

    /// A hotkey from a key press, portable across platforms: the
    /// platform's main modifier (Ctrl, or Cmd on macOS) becomes `Mod`.
    /// `None` for a lone modifier key.
    pub fn from_press(press: &KeyPress, mac: bool) -> Option<Hotkey> {
        if is_modifier_key(&press.key) || press.key.is_empty() {
            return None;
        }
        let (mod_key, ctrl, meta) = if mac {
            (press.meta, press.ctrl, false)
        } else {
            (press.ctrl, false, press.meta)
        };
        Some(Hotkey {
            mod_key,
            ctrl,
            meta,
            alt: press.alt,
            shift: press.shift,
            key: press.key.to_lowercase(),
        })
    }

    /// The same key combination on `mac` (or not), after resolving `Mod`.
    pub fn same_keys(&self, other: &Hotkey, mac: bool) -> bool {
        self.resolve(mac) == other.resolve(mac)
            && self.alt == other.alt
            && self.shift == other.shift
            && self.key == other.key
    }

    /// Obsidian's JSON form: `{"modifiers": ["Mod", "Shift"], "key": "K"}`.
    pub fn to_json(&self) -> serde_json::Value {
        let mut mods = Vec::new();
        for (on, name) in [
            (self.mod_key, "Mod"),
            (self.ctrl, "Ctrl"),
            (self.meta, "Meta"),
            (self.alt, "Alt"),
            (self.shift, "Shift"),
        ] {
            if on {
                mods.push(name);
            }
        }
        serde_json::json!({ "modifiers": mods, "key": obsidian_key(&self.key) })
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

/// Key names of modifier keys on their own (not a hotkey).
fn is_modifier_key(key: &str) -> bool {
    matches!(
        key,
        "control"
            | "ctrl"
            | "shift"
            | "alt"
            | "meta"
            | "platform"
            | "cmd"
            | "command"
            | "super"
            | "win"
            | "function"
            | "fn"
            | "capslock"
            | "os"
    )
}

/// A normalised key name as Obsidian writes it (the browser's
/// `KeyboardEvent.key`): `S`, `ArrowLeft`, `PageUp`, `F5`, `Tab`, ` `.
pub fn obsidian_key(key: &str) -> String {
    match key {
        "space" => " ".into(),
        "arrowleft" => "ArrowLeft".into(),
        "arrowright" => "ArrowRight".into(),
        "arrowup" => "ArrowUp".into(),
        "arrowdown" => "ArrowDown".into(),
        "pageup" => "PageUp".into(),
        "pagedown" => "PageDown".into(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => {
            let mut c = k.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
    }
}

/// Rewrites `hotkeys.json` (`text`, or none yet) with `command`'s hotkeys
/// set to `keys`, or removed when `keys` is `None` (back to the default).
/// Other entries, unknown ones included, keep their order; the result is
/// written as Obsidian does (`JSON.stringify(data, null, 2)`).
pub fn write_override(text: Option<&str>, command: &str, keys: Option<&[Hotkey]>) -> String {
    let mut map = text
        .and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok())
        .and_then(|v| match v {
            serde_json::Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();
    match keys {
        Some(keys) => {
            let list = keys.iter().map(Hotkey::to_json).collect();
            map.insert(command.to_string(), serde_json::Value::Array(list));
        }
        None => {
            map.shift_remove(command);
        }
    }
    serde_json::to_string_pretty(&serde_json::Value::Object(map)).unwrap_or_default()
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

    /// Whether `command`'s hotkeys differ from its defaults.
    pub fn is_custom(&self, command: &str) -> bool {
        COMMANDS
            .iter()
            .find(|c| c.id == command)
            .is_some_and(|c| c.default_hotkeys() != self.hotkeys(command))
    }

    /// Other commands bound to the same keys as `hotkey`.
    pub fn conflicts(&self, hotkey: &Hotkey, except: &str) -> Vec<&'static str> {
        COMMANDS
            .iter()
            .map(|c| c.id)
            .filter(|id| *id != except)
            .filter(|id| {
                self.hotkeys(id)
                    .iter()
                    .any(|h| h.same_keys(hotkey, self.mac))
            })
            .collect()
    }

    pub fn is_mac(&self) -> bool {
        self.mac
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

    #[test]
    fn recorded_keys_are_portable_and_written_like_obsidian() {
        let ctrl_s = Hotkey::from_press(&press(true, false, false, "s"), false).unwrap();
        let cmd_s = Hotkey::from_press(&press(false, true, false, "s"), true).unwrap();
        assert_eq!(ctrl_s, cmd_s, "Ctrl+S on Windows is Cmd+S on macOS");
        assert_eq!(
            ctrl_s.to_json(),
            serde_json::json!({"modifiers": ["Mod"], "key": "S"})
        );
        assert!(Hotkey::from_press(&press(true, false, false, "control"), false).is_none());
        let left = Hotkey::from_press(&press(true, false, true, "arrowleft"), false).unwrap();
        assert_eq!(left.to_json()["key"], "ArrowLeft");

        let before = "{\n  \"zz:unknown\": [],\n  \"switcher:open\": []\n}";
        let out = write_override(
            Some(before),
            "editor:save-file",
            Some(std::slice::from_ref(&ctrl_s)),
        );
        assert_eq!(
            out,
            "{\n  \"zz:unknown\": [],\n  \"switcher:open\": [],\n  \"editor:save-file\": [\n    {\n      \"modifiers\": [\n        \"Mod\"\n      ],\n      \"key\": \"S\"\n    }\n  ]\n}"
        );
        let reset = write_override(Some(&out), "switcher:open", None);
        assert!(!reset.contains("switcher:open") && reset.contains("zz:unknown"));

        let (k, _) = Keymap::new(Some(&out), false);
        assert!(k.is_custom("switcher:open"));
        assert!(!k.is_custom("editor:save-file"), "same as the default");
        let ctrl_o = Hotkey::new(&["Mod"], "O");
        assert_eq!(k.conflicts(&ctrl_o, "x"), Vec::<&str>::new());
        let (d, _) = Keymap::new(None, false);
        assert_eq!(d.conflicts(&ctrl_o, "x"), vec!["switcher:open"]);
    }
}
