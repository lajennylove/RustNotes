//! Themes from a palette: 26 named colours (Catppuccin's names: accents,
//! text shades and backgrounds) become a full gpui-component theme, every
//! interface colour, the editor's highlight colours and the syntax colours.
//! The built-in Catppuccin and RustNotes themes are palettes too
//! ([`BUILT_IN`]), and the theme editor edits palettes ([`UserTheme`]).
//!
//! User themes live in `<state>/themes/<file>.json`, one gpui-component theme
//! set per file with the palette kept beside it under `"palette"` (gpui-
//! component ignores the key). A set without a palette, dropped there or
//! imported, is used as it is and can be copied into an editable theme
//! ([`Palette::from_colors`]).

use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// The palette's colour names, in Catppuccin's order.
pub const NAMES: [&str; 26] = [
    "rosewater",
    "flamingo",
    "pink",
    "mauve",
    "red",
    "maroon",
    "peach",
    "yellow",
    "green",
    "teal",
    "sky",
    "sapphire",
    "blue",
    "lavender",
    "text",
    "subtext1",
    "subtext0",
    "overlay2",
    "overlay1",
    "overlay0",
    "surface2",
    "surface1",
    "surface0",
    "base",
    "mantle",
    "crust",
];

/// What each palette colour is used for, for the theme editor; grouped as
/// the editor shows them.
pub const GROUPS: [(&str, &[(&str, &str)]); 3] = [
    (
        "Backgrounds",
        &[
            ("base", "Editor and notes"),
            ("mantle", "Sidebars, tab bar, menus"),
            ("crust", "Title bar"),
            ("surface0", "Borders, hover"),
            ("surface1", "Input borders"),
            ("surface2", "Pressed buttons"),
        ],
    ),
    (
        "Text",
        &[
            ("text", "Text"),
            ("subtext1", "Labels"),
            ("subtext0", "Muted text, inactive tabs"),
            ("overlay2", "Comments, selection"),
            ("overlay1", "Line numbers"),
            ("overlay0", "Scrollbars"),
        ],
    ),
    (
        "Accents",
        &[
            ("mauve", "Accent: buttons, active items"),
            ("lavender", "Focus ring, link targets"),
            ("blue", "Links"),
            ("sapphire", "Hovered links"),
            ("rosewater", "Text cursor"),
            ("red", "Errors, headings in code"),
            ("maroon", "Light red"),
            ("peach", "Numbers, constants"),
            ("yellow", "Warnings, types"),
            ("green", "Success, strings"),
            ("teal", "List markers"),
            ("sky", "Information, operators"),
            ("pink", "Escapes, special strings"),
            ("flamingo", "Symbols"),
        ],
    ),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Light,
    Dark,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Light => "light",
            Mode::Dark => "dark",
        }
    }

    fn parse(s: &str) -> Option<Mode> {
        match s {
            "light" => Some(Mode::Light),
            "dark" => Some(Mode::Dark),
            _ => None,
        }
    }
}

/// A colour without transparency.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// `#rrggbb`, `rrggbb`, `#rgb`; an alpha part (`#rrggbbaa`) is dropped.
    pub fn parse(s: &str) -> Option<Rgb> {
        let h = s.trim().trim_start_matches('#');
        if !h.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
        match h.len() {
            3 => {
                let d = |i: usize| u8::from_str_radix(&h[i..=i], 16).ok().map(|v| v * 17);
                Some(Rgb(d(0)?, d(1)?, d(2)?))
            }
            6 | 8 => Some(Rgb(byte(0)?, byte(2)?, byte(4)?)),
            _ => None,
        }
    }

    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    /// Halfway (or `t` of the way) to `other`.
    pub fn mix(self, other: Rgb, t: f32) -> Rgb {
        let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Rgb(m(self.0, other.0), m(self.1, other.1), m(self.2, other.2))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    pub mode: Mode,
    /// In [`NAMES`] order.
    pub colors: [Rgb; 26],
}

