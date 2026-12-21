//! Mermaid diagrams (```` ```mermaid ```` blocks) to SVG with merman.
//! Rendering is pure Rust: no browser or JavaScript. Results are cached by
//! source and appearance, and panics inside the renderer become errors.
//! [`excalidraw`] draws Excalidraw scenes; [`pdf`] renders PDF pages.

pub mod excalidraw;
pub mod pdf;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

thread_local! {
    static CATCHING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Whether this thread is inside one of this crate's panic guards: a panic
/// there becomes an error, so a crash reporter should not report it.
pub fn catching() -> bool {
    CATCHING.with(|c| c.get() > 0)
}

/// Runs `f`, turning a panic into `Err`, with [`catching`] true meanwhile.
pub(crate) fn guard<R>(f: impl FnOnce() -> R) -> std::thread::Result<R> {
    CATCHING.with(|c| c.set(c.get() + 1));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    CATCHING.with(|c| c.set(c.get() - 1));
    result
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    pub svg: String,
    /// Natural size in CSS pixels, from the SVG's `viewBox`.
    pub width: f32,
    pub height: f32,
}

/// How diagrams are coloured: one of Mermaid's own themes, or the app
/// theme's colours through Mermaid's `base` theme.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Look {
    Preset { dark: bool },
    Palette(Palette),
}

/// Colours as `0xRRGGBB`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Palette {
    pub dark: bool,
    pub background: u32,
    pub text: u32,
    /// Node fill, its border, and edges.
    pub node: u32,
    pub border: u32,
    pub line: u32,
    pub secondary: u32,
    pub tertiary: u32,
    pub note: u32,
    /// Pie slices and other series, in order.
    pub series: Vec<u32>,
}

impl Look {
    /// The `%%{init}%%` line put in front of diagrams that set no theme.
    pub fn directive(&self) -> String {
        match self {
            Look::Preset { dark } => {
                let theme = if *dark { "dark" } else { "default" };
                format!("%%{{init: {{\"theme\": \"{theme}\"}}}}%%")
            }
            Look::Palette(p) => {
                let hex = |c: u32| format!("\"#{c:06x}\"");
                let mut vars = vec![
                    format!("\"darkMode\": {}", p.dark),
                    format!("\"background\": {}", hex(p.background)),
                    format!("\"primaryColor\": {}", hex(p.node)),
                    format!("\"primaryTextColor\": {}", hex(p.text)),
                    format!("\"primaryBorderColor\": {}", hex(p.border)),
                    format!("\"lineColor\": {}", hex(p.line)),
                    format!("\"secondaryColor\": {}", hex(p.secondary)),
                    format!("\"tertiaryColor\": {}", hex(p.tertiary)),
                    format!("\"textColor\": {}", hex(p.text)),
                    format!("\"titleColor\": {}", hex(p.text)),
                    format!("\"noteBkgColor\": {}", hex(p.note)),
                    format!("\"noteTextColor\": {}", hex(p.text)),
                    format!("\"edgeLabelBackground\": {}", hex(p.background)),
                    format!("\"pieStrokeColor\": {}", hex(p.background)),
                    format!("\"pieOuterStrokeColor\": {}", hex(p.border)),
                    format!("\"pieTitleTextColor\": {}", hex(p.text)),
                    format!("\"pieLegendTextColor\": {}", hex(p.text)),
                ];
                for (i, c) in p.series.iter().take(12).enumerate() {
                    vars.push(format!("\"pie{}\": {}", i + 1, hex(*c)));
                }
                format!(
                    "%%{{init: {{\"theme\": \"base\", \"themeVariables\": {{{}}}}}}}%%",
                    vars.join(", ")
                )
            }
        }
    }
}

type Key = (String, Look);
type Cache = HashMap<Key, Result<Arc<Rendered>, String>>;

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

/// Diagrams kept in the cache before it is cleared.
const CACHE_LIMIT: usize = 500;
/// Longest source rendered; longer blocks stay as text.
const SOURCE_LIMIT: usize = 64 * 1024;

/// `source` as an SVG coloured by `look`. The SVG has no background of its
/// own, so it sits on the note's.
pub fn render(source: &str, look: &Look) -> Result<Arc<Rendered>, String> {
    let key = (source.to_string(), look.clone());
    if let Some(hit) = CACHE.lock().unwrap().get(&key) {
        return hit.clone();
    }
    let result = if source.len() > SOURCE_LIMIT {
        Err("This diagram is too long to draw.".to_string())
    } else {
        guard(|| draw(source, look))
            .unwrap_or_else(|_| Err("The diagram could not be drawn.".to_string()))
            .map(Arc::new)
    };
    let mut cache = CACHE.lock().unwrap();
    if cache.len() >= CACHE_LIMIT {
        cache.clear();
    }
    cache.insert(key, result.clone());
    result
}

