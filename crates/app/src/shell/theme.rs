//! Themes: gpui-component's two defaults plus the built-in Catppuccin set
//! and RustNotes' own gray and rust-orange pair, both made from palettes by
//! `app_core::themegen`, and the user's own themes from `<state>/themes`
//! ([`UserThemes`], made in Settings ▸ Themes or imported; looked up before
//! the registry, which can neither replace nor drop a theme). The choice is app-wide, kept in
//! `app_core::settings` (OS state folder); with none, Catppuccin Macchiato
//! (the closest to Obsidian's look); "Follow system appearance" is saved as
//! `system` and follows the system's light or dark appearance. Colours that the app draws itself
//! (links, callouts, canvas colours, diagrams) come from the active theme.
//! A vault's installed Obsidian themes (`.obsidian/themes/*/theme.css`) are
//! imported too, through their CSS variables (`app_core::csstheme`), when
//! its window opens; they are listed as "<Name> Light"/"<Name> Dark".

use super::{Overlay, Pick, Shell};
use app_core::settings::{self, Settings};
use app_core::themegen::{self, UserTheme};
use gpui::{App, Context, Global, Hsla, Rgba, SharedString, Window};
use gpui_component::{ActiveTheme as _, Theme, ThemeConfig, ThemeRegistry, ThemeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

/// The reading view's highlight colour, as CSS, for `app_core::reading`.
static MARK: Mutex<String> = Mutex::new(String::new());

/// The interface zoom and the applied theme's own text sizes (UI, code);
/// the theme gets their product (see [`set_zoom`]).
static ZOOM: Mutex<Zoom> = Mutex::new(Zoom {
    level: 1.0,
    base: (16.0, 13.0),
});

struct Zoom {
    level: f32,
    base: (f32, f32),
}

/// gpui-component's text sizes when a theme names none.
const DEFAULT_FONT_SIZES: (f32, f32) = (16.0, 13.0);

/// The current zoom level (1.0 is 100 %).
pub(super) fn zoom() -> f32 {
    ZOOM.lock().unwrap().level
}

/// Sets the interface zoom: the theme's text sizes times `level`. Root sets
/// the window's rem size from the theme's, so everything sized in rems
/// scales with it, like a browser's zoom. Not saved here.
pub(super) fn set_zoom(level: f32, cx: &mut App) {
    let (ui, mono) = {
        let mut z = ZOOM.lock().unwrap();
        z.level = settings::nearest_zoom(level);
        (z.base.0 * z.level, z.base.1 * z.level)
    };
    Theme::update(cx, |t| {
        t.font_size = gpui::px(ui);
        t.mono_font_size = gpui::px(mono);
    });
    cx.refresh_windows();
}

pub(super) fn mark_css() -> String {
    MARK.lock().unwrap().clone()
}

/// The theme used until the user picks one.
pub(super) const DEFAULT_THEME: &str = "Catppuccin Macchiato";
/// The saved name of "Follow system appearance".
const SYSTEM: &str = "system";

/// Every theme's name: the user's first, then the registry's (built-in
/// and vault themes) in its order.
pub(super) fn all_names(cx: &App) -> Vec<String> {
    let mut out: Vec<String> = cx
        .try_global::<UserThemes>()
        .map(|u| u.names().map(str::to_string).collect())
        .unwrap_or_default();
    for config in ThemeRegistry::global(cx).sorted_themes() {
        if !out.iter().any(|n| n == config.name.as_ref()) {
            out.push(config.name.to_string());
        }
    }
    out
}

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

/// `<state>/themes`, the user's themes.
pub(super) fn themes_dir() -> Option<PathBuf> {
    app_core::session::default_state_dir().map(|d| themegen::dir(&d))
}

/// The user's themes: every file in the themes folder, and the themes in
/// them by name.
#[derive(Default)]
pub(super) struct UserThemes {
    pub(super) files: Vec<UserTheme>,
    configs: Vec<Rc<ThemeConfig>>,
}

impl Global for UserThemes {}

/// The themes in a theme set's JSON.
pub(super) fn parse_set(json: &str) -> Result<Vec<ThemeConfig>, String> {
    serde_json::from_str::<ThemeSet>(json)
        .map(|s| s.themes)
        .map_err(|e| e.to_string())
}

impl UserThemes {
    /// Rereads the themes folder.
    pub(super) fn reload(cx: &mut App) {
        let files = themes_dir().map(|d| themegen::list(&d)).unwrap_or_default();
        Self::set(files, cx);
    }

    pub(super) fn set(files: Vec<UserTheme>, cx: &mut App) {
        let mut configs: Vec<Rc<ThemeConfig>> = Vec::new();
        for f in &files {
            match parse_set(&f.json) {
                Ok(themes) => {
                    for t in themes {
                        if !configs.iter().any(|c| c.name == t.name) {
                            configs.push(Rc::new(t));
                        }
                    }
                }
                Err(e) => eprintln!("theme {}: {e}", f.file.display()),
            }
        }
        cx.set_global(UserThemes { files, configs });
    }

    pub(super) fn get(cx: &App) -> &UserThemes {
        cx.global::<UserThemes>()
    }

    /// The editable theme (made in the theme editor) called `name`.
    pub(super) fn editable(&self, name: &str) -> Option<&UserTheme> {
        self.files
            .iter()
            .find(|f| f.name == name && f.palette.is_some())
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &str> {
        self.configs.iter().map(|c| c.name.as_ref())
    }
}

/// A theme's configuration by name: the user's themes first.
pub(super) fn find(name: &str, cx: &App) -> Option<Rc<ThemeConfig>> {
    cx.try_global::<UserThemes>()
        .and_then(|u| u.configs.iter().find(|c| c.name.as_ref() == name).cloned())
        .or_else(|| ThemeRegistry::global(cx).themes().get(name).cloned())
}

/// Whether a theme of that name exists anywhere.
pub(super) fn exists(name: &str, cx: &App) -> bool {
    find(name, cx).is_some()
}

/// Registers the built-in themes, loads the user's and applies the saved
/// choice.
pub fn init(cx: &mut App) {
    for set in themegen::built_in_sets() {
        if let Err(e) = ThemeRegistry::global_mut(cx).load_themes_from_str(&set) {
            eprintln!("built-in themes: {e}");
        }
    }
    UserThemes::reload(cx);
    if let Some(file) = settings_path() {
        ZOOM.lock().unwrap().level = Settings::load(&file).zoom();
    }
    apply(saved_theme().as_deref(), cx);
}

/// Applies a theme by name, or follows the system with `None` (or a name
/// that is not registered). Returns whether the named theme was found.
pub(super) fn apply(name: Option<&str>, cx: &mut App) -> bool {
    let config = name.and_then(|n| find(n, cx));
    // A theme may set its own text sizes; zoom applies on top of them.
    ZOOM.lock().unwrap().base = config
        .as_ref()
        .map(|c| {
            (
                c.font_size.unwrap_or(DEFAULT_FONT_SIZES.0),
                c.mono_font_size.unwrap_or(DEFAULT_FONT_SIZES.1),
            )
        })
        .unwrap_or(DEFAULT_FONT_SIZES);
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
    set_zoom(zoom(), cx);
    config.is_some()
}

/// A theme shown but not chosen (see [`Shell::preview_theme`]).
#[derive(Default)]
pub(super) struct Preview {
    /// The theme shown (`None` inside: following the system), if previewing.
    shown: Option<Option<String>>,
    /// Bumped by every preview change; a delayed end checks it.
    generation: u64,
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
                    && exists(&name, cx)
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
        for name in all_names(cx) {
            names.push((name.clone(), Some(name)));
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

    /// Redraws what carries theme colours (editor decorations, reading
    /// views) after a theme change.
    pub(super) fn restyle_all(&mut self, cx: &mut Context<Self>) {
        for open in self.docs.values_mut() {
            open.restyle = true;
            open.reading = None;
        }
        cx.notify();
    }

    /// Shows a theme without saving it (the theme picker's selection, a
    /// hovered menu entry). Ended by [`Shell::end_theme_preview`] or a
    /// choice.
    pub(super) fn preview_theme(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        self.theme_preview.generation += 1;
        if self.theme_preview.shown.as_ref() == Some(&name) {
            return;
        }
        let same_as_saved = self.theme_preview.shown.is_none() && name == saved_theme();
        if !same_as_saved {
            apply(name.as_deref(), cx);
            self.restyle_all(cx);
        }
        self.theme_preview.shown = Some(name);
    }

    /// Previews the theme picker's selected entry, if the picker is open.
    pub(super) fn preview_selected_theme(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.overlay, Some(Overlay::Theme)) {
            return;
        }
        if let Some((_, Pick::Theme(name))) = self.picks.get(self.selected).cloned() {
            self.preview_theme(name, cx);
        }
    }

    /// Puts the saved theme back after a preview.
    pub(super) fn end_theme_preview(&mut self, cx: &mut Context<Self>) {
        self.theme_preview.generation += 1;
        if let Some(shown) = self.theme_preview.shown.take() {
            let saved = saved_theme();
            if shown != saved {
                apply(saved.as_deref(), cx);
                self.restyle_all(cx);
            }
        }
    }

    /// Ends the preview shortly unless another entry is previewed first, so
    /// moving the pointer from one menu entry to the next does not flash
    /// the saved theme in between.
    pub(super) fn end_theme_preview_soon(&mut self, cx: &mut Context<Self>) {
        self.theme_preview.generation += 1;
        let generation = self.theme_preview.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.theme_preview.generation == generation {
                    this.end_theme_preview(cx);
                }
            });
        })
        .detach();
    }

    /// `window:zoom-in`/`-out`/`reset-zoom`: changes and saves the zoom.
    /// `rustnotes:toggle-properties`: shows or hides properties in the
    /// reading view, remembered app-wide.
    pub(super) fn toggle_properties(&mut self, cx: &mut Context<Self>) {
        self.show_properties = !self.show_properties;
        let show = self.show_properties;
        if let Some(file) = settings_path()
            && let Err(e) = Settings::update(&file, |s| s.set_show_properties(show))
        {
            self.status = Some(format!("Could not save the setting: {e}").into());
        }
        cx.notify();
    }

    pub(super) fn zoom_command(&mut self, id: &str, cx: &mut Context<Self>) {
        let level = match id {
            "window:zoom-in" => settings::zoom_step(zoom(), true),
            "window:zoom-out" => settings::zoom_step(zoom(), false),
            _ => 1.0,
        };
        set_zoom(level, cx);
        if let Some(file) = settings_path()
            && let Err(e) = Settings::update(&file, |s| s.set_zoom(level))
        {
            self.status = Some(format!("Could not save the zoom: {e}").into());
        } else {
            self.status = Some(format!("Zoom {:.0} %", level * 100.0).into());
        }
        // Line heights change: redo decorations and reading views.
        self.restyle_all(cx);
    }

    pub(super) fn choose_theme(&mut self, name: Option<String>, cx: &mut Context<Self>) {
        // A choice ends any preview: the chosen theme is applied below.
        self.theme_preview = Preview::default();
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
        self.restyle_all(cx);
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
        for json in app_core::themegen::built_in_sets() {
            let set: gpui_component::ThemeSet = serde_json::from_str(&json).unwrap();
            let raw: serde_json::Value = serde_json::from_str(&json).unwrap();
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

    /// A theme made in the theme editor loads, and keeps every colour too.
    #[test]
    fn user_themes_load_in_gpui_component() {
        let dir = std::env::temp_dir();
        let palette = app_core::themegen::Palette::built_in("Catppuccin Latte").unwrap();
        let theme = app_core::themegen::UserTheme::new(&dir, "Mine", palette);
        let themes = super::parse_set(&theme.json).unwrap();
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0].name.as_ref(), "Mine");
        let raw: serde_json::Value = serde_json::from_str(&theme.json).unwrap();
        let back = serde_json::to_value(&themes[0].colors).unwrap();
        for (key, value) in raw["themes"][0]["colors"].as_object().unwrap() {
            assert_eq!(back.get(key), Some(value), "{key}");
        }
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
