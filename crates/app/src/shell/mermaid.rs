//! ```` ```mermaid ```` blocks in the reading view, drawn by the `diagram`
//! crate on a background thread. Until a diagram is ready, or if it cannot
//! be drawn, the block shows its source (with the reason underneath).

use gpui::{
    App, AppContext as _, Image, ImageFormat, IntoElement, ObjectFit, ParentElement, Styled,
    StyledImage as _, Window, div, img, prelude::FluentBuilder as _, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::text::{
    MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast::Node,
};
use std::collections::HashMap;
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

type Key = (String, bool);

static DIAGRAMS: LazyLock<Mutex<HashMap<Key, Diagram>>> = LazyLock::new(Default::default);

fn diagram(source: &str, dark: bool, window: &mut Window, cx: &mut App) -> Diagram {
    let key = (source.to_string(), dark);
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
        match diagram::render(&source, dark) {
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
    window
        .spawn(cx, async move |cx| {
            let done = task.await;
            DIAGRAMS.lock().unwrap().insert(key, done);
            cx.update(|window, _| window.refresh()).ok();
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
        if !code
            .lang
            .as_deref()
            .is_some_and(|l| l.eq_ignore_ascii_case("mermaid"))
        {
            return None;
        }
        Some(
            MarkdownNode::new("mermaid", code.value.clone())
                .text(format!("```mermaid\n{}\n```", code.value)),
        )
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let source = node.data::<String>().cloned().unwrap_or_default();
        let dark = cx.theme().is_dark();
        let state = diagram(&source, dark, window, cx);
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
                    Diagram::Failed(e) => Some(format!("Mermaid: {e}")),
                    _ => None,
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
