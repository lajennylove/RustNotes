//! Reading view (Obsidian's "preview" mode, Ctrl+E): the note rendered by
//! gpui-component's Markdown view after `app_core::reading` has turned the
//! Obsidian syntax into plain Markdown.

use super::Shell;
use app_core::reading::{self, Reading, Target};
use gpui::{
    AnyElement, AnyView, AppContext as _, Context, Entity, ImageSource, InteractiveElement as _,
    IntoElement, ListOffset, ParentElement, Render, SharedString, SharedUri,
    StatefulInteractiveElement as _, Styled, Window, div, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::text::{MarkdownExtensions, TaskToggleEvent, TextView, TextViewState};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::Instant;

/// Longest note text shown in a hover preview, in bytes.
const PREVIEW_LIMIT: usize = 6000;

/// The reading view's Markdown extensions: callouts as coloured blocks,
/// typeset math and Mermaid diagrams.
pub(super) static EXTENSIONS: LazyLock<MarkdownExtensions> = LazyLock::new(|| {
    let mut ext = MarkdownExtensions::default()
        .plugin(super::math::DisplayMath)
        .plugin(super::math::InlineMath)
        .plugin(super::mermaid::Mermaid)
        .plugin(super::media::Media);
    for names in reading::CALLOUT_KINDS {
        let kind = names[0];
        ext = ext.block_surface(kind, move |_, cx| {
            let color = super::theme::callout_color(kind, cx);
            div()
                .px_4()
                .py_3()
                .rounded_md()
                .border_l_4()
                .border_color(color)
                .bg(color.opacity(0.1))
        });
    }
    ext
});

/// Maps `rn:file/` image URLs to files in the vault.
pub(super) fn image_resolver(
    root: PathBuf,
) -> impl Fn(&SharedUri) -> ImageSource + Send + Sync + 'static {
    move |uri| match reading::parse_url(uri.as_ref()) {
        Target::File { path, .. } => {
            let mut abs = root.clone();
            abs.extend(path.split('/'));
            ImageSource::from(abs)
        }
        _ => ImageSource::from(uri.to_string()),
    }
}

/// The index of the top-level Markdown block holding `offset`.
fn top_block(markdown: &str, offset: usize) -> Option<usize> {
    let mut options = markdown::ParseOptions::gfm();
    options.constructs.math_flow = true;
    options.constructs.math_text = true;
    let root = markdown::to_mdast(markdown, &options).ok()?;
    let children = root.children()?;
    let after = children
        .iter()
        .position(|node| node.position().is_some_and(|p| p.start.offset > offset));
    after.unwrap_or(children.len()).checked_sub(1)
}

pub(super) fn is_image(path: &str) -> bool {
    let ext = path
        .rsplit_once('.')
        .map_or("", |(_, e)| e)
        .to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "svg" | "webp" | "avif"
    )
}

/// The small window shown while the pointer rests on a link.
struct LinkPreview {
    state: Entity<TextViewState>,
    root: PathBuf,
}

impl Render for LinkPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .w(px(480.))
            .max_h(px(360.))
            .overflow_hidden()
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .border_1()
            .border_color(theme.border)
            .rounded_md()
            .shadow_lg()
            .p_3()
            .child(
                TextView::new(&self.state)
                    .markdown_extensions(EXTENSIONS.clone())
                    .image_source(image_resolver(self.root.clone())),
            )
    }
}

/// A rendered note, kept until its text changes.
pub(super) struct ReadingCache {
    view: Entity<TextViewState>,
    /// The note text it was made from.
    source: String,
    reading: Arc<Reading>,
    /// For notes that show bases: the vault generation of the base data
    /// used (0 while it was still loading).
    base_generation: Option<u64>,
}

