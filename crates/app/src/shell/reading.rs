//! Reading view (Obsidian's "preview" mode, Ctrl+E): the note rendered by
//! gpui-component's Markdown view after `app_core::reading` has turned the
//! Obsidian syntax into plain Markdown.

use super::Shell;
use app_core::reading::{self, Reading, Target};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, ImageSource, IntoElement, SharedString, Styled,
    Window, div,
};
use gpui_component::text::{TaskToggleEvent, TextView, TextViewState};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

/// A rendered note, kept until its text changes.
pub(super) struct ReadingCache {
    view: Entity<TextViewState>,
    /// The note text it was made from.
    source: String,
    reading: Arc<Reading>,
}

impl Shell {
    /// Makes sure every visible tab in reading mode has an up-to-date view.
    pub(super) fn prepare_reading(&mut self, cx: &mut Context<Self>) {
        let shown: Vec<String> = self
            .workspace
            .panes
            .iter()
            .filter_map(|p| p.active_tab())
            .filter(|t| t.reading)
            .filter_map(|t| t.path.clone())
            .collect();
        for path in shown {
            let Some(open) = self.docs.get(&path) else {
                continue;
            };
            let text = open.doc.text();
            if open.reading.as_ref().is_some_and(|r| r.source == text) {
                continue;
            }
            let text = text.to_string();
            let reading = Arc::new(self.render_reading(&path, &text));
            let open = self.docs.get_mut(&path).expect("checked above");
            match &mut open.reading {
                Some(cache) => {
                    cache
                        .view
                        .update(cx, |v, cx| v.set_text(&reading.markdown, cx));
                    cache.source = text;
                    cache.reading = reading;
                }
                None => {
                    let markdown = reading.markdown.clone();
                    let view = cx.new(|cx| TextViewState::markdown(&markdown, cx).scrollable(true));
                    open.reading = Some(ReadingCache {
                        view,
                        source: text,
                        reading,
                    });
                }
            }
        }
    }

    fn render_reading(&self, path: &str, text: &str) -> Reading {
        let table = resolve::LinkTable::new(self.live.files().into_iter().map(|f| f.rel));
        let vault = self.vault.clone();
        // Embedded notes: the open (maybe unsaved) text, else the file.
        let open: std::collections::HashMap<String, String> = self
            .docs
            .iter()
            .map(|(p, o)| (p.clone(), o.doc.text().to_string()))
            .collect();
        let load = move |p: &str| {
            open.get(p).cloned().or_else(|| {
                vault
                    .resolve(p)
                    .ok()
                    .and_then(|abs| std::fs::read_to_string(abs).ok())
            })
        };
        let cx = reading::Context {
            table: &table,
            load: &load,
        };
        reading::render(text, path, &cx)
    }

    /// The reading view of an open note (after [`Shell::prepare_reading`]).
    pub(super) fn render_reading_view(&self, path: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some(cache) = self.docs.get(path).and_then(|o| o.reading.as_ref()) else {
            return div().into_any_element();
        };
        let weak = cx.entity().downgrade();
        let weak_tasks = weak.clone();
        let source = path.to_string();
        let task_source = path.to_string();
        let task_reading = cache.reading.clone();
        let root: PathBuf = self.vault.root().to_path_buf();
        TextView::new(&cache.view)
            .size_full()
            .p_6()
            .image_source(move |uri| match reading::parse_url(uri.as_ref()) {
                Target::File { path, .. } => {
                    let mut abs = root.clone();
                    abs.extend(path.split('/'));
                    ImageSource::from(abs)
                }
                _ => ImageSource::from(uri.to_string()),
            })
            .on_link_click(move |url: &SharedString, e, window, cx| {
                let m = e.modifiers();
                let new_tab = m.control || m.platform;
                let target = reading::parse_url(url);
                let source = source.clone();
                let _ = weak.update(cx, |this, cx| {
                    this.follow_target(&source, target, new_tab, window, cx)
                });
            })
            .on_task_toggle(move |e: &TaskToggleEvent, window, cx| {
                let _ = weak_tasks.update(cx, |this, cx| {
                    this.toggle_task(&task_source, &task_reading, e, window, cx)
                });
            })
            .into_any_element()
    }

    fn follow_target(
        &mut self,
        source: &str,
        target: Target,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            Target::File { path, subpath } => {
                self.go_to(source, Some(path), "", subpath, new_tab, window, cx)
            }
            Target::Missing { target } => {
                self.go_to(source, None, &target, None, new_tab, window, cx)
            }
            Target::Tag(tag) => {
                self.open_search(window, cx);
                let query = format!("tag:#{tag}");
                self.search_input
                    .update(cx, |input, cx| input.set_value(query, window, cx));
                self.run_search(cx);
            }
            Target::External(url) => cx.open_url(&url),
        }
    }

    /// A checkbox clicked in the reading view: flips `[ ]` / `[x]` in the note.
    fn toggle_task(
        &mut self,
        path: &str,
        reading: &Reading,
        event: &TaskToggleEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let marker = event.marker_range();
        let (Some(start), Some(last)) = (
            reading.source_offset(marker.start),
            reading.source_offset(marker.end.saturating_sub(1)),
        ) else {
            self.status =
                Some("This checkbox is in an embedded note; open that note to change it.".into());
            cx.notify();
            return;
        };
        let Some(open) = self.docs.get_mut(path) else {
            return;
        };
        let text = open.doc.text();
        let range = start..last + 1;
        let Some(old) = text.get(range.clone()) else {
            return;
        };
        if !(old.len() == 3 && old.starts_with('[') && old.ends_with(']')) {
            return;
        }
        let new = format!(
            "{}{}{}",
            &text[..range.start],
            if event.checked() { "[x]" } else { "[ ]" },
            &text[range.end..]
        );
        open.doc.set_text(new.clone());
        open.last_edit = Some(Instant::now());
        open.editor.update(cx, |e, cx| e.set_value(new, window, cx));
        cx.notify();
    }
}