/// One renderer for all diagrams; it keeps merman's engine caches warm.
static RENDERER: LazyLock<merman::Renderer> = LazyLock::new(merman::Renderer::new);

fn draw(source: &str, look: &Look) -> Result<Rendered, String> {
    let source = with_theme(source, look);
    let out = RENDERER
        .render_svg(&source)
        .map_err(|e| first_line(&e.to_string()))?;
    let svg = out.svg().to_string();
    let (width, height) = size(&svg).ok_or("The diagram has no size.")?;
    Ok(Rendered { svg, width, height })
}

/// `look`'s theme, unless the diagram picks its own settings (an
/// `%%{init: ...}%%` line or `---` front matter).
fn with_theme(source: &str, look: &Look) -> String {
    let own = source.trim_start().starts_with("---")
        || source
            .lines()
            .any(|l| l.trim_start().starts_with("%%{") && l.contains("init"));
    if own {
        return source.to_string();
    }
    format!("{}\n{source}", look.directive())
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or(s).to_string()
}

/// Width and height from the root element's `viewBox`.
fn size(svg: &str) -> Option<(f32, f32)> {
    let start = svg.find("<svg")?;
    let tag = &svg[start..start + svg[start..].find('>')?];
    let at = tag.find("viewBox=\"")? + 9;
    let nums: Vec<f32> = tag[at..at + tag[at..].find('"')?]
        .split([' ', ','])
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    match nums.as_slice() {
        [_, _, w, h] if *w > 0.0 && *h > 0.0 => Some((*w, *h)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagrams_become_svg() {
        for src in [
            "flowchart LR\n  A[Start] --> B{Ok?}\n  B -- yes --> C[Done]",
            "sequenceDiagram\n  Alice->>Bob: Hello\n  Bob-->>Alice: Hi",
            "pie title Pets\n  \"Dogs\" : 3\n  \"Cats\" : 2",
        ] {
            for look in [LIGHT, DARK, mocha()] {
                let r = render(src, &look).unwrap();
                assert!(r.svg.contains("<svg"), "{src}");
                assert!(r.width > 10.0 && r.height > 10.0, "{src}: {r:?}");
            }
        }
    }

    #[test]
    fn bad_source_is_an_error_not_a_panic() {
        assert!(render("flowchart LR\n  A --> ", &LIGHT).is_err());
        assert!(render("not a diagram at all", &LIGHT).is_err());
        assert!(render(&"flowchart LR\n".repeat(10_000), &LIGHT).is_err());
    }

    #[test]
    fn dark_diagrams_use_light_ink_unless_the_note_chooses() {
        let src = "flowchart LR\n  A --> B";
        let light = render(src, &LIGHT).unwrap();
        let dark = render(src, &DARK).unwrap();
        assert_ne!(light.svg, dark.svg);
        assert!(
            with_theme("%%{init: {'theme':'forest'}}%%\nflowchart LR\nA-->B", &DARK)
                .starts_with("%%{init: {'theme'")
        );
        assert!(
            with_theme(
                "---\nconfig:\n  theme: forest\n---\nflowchart LR\nA-->B",
                &DARK
            )
            .starts_with("---")
        );
    }

    const LIGHT: Look = Look::Preset { dark: false };
    const DARK: Look = Look::Preset { dark: true };

    fn mocha() -> Look {
        Look::Palette(Palette {
            dark: true,
            background: 0x1e1e2e,
            text: 0xcdd6f4,
            node: 0x313244,
            border: 0xcba6f7,
            line: 0x9399b2,
            secondary: 0x45475a,
            tertiary: 0x181825,
            note: 0x45475a,
            series: vec![0xf38ba8, 0xa6e3a1, 0x89b4fa],
        })
    }

    #[test]
    fn palette_colours_reach_the_svg() {
        let flow = render("flowchart LR\n  A[Start] --> B[End]", &mocha()).unwrap();
        let svg = flow.svg.to_ascii_lowercase();
        assert!(svg.contains("#313244") && svg.contains("#cba6f7"), "{svg}");
        let pie = render("pie\n  \"a\" : 1\n  \"b\" : 2", &mocha()).unwrap();
        let svg = pie.svg.to_ascii_lowercase();
        assert!(svg.contains("#f38ba8") && svg.contains("#a6e3a1"), "{svg}");
    }

    #[test]
    fn size_reads_the_view_box() {
        assert_eq!(
            size("<svg xmlns=\"x\" viewBox=\"0 0 120.5 80\">"),
            Some((120.5, 80.0))
        );
        assert_eq!(size("<svg viewBox=\"0,0,0,5\">"), None);
    }
}
