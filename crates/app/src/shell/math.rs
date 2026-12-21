//! Math in the reading view: `$...$` and `$$...$$` typeset by the `math`
//! crate and drawn as SVG images.
//!
//! Typesetting runs on a background thread. Until a formula is ready (or if
//! it cannot be read) the view shows its source, so a note full of formulas
//! never holds up the window.

use gpui::{
    App, AppContext as _, Image, ImageFormat, IntoElement, ParentElement, Rgba, Styled, Window,
    div, img, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::text::{
    InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
    markdown_ast::Node,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

/// Formulas are typeset at this multiple of their shown size, so they stay
/// sharp on high-density screens.
const OVERSAMPLE: f32 = 2.0;

/// Font size of display math relative to the body text.
const DISPLAY_SCALE: f32 = 1.15;

#[derive(Clone)]
enum Formula {
    Pending,
    Ready {
        image: Arc<Image>,
        width: f32,
        height: f32,
        baseline: f32,
    },
    Failed,
}

type Key = (String, bool, u32, u32);

static FORMULAS: LazyLock<Mutex<HashMap<Key, Formula>>> = LazyLock::new(Default::default);

/// Counts finished formulas, so views waiting for one know to look again.
static FINISHED: AtomicU64 = AtomicU64::new(0);

pub(super) fn finished() -> u64 {
    FINISHED.load(Ordering::Relaxed)
}

/// The typeset formula, or `Pending` while a background thread works on it
/// (the window is redrawn when it is done).
fn formula(tex: &str, display: bool, size: f32, color: u32, cx: &mut App) -> Formula {
    let key = (tex.to_string(), display, size.to_bits(), color);
    {
        let mut formulas = FORMULAS.lock().unwrap();
        if let Some(f) = formulas.get(&key) {
            return f.clone();
        }
        if formulas.len() > 4000 {
            formulas.retain(|_, f| matches!(f, Formula::Pending));
        }
        formulas.insert(key.clone(), Formula::Pending);
    }
    let tex = tex.to_string();
    let task = cx.background_spawn(async move {
        match math::render(&tex, display, size * OVERSAMPLE, color) {
            Ok(r) => Formula::Ready {
                image: Arc::new(Image::from_bytes(ImageFormat::Svg, r.svg.into_bytes())),
                width: r.width / OVERSAMPLE,
                height: r.height / OVERSAMPLE,
                baseline: r.baseline / OVERSAMPLE,
            },
            Err(_) => Formula::Failed,
        }
    });
    cx.spawn(async move |cx| {
        let done = task.await;
        FORMULAS.lock().unwrap().insert(key, done);
        FINISHED.fetch_add(1, Ordering::Relaxed);
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
    Formula::Pending
}

/// A formula for the editor, at its font size and in the text colour:
/// `Ok(Some((image, width, height)))` once typeset, `Ok(None)` while it is
/// being typeset (and asked for), `Err(())` if it cannot be.
#[allow(clippy::type_complexity)]
pub(super) fn for_editor(
    tex: &str,
    display: bool,
    cx: &mut App,
) -> Result<Option<(Arc<Image>, f32, f32)>, ()> {
    let size = f32::from(cx.theme().mono_font_size) * if display { DISPLAY_SCALE } else { 1.0 };
    match formula(tex, display, size, text_color(cx), cx) {
        Formula::Ready {
            image,
            width,
            height,
            ..
        } => Ok(Some((image, width, height))),
        Formula::Pending => Ok(None),
        Formula::Failed => Err(()),
    }
}

fn text_color(cx: &App) -> u32 {
    let c = Rgba::from(cx.theme().foreground);
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (byte(c.r) << 16) | (byte(c.g) << 8) | byte(c.b)
}

/// `$$...$$` blocks, centred on their own row.
pub(super) struct DisplayMath;

impl MarkdownPlugin for DisplayMath {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "math-display"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let tex = match node {
            Node::Math(math) => math.value.clone(),
            // `$$x$$` on one line is display math too, as in Obsidian.
            Node::Paragraph(p) => match p.children.as_slice() {
                [Node::InlineMath(math)] if cx.node_source(&p.children[0])?.starts_with("$$") => {
                    math.value.clone()
                }
                _ => return None,
            },
            _ => return None,
        };
        Some(MarkdownNode::new("math-display", tex.clone()).text(format!("$${tex}$$")))
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tex = node.data::<String>().cloned().unwrap_or_default();
        let size = f32::from(window.rem_size()) * DISPLAY_SCALE;
        let color = text_color(cx);
        let row = div().w_full().flex().justify_center().py_2();
        match formula(&tex, true, size, color, cx) {
            Formula::Ready {
                image,
                width,
                height,
                ..
            } => row.child(img(image).w(px(width)).h(px(height))),
            Formula::Pending | Formula::Failed => row.child(
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("$${tex}$$")),
            ),
        }
    }
}

/// `$...$` inside a line, sitting on the text's baseline.
pub(super) struct InlineMath;

impl MarkdownPlugin for InlineMath {
    fn name(&self) -> &str {
        "math-inline"
    }

    fn parse(&self, node: &Node, cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::InlineMath(math) = node else {
            return None;
        };
        let end = node.position()?.end.offset;
        let display = inline_kind(cx.node_source(node)?, &cx.source()[end..])?;
        Some(
            MarkdownNode::new("math-inline", (math.value.clone(), display))
                .text(format!("${}$", math.value)),
        )
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        _window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let (tex, display) = node.data::<(String, bool)>()?;
        let size = f32::from(context.font_size());
        match formula(tex, *display, size, text_color(cx), cx) {
            Formula::Ready {
                image,
                width,
                height,
                baseline,
            } => Some(
                InlineElement::new(img(image).w(px(width)).h(px(height)))
                    .with_baseline(px(baseline)),
            ),
            // The `$...$` source, as plain text, until it is ready.
            Formula::Pending | Formula::Failed => None,
        }
    }
}

/// Whether `$...$` source (`after` is the text that follows it) is math,
/// and whether it is display math (`$$...$$`). Like Obsidian, single-dollar
/// math has no space just inside its dollars and no digit right after, so
/// "costs $5 and $10" stays text. Unclaimed math shows as written.
fn inline_kind(source: &str, after: &str) -> Option<bool> {
    if source.starts_with("$$") {
        return Some(true);
    }
    let inner = source.strip_prefix('$')?.strip_suffix('$')?;
    let spaced = inner.starts_with(char::is_whitespace) || inner.ends_with(char::is_whitespace);
    let digit_after = after.starts_with(|c: char| c.is_ascii_digit());
    (!inner.is_empty() && !spaced && !digit_after).then_some(false)
}

#[cfg(test)]
mod tests {
    use super::inline_kind;

    #[test]
    fn dollar_amounts_are_not_math() {
        assert_eq!(inline_kind("$x^2$", ", and"), Some(false));
        assert_eq!(inline_kind("$$x$$", ""), Some(true));
        assert_eq!(inline_kind("$5 and $", "10"), None);
        assert_eq!(inline_kind("$ x$", ""), None);
        assert_eq!(inline_kind("$x $", ""), None);
        assert_eq!(inline_kind("$x$", "1"), None);
    }
}
