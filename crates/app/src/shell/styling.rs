//! The editor's take on live preview: Obsidian syntax is styled in the
//! source (links, tags, highlights, comments, with their markup dimmed) and
//! links show the same hover preview as in the reading view.
//!
//! The editor cannot hide characters inside a line or draw widgets in it, so
//! the markup stays visible, only quieter.

use super::Shell;
use app_core::reading;
use app_core::styling::{self, Style};
use gpui::{App, Context, FontStyle, HighlightStyle, Hsla, Task, WeakEntity, Window, rgb};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{EditorState, HoverProvider, Rope, TextDecoration};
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
            .panes
            .iter()
            .filter_map(|p| p.active_tab())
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
            let decorations = if text.len() > STYLE_LIMIT {
                Vec::new()
            } else {
                let table = self.link_table();
                let spans = styling::spans(text, &|link| {
                    link.target.is_empty()
                        || app_core::links::resolve_target(&table, &link.target, &path).is_some()
                });
                let theme = cx.theme();
                // The theme's link colour is close to the text colour in the
                // default themes, so links get a clear blue of their own.
                let link = if theme.mode.is_dark() {
                    rgb(0x60a5fa)
                } else {
                    rgb(0x2563eb)
                };
                let looks = Looks {
                    muted: theme.muted_foreground,
                    link: link.into(),
                };
                spans
                    .into_iter()
                    .map(|(range, style)| TextDecoration::new(range, looks.of(style)))
                    .collect()
            };
            let open = self.docs.get_mut(&path).expect("checked above");
            open.decorations.set(decorations, cx);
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
            Style::Highlight => HighlightStyle {
                background_color: Some(Hsla::from(rgb(0xfde047)).opacity(0.5)),
                ..Default::default()
            },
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
