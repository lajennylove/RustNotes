//! Obsidian syntax styled in the editor (links, tags, comments, with their
//! markup dimmed; `==highlights==` filled, `~~strikethrough~~` struck) and
//! link hover previews like the reading view's. Live Preview
//! (`live_preview.rs`) hides the markup on top of this.
//!
//! Highlights are range fills, not text backgrounds: the editor paints
//! fills the way it paints search matches.

use super::Shell;
use app_core::reading;
use app_core::styling::{self, Style};
use gpui::{
    App, Context, FontStyle, HighlightStyle, Hsla, StrikethroughStyle, Task, WeakEntity, Window, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{
    EditorState, HoverProvider, RangeDecoration, RangeDecorationStyle, Rope, TextDecoration,
};
use std::sync::Arc;

/// Longest note styled, in bytes; beyond it the editor shows plain
/// Markdown highlighting only, so typing stays fast.
const STYLE_LIMIT: usize = 256 * 1024;

impl Shell {
    /// The vault's link table, rebuilt only when the file list changes.
    pub(super) fn link_table(&self) -> Arc<resolve::LinkTable> {
        let generation = self.live.generation();
        let mut cache = self.link_table.borrow_mut();
        if let Some((g, table)) = cache.as_ref()
            && *g == generation
        {
            return table.clone();
        }
        let table = Arc::new(resolve::LinkTable::new(
            self.live.files().into_iter().map(|f| f.rel),
        ));
        *cache = Some((generation, table.clone()));
        table
    }

    /// Restyles the notes shown in editors whose text or vault changed.
    pub(super) fn prepare_styling(&mut self, cx: &mut Context<Self>) {
        let generation = self.live.generation();
        let shown: Vec<String> = self
            .workspace
            .shown_tabs()
            .into_iter()
            .map(|(p, t)| &self.workspace.panes[p].tabs[t])
            .filter(|t| !t.reading)
            .filter_map(|t| t.path.clone())
            .collect();
        for path in shown {
            let Some(open) = self.docs.get(&path) else {
                continue;
            };
            if !open.restyle && open.styled_generation == generation {
                continue;
            }
            let text = open.doc.text();
            let (decorations, fills) = if text.len() > STYLE_LIMIT {
                (Vec::new(), Vec::new())
            } else {
                let table = self.link_table();
                let spans = styling::spans(text, &|link| {
                    link.target.is_empty()
                        || app_core::links::resolve_target(&table, &link.target, &path).is_some()
                });
                let looks = Looks {
                    muted: cx.theme().muted_foreground,
                    link: super::theme::link_color(cx),
                };
                let highlight = super::theme::highlight_color(cx);
                let fills = spans
                    .iter()
                    .filter(|(_, style)| *style == Style::Highlight)
                    .map(|(range, _)| {
                        RangeDecoration::new(range.clone())
                            .with_style(RangeDecorationStyle::Fill)
                            .with_color(highlight)
                    })
                    .collect();
                let struck = HighlightStyle {
                    strikethrough: Some(StrikethroughStyle {
                        thickness: px(1.),
                        color: None,
                    }),
                    ..Default::default()
                };
                let mut decorations: Vec<TextDecoration> = spans
                    .into_iter()
                    .map(|(range, style)| TextDecoration::new(range, looks.of(style)))
                    .collect();
                // Struck text may hold links: its own decorations, sharing
                // no property with those.
                decorations.extend(
                    app_core::livepreview::struck(text)
                        .into_iter()
                        .map(|r| TextDecoration::new(r, struck)),
                );
                decorations.sort_by_key(|d| (d.range.start, d.range.end));
                (decorations, fills)
            };
            let open = self.docs.get_mut(&path).expect("checked above");
            open.decorations.set(decorations, cx);
            open.fills.set(fills, cx);
            open.restyle = false;
            open.styled_generation = generation;
        }
    }

    /// The preview shown when the pointer rests on a link in `editor`.
    fn editor_link_preview(
        &self,
        editor: &WeakEntity<EditorState>,
        text: &str,
        offset: usize,
    ) -> Option<String> {
        let (path, _) = self
            .docs
            .iter()
            .find(|(_, o)| o.editor.downgrade() == *editor)?;
        let at = app_core::links::link_at(text, offset)?;
        let url = if at.target.is_empty() {
            reading::file_url(path, at.subpath.as_deref())
        } else {
            match app_core::links::resolve_target(&self.link_table(), &at.target, path) {
                Some(target) => reading::file_url(&target, at.subpath.as_deref()),
                None => reading::new_url(&at.target),
            }
        };
        Some(self.preview_markdown(&url))
    }
}

struct Looks {
    muted: Hsla,
    link: Hsla,
}

impl Looks {
    fn of(&self, style: Style) -> HighlightStyle {
        match style {
            Style::Markup => HighlightStyle {
                color: Some(self.muted),
                ..Default::default()
            },
            Style::Link => HighlightStyle {
                color: Some(self.link),
                ..Default::default()
            },
            Style::Unresolved => HighlightStyle {
                color: Some(self.link.opacity(0.6)),
                ..Default::default()
            },
            Style::Tag => HighlightStyle {
                color: Some(self.link),
                background_color: Some(self.link.opacity(0.1)),
                ..Default::default()
            },
            // Filled by a range decoration (see the module docs).
            Style::Highlight => HighlightStyle::default(),
            Style::Comment => HighlightStyle {
                color: Some(self.muted),
                font_style: Some(FontStyle::Italic),
                ..Default::default()
            },
        }
    }
}

/// Hover previews of links in an editor.
pub(super) struct LinkHover {
    pub(super) shell: WeakEntity<Shell>,
    pub(super) editor: WeakEntity<EditorState>,
}

impl HoverProvider for LinkHover {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Option<lsp_types::Hover>>> {
        let markdown = self.shell.upgrade().and_then(|shell| {
            shell
                .read(cx)
                .editor_link_preview(&self.editor, &text.to_string(), offset)
        });
        Task::ready(Ok(markdown.map(|value| lsp_types::Hover {
            contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value,
            }),
            range: None,
        })))
    }
}