/// The built-in themes: family, flavour, mode and the palette in [`NAMES`]
/// order. Catppuccin's palettes are MIT (github.com/catppuccin/palette, see
/// `crates/app_core/NOTICE.md`); RustNotes' are our own.
pub const BUILT_IN: [(&str, &str, Mode, &str); 6] = [
    (
        "Catppuccin",
        "Latte",
        Mode::Light,
        "dc8a78 dd7878 ea76cb 8839ef d20f39 e64553 fe640b df8e1d 40a02b 179299 04a5e5 209fb5 1e66f5 7287fd 4c4f69 5c5f77 6c6f85 7c7f93 8c8fa1 9ca0b0 acb0be bcc0cc ccd0da eff1f5 e6e9ef dce0e8",
    ),
    (
        "Catppuccin",
        "Frappé",
        Mode::Dark,
        "f2d5cf eebebe f4b8e4 ca9ee6 e78284 ea999c ef9f76 e5c890 a6d189 81c8be 99d1db 85c1dc 8caaee babbf1 c6d0f5 b5bfe2 a5adce 949cbb 838ba7 737994 626880 51576d 414559 303446 292c3c 232634",
    ),
    (
        "Catppuccin",
        "Macchiato",
        Mode::Dark,
        "f4dbd6 f0c6c6 f5bde6 c6a0f6 ed8796 ee99a0 f5a97f eed49f a6da95 8bd5ca 91d7e3 7dc4e4 8aadf4 b7bdf8 cad3f5 b8c0e0 a5adcb 939ab7 8087a2 6e738d 5b6078 494d64 363a4f 24273a 1e2030 181926",
    ),
    (
        "Catppuccin",
        "Mocha",
        Mode::Dark,
        "f5e0dc f2cdcd f5c2e7 cba6f7 f38ba8 eba0ac fab387 f9e2af a6e3a1 94e2d5 89dceb 74c7ec 89b4fa b4befe cdd6f4 bac2de a6adc8 9399b2 7f849c 6c7086 585b70 45475a 313244 1e1e2e 181825 11111b",
    ),
    (
        "RustNotes",
        "Dark",
        Mode::Dark,
        "f0a37f e8907a e88aa8 de6a3a e5534b ec7a6f f0945a e6c07b 8fbf6f 6fbfae 7cc3d9 f0a77d e8915f de6a3a dadada b8b8b8 9e9e9e 828282 6e6e6e 5a5a5a 444444 363636 2a2a2a 1e1e1e 181818 121212",
    ),
    (
        "RustNotes",
        "Light",
        Mode::Light,
        "b7410e c0583a b8487a b7410e c62f2f c0473a c2551b a77a12 4f8a2f 2f8a7a 2a86a8 a8461a b04a17 b7410e 262626 474747 5c5c5c 737373 8a8a8a a0a0a0 bdbdbd cccccc dcdcdc f5f5f5 ebebeb e0e0e0",
    ),
];

impl Palette {
    /// From 26 space-separated hex colours in [`NAMES`] order.
    pub fn from_hexes(mode: Mode, hexes: &str) -> Option<Palette> {
        let colors: Vec<Rgb> = hexes
            .split_whitespace()
            .map(Rgb::parse)
            .collect::<Option<_>>()?;
        Some(Palette {
            mode,
            colors: colors.try_into().ok()?,
        })
    }

    /// The palette of a built-in theme, by its full name ("Catppuccin Mocha").
    pub fn built_in(name: &str) -> Option<Palette> {
        BUILT_IN
            .iter()
            .find(|(family, flavour, ..)| format!("{family} {flavour}") == name)
            .and_then(|(_, _, mode, hexes)| Palette::from_hexes(*mode, hexes))
    }

    pub fn get(&self, name: &str) -> Rgb {
        let i = NAMES.iter().position(|n| *n == name).expect("palette name");
        self.colors[i]
    }

