//! ```` ```mermaid ```` blocks in the reading view, drawn by the `diagram`
//! crate on a background thread. Until a diagram is ready, or if it cannot
//! be drawn, the block shows its source (with the reason underneath).
//! ```` ```excalidraw ```` blocks (Excalidraw plugin drawings, made by
//! `app_core::reading`) go the same way through `diagram::excalidraw`.

use gpui::{
    App, AppContext as _, Image, ImageFormat, IntoElement, ObjectFit, ParentElement, Styled,
    StyledImage as _, Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::text::{
    MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast::Node,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

#[derive(Clone)]
enum Diagram {
    Pending,
    Ready {
        image: Arc<Image>,
        width: f32,
        height: f32,
    },
    Failed(String),
}

type Key = (bool, String, diagram::Look);

static DIAGRAMS: LazyLock<Mutex<HashMap<Key, Diagram>>> = LazyLock::new(Default::default);

/// Counts finished diagrams, so views waiting for one know to look again.
static FINISHED: AtomicU64 = AtomicU64::new(0);

pub(super) fn finished() -> u64 {
    FINISHED.load(Ordering::Relaxed)
}

/// A Mermaid diagram for the editor in the theme's look: `Ok(Some((image,
/// width, height)))` once drawn, `Ok(None)` while it is being drawn (and
/// asked for), `Err(())` if it cannot be drawn.
#[allow(clippy::type_complexity)]
pub(super) fn for_editor(source: &str, cx: &mut App) -> Result<Option<(Arc<Image>, f32, f32)>, ()> {
    let look = super::theme::diagram_look(cx);
    match diagram(false, source, look, cx) {
        Diagram::Ready {
            image,
            width,
            height,
        } => Ok(Some((image, width, height))),
        Diagram::Pending => Ok(None),
        Diagram::Failed(_) => Err(()),
    }
}

/// An Excalidraw drawing for the editor, from its block source (`kind`,
/// a line break, the data); same results as [`for_editor`].
#[allow(clippy::type_complexity)]
pub(super) fn scene_for_editor(
    source: &str,
    cx: &mut App,
) -> Result<Option<(Arc<Image>, f32, f32)>, ()> {
    let look = super::theme::diagram_look(cx);
    match diagram(true, source, look, cx) {
        Diagram::Ready {
            image,
            width,
            height,
        } => Ok(Some((image, width, height))),
        Diagram::Pending => Ok(None),
        Diagram::Failed(_) => Err(()),
    }
}

/// Drawing files' block sources, read on the background executor, per vault
/// generation (so an edited drawing is read again): `None` while reading,
/// `Some(None)` if the file holds no drawing.
type Sources = HashMap<(PathBuf, u64), Option<Option<String>>>;
static SOURCES: LazyLock<Mutex<Sources>> = LazyLock::new(Default::default);

/// The drawing in an Excalidraw file for the editor; same results as
/// [`for_editor`]. The file is read in the background first.
#[allow(clippy::type_complexity)]
pub(super) fn drawing_file_for_editor(
    path: &Path,
    generation: u64,
    cx: &mut App,
) -> Result<Option<(Arc<Image>, f32, f32)>, ()> {
    let key = (path.to_path_buf(), generation);
    let known = {
        let mut sources = SOURCES.lock().unwrap();
        let known = sources.get(&key).cloned();
        if known.is_none() {
            sources.retain(|(_, g), _| *g == generation);
            sources.insert(key.clone(), None);
        }
        known
    };
    match known {
        Some(Some(Some(source))) => scene_for_editor(&source, cx),
        Some(Some(None)) => Err(()),
        Some(None) => Ok(None),
        None => {
            let task = cx.background_spawn(async move {
                let text = std::fs::read_to_string(&key.0).ok()?;
                let (kind, data) = app_core::reading::excalidraw_drawing(&text)?;
                Some(format!("{kind}\n{data}"))
            });
            let key = (path.to_path_buf(), generation);
            cx.spawn(async move |cx| {
                let source = task.await;
                SOURCES.lock().unwrap().insert(key, Some(source));
                FINISHED.fetch_add(1, Ordering::Relaxed);
                cx.update(|cx| cx.refresh_windows());
            })
            .detach();
            Ok(None)
        }
    }
}

fn diagram(excalidraw: bool, source: &str, look: diagram::Look, cx: &mut App) -> Diagram {
    let key = (excalidraw, source.to_string(), look.clone());
    {
        let mut diagrams = DIAGRAMS.lock().unwrap();
        if let Some(d) = diagrams.get(&key) {
            return d.clone();
        }
        if diagrams.len() > 500 {
            diagrams.retain(|_, d| matches!(d, Diagram::Pending));
        }
        diagrams.insert(key.clone(), Diagram::Pending);
    }
    let source = source.to_string();
    let task = cx.background_spawn(async move {
        let result = if excalidraw {
            // First line: the plugin's block kind (`json`, `compressed-json`).
            let (kind, data) = source.split_once('\n').unwrap_or((source.as_str(), ""));
            diagram::excalidraw::scene(kind, data)
                .and_then(|json| diagram::excalidraw::render(&json))
                .map(Arc::new)
        } else {
            diagram::render(&source, &look)
        };
        match result {
            Ok(r) => Diagram::Ready {
                image: Arc::new(Image::from_bytes(
                    ImageFormat::Svg,
                    r.svg.clone().into_bytes(),
                )),
                width: r.width,
                height: r.height,
            },
            Err(e) => Diagram::Failed(e),
        }
    });
    cx.spawn(async move |cx| {
        let done = task.await;
        DIAGRAMS.lock().unwrap().insert(key, done);
        FINISHED.fetch_add(1, Ordering::Relaxed);
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
    Diagram::Pending
}

pub(super) struct Mermaid;

impl MarkdownPlugin for Mermaid {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "mermaid"
    }

    fn parse(&self, node: &Node, _cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Code(code) = node else {
            return None;
        };
        let lang = code.lang.as_deref()?;
        let excalidraw = if lang.eq_ignore_ascii_case("mermaid") {
            false
        } else if lang == "excalidraw" {
            true
        } else {
            return None;
        };
        let text = if excalidraw {
            "[Excalidraw drawing]".to_string()
        } else {
            format!("```mermaid\n{}\n```", code.value)
        };
        Some(MarkdownNode::new("mermaid", (excalidraw, code.value.clone())).text(text))
    }

    fn render(&self, node: &MarkdownNode, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (excalidraw, source) = node.data::<(bool, String)>().cloned().unwrap_or_default();
        let look = super::theme::diagram_look(cx);
        let state = diagram(excalidraw, &source, look, cx);
        let theme = cx.theme();
        let row = div().w_full().flex().justify_center().py_2();
        match state {
            Diagram::Ready {
                image,
                width,
                height,
            } => row.child(
                img(image)
                    .w(px(width))
                    .h(px(height))
                    .max_w_full()
                    .object_fit(ObjectFit::Contain),
            ),
            Diagram::Pending | Diagram::Failed(_) => {
                let error = match &state {
                    Diagram::Failed(e) if excalidraw => Some(format!("Excalidraw: {e}")),
                    Diagram::Failed(e) => Some(format!("Mermaid: {e}")),
                    _ => None,
                };
                // A drawing's data means nothing to read: say what it is.
                let source = if excalidraw {
                    match &state {
                        Diagram::Pending => "Drawing…".to_string(),
                        _ => "This drawing could not be shown.".to_string(),
                    }
                } else {
                    source
                };
                div()
                    .w_full()
                    .my_2()
                    .p_3()
                    .rounded_md()
                    .bg(theme.secondary)
                    .font_family(theme.mono_font_family.clone())
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(source)
                    .when_some(error, |d, e| {
                        d.child(div().pt_2().text_color(theme.danger).child(e))
                    })
            }
        }
    }
}