impl Shell {
    /// Makes sure every visible tab in reading mode has an up-to-date view.
    pub(super) fn prepare_reading(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown: Vec<String> = self
            .workspace
            .shown_tabs()
            .into_iter()
            .map(|(p, t)| &self.workspace.panes[p].tabs[t])
            .filter(|t| t.reading)
            .filter_map(|t| t.path.clone())
            .collect();
        for path in shown {
            self.update_reading(&path, cx);
            self.apply_reveal(&path, cx);
            self.prepare_props(&path, window, cx);
        }
    }

    fn update_reading(&mut self, path: &str, cx: &mut Context<Self>) {
        {
            let Some(open) = self.docs.get(path) else {
                return;
            };
            let text = open.doc.text();
            // `Some(used)` when the view is current but shows bases.
            let current = match &open.reading {
                Some(r) if r.source == text => match r.base_generation {
                    None => return,
                    used => used,
                },
                _ => None,
            };
            let text = text.to_string();
            if let Some(used) = current {
                // Bases in the note: redrawn when newer vault data arrives,
                // which is asked for when the vault changed.
                if used != self.live.generation() {
                    self.request_base_data(false, cx);
                }
                let data_generation = self.base_data.as_ref().map(|((g, _), _)| *g);
                if data_generation.is_none_or(|g| g == used) {
                    return;
                }
            }
            let reading = Arc::new(self.render_reading(path, &text));
            let wanted = self.base_wanted.take();
            if let Some(times) = wanted.want {
                self.request_base_data(times, cx);
            }
            let base_generation = wanted.used;
            let open = self.docs.get_mut(path).expect("checked above");
            match &mut open.reading {
                Some(cache) => {
                    cache
                        .view
                        .update(cx, |v, cx| v.set_text(&reading.markdown, cx));
                    cache.source = text;
                    cache.reading = reading;
                    cache.base_generation = base_generation;
                }
                None => {
                    let markdown = reading.markdown.clone();
                    let view = cx.new(|cx| TextViewState::markdown(&markdown, cx).scrollable(true));
                    open.reading = Some(ReadingCache {
                        view,
                        source: text,
                        reading,
                        base_generation,
                    });
                }
            }
        }
    }