    pub fn set(&mut self, name: &str, color: Rgb) {
        if let Some(i) = NAMES.iter().position(|n| *n == name) {
            self.colors[i] = color;
        }
    }

    /// A palette for a theme that has none (gpui-component's defaults, an
    /// imported Obsidian theme): its colours read back from the theme's
    /// `colors` map, with whatever is missing mixed from what is there.
    pub fn from_colors(mode: Mode, colors: &Map<String, Value>) -> Palette {
        let get = |key: &str| colors.get(key).and_then(Value::as_str).and_then(Rgb::parse);
        let (light_bg, dark_fg) = (Rgb(0xff, 0xff, 0xff), Rgb(0x20, 0x20, 0x20));
        let base = get("background").unwrap_or(match mode {
            Mode::Light => light_bg,
            Mode::Dark => Rgb(0x1e, 0x1e, 0x1e),
        });
        let text = get("foreground").unwrap_or(match mode {
            Mode::Light => dark_fg,
            Mode::Dark => Rgb(0xdd, 0xdd, 0xdd),
        });
        let mantle = get("sidebar.background").unwrap_or(base.mix(text, 0.03));
        let crust = get("title_bar.background").unwrap_or(base.mix(text, 0.06));
        let surface0 = get("border").unwrap_or(base.mix(text, 0.1));
        let surface1 = get("input.border").unwrap_or(base.mix(text, 0.18));
        let surface2 = base.mix(text, 0.26);
        let subtext0 = get("muted.foreground").unwrap_or(base.mix(text, 0.65));
        let subtext1 = text.mix(subtext0, 0.5);
        let accent = get("primary.background").unwrap_or(Rgb(0xde, 0x6a, 0x3a));
        let blue = get("link")
            .or(get("base.blue"))
            .unwrap_or(Rgb(0x1e, 0x66, 0xf5));
        let red = get("danger.background")
            .or(get("base.red"))
            .unwrap_or(Rgb(0xd2, 0x0f, 0x39));
        let green = get("success.background")
            .or(get("base.green"))
            .unwrap_or(Rgb(0x40, 0xa0, 0x2b));
        let yellow = get("warning.background")
            .or(get("base.yellow"))
            .unwrap_or(Rgb(0xdf, 0x8e, 0x1d));
        let sky = get("info.background")
            .or(get("base.cyan"))
            .unwrap_or(Rgb(0x04, 0xa5, 0xe5));
        let by_name = [
            ("rosewater", get("caret").unwrap_or(accent.mix(text, 0.4))),
            ("flamingo", red.mix(text, 0.3)),
            (
                "pink",
                get("base.magenta.light").unwrap_or(red.mix(blue, 0.5)),
            ),
            ("mauve", accent),
            ("red", red),
            (
                "maroon",
                get("base.red.light").unwrap_or(red.mix(text, 0.2)),
            ),
            (
                "peach",
                get("base.yellow.light").unwrap_or(red.mix(yellow, 0.5)),
            ),
            ("yellow", yellow),
            ("green", green),
            (
                "teal",
                get("base.green.light").unwrap_or(green.mix(sky, 0.5)),
            ),
            ("sky", sky),
            ("sapphire", get("link.hover").unwrap_or(blue.mix(sky, 0.5))),
            ("blue", blue),
            ("lavender", get("ring").unwrap_or(accent.mix(blue, 0.5))),
            ("text", text),
            ("subtext1", subtext1),
            ("subtext0", subtext0),
            ("overlay2", base.mix(text, 0.55)),
            ("overlay1", base.mix(text, 0.45)),
            ("overlay0", base.mix(text, 0.35)),
            ("surface2", surface2),
            ("surface1", surface1),
            ("surface0", surface0),
            ("base", base),
            ("mantle", mantle),
            ("crust", crust),
        ];
        let mut palette = Palette {
            mode,
            colors: [base; 26],
        };
        for (name, color) in by_name {
            palette.set(name, color);
        }
        palette
    }

