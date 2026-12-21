//! Search pane (Obsidian's "Search in all files"), using the `search` crate's
//! query syntax. Runs off the UI thread; typing cancels the previous search.

use super::Shell;
use gpui::{
    Context, Entity, FontWeight, HighlightStyle, MouseButton, MouseDownEvent, SharedString,
    StyledText, Window, div, prelude::*, px, uniform_list,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputEvent, InputState, Position};
use rayon::prelude::*;
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Results shown (the count reports all of them).
const MAX_SHOWN: usize = 500;
const DEBOUNCE: Duration = Duration::from_millis(120);
const SNIPPET_CHARS: usize = 120;

#[derive(Debug, Clone)]
pub(super) struct SearchHit {
    pub path: String,
    pub matches: usize,
    /// First matching line, trimmed, with the match ranges inside it.
    pub snippet: SharedString,
    pub snippet_marks: Vec<Range<usize>>,
    /// 0-based line and column (in characters) of the first match.
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone, Default)]
pub(super) struct SearchState {
    pub hits: Vec<SearchHit>,
    pub total: usize,
    pub message: Option<SharedString>,
    pub running: bool,
}

fn run(live: &live::LiveVault, query: &str) -> Result<(Vec<SearchHit>, usize, Duration), String> {
    let started = Instant::now();
    let query = search::Query::parse(query, false).map_err(|e| e.0)?;
    if query.is_empty() {
        return Ok((Vec::new(), 0, started.elapsed()));
    }
    let files = live.markdown_under("");
    let data: Vec<Option<Arc<live::NoteData>>> =
        files.par_iter().map(|f| live.load(f).ok()).collect();
    let notes: Vec<search::Note> = files
        .iter()
        .zip(&data)
        .map(|(f, d)| search::Note::new(&f.rel, d.as_deref().map(|d| d.text.as_str())))
        .collect();
    let hits = query.search(&notes, search::Sort::NameAsc);
    let total = hits.len();
    let shown = hits
        .into_iter()
        .take(MAX_SHOWN)
        .map(|hit| {
            let note = &notes[hit.index];
            let text = note.text.unwrap_or("");
            let marks = query.highlights(note);
            let (snippet, snippet_marks, line, column) = match marks.first() {
                Some(first) => {
                    let start = text[..first.start].rfind('\n').map_or(0, |i| i + 1);
                    let end = text[first.start..]
                        .find('\n')
                        .map_or(text.len(), |i| first.start + i);
                    let raw = &text[start..end];
                    let lead = raw.len() - raw.trim_start().len();
                    let body = raw.trim();
                    let cut = body
                        .char_indices()
                        .nth(SNIPPET_CHARS)
                        .map_or(body.len(), |(i, _)| i);
                    let body = &body[..cut];
                    let base = start + lead;
                    let in_snippet = marks
                        .iter()
                        .filter(|m| m.start >= base && m.end <= base + body.len())
                        .map(|m| m.start - base..m.end - base)
                        .collect();
                    let line = text[..first.start].matches('\n').count() as u32;
                    let column = text[start..first.start].chars().count() as u32;
                    (body.to_string(), in_snippet, line, column)
                }
                None => (String::new(), Vec::new(), 0, 0),
            };
            SearchHit {
                path: hit.path,
                matches: marks.len(),
                snippet: snippet.into(),
                snippet_marks,
                line,
                column,
            }
        })
        .collect();
    Ok((shown, total, started.elapsed()))
}

impl Shell {
    pub(super) fn on_search_input(
        &mut self,
        _input: &Entity<InputState>,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::Change) {
            self.run_search(cx);
        }
    }

    /// Searches for what the search box holds (after a short pause, so
    /// typing does not start a search per key).
    pub(super) fn run_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search_input.read(cx).value().to_string();
        if query.trim().is_empty() {
            self.search_task = None;
            self.search = Default::default();
            cx.notify();
            return;
        }
        self.search.running = true;
        let live = self.live.clone();
        // Replacing the task cancels the previous search's wait or delivery.
        self.search_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            let result = cx
                .background_executor()
                .spawn(async move { run(&live, &query) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.search.running = false;
                match result {
                    Ok((hits, total, took)) => {
                        this.search.message = Some(
                            format!(
                                "{total} {} ({} ms)",
                                if total == 1 { "result" } else { "results" },
                                took.as_millis()
                            )
                            .into(),
                        );
                        this.search.hits = hits;
                        this.search.total = total;
                    }
                    Err(e) => {
                        this.search.hits.clear();
                        this.search.total = 0;
                        this.search.message = Some(e.into());
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Searches the vault for `#tag` (a tag clicked in a note or the Tags
    /// view).
    pub(super) fn search_tag(&mut self, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_search(window, cx);
        let query = format!("tag:#{tag}");
        self.search_input
            .update(cx, |input, cx| input.set_value(query, window, cx));
        self.run_search(cx);
    }

    pub(super) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar = true;
        self.side = super::Side::Search;
        self.search_input
            .update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn open_hit(
        &mut self,
        index: usize,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(hit) = self.search.hits.get(index).cloned() else {
            return;
        };
        self.open(&hit.path, new_tab, window, cx);
        if let Some(open) = self.docs.get(&hit.path) {
            open.editor.update(cx, |e, cx| {
                e.set_cursor_position(Position::new(hit.line, hit.column), window, cx)
            });
        }
    }

    pub(super) fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let summary = if self.search.running {
            "Searching…".to_string()
        } else {
            self.search
                .message
                .as_ref()
                .map(|m| {
                    if self.search.total > MAX_SHOWN {
                        format!("{m}, showing the first {MAX_SHOWN}")
                    } else {
                        m.to_string()
                    }
                })
                .unwrap_or_else(|| {
                    "Obsidian search syntax: path: file: tag: line: section: [property:value] /regex/"
                        .into()
                })
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(div().px_2().pt_1().child(Input::new(&self.search_input)))
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(summary),
            )
            .child(
                uniform_list(
                    "search-results",
                    self.search.hits.len(),
                    cx.processor(|this, range: Range<usize>, _window, cx| {
                        let theme = cx.theme();
                        let mark = HighlightStyle {
                            font_weight: Some(FontWeight::BOLD),
                            background_color: Some(theme.warning.opacity(0.35)),
                            ..Default::default()
                        };
                        range
                            .filter_map(|i| this.search.hits.get(i).map(|h| (i, h.clone())))
                            .map(|(i, hit)| {
                                let name = app_core::tree::display_name(
                                    hit.path.rsplit('/').next().unwrap_or(&hit.path),
                                )
                                .to_string();
                                let snippet = StyledText::new(hit.snippet.clone()).with_highlights(
                                    hit.snippet_marks.iter().map(|r| (r.clone(), mark)),
                                );
                                div()
                                    .id(("hit", i))
                                    .h(px(44.))
                                    .px_3()
                                    .py(px(3.))
                                    .flex()
                                    .flex_col()
                                    .overflow_hidden()
                                    .hover(|d| d.bg(theme.secondary_hover))
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .text_sm()
                                            .child(div().truncate().child(name))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(hit.matches.to_string()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(theme.muted_foreground)
                                            .child(snippet),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                            let new_tab =
                                                e.modifiers.control || e.modifiers.platform;
                                            this.open_hit(i, new_tab, window, cx);
                                        }),
                                    )
                            })
                            .collect()
                    }),
                )
                .flex_1(),
            )
    }
}