    /// Scrolls the reading view to a heading or block a link pointed at
    /// ([`Shell::jump_to`] leaves it in `OpenDoc::reveal`), once the view
    /// has parsed its text.
    fn apply_reveal(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(open) = self.docs.get_mut(path) else {
            return;
        };
        let (Some((at, since)), Some(cache)) = (open.reveal, open.reading.as_ref()) else {
            return;
        };
        let reading = cache.reading.clone();
        let done = cache.view.update(cx, |view, cx| {
            // A new view has no layout yet, so nothing maps until it is drawn.
            if view.is_parsing() || view.list_state().item_count() == 0 {
                return false;
            }
            let rendered = view.rendered_text();
            let source = rendered.source();
            if let Some(out) = reading.output_offset(at).filter(|&o| o < source.len()) {
                // The whole line: markup such as `## ` renders no text.
                let end = source[out..].find('\n').map_or(source.len(), |n| out + n);
                let range = rendered.range_for_source(out..end.max(out + 1));
                match range {
                    // The view is a list with a row per top-level block: put
                    // the target's row at the top, as Obsidian does.
                    Some(range) => match top_block(source, out) {
                        Some(ix) if ix < view.list_state().item_count() => {
                            view.list_state().scroll_to(ListOffset {
                                item_ix: ix,
                                offset_in_item: px(0.),
                            });
                            cx.notify();
                        }
                        _ => {
                            let _ = view.reveal_range(range.start..range.start, cx);
                        }
                    },
                    None => return false,
                }
            }
            true
        });
        if done || since.elapsed() > std::time::Duration::from_secs(1) {
            open.reveal = None;
        } else {
            // Try again shortly: the view is still parsing a long note.
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(50))
                    .await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }
    }

    pub(super) fn render_reading(&self, path: &str, text: &str) -> Reading {
        let mark = super::theme::mark_css();
        self.render_reading_with(path, text, Some(&mark))
    }

    /// The reading view's Markdown, with `==highlights==` in `mark` (a CSS
    /// colour) or plain `<mark>` tags.
    pub(super) fn render_reading_with(
        &self,
        path: &str,
        text: &str,
        mark: Option<&str>,
    ) -> Reading {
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
        let base =
            |yaml: &str, view: Option<&str>, source: &str| self.base_markdown(yaml, view, source);
        let dataview =
            |query: &str, inline: bool, source: &str| self.dataview_markdown(query, inline, source);
        let tasks = |query: &str, _: bool, source: &str| self.tasks_markdown(query, source);
        let cx = reading::Context {
            table: &table,
            load: &load,
            mark,
            base: Some(&base),
            dataview: Some(&dataview),
            tasks: Some(&tasks),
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
        let weak_tip = weak.clone();
        let tip_root = root.clone();
        let props = self
            .show_properties
            .then(|| self.render_props(path, cx))
            .flatten();
        // Images plugins put above the note (Cover image).
        let headers = self
            .docs
            .get(path)
            .map(|o| self.header_images(path, o.doc.text(), cx))
            .unwrap_or_default();
        let headers = (!headers.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap_2()
                .px_6()
                .pt_4()
                .children(headers.iter().map(|h| {
                    gpui::img(h.abs.clone())
                        .w(gpui::px(h.width))
                        .h(gpui::px(h.height))
                        .rounded_md()
                }))
        });
        let weak_copy = weak.clone();
        let view = TextView::new(&cache.view)
            // Set on the element: it overrides the state's flag each frame.
            .scrollable(true)
            // The block's language and a Copy button in its corner.
            .code_block_actions(move |block, _window, cx| {
                let code = block.code();
                let weak = weak_copy.clone();
                let theme = cx.theme();
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .children(block.lang().filter(|l| !l.is_empty()))
                    .child(
                        div()
                            .id("copy-code")
                            .px_1()
                            .rounded_sm()
                            .cursor_pointer()
                            .hover(|s| s.text_color(theme.foreground).bg(theme.secondary_hover))
                            .child("Copy")
                            .on_click(move |_, _, cx| {
                                let _ = weak.update(cx, |shell, cx| shell.copy_code(&code, cx));
                            }),
                    )
            })
            .size_full()
            .p_6()
            .markdown_extensions(EXTENSIONS.clone())
            .image_source(image_resolver(root))
            .link_tooltip(move |url, _window, cx| {
                let markdown = weak_tip
                    .upgrade()
                    .map(|shell| shell.read(cx).preview_markdown(url))
                    .unwrap_or_default();
                let root = tip_root.clone();
                let view: AnyView = cx
                    .new(|cx| LinkPreview {
                        state: cx.new(|cx| TextViewState::markdown(&markdown, cx)),
                        root,
                    })
                    .into();
                view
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
            .into_any_element();
        let banner = self
            .docs
            .get(path)
            .and_then(|o| self.render_banner(path, o.doc.text(), cx));
        let has_banner = banner.is_some();
        let body = div()
            .size_full()
            .flex()
            .flex_col()
            .children(banner)
            .children(props)
            .children(headers)
            .child(div().flex_1().min_h_0().child(view))
            .into_any_element();
        if has_banner {
            let scroller = super::banner::Scroller::Reading(cache.view.clone());
            self.banner_area(path, body, scroller, cx)
        } else {
            body
        }
    }

    /// What the hover preview of a reading-view link shows.
    pub(super) fn preview_markdown(&self, url: &str) -> String {
        match reading::parse_url(url) {
            Target::File { path, subpath } if super::files::is_note(&path) => {
                let text = match self.docs.get(&path) {
                    Some(open) => Some(open.doc.text().to_string()),
                    None => self
                        .vault
                        .resolve(&path)
                        .ok()
                        .and_then(|abs| std::fs::read_to_string(abs).ok()),
                };
                let Some(text) = text else {
                    return format!("{} could not be read.", reading::escape(&path));
                };
                let text = match subpath.and_then(|sub| reading::section(&text, &sub)) {
                    Some(range) => &text[range],
                    None => &text[..],
                };
                let mut end = text.len().min(PREVIEW_LIMIT);
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                let r = self.render_reading(&path, &text[..end]);
                reading::properties_table(&r.properties) + &r.markdown
            }
            Target::File { path, .. } if is_image(&path) => format!("![]({url})"),
            Target::File { path, .. } => reading::escape(&path),
            Target::Missing { target } => format!(
                "**{}** does not exist yet. Click to create it.",
                reading::escape(&target)
            ),
            Target::Tag(tag) => format!("Click to search for **\\#{}**.", reading::escape(&tag)),
            Target::Copy(_) => "Click to copy".into(),
            Target::External(url) => reading::escape(&url),
        }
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
            Target::Tag(tag) => self.search_tag(&tag, window, cx),
            Target::Copy(code) => self.copy_code(&code, cx),
            Target::External(url) => cx.open_url(&url),
        }
    }

    /// Puts code from the reading view on the clipboard.
    pub(super) fn copy_code(&mut self, code: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.to_string()));
        self.status = Some("Copied to the clipboard.".into());
        cx.notify();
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
        if let Some((task_path, line)) = reading.task_origin(marker.start) {
            let task_path = task_path.to_string();
            self.set_task_in_note(&task_path, line, event.checked(), window, cx);
            return;
        }
        let (Some(start), Some(last)) = (
            reading.source_offset(marker.start),
            reading.source_offset(marker.end.saturating_sub(1)),
        ) else {
            self.status =
                Some("This checkbox is in an embedded note; open its note to change it.".into());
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
        self.replace_text(path, new, window, cx);
    }

    /// Ticks or unticks the task on 0-based `line` of note `path` (a query
    /// result's checkbox). An open note is edited like typed text (saved by
    /// autosave, one undo step); another is rewritten at once, only if it is
    /// still what was read (etag).
    fn set_task_in_note(
        &mut self,
        path: &str,
        line: u32,
        checked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let gone = || format!("The task in {path} changed; nothing was ticked.");
        if let Some(open) = self.docs.get(path) {
            match reading::set_task_line(open.doc.text(), line, checked) {
                Some(new) => self.replace_text(path, new, window, cx),
                None => self.status = Some(gone().into()),
            }
            cx.notify();
            return;
        }
        let result = self
            .vault
            .read(path)
            .map_err(|e| e.to_string())
            .and_then(|file| {
                let text = String::from_utf8(file.bytes).map_err(|_| gone())?;
                let new = reading::set_task_line(&text, line, checked).ok_or_else(gone)?;
                self.vault
                    .write(path, new.as_bytes(), Some(&file.etag))
                    .map_err(|e| e.to_string())
            });
        match result {
            // Seen at once (watchers on network shares are slow); query
            // results redraw with the change.
            Ok(_) => self.live.refresh_paths(&[path]),
            Err(e) => self.status = Some(e.into()),
        }
        cx.notify();
    }

    /// Replaces a note's text after an edit made outside the editor (a
    /// checkbox, a property); autosave writes it like typed text.
    pub(super) fn replace_text(
        &mut self,
        path: &str,
        new: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.docs.get_mut(path) else {
            return;
        };
        if open.doc.text() == new {
            return;
        }
        open.doc.set_text(new.clone());
        open.last_edit = Some(Instant::now());
        open.restyle = true;
        open.editor.update(cx, |e, cx| e.set_value(new, window, cx));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::top_block;

    #[test]
    fn top_blocks_follow_the_source() {
        let md = "# A\n\npara\n\n> [!note]\n> **T**\n>\n> body\n\n## Target\nx\n";
        assert_eq!(top_block(md, 0), Some(0));
        assert_eq!(top_block(md, md.find("para").unwrap()), Some(1));
        assert_eq!(top_block(md, md.find("body").unwrap()), Some(2));
        assert_eq!(top_block(md, md.find("## Target").unwrap()), Some(3));
    }
}
