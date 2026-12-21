//! Mermaid diagrams (```` ```mermaid ```` blocks) to SVG with merman.
//! Rendering is pure Rust: no browser or JavaScript. Results are cached by
//! source and appearance, and panics inside the renderer become errors.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, LazyLock, Mutex};

#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    pub svg: String,
    /// Natural size in CSS pixels, from the SVG's `viewBox`.
    pub width: f32,
    pub height: f32,
}

type Key = (String, bool);
type Cache = HashMap<Key, Result<Arc<Rendered>, String>>;

static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Default::default);

/// Diagrams kept in the cache before it is cleared.
const CACHE_LIMIT: usize = 500;
/// Longest source rendered; longer blocks stay as text.
const SOURCE_LIMIT: usize = 64 * 1024;

/// `source` as an SVG drawn for a light or `dark` background. The SVG has
/// no background of its own, so it sits on the note's.
pub fn render(source: &str, dark: bool) -> Result<Arc<Rendered>, String> {
    let key = (source.to_string(), dark);
    if let Some(hit) = CACHE.lock().unwrap().get(&key) {
        return hit.clone();
    }
    let result = if source.len() > SOURCE_LIMIT {
        Err("This diagram is too long to draw.".to_string())
    } else {
        catch_unwind(AssertUnwindSafe(|| draw(source, dark)))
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

fn draw(source: &str, dark: bool) -> Result<Rendered, String> {
    let source = with_theme(source, dark);
    let out = RENDERER
        .render_svg(&source)
        .map_err(|e| first_line(&e.to_string()))?;
    let svg = out.svg().to_string();
    let (width, height) = size(&svg).ok_or("The diagram has no size.")?;
    Ok(Rendered { svg, width, height })
}

/// Mermaid's `dark` or `default` theme, unless the diagram picks its own
/// settings (an `%%{init: ...}%%` line or `---` front matter).
fn with_theme(source: &str, dark: bool) -> String {
    let own = source.trim_start().starts_with("---")
        || source
            .lines()
            .any(|l| l.trim_start().starts_with("%%{") && l.contains("init"));
    if own {
        return source.to_string();
    }
    let theme = if dark { "dark" } else { "default" };
    format!("%%{{init: {{\"theme\": \"{theme}\"}}}}%%\n{source}")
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
            for dark in [false, true] {
                let r = render(src, dark).unwrap();
                assert!(r.svg.contains("<svg"), "{src}");
                assert!(r.width > 10.0 && r.height > 10.0, "{src}: {r:?}");
            }
        }
    }

    #[test]
    fn bad_source_is_an_error_not_a_panic() {
        assert!(render("flowchart LR\n  A --> ", false).is_err());
        assert!(render("not a diagram at all", false).is_err());
        assert!(render(&"flowchart LR\n".repeat(10_000), false).is_err());
    }

    #[test]
    fn dark_diagrams_use_light_ink_unless_the_note_chooses() {
        let src = "flowchart LR\n  A --> B";
        let light = render(src, false).unwrap();
        let dark = render(src, true).unwrap();
        assert_ne!(light.svg, dark.svg);
        assert!(
            with_theme("%%{init: {'theme':'forest'}}%%\nflowchart LR\nA-->B", true)
                .starts_with("%%{init: {'theme'")
        );
        assert!(
            with_theme(
                "---\nconfig:\n  theme: forest\n---\nflowchart LR\nA-->B",
                true
            )
            .starts_with("---")
        );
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