    /// The theme, as one entry of a gpui-component theme set.
    pub fn theme(&self, name: &str) -> Value {
        let p = |n: &str| Value::String(self.get(n).hex());
        let a = |n: &str, alpha: &str| Value::String(format!("{}{alpha}", self.get(n).hex()));
        let on = p(if self.mode == Mode::Light {
            "base"
        } else {
            "crust"
        });
        let accent = "mauve";
        let clear = Value::String("#00000000".into());
        let colors = json!({
            "background": p("base"), "foreground": p("text"),
            "border": p("surface0"), "input.border": p("surface1"), "ring": p("lavender"),
            "caret": p("rosewater"), "selection.background": a("overlay2", "40"),
            "accent.background": p("surface0"), "accent.foreground": p("text"),
            "accordion.background": p("base"),
            "muted.background": p("surface0"), "muted.foreground": p("subtext0"),
            "primary.background": p(accent), "primary.foreground": on,
            "primary.hover.background": a(accent, "e6"), "primary.active.background": a(accent, "cc"),
            "secondary.background": p("surface0"), "secondary.foreground": p("text"),
            "secondary.hover.background": p("surface1"), "secondary.active.background": p("surface2"),
            "popover.background": p("mantle"), "popover.foreground": p("text"),
            "list.background": p("base"), "list.active.background": a(accent, "33"),
            "list.active.border": p(accent), "list.even.background": a("mantle", "66"),
            "list.head.background": p("mantle"), "list.hover.background": p("surface0"),
            "list.highlight.foreground": p(accent),
            "sidebar.background": p("mantle"), "sidebar.foreground": p("text"),
            "sidebar.border": p("surface0"), "sidebar.accent.background": p("surface0"),
            "sidebar.accent.foreground": p("text"), "sidebar.primary.background": p(accent),
            "sidebar.primary.foreground": on,
            "tab_bar.background": p("mantle"), "tab_bar.segmented.background": p("mantle"),
            "tab.background": clear, "tab.foreground": p("subtext0"),
            "tab.active.background": p("base"), "tab.active.foreground": p("text"),
            "title_bar.background": p("crust"), "title_bar.border": p("surface0"),
            "status_bar.background": p("mantle"), "status_bar.border": p("surface0"),
            "window.border": p("surface0"), "overlay": a("crust", "99"),
            "table.background": p("base"), "table.head.background": p("mantle"),
            "table.head.foreground": p("subtext0"), "table.row.border": p("surface0"),
            "table.hover.background": p("surface0"), "table.even.background": a("mantle", "66"),
            "table.active.background": a(accent, "33"), "table.active.border": p(accent),
            "scrollbar.background": clear, "scrollbar.thumb.background": a("overlay0", "99"),
            "scrollbar.thumb.hover.background": p("overlay1"),
            "link": p("blue"), "link.hover": p("sapphire"), "link.active": p("lavender"),
            "danger.background": p("red"), "danger.foreground": on,
            "info.background": p("sky"), "info.foreground": on,
            "success.background": p("green"), "success.foreground": on,
            "warning.background": p("yellow"), "warning.foreground": on,
            "base.red": p("red"), "base.red.light": p("maroon"),
            "base.green": p("green"), "base.green.light": p("teal"),
            "base.blue": p("blue"), "base.blue.light": p("sapphire"),
            "base.yellow": p("yellow"), "base.yellow.light": p("peach"),
            "base.magenta": p("mauve"), "base.magenta.light": p("pink"),
            "base.cyan": p("sky"), "base.cyan.light": p("teal"),
            "chart.1": p("blue"), "chart.2": p("mauve"), "chart.3": p("green"),
            "chart.4": p("peach"), "chart.5": p("pink"), "chart.grid": p("surface0"),
            "chart.bullish": p("green"), "chart.bearish": p("red"),
            "drag.border": p(accent), "drop_target.background": a(accent, "19"),
            "description_list.label.background": p("mantle"),
            "description_list.label.foreground": p("subtext1"),
            "group_box.background": p("mantle"), "group_box.foreground": p("text"),
            "progress.bar.background": p(accent), "skeleton.background": p("surface0"),
            "slider.background": p(accent), "slider.thumb.background": p("base"),
            "switch.background": p("surface1"),
        });
        let c = |n: &str| json!({"color": p(n)});
        let syntax = json!({
            "attribute": c("yellow"), "boolean": c("peach"),
            "comment": {"color": p("overlay2"), "font_style": "italic"}, "comment.doc": c("overlay2"),
            "constant": c("peach"), "constructor": c("sapphire"), "embedded": c("text"),
            "emphasis": {"font_style": "italic"}, "emphasis.strong": {"font_weight": 700},
            "enum": c("yellow"), "function": c("blue"), "keyword": c("mauve"),
            "label": c("sapphire"), "link_text": {"color": p("blue"), "font_style": "normal"},
            "link_uri": {"color": p("lavender"), "font_style": "italic"}, "number": c("peach"),
            "operator": c("sky"), "property": c("lavender"), "punctuation": c("overlay2"),
            "punctuation.bracket": c("overlay2"), "punctuation.delimiter": c("overlay2"),
            "punctuation.list_marker": c("teal"), "punctuation.special": c("sky"),
            "string": c("green"), "string.escape": c("pink"), "string.regex": c("pink"),
            "string.special": c("pink"), "string.special.symbol": c("flamingo"),
            "tag": c("mauve"), "tag.doctype": c("mauve"), "text.code.span": c("green"),
            "text.literal": c("green"), "title": {"color": p("red"), "font_weight": 700},
            "type": c("yellow"), "variable": c("text"), "variable.special": c("red"),
            "variant": c("teal"),
        });
        let highlight = json!({
            "editor.background": p("base"), "editor.foreground": p("text"),
            "editor.active_line.background": a("surface0", "80"),
            "editor.line_number": p("overlay1"), "editor.active_line_number": p("lavender"),
            "editor.invisible": a("overlay0", "66"),
            "conflict": p("peach"), "created": p("green"), "created.background": a("green", "26"),
            "deleted": p("red"), "deleted.background": a("red", "26"),
            "error.background": a("red", "26"), "error.border": p("red"),
            "hidden": p("overlay0"), "hint": p("overlay2"), "hint.background": p("surface0"),
            "hint.border": p("surface1"), "info.background": a("blue", "26"),
            "info.border": p("blue"), "modified": p("yellow"),
            "modified.background": a("yellow", "26"), "predictive": p("overlay0"),
            "success.background": a("green", "26"), "warning.background": a("yellow", "26"),
            "warning.border": p("yellow"), "syntax": syntax,
        });
        json!({"name": name, "mode": self.mode.name(), "colors": colors, "highlight": highlight})
    }

