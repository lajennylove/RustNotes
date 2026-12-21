//! Obsidian theme CSS to app themes. Obsidian themes (`.obsidian/themes/
//! <name>/theme.css`) set CSS variables, documented in the Obsidian
//! developer docs ("CSS variables"): `--background-primary`,
//! `--text-normal`, `--interactive-accent` and so on, under `body`/`:root`
//! (both modes) and `.theme-light`/`.theme-dark`. Only those variables are
//! read; the rest of the stylesheet (selectors for Obsidian's own DOM) has
//! no meaning here. Colours may be hex, `rgb()`/`rgba()`, `hsl()`/`hsla()`,
//! `var()` references (with fallbacks) and simple `calc()`.
//!
//! [`theme_json`] writes the result as a gpui-component theme set, with a
//! light and/or dark theme depending on what the CSS defines.

use std::collections::BTreeMap;

/// CSS variables (without the `--`) per mode.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Imported {
    pub light: BTreeMap<String, String>,
    pub dark: BTreeMap<String, String>,
    /// Whether `.theme-light` / `.theme-dark` rules were present.
    pub has_light: bool,
    pub has_dark: bool,
}

fn strip_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        match rest[i + 2..].find("*/") {
            Some(j) => rest = &rest[i + 2 + j + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// `(selector, declarations)` for every rule, at any `@media`/`@supports`
/// depth (other at-rules are skipped).
fn rules(css: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let b = css.as_bytes();
    let mut i = 0;
    let mut start = 0;
    while i < b.len() {
        match b[i] {
            b'{' => {
                let head = css[start..i].trim().to_string();
                // The matching close brace.
                let mut depth = 1;
                let mut j = i + 1;
                while j < b.len() && depth > 0 {
                    match b[j] {
                        b'{' => depth += 1,
                        b'}' => depth -= 1,
                        _ => {}
                    }
                    j += 1;
                }
                let body = &css[i + 1..j.saturating_sub(1).max(i + 1)];
                if head.starts_with("@media") || head.starts_with("@supports") {
                    out.extend(rules(body));
                } else if !head.starts_with('@') {
                    out.push((head, body.to_string()));
                }
                i = j;
                start = j;
            }
            b';' if css[start..i].trim_start().starts_with('@') => {
                // `@import …;` and the like.
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    out
}

fn declarations(body: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let b = body.as_bytes();
    let mut push = |s: &str| {
        if let Some((k, v)) = s.split_once(':') {
            let k = k.trim();
            if let Some(name) = k.strip_prefix("--") {
                let v = v.trim().trim_end_matches("!important").trim();
                out.push((name.to_string(), v.to_string()));
            }
        }
    };
    for (i, &c) in b.iter().enumerate() {
        match c {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b';' if depth <= 0 => {
                push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    push(&body[start..]);
    out
}

/// Which modes a selector list applies to: (light, dark).
fn modes(selector: &str) -> Option<(bool, bool)> {
    let mut light = false;
    let mut dark = false;
    for part in selector.split(',') {
        let p = part.trim();
        let has = |name: &str| {
            p.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == ':'))
                .any(|w| w == name)
        };
        if has("theme-light") || p.contains(".theme-light") {
            light = true;
        } else if has("theme-dark") || p.contains(".theme-dark") {
            dark = true;
        } else if p == "body" || p == ":root" || p == "html" || p == "body:not(.native-scrollbars)"
        {
            light = true;
            dark = true;
        }
    }
    (light || dark).then_some((light, dark))
}

/// Reads the variables of a theme's CSS.
pub fn parse(css: &str) -> Imported {
    let css = strip_comments(css);
    let mut base: BTreeMap<String, String> = BTreeMap::new();
    let mut out = Imported::default();
    let mut light_only = Vec::new();
    let mut dark_only = Vec::new();
    for (selector, body) in rules(&css) {
        let Some((light, dark)) = modes(&selector) else {
            continue;
        };
        let decls = declarations(&body);
        match (light, dark) {
            (true, true) => base.extend(decls),
            (true, false) => {
                out.has_light = true;
                light_only.extend(decls);
            }
            _ => {
                out.has_dark = true;
                dark_only.extend(decls);
            }
        }
    }
    out.light = base.clone();
    out.light.extend(light_only);
    out.dark = base;
    out.dark.extend(dark_only);
    out
}

/// RGBA, each 0..=1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

impl Color {
    /// `#rrggbb` or `#rrggbbaa`.
    pub fn hex(self) -> String {
        let byte = |v: f64| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let mut s = format!(
            "#{:02x}{:02x}{:02x}",
            byte(self.r),
            byte(self.g),
            byte(self.b)
        );
        if self.a < 1.0 {
            s.push_str(&format!("{:02x}", byte(self.a)));
        }
        s
    }
}

/// Replaces `var(--x, fallback)` with the variable's value, repeatedly.
fn substitute(value: &str, vars: &BTreeMap<String, String>, depth: u32) -> Option<String> {
    if depth > 16 {
        return None;
    }
    let Some(i) = value.find("var(") else {
        return Some(value.to_string());
    };
    // The matching parenthesis.
    let mut level = 0;
    let mut end = None;
    for (j, c) in value[i + 3..].char_indices() {
        match c {
            '(' => level += 1,
            ')' => {
                level -= 1;
                if level == 0 {
                    end = Some(i + 3 + j);
                    break;
                }
            }
            _ => {}
        }
    }
    let end = end?;
    let inner = &value[i + 4..end];
    let (name, fallback) = match inner.split_once(',') {
        Some((n, f)) => (n.trim(), Some(f.trim())),
        None => (inner.trim(), None),
    };
    let name = name.strip_prefix("--")?;
    let replacement = match vars.get(name) {
        Some(v) => substitute(v, vars, depth + 1)?,
        None => substitute(fallback?, vars, depth + 1)?,
    };
    let joined = format!("{}{}{}", &value[..i], replacement, &value[end + 1..]);
    substitute(&joined, vars, depth + 1)
}

/// A number with an optional unit (`%`, `deg`, …).
fn quantity(s: &str) -> Option<(f64, &str)> {
    let s = s.trim();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+' || c == 'e'))
        .unwrap_or(s.len());
    // `e` only as an exponent: "1e3" yes, "deg" handled by the unit.
    let (mut num, mut unit) = s.split_at(split);
    if num.ends_with('e') {
        num = &num[..num.len() - 1];
        unit = &s[num.len()..];
    }
    Some((num.parse().ok()?, unit.trim()))
}

/// Evaluates `calc(...)` (after `var()` substitution): `+ - * /` with
/// the usual precedence and parentheses; units are carried along.
fn calc(src: &str) -> Option<String> {
    fn tokens(s: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = String::new();
        let chars: Vec<char> = s.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let prev_is_value = !cur.is_empty()
                || out.last().is_some_and(|t: &String| {
                    t != "(" && !["+", "-", "*", "/"].contains(&t.as_str())
                });
            if c.is_whitespace() {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            } else if "()*/".contains(c) || (("+-".contains(c)) && prev_is_value && cur.is_empty())
            {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                out.push(c.to_string());
            } else {
                cur.push(c);
            }
            i += 1;
        }
        if !cur.is_empty() {
            out.push(cur);
        }
        out
    }
    fn expr(t: &[String], i: &mut usize) -> Option<(f64, String)> {
        let mut left = term(t, i)?;
        while *i < t.len() && (t[*i] == "+" || t[*i] == "-") {
            let op = t[*i].clone();
            *i += 1;
            let right = term(t, i)?;
            left.0 = if op == "+" {
                left.0 + right.0
            } else {
                left.0 - right.0
            };
            if left.1.is_empty() {
                left.1 = right.1;
            }
        }
        Some(left)
    }
    fn term(t: &[String], i: &mut usize) -> Option<(f64, String)> {
        let mut left = atom(t, i)?;
        while *i < t.len() && (t[*i] == "*" || t[*i] == "/") {
            let op = t[*i].clone();
            *i += 1;
            let right = atom(t, i)?;
            left.0 = if op == "*" {
                left.0 * right.0
            } else if right.0 != 0.0 {
                left.0 / right.0
            } else {
                return None;
            };
            if left.1.is_empty() {
                left.1 = right.1;
            }
        }
        Some(left)
    }
    fn atom(t: &[String], i: &mut usize) -> Option<(f64, String)> {
        let tok = t.get(*i)?.clone();
        *i += 1;
        if tok == "(" {
            let v = expr(t, i)?;
            if t.get(*i).map(String::as_str) == Some(")") {
                *i += 1;
            }
            return Some(v);
        }
        let tok = tok.strip_prefix("calc").unwrap_or(&tok).to_string();
        let (n, unit) = quantity(&tok)?;
        Some((n, unit.to_string()))
    }
    let t = tokens(src);
    let mut i = 0;
    let (n, unit) = expr(&t, &mut i)?;
    (i == t.len()).then(|| format!("{}{unit}", (n * 1000.0).round() / 1000.0))
}

/// Replaces every `calc(...)` in `s` with its value.
fn eval_calcs(s: &str) -> Option<String> {
    let mut s = s.to_string();
    while let Some(i) = s.find("calc(") {
        let mut level = 0;
        let mut end = None;
        for (j, c) in s[i + 4..].char_indices() {
            match c {
                '(' => level += 1,
                ')' => {
                    level -= 1;
                    if level == 0 {
                        end = Some(i + 4 + j);
                        break;
                    }
                }
                _ => {}
            }
        }
        let end = end?;
        let v = calc(&s[i + 5..end])?;
        s.replace_range(i..=end, &v);
    }
    Some(s)
}

fn parse_hex(h: &str) -> Option<Color> {
    let h = h.strip_prefix('#')?;
    let digits: Vec<u32> = h.chars().map(|c| c.to_digit(16)).collect::<Option<_>>()?;
    let (r, g, b, a) = match digits.len() {
        3 => (digits[0] * 17, digits[1] * 17, digits[2] * 17, 255),
        4 => (
            digits[0] * 17,
            digits[1] * 17,
            digits[2] * 17,
            digits[3] * 17,
        ),
        6 => (
            digits[0] * 16 + digits[1],
            digits[2] * 16 + digits[3],
            digits[4] * 16 + digits[5],
            255,
        ),
        8 => (
            digits[0] * 16 + digits[1],
            digits[2] * 16 + digits[3],
            digits[4] * 16 + digits[5],
            digits[6] * 16 + digits[7],
        ),
        _ => return None,
    };
    Some(Color {
        r: r as f64 / 255.0,
        g: g as f64 / 255.0,
        b: b as f64 / 255.0,
        a: a as f64 / 255.0,
    })
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    let h = h.rem_euclid(360.0) / 360.0;
    if s == 0.0 {
        return (l, l, l);
    }
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let f = |t: f64| {
        let t = t.rem_euclid(1.0);
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (f(h + 1.0 / 3.0), f(h), f(h - 1.0 / 3.0))
}

fn named(name: &str) -> Option<Color> {
    let hex = match name.to_ascii_lowercase().as_str() {
        "white" => "#ffffff",
        "black" => "#000000",
        "red" => "#ff0000",
        "green" => "#008000",
        "blue" => "#0000ff",
        "yellow" => "#ffff00",
        "orange" => "#ffa500",
        "purple" => "#800080",
        "gray" | "grey" => "#808080",
        "transparent" => "#00000000",
        _ => return None,
    };
    parse_hex(hex)
}

/// A colour value with its variables resolved.
pub fn color(value: &str, vars: &BTreeMap<String, String>) -> Option<Color> {
    let v = substitute(value, vars, 0)?;
    let v = eval_calcs(&v)?;
    let v = v.trim();
    if v.starts_with('#') {
        return parse_hex(v);
    }
    let (func, args) = match v.split_once('(') {
        Some((f, rest)) => (f.trim().to_ascii_lowercase(), rest.strip_suffix(')')?),
        None => return named(v),
    };
    let parts: Vec<&str> = args
        .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() < 3 {
        return None;
    }
    let alpha = |p: Option<&&str>| -> Option<f64> {
        match p {
            None => Some(1.0),
            Some(p) => {
                let (n, unit) = quantity(p)?;
                Some(if unit == "%" { n / 100.0 } else { n })
            }
        }
    };
    match func.as_str() {
        "rgb" | "rgba" => {
            let ch = |p: &str| -> Option<f64> {
                let (n, unit) = quantity(p)?;
                Some(if unit == "%" { n / 100.0 } else { n / 255.0 })
            };
            Some(Color {
                r: ch(parts[0])?,
                g: ch(parts[1])?,
                b: ch(parts[2])?,
                a: alpha(parts.get(3))?,
            })
        }
        "hsl" | "hsla" => {
            let (h, hu) = quantity(parts[0])?;
            let h = match hu {
                "turn" => h * 360.0,
                "rad" => h.to_degrees(),
                _ => h,
            };
            let pct = |p: &str| -> Option<f64> {
                let (n, unit) = quantity(p)?;
                // Obsidian themes write `--accent-s: 0.5` sometimes; treat a
                // bare fraction as a fraction.
                Some(if unit == "%" || n > 1.0 { n / 100.0 } else { n })
            };
            let (r, g, b) = hsl_to_rgb(
                h,
                pct(parts[1])?.clamp(0.0, 1.0),
                pct(parts[2])?.clamp(0.0, 1.0),
            );
            Some(Color {
                r,
                g,
                b,
                a: alpha(parts.get(3))?,
            })
        }
        _ => None,
    }
}

/// gpui-component theme keys and the Obsidian variables they come from,
/// first match wins.
const MAPPING: &[(&str, &[&str])] = &[
    ("background", &["background-primary"]),
    ("foreground", &["text-normal"]),
    ("border", &["background-modifier-border", "divider-color"]),
    ("input.border", &["background-modifier-border"]),
    ("ring", &["interactive-accent", "color-accent"]),
    ("caret", &["caret-color", "text-normal"]),
    ("selection.background", &["text-selection"]),
    ("muted.background", &["background-secondary"]),
    ("muted.foreground", &["text-muted"]),
    (
        "accent.background",
        &["background-modifier-hover", "interactive-hover"],
    ),
    ("accent.foreground", &["text-normal"]),
    (
        "primary.background",
        &["interactive-accent", "color-accent"],
    ),
    ("primary.foreground", &["text-on-accent"]),
    (
        "primary.hover.background",
        &["interactive-accent-hover", "interactive-accent"],
    ),
    ("primary.active.background", &["interactive-accent"]),
    (
        "secondary.background",
        &["interactive-normal", "background-secondary"],
    ),
    ("secondary.foreground", &["text-normal"]),
    (
        "secondary.hover.background",
        &["interactive-hover", "background-modifier-hover"],
    ),
    (
        "secondary.active.background",
        &["background-modifier-active-hover", "interactive-hover"],
    ),
    ("popover.background", &["background-primary"]),
    ("popover.foreground", &["text-normal"]),
    ("list.background", &["background-primary"]),
    (
        "list.active.background",
        &[
            "background-modifier-active-hover",
            "background-modifier-hover",
        ],
    ),
    ("list.hover.background", &["background-modifier-hover"]),
    ("list.active.border", &["interactive-accent"]),
    ("sidebar.background", &["background-secondary"]),
    ("sidebar.foreground", &["text-normal"]),
    (
        "sidebar.border",
        &["divider-color", "background-modifier-border"],
    ),
    ("sidebar.accent.background", &["background-modifier-hover"]),
    ("sidebar.accent.foreground", &["text-normal"]),
    ("sidebar.primary.background", &["interactive-accent"]),
    ("sidebar.primary.foreground", &["text-on-accent"]),
    (
        "tab_bar.background",
        &[
            "tab-container-background",
            "background-secondary-alt",
            "background-secondary",
        ],
    ),
    (
        "tab.background",
        &["tab-container-background", "background-secondary"],
    ),
    ("tab.foreground", &["text-muted"]),
    ("tab.active.background", &["background-primary"]),
    ("tab.active.foreground", &["text-normal"]),
    (
        "title_bar.background",
        &[
            "titlebar-background",
            "background-secondary-alt",
            "background-secondary",
        ],
    ),
    (
        "title_bar.border",
        &["divider-color", "background-modifier-border"],
    ),
    (
        "status_bar.background",
        &["status-bar-background", "background-secondary"],
    ),
    (
        "status_bar.border",
        &["status-bar-border-color", "divider-color"],
    ),
    (
        "window.border",
        &["divider-color", "background-modifier-border"],
    ),
    ("scrollbar.thumb.background", &["scrollbar-thumb-bg"]),
    (
        "scrollbar.thumb.hover.background",
        &["scrollbar-active-thumb-bg"],
    ),
    ("table.head.background", &["background-secondary"]),
    (
        "table.row.border",
        &["table-border-color", "background-modifier-border"],
    ),
    ("link", &["link-color", "text-accent"]),
    (
        "link.hover",
        &["link-color-hover", "text-accent-hover", "text-accent"],
    ),
    ("danger.background", &["text-error", "color-red"]),
    ("danger.foreground", &["text-on-accent"]),
    ("success.background", &["text-success", "color-green"]),
    (
        "warning.background",
        &["text-warning", "color-orange", "color-yellow"],
    ),
    ("info.background", &["color-blue", "text-accent"]),
    ("base.red", &["color-red"]),
    ("base.green", &["color-green"]),
    ("base.blue", &["color-blue"]),
    ("base.yellow", &["color-yellow"]),
    ("base.magenta", &["color-purple", "color-pink"]),
    ("base.cyan", &["color-cyan"]),
    ("drop_target.background", &["background-modifier-hover"]),
];

/// The gpui-component colours for one mode, as `(key, #hex)`.
pub fn colors(vars: &BTreeMap<String, String>) -> Vec<(&'static str, String)> {
    MAPPING
        .iter()
        .filter_map(|(key, names)| {
            names
                .iter()
                .find_map(|n| color(vars.get(*n)?, vars))
                .map(|c| (*key, c.hex()))
        })
        .collect()
}

/// A gpui-component theme set (JSON) named `name`: "`name` Light" and/or
/// "`name` Dark", for the modes the CSS styles. `None` when it sets
/// neither background nor text colours.
pub fn theme_json(name: &str, imported: &Imported) -> Option<String> {
    let mut themes = Vec::new();
    // A theme with only `body` rules applies to both modes; with mode
    // rules, only the modes it styles.
    let neither = !imported.has_light && !imported.has_dark;
    for (mode, vars, styled) in [
        ("light", &imported.light, imported.has_light),
        ("dark", &imported.dark, imported.has_dark),
    ] {
        if !(styled || neither) {
            continue;
        }
        let colors = colors(vars);
        if !colors
            .iter()
            .any(|(k, _)| *k == "background" || *k == "foreground")
        {
            continue;
        }
        let mut map = serde_json::Map::new();
        for (k, v) in colors {
            map.insert(k.to_string(), serde_json::Value::String(v));
        }
        let title = if mode == "light" { "Light" } else { "Dark" };
        themes.push(serde_json::json!({
            "name": format!("{name} {title}"),
            "mode": mode,
            "colors": map,
        }));
    }
    if themes.is_empty() {
        return None;
    }
    Some(
        serde_json::json!({
            "name": name,
            "author": "Imported from an Obsidian theme",
            "themes": themes,
        })
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const CSS: &str = r#"
/* A theme */
@import url("x.css");
body {
  --accent-h: 254;
  --accent-s: 80%;
  --accent-l: 68%;
  --color-red: #e93147;
  --interactive-accent: hsl(var(--accent-h), var(--accent-s), var(--accent-l));
  --interactive-accent-hover: hsl(var(--accent-h), var(--accent-s), calc(var(--accent-l) + 5%));
}
.theme-dark {
  --background-primary: #1e1e1e;
  --background-secondary: rgb(38, 38, 38);
  --text-normal: rgba(220, 221, 222, 1);
  --text-muted: var(--missing, #999);
  --background-modifier-hover: rgba(255 255 255 / 7%);
}
.theme-light, .theme-light.is-mobile {
  --background-primary: white;
  --text-normal: #222;
}
@media (max-width: 400px) { .theme-dark { --text-faint: #666; } }
.workspace-leaf { color: red; }
"#;

    #[test]
    fn reads_variables_per_mode() {
        let t = parse(CSS);
        assert!(t.has_light && t.has_dark);
        assert_eq!(t.dark["background-primary"], "#1e1e1e");
        assert_eq!(t.light["background-primary"], "white");
        assert_eq!(t.dark["accent-h"], "254");
        assert_eq!(t.dark["text-faint"], "#666");
        assert!(!t.light.contains_key("text-faint"));
    }

    #[test]
    fn resolves_colours() {
        let t = parse(CSS);
        let c = |name: &str| color(&t.dark[name], &t.dark).unwrap().hex();
        assert_eq!(c("background-secondary"), "#262626");
        assert_eq!(c("text-normal"), "#dcddde");
        assert_eq!(c("text-muted"), "#999999");
        assert_eq!(c("background-modifier-hover"), "#ffffff12");
        assert_eq!(c("interactive-accent"), "#8b6cef");
        // Lightness 68% + 5%.
        assert_eq!(c("interactive-accent-hover"), "#9d83f1");
        assert_eq!(calc("10px + 2 * (3px - 1px)").unwrap(), "14px");
        assert_eq!(
            color("hsl(0.5turn, 100%, 50%)", &BTreeMap::new())
                .unwrap()
                .hex(),
            "#00ffff"
        );
        assert!(color("var(--nope)", &BTreeMap::new()).is_none());
    }

    #[test]
    fn writes_a_theme_set() {
        let json = theme_json("Purple", &parse(CSS)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        let themes = v["themes"].as_array().unwrap();
        assert_eq!(themes.len(), 2);
        assert_eq!(themes[0]["name"], "Purple Light");
        assert_eq!(themes[0]["colors"]["background"], "#ffffff");
        assert_eq!(themes[1]["mode"], "dark");
        assert_eq!(themes[1]["colors"]["primary.background"], "#8b6cef");
        assert_eq!(themes[1]["colors"]["base.red"], "#e93147");
        // Dark only.
        let dark = theme_json("D", &parse(".theme-dark{--background-primary:#000}")).unwrap();
        assert!(!dark.contains("\"light\""));
        // Nothing usable.
        assert!(theme_json("N", &parse(".markdown { color: red }")).is_none());
    }
}
