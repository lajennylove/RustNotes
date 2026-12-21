//! Themes: gpui-component's two defaults plus the built-in Catppuccin set
//! (`assets/themes/catppuccin.json`) and RustNotes' own gray and rust-orange
//! pair (`assets/themes/rustnotes.json`). The choice is app-wide, kept in
//! `app_core::settings` (OS state folder); with none, Catppuccin Macchiato
//! (the closest to Obsidian's look); "Follow system appearance" is saved as
//! `system` and follows the system's light or dark appearance. Colours that the app draws itself
//! (links, callouts, canvas colours, diagrams) come from the active theme.
//! A vault's installed Obsidian themes (`.obsidian/themes/*/theme.css`) are
//! imported too, through their CSS variables (`app_core::csstheme`), when
//! its window opens; they are listed as "<Name> Light"/"<Name> Dark".

use super::{Overlay, Pick, Shell};
use app_core::settings::{self, Settings};
use gpui::{App, Context, Hsla, Rgba, SharedString, Window};
use gpui_component::{ActiveTheme as _, Theme, ThemeRegistry};
use std::path::PathBuf;
use std::sync::Mutex;

/// The reading view's highlight colour, as CSS, for `app_core::reading`.
static MARK: Mutex<String> = Mutex::new(String::new());

pub(super) fn mark_css() -> String {
    MARK.lock().unwrap().clone()
}

const CATPPUCCIN: &str = include_str!("../../assets/themes/catppuccin.json");
const RUSTNOTES: &str = include_str!("../../assets/themes/rustnotes.json");
/// The theme used until the user picks one.
pub(super) const DEFAULT_THEME: &str = "Catppuccin Macchiato";
/// The saved name of "Follow system appearance".
const SYSTEM: &str = "system";

fn settings_path() -> Option<PathBuf> {
    app_core::session::default_state_dir().map(|d| settings::settings_file(&d))
}

/// The theme in use: the saved choice, else the default (`None`: follow
/// the system).
pub(super) fn saved_theme() -> Option<String> {
    let saved = settings_path()
        .map(|f| Settings::load(&f))
        .and_then(|s| s.theme().map(str::to_string));
    match saved.as_deref() {
        None => Some(DEFAULT_THEME.to_string()),
        Some(SYSTEM) => None,
        Some(_) => saved,
    }
}

/// Registers the built-in themes and applies the saved choice.
pub fn init(cx: &mut App) {
    for set in [CATPPUCCIN, RUSTNOTES] {
        if let Err(e) = ThemeRegistry::global_mut(cx).load_themes_from_str(set) {
            eprintln!("built-in themes: {e}");
        }
    }
    apply(saved_theme().as_deref(), cx);
}

/// Applies a theme by name, or follows the system with `None` (or a name
/// that is not registered). Returns whether the named theme was found.
fn apply(name: Option<&str>, cx: &mut App) -> bool {
    let config = name.and_then(|n| ThemeRegistry::global(cx).themes().get(n).cloned());
    match &config {
        Some(c) => Theme::update(cx, |t| t.apply_config(c)),
        None => {
            let registry = ThemeRegistry::global(cx);
            let (light, dark) = (
                registry.default_light_theme().clone(),
                registry.default_dark_theme().clone(),
            );
            Theme::update(cx, |t| {
                t.light_theme = light;
                t.dark_theme = dark;
            });
            Theme::sync_system_appearance(None, cx);
        }
    }
    let mark = Rgba::from(highlight_color(cx));
    let byte = |v: f32| (v * 255.0).round() as u8;
    *MARK.lock().unwrap() = format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        byte(mark.r),
        byte(mark.g),
        byte(mark.b),
        byte(mark.a)
    );
    cx.refresh_windows();
    config.is_some()
}