    fn to_json(&self) -> Value {
        let colors: Map<String, Value> = NAMES
            .iter()
            .zip(self.colors)
            .map(|(n, c)| (n.to_string(), Value::String(c.hex())))
            .collect();
        json!({"mode": self.mode.name(), "colors": colors})
    }

    fn from_json(v: &Value) -> Option<Palette> {
        let mode = Mode::parse(v.get("mode")?.as_str()?)?;
        let colors = v.get("colors")?;
        let mut out = Vec::with_capacity(26);
        for name in NAMES {
            out.push(Rgb::parse(colors.get(name)?.as_str()?)?);
        }
        Some(Palette {
            mode,
            colors: out.try_into().ok()?,
        })
    }
}

/// The built-in themes as gpui-component theme sets, one per family.
pub fn built_in_sets() -> Vec<String> {
    let mut out = Vec::new();
    for (family, author, url) in [
        (
            "Catppuccin",
            "Catppuccin (palettes, MIT)",
            Some("https://github.com/catppuccin/catppuccin"),
        ),
        ("RustNotes", "RustNotes (MIT)", None),
    ] {
        let themes: Vec<Value> = BUILT_IN
            .iter()
            .filter(|(f, ..)| *f == family)
            .map(|(f, flavour, mode, hexes)| {
                Palette::from_hexes(*mode, hexes)
                    .expect("built-in palette")
                    .theme(&format!("{f} {flavour}"))
            })
            .collect();
        let mut set = Map::new();
        set.insert("name".into(), family.into());
        set.insert("author".into(), author.into());
        if let Some(url) = url {
            set.insert("url".into(), url.into());
        }
        set.insert("themes".into(), Value::Array(themes));
        out.push(pretty(&Value::Object(set)));
    }
    out
}

