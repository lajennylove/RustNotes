//! The formatting toolbar above the source editor. Buttons and Obsidian's
//! formatting commands (`editor:toggle-bold`, …) act on the selection
//! through `app_core::format`, which writes Markdown; each action is one
//! undoable edit.

use super::Shell;
use app_core::format::{self, Block, Edit, Inline};
use gpui::{
    AnyElement, Context, Entity, EntityInputHandler as _, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement, StatefulInteractiveElement as _, Styled, Window, div,
    prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{EditorState, Redo, Undo};
use gpui_component::tooltip::Tooltip;

/// One toolbar entry: label, tooltip text (shown as the hover title) and the
/// command it runs. `None` draws a separator.
type Button = Option<(&'static str, &'static str, &'static str)>;

pub(super) const BUTTONS: &[Button] = &[
    Some(("💾", "Save", "editor:save-file")),
    None,
    Some(("↶", "Undo", "editor:undo")),
    Some(("↷", "Redo", "editor:redo")),
    None,
    Some(("B", "Bold", "editor:toggle-bold")),
    Some(("I", "Italic", "editor:toggle-italics")),
    Some(("S", "Strikethrough", "editor:toggle-strikethrough")),
    Some(("H", "Highlight", "editor:toggle-highlight")),
    Some(("<>", "Inline code", "editor:toggle-code")),
    None,
    Some(("H1", "Heading 1", "editor:set-heading-1")),
    Some(("H2", "Heading 2", "editor:set-heading-2")),
    Some(("H3", "Heading 3", "editor:set-heading-3")),
    None,
    Some(("•", "Bulleted list", "editor:toggle-bullet-list")),
    Some(("1.", "Numbered list", "editor:toggle-numbered-list")),
    Some(("☐", "Checklist", "editor:toggle-checklist-status")),
    Some(("❝", "Quote", "editor:toggle-blockquote")),
    Some(("{ }", "Code block", "editor:insert-codeblock")),
    None,
    Some(("🔗", "Markdown link", "editor:insert-link")),
    Some(("[[ ]]", "Internal link", "editor:insert-wikilink")),
    Some(("🖼", "External image", "rustnotes:insert-external-image")),
];

/// The edit a formatting command makes, if `id` is one.
fn edit_for(id: &str, text: &str, sel: std::ops::Range<usize>) -> Option<Edit> {
    let inline = |k| format::toggle_inline(text, sel.clone(), k);
    let block = |k| format::toggle_block(text, sel.clone(), k);
    Some(match id {
        "editor:toggle-bold" => inline(Inline::Bold),
        "editor:toggle-italics" => inline(Inline::Italic),
        "editor:toggle-strikethrough" => inline(Inline::Strike),
        "editor:toggle-highlight" => inline(Inline::Highlight),
        "editor:toggle-code" => inline(Inline::Code),
        "editor:toggle-bullet-list" => block(Block::Bullet),
        "editor:toggle-numbered-list" => block(Block::Numbered),
        "editor:toggle-checklist-status" => block(Block::Task),
        "editor:toggle-blockquote" => block(Block::Quote),
        "editor:insert-codeblock" => format::toggle_code_block(text, sel),
        "editor:insert-link" => format::link(text, sel, false),
        "editor:insert-wikilink" => format::link(text, sel, true),
        "rustnotes:insert-external-image" => format::image(text, sel),
        _ => {
            let level = id.strip_prefix("editor:set-heading-")?.parse().ok()?;
            block(Block::Heading(level))
        }
    })
}

/// Applies `edit` to `state` (whose text is `text`): its bytes as one undo
/// step, then its selection. An edit that only moves the selection leaves
/// the text and the undo history alone.
fn apply_edit(
    state: &mut EditorState,
    text: &str,
    edit: Edit,
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    if !(edit.range.is_empty() && edit.text.is_empty()) {
        let utf16 = |i: usize| text[..i].encode_utf16().count();
        state.replace_text_in_range(
            Some(utf16(edit.range.start)..utf16(edit.range.end)),
            &edit.text,
            window,
            cx,
        );
    }
    state.set_selected_range(edit.select, cx);
}

/// Bytes two strings share at the start, on a character boundary.
/// Replacing `range` of `text` with `new`, narrowed to the bytes that
/// differ: (range to replace, its new text).
pub(super) fn minimal_edit<'a>(
    text: &str,
    range: std::ops::Range<usize>,
    new: &'a str,
) -> (std::ops::Range<usize>, &'a str) {
    let old = &text[range.clone()];
    let prefix = common_prefix(old, new);
    let suffix = common_suffix(&old[prefix..], &new[prefix..]);
    (
        range.start + prefix..range.end - suffix,
        &new[prefix..new.len() - suffix],
    )
}

fn common_prefix(a: &str, b: &str) -> usize {
    a.char_indices()
        .zip(b.chars())
        .find(|((_, x), y)| x != y)
        .map_or(a.len().min(b.len()), |((i, _), _)| i)
}

/// Bytes two strings share at the end, on a character boundary.
fn common_suffix(a: &str, b: &str) -> usize {
    let n = a
        .chars()
        .rev()
        .zip(b.chars().rev())
        .take_while(|(x, y)| x == y)
        .map(|(c, _)| c.len_utf8())
        .sum::<usize>();
    n.min(a.len()).min(b.len())
}

impl Shell {
    /// Runs a formatting command on the active editor. Returns false when
    /// `id` is not one (or no note is being edited).
    pub(super) fn format_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let known = matches!(id, "editor:undo" | "editor:redo") || edit_for(id, "", 0..0).is_some();
        if !known {
            return false;
        }
        let reading = self.workspace.pane().active_tab().is_none_or(|t| t.reading);
        let Some(open) = self.workspace.active_path().and_then(|p| self.docs.get(p)) else {
            return true;
        };
        if reading {
            return true;
        }
        let editor = open.editor.clone();
        editor.update(cx, |state, cx| state.focus(window, cx));
        match id {
            "editor:undo" => window.dispatch_action(Box::new(Undo), cx),
            "editor:redo" => window.dispatch_action(Box::new(Redo), cx),
            _ => editor.update(cx, |state, cx| {
                let text = state.value().to_string();
                let Some(edit) = edit_for(id, &text, state.selected_range()) else {
                    return;
                };
                // Only the bytes that differ are replaced, in one call, so
                // the change is one step in the editor's undo history.
                let (range, new) = minimal_edit(&text, edit.range.clone(), &edit.text);
                let utf16 = |i: usize| text[..i].encode_utf16().count();
                state.replace_text_in_range(
                    Some(utf16(range.start)..utf16(range.end)),
                    new,
                    window,
                    cx,
                );
                state.set_selected_range(edit.select, cx);
            }),
        }
        true
    }

    /// Enter in `editor`: a new table row (Live Preview,
    /// `app_core::livepreview::table_enter`) or the next list item, task or
    /// quote line (`list_enter`), as one undo step. False when neither
    /// applies or text is selected: the editor then inserts a line break.
    pub(super) fn smart_enter(
        &mut self,
        editor: &Entity<EditorState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let tables = !self.source_mode;
        editor.update(cx, |state, cx| {
            let sel = state.selected_range();
            if !sel.is_empty() {
                return false;
            }
            let text = state.value().to_string();
            let edit = tables
                .then(|| app_core::livepreview::table_enter(&text, sel.start))
                .flatten()
                .or_else(|| app_core::livepreview::list_enter(&text, sel.start));
            let Some(edit) = edit else {
                return false;
            };
            apply_edit(state, &text, edit, window, cx);
            true
        })
    }

    /// Tab (`back`: Shift+Tab) in `editor` on a table's line in Live
    /// Preview: selects the next (previous) cell, adding a row after the
    /// last (`app_core::livepreview::table_tab`). False elsewhere: the
    /// editor indents as usual.
    pub(super) fn table_tab(
        &mut self,
        editor: &Entity<EditorState>,
        back: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.source_mode {
            return false;
        }
        editor.update(cx, |state, cx| {
            let sel = state.selected_range();
            let text = state.value().to_string();
            // From a selected cell, start at its end (forward) or start.
            let at = if back { sel.start } else { sel.end };
            match app_core::livepreview::table_tab(&text, at, back) {
                Some(edit) => {
                    apply_edit(state, &text, edit, window, cx);
                    true
                }
                // In the table but nowhere to go (Shift+Tab in the first cell).
                None => app_core::livepreview::table_enter(&text, at).is_some(),
            }
        })
    }

    /// The toolbar for pane `index`, shown while a note is being edited.
    pub(super) fn render_toolbar(
        &self,
        index: usize,
        tab: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let tab = self.workspace.panes[index].tabs.get(tab)?;
        let path = tab.path.as_deref()?;
        if tab.reading || !super::files::is_note(path) || !self.docs.contains_key(path) {
            return None;
        }
        let theme = cx.theme();
        let (fg, muted, hover, border) = (
            theme.foreground,
            theme.muted_foreground,
            theme.secondary_hover,
            theme.border,
        );
        let items = BUTTONS.iter().enumerate().map(|(i, b)| match b {
            None => div()
                .w(gpui::px(1.))
                .h_4()
                .mx_1()
                .bg(border)
                .into_any_element(),
            Some((label, title, id)) => {
                let id: &'static str = id;
                div()
                    .id(("format", index * 100 + i))
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .text_sm()
                    .text_color(muted)
                    .when(*label == "B", |d| d.font_weight(gpui::FontWeight::BOLD))
                    .when(*label == "I", |d| d.italic())
                    .when(*label == "S", |d| d.line_through())
                    .hover(move |d| d.bg(hover).text_color(fg))
                    .tooltip(move |window, cx| Tooltip::new(*title).build(window, cx))
                    .child(*label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                            this.workspace.focus_pane(index);
                            this.run_command(id, window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            }
        });
        Some(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_0p5()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(border)
                .bg(theme.background)
                .children(items)
                .into_any_element(),
        )
    }
}