impl Shell {
    /// Imports the vault's Obsidian themes on the background executor and
    /// registers them; re-applies the saved choice if it is one of them.
    pub(super) fn load_vault_themes(&mut self, cx: &mut Context<Self>) {
        let vault = self.vault.clone();
        cx.spawn(async move |this, cx| {
            let sets: Vec<String> = cx
                .background_executor()
                .spawn(async move {
                    vault
                        .theme_names()
                        .into_iter()
                        .filter_map(|name| {
                            let css = vault.read_theme_css(&name).ok()?;
                            let imported = app_core::csstheme::parse(&css);
                            app_core::csstheme::theme_json(&name, &imported)
                        })
                        .collect()
                })
                .await;
            if sets.is_empty() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                for json in &sets {
                    if let Err(e) = ThemeRegistry::global_mut(cx).load_themes_from_str(json) {
                        eprintln!("vault theme: {e}");
                    }
                }
                let saved = saved_theme();
                if let Some(name) = saved
                    && ThemeRegistry::global(cx)
                        .themes()
                        .contains_key(name.as_str())
                    && cx.theme().theme_name().as_ref() != name.as_str()
                {
                    apply(Some(&name), cx);
                    for open in this.docs.values_mut() {
                        open.restyle = true;
                        open.reading = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_overlay(Overlay::Theme, window, cx);
    }

    pub(super) fn theme_picks(&self, query: &str, cx: &App) -> Vec<(SharedString, Pick)> {
        let current = saved_theme();
        let mut names: Vec<(String, Option<String>)> =
            vec![("Follow system appearance".into(), None)];
        for config in ThemeRegistry::global(cx).sorted_themes() {
            names.push((config.name.to_string(), Some(config.name.to_string())));
        }
        let q = query.trim().to_lowercase();
        names
            .into_iter()
            .filter(|(label, _)| q.is_empty() || label.to_lowercase().contains(&q))
            .map(|(label, name)| {
                let mark = if name == current { "✓ " } else { "   " };
                (format!("{mark}{label}").into(), Pick::Theme(name))
            })
            .collect()
    }

    pub(super) fn choose_theme(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        let found = apply(name.as_deref(), cx);
        // Following the system is a choice too: saved, so the default does
        // not come back.
        let saved = match name {
            None => Some(SYSTEM.to_string()),
            Some(n) => found.then_some(n),
        };
        if let Some(file) = settings_path()
            && let Err(e) = Settings::update(&file, |s| s.set_theme(saved.as_deref()))
        {
            self.status = Some(format!("Could not save the theme choice: {e}").into());
        }
        // Editor decorations and reading views carry colours: redo them.
        for open in self.docs.values_mut() {
            open.restyle = true;
            open.reading = None;
        }
        cx.notify();
    }
}

/// `0xRRGGBB` of a colour, blended over `under` when it is translucent.
fn hex(c: Hsla, under: Hsla) -> u32 {
    let (c, u) = (Rgba::from(c), Rgba::from(under));
    let mix = |a: f32, b: f32| ((a * c.a + b * (1.0 - c.a)) * 255.0).round() as u32;
    (mix(c.r, u.r) << 16) | (mix(c.g, u.g) << 8) | mix(c.b, u.b)
}

/// The colour halfway between two colours.
fn halfway(a: Hsla, b: Hsla) -> Hsla {
    let (a, b) = (Rgba::from(a), Rgba::from(b));
    Rgba {
        r: (a.r + b.r) / 2.0,
        g: (a.g + b.g) / 2.0,
        b: (a.b + b.b) / 2.0,
        a: 1.0,
    }
    .into()
}

/// Colours for Mermaid diagrams, from the active theme.
pub(super) fn diagram_look(cx: &App) -> diagram::Look {
    let t = cx.theme();
    let bg = t.background;
    let h = |c: Hsla| hex(c, bg);
    diagram::Look::Palette(diagram::Palette {
        dark: t.is_dark(),
        background: h(bg),
        text: h(t.foreground),
        node: h(t.secondary),
        border: h(t.list_active_border),
        line: h(t.muted_foreground),
        secondary: h(t.muted),
        tertiary: h(t.sidebar),
        note: h(t.yellow.opacity(0.25)),
        series: [
            t.blue,
            t.green,
            t.yellow,
            t.red,
            t.magenta,
            t.cyan,
            t.blue_light,
            t.green_light,
            t.yellow_light,
            t.red_light,
            t.magenta_light,
            t.cyan_light,
        ]
        .into_iter()
        .map(h)
        .collect(),
    })
}

/// Link colour in the editor (the default themes' link colour is close to
/// the text colour, so links use the theme's blue).
pub(super) fn link_color(cx: &App) -> Hsla {
    cx.theme().blue
}

/// Background of `==highlighted==` text.
pub(super) fn highlight_color(cx: &App) -> Hsla {
    cx.theme().yellow.opacity(0.4)
}

/// A colour per callout type (the first name of each `CALLOUT_KINDS` entry).
pub(super) fn callout_color(kind: &str, cx: &App) -> Hsla {
    let t = cx.theme();
    match kind {
        "abstract" | "tip" => t.cyan,
        "success" => t.green,
        "question" | "warning" => halfway(t.yellow, t.red),
        "failure" | "danger" | "bug" => t.red,
        "example" => t.magenta,
        "quote" => t.muted_foreground,
        _ => t.blue,
    }
}

/// A canvas colour: presets 1–6 are red, orange, yellow, green, cyan and
/// purple in the active theme; `#rrggbb` colours are used as they are.
pub(super) fn canvas_color(c: app_core::canvas::Color, cx: &App) -> Hsla {
    use app_core::canvas::Color;
    let t = cx.theme();
    match c {
        Color::Preset(1) => t.red,
        Color::Preset(2) => halfway(t.yellow, t.red),
        Color::Preset(3) => t.yellow,
        Color::Preset(4) => t.green,
        Color::Preset(5) => t.cyan,
        Color::Preset(6) => t.magenta,
        other => gpui::rgb(other.rgb()).into(),
    }
}

#[cfg(test)]
mod tests {
    /// The built-in sets parse, hold the default, and every colour they
    /// write is one gpui-component keeps.
    #[test]
    fn built_in_themes_load_and_hold_the_default() {
        let mut names = Vec::new();
        for json in [super::CATPPUCCIN, super::RUSTNOTES] {
            let set: gpui_component::ThemeSet = serde_json::from_str(json).unwrap();
            let raw: serde_json::Value = serde_json::from_str(json).unwrap();
            for (theme, written) in set.themes.iter().zip(raw["themes"].as_array().unwrap()) {
                names.push(theme.name.to_string());
                let back = serde_json::to_value(&theme.colors).unwrap();
                for (key, value) in written["colors"].as_object().unwrap() {
                    assert_eq!(back.get(key), Some(value), "{}: {key}", theme.name);
                }
            }
        }
        assert!(names.iter().any(|n| n == super::DEFAULT_THEME));
        assert!(names.iter().any(|n| n == "RustNotes Dark"));
        assert!(names.iter().any(|n| n == "RustNotes Light"));
    }

    /// Every colour key the importer writes is one gpui-component knows:
    /// an unknown key would be dropped without a word.
    #[test]
    fn imported_themes_load_in_gpui_component() {
        let css = ".theme-dark { --background-primary: #101010; --text-normal: #eee; \
                   --background-secondary: #202020; --text-muted: #999; \
                   --interactive-accent: #7f6df2; --text-on-accent: #fff; \
                   --background-modifier-border: #333; --background-modifier-hover: #ffffff10; \
                   --text-selection: #7f6df240; --text-accent: #8a5cf5; --color-red: #e93147; \
                   --color-green: #08b94e; --color-blue: #086ddd; --color-yellow: #e0ac00; \
                   --color-purple: #7852ee; --color-cyan: #00bfbc; --color-orange: #ec7500; \
                   --divider-color: #222; --titlebar-background: #111; \
                   --status-bar-background: #121212; --scrollbar-thumb-bg: #444; \
                   --scrollbar-active-thumb-bg: #555; --table-border-color: #333; \
                   --background-secondary-alt: #151515; --interactive-normal: #2a2a2a; \
                   --interactive-hover: #303030; --interactive-accent-hover: #8f7ff5; \
                   --background-modifier-active-hover: #7f6df230; --caret-color: #fff; \
                   --text-error: #fb464c; --text-success: #44cf6e; --text-warning: #e9973f }";
        let json = app_core::csstheme::theme_json("T", &app_core::csstheme::parse(css)).unwrap();
        let set: gpui_component::ThemeSet = serde_json::from_str(&json).unwrap();
        let written: serde_json::Value = serde_json::from_str(&json).unwrap();
        let written = written["themes"][0]["colors"].as_object().unwrap().clone();
        assert!(written.len() > 50, "{}", written.len());
        let back = serde_json::to_value(&set.themes[0].colors).unwrap();
        for (key, value) in written {
            assert_eq!(
                back.get(&key),
                Some(&value),
                "{key} is not a gpui-component colour"
            );
        }
    }
}