fn pretty(v: &Value) -> String {
    let mut s = serde_json::to_string_pretty(v).expect("json");
    s.push('\n');
    s
}

/// `<state>/themes`.
pub fn dir(state_dir: &Path) -> PathBuf {
    state_dir.join("themes")
}

/// A theme file in the themes folder.
#[derive(Clone, Debug)]
pub struct UserTheme {
    pub file: PathBuf,
    /// The theme set as written; for a file without a palette, the themes
    /// in it are used as they are.
    pub json: String,
    /// The theme's name (the first theme's in a set without a palette).
    pub name: String,
    /// `None`: not made in the theme editor; copy it to edit it.
    pub palette: Option<Palette>,
}

impl UserTheme {
    pub fn new(dir: &Path, name: &str, palette: Palette) -> UserTheme {
        let mut t = UserTheme {
            file: dir.join(file_name(name)),
            json: String::new(),
            name: name.to_string(),
            palette: Some(palette),
        };
        t.json = t.set_json();
        t
    }

    fn set_json(&self) -> String {
        let Some(palette) = &self.palette else {
            return self.json.clone();
        };
        pretty(&json!({
            "name": self.name,
            "author": "Made in RustNotes",
            "themes": [palette.theme(&self.name)],
            "palette": palette.to_json(),
        }))
    }

    /// Changes the palette (and the set written for it).
    pub fn set_palette(&mut self, palette: Palette) {
        self.palette = Some(palette);
        self.json = self.set_json();
    }

    /// Renames the theme; the file follows on [`UserTheme::save`].
    pub fn rename(&mut self, dir: &Path, name: &str) {
        self.name = name.to_string();
        self.file = dir.join(file_name(name));
        self.json = self.set_json();
    }

    /// Writes the file (atomically), removing `old` when the theme was
    /// renamed.
    pub fn save(&self, old: Option<&Path>) -> std::io::Result<()> {
        if let Some(parent) = self.file.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = self.file.with_extension("json.tmp");
        std::fs::write(&tmp, &self.json)?;
        std::fs::rename(&tmp, &self.file)?;
        if let Some(old) = old.filter(|o| *o != self.file) {
            let _ = std::fs::remove_file(old);
        }
        Ok(())
    }

    /// Reads a theme file; `None` when it is not a theme set.
    pub fn read(file: &Path) -> Option<UserTheme> {
        let json = std::fs::read_to_string(file).ok()?;
        let v: Value = serde_json::from_str(&json).ok()?;
        let first = v.get("themes")?.as_array()?.first()?;
        let name = first.get("name")?.as_str()?.to_string();
        let palette = v.get("palette").and_then(Palette::from_json);
        Some(UserTheme {
            file: file.to_path_buf(),
            json,
            name,
            palette,
        })
    }
}

/// Every theme file in `dir`, by name.
pub fn list(dir: &Path) -> Vec<UserTheme> {
    let mut out: Vec<UserTheme> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| UserTheme::read(&p))
        .collect();
    out.sort_by_key(|t| t.name.to_lowercase());
    out
}

