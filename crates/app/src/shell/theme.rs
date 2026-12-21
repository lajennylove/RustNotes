//! Themes: gpui-component's two defaults plus the built-in Catppuccin set
//! (`assets/themes/catppuccin.json`). The choice is app-wide, kept in
//! `app_core::settings` (OS state folder); with none, the app follows the
//! system's light or dark appearance. Colours that the app draws itself
//! (links, callouts, canvas colours, diagrams) come from the active theme.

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

fn settings_path() -> Option<PathBuf> {
    app_core::session::default_state_dir().map(|d| settings::settings_file(&d))
}

/// The saved theme choice (`None`: follow the system).
pub(super) fn saved_theme() -> Option<String> {
    settings_path()
        .map(|f| Settings::load(&f))
        .and_then(|s| s.theme().map(str::to_string))
}

/// Registers the built-in themes and applies the saved choice.
pub fn init(cx: &mut App) {
    if let Err(e) = ThemeRegistry::global_mut(cx).load_themes_from_str(CATPPUCCIN) {
        eprintln!("built-in themes: {e}");
    }
    let chosen = settings_path()
        .map(|f| Settings::load(&f))
        .and_then(|s| s.theme().map(str::to_string));
    apply(chosen.as_deref(), cx);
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
    pub(super) fn open_theme_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_overlay(Overlay::Theme, window, cx);
    }

    pub(super) fn theme_picks(&self, query: &str, cx: &App) -> Vec<(SharedString, Pick)> {
        let current = settings_path()
            .map(|f| Settings::load(&f))
            .and_then(|s| s.theme().map(str::to_string));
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
        let saved = name.filter(|_| found);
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