/// A file name for a theme: the name with the characters Windows refuses
/// (`<>:"/\|?*`, control characters) replaced, and no leading or trailing
/// dots or spaces.
pub fn file_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '-'
            } else {
                c
            }
        })
        .collect::<String>()
        .trim_matches(['.', ' '])
        .to_string();
    if s.is_empty() {
        s = "theme".into();
    }
    format!("{s}.json")
}

/// `base`, or `base 2`, `base 3`… : the first that `taken` does not hold.
pub fn unique_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(base) {
        return base.to_string();
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|n| !taken(n))
        .expect("a free name")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_sets() {
        let sets: Vec<Value> = super::built_in_sets()
            .iter()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        let names: Vec<&str> = sets
            .iter()
            .flat_map(|s| s["themes"].as_array().unwrap())
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "Catppuccin Latte",
                "Catppuccin Frappé",
                "Catppuccin Macchiato",
                "Catppuccin Mocha",
                "RustNotes Dark",
                "RustNotes Light"
            ]
        );
        // Checked against the files these sets replaced (made by a Python
        // script before): the same bytes.
        let dark = &sets[1]["themes"][0];
        assert_eq!(dark["colors"]["primary.background"], "#de6a3a");
        assert_eq!(dark["colors"]["primary.hover.background"], "#de6a3ae6");
        assert_eq!(dark["colors"]["primary.foreground"], "#121212");
        assert_eq!(
            dark["highlight"]["syntax"]["comment"]["font_style"],
            "italic"
        );
        assert_eq!(dark["colors"].as_object().unwrap().len(), 101);
    }

    #[test]
    fn user_themes_round_trip() {
        let dir = std::env::temp_dir().join(format!("rn-themegen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut p = Palette::built_in("RustNotes Dark").unwrap();
        let mut t = UserTheme::new(&dir, "My: Theme", p.clone());
        assert!(t.file.ends_with("My- Theme.json"));
        assert_eq!(file_name("Dark (mine)"), "Dark (mine).json");
        assert_eq!(file_name(" a/b?. "), "a-b-.json");
        t.save(None).unwrap();
        p.set("mauve", Rgb(1, 2, 3));
        t.set_palette(p.clone());
        let old = t.file.clone();
        t.rename(&dir, "Second");
        t.save(Some(&old)).unwrap();
        let all = list(&dir);
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].name, "Second");
        assert_eq!(all[0].palette.as_ref(), Some(&p));
        assert!(all[0].json.contains("\"primary.background\": \"#010203\""));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn palettes_from_theme_colours() {
        let set: Value = serde_json::from_str(&super::built_in_sets()[1]).unwrap();
        let theme = &set["themes"][0];
        let colors = theme["colors"].as_object().unwrap();
        let p = Palette::from_colors(Mode::Dark, colors);
        let original = Palette::built_in("RustNotes Dark").unwrap();
        for name in [
            "base", "mantle", "crust", "text", "mauve", "blue", "red", "green",
        ] {
            assert_eq!(p.get(name), original.get(name), "{name}");
        }
        // Nothing at all: still a usable palette.
        let p = Palette::from_colors(Mode::Light, &Map::new());
        assert_eq!(p.get("base"), Rgb(255, 255, 255));
    }

    #[test]
    fn colours_and_names() {
        assert_eq!(Rgb::parse("#AbC"), Some(Rgb(0xaa, 0xbb, 0xcc)));
        assert_eq!(Rgb::parse("de6a3a80"), Some(Rgb(0xde, 0x6a, 0x3a)));
        assert_eq!(Rgb::parse("#12345"), None);
        assert_eq!(Rgb::parse("#gggggg"), None);
        assert_eq!(unique_name("A", |n| n == "A" || n == "A 2"), "A 3");
        assert_eq!(file_name("  "), "theme.json");
        let all: Vec<&str> = GROUPS
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|(n, _)| *n))
            .collect();
        assert_eq!(all.len(), 26);
        assert!(NAMES.iter().all(|n| all.contains(n)));
    }
}
