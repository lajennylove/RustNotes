//! Live Preview in the editor (`app_core::livepreview`): markup on the lines
//! the cursor is not on is replaced by inline tokens: hidden, or drawn as
//! bullets, checkboxes and quote bars. The text itself never changes; the
//! tokens are recomputed whenever the text or the cursor's lines change, so
//! the line being edited always shows its source. `editor:toggle-source`
//! switches to plain Source mode.

use super::Shell;
use app_core::livepreview::{self, Conceal};
use gpui::{
    App, Context, Entity, EntityInputHandler as _, IntoElement, ParentElement, Styled, Window, div,
    px,
};
use gpui_base::input::{InlineToken, InlineTokenClickEvent, InlineTokenContext, InputContent};
use gpui_component::ActiveTheme as _;
use gpui_component::input::EditorState;
use std::ops::Range;
use std::rc::Rc;

/// Notes longer than this are shown as source, like styling (`STYLE_LIMIT`).
const LIMIT: usize = 256 * 1024;

/// What one editor shows: the replacements for its current text, and the
/// lines and mode they were last applied for.
#[derive(Default)]
pub(super) struct Live {
    source: String,
    conceals: Vec<(Range<usize>, Conceal)>,
    applied: Option<(bool, Range<usize>)>,
}

fn token_id(c: Conceal) -> &'static str {
    match c {
        Conceal::Hide => "hide",
        Conceal::Bullet => "bullet",
        Conceal::Task { checked: false } => "task",
        Conceal::Task { checked: true } => "done",
        Conceal::Quote => "quote",
    }
}

/// How a token looks.
fn render_token(token: &InlineTokenContext, _: &mut Window, cx: &mut App) -> gpui::AnyElement {
    let theme = cx.theme();
    let h = token.line_height();
    match token.token().id().as_ref() {
        "bullet" => div()
            .h(h)
            .w(px(18.))
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme.muted_foreground)
            .child("•")
            .into_any_element(),
        id @ ("task" | "done") => {
            let done = id == "done";
            let mut box_ = div()
                .size(px(13.))
                .rounded_sm()
                .border_1()
                .border_color(if done {
                    theme.primary
                } else {
                    theme.muted_foreground
                })
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(theme.primary_foreground);
            if done {
                box_ = box_.bg(theme.primary).child("✓");
            }
            div()
                .h(h)
                .w(px(20.))
                .flex()
                .items_center()
                .cursor_pointer()
                .child(box_)
                .into_any_element()
        }
        "quote" => div()
            .h(h)
            .w(px(14.))
            .flex()
            .child(div().w(px(3.)).h_full().bg(theme.border))
            .into_any_element(),
        _ => div().w(px(0.)).h(h).into_any_element(),
    }
}

impl Shell {
    /// Draws this editor's tokens our way; a checkbox click toggles it.
    pub(super) fn install_live(&self, editor: &Entity<EditorState>, cx: &mut Context<Self>) {
        let shell = cx.entity().downgrade();
        let target = editor.downgrade();
        let click = Rc::new(
            move |e: &InlineTokenClickEvent, window: &mut Window, cx: &mut App| {
                let checked = match e.token().id().as_ref() {
                    "task" => false,
                    "done" => true,
                    _ => return,
                };
                let range = e.range();
                let (Some(_), Some(editor)) = (shell.upgrade(), target.upgrade()) else {
                    return;
                };
                // After the click: the editor is still being updated here.
                window.defer(cx, move |window, cx| {
                    toggle_task(&editor, range, checked, window, cx);
                });
            },
        );
        editor.update(cx, |e, _| {
            e.set_app_token_presentation(Rc::new(render_token), Some(click));
        });
    }

    /// Applies Live Preview to `editor` when its text or the lines its
    /// selection touches changed since the last time.
    pub(super) fn update_live(&mut self, editor: &Entity<EditorState>, cx: &mut Context<Self>) {
        let enabled = !self.source_mode;
        let Some(open) = self.docs.values_mut().find(|o| o.editor == *editor) else {
            return;
        };
        let (text, selection) = {
            let e = editor.read(cx);
            (e.value().to_string(), e.selected_range())
        };
        let live = &mut open.live;
        if live.source != text {
            live.conceals = if text.len() > LIMIT {
                Vec::new()
            } else {
                livepreview::conceals(&text)
            };
            live.source = text;
            live.applied = None;
        }
        // A click on a token selects exactly it: the line keeps its tokens,
        // or the click would never complete (checkboxes).
        let on_token = live.conceals.iter().any(|(r, _)| *r == selection);
        let lines = if on_token {
            usize::MAX..usize::MAX
        } else {
            livepreview::touched_lines(&live.source, selection)
        };
        let key = (enabled, lines.clone());
        if live.applied.as_ref() == Some(&key) {
            return;
        }
        let mut content = InputContent::new(live.source.clone());
        if enabled {
            for (r, c) in &live.conceals {
                // Tokens on the lines being edited would hide what is typed.
                if r.start <= lines.end && lines.start <= r.end {
                    continue;
                }
                let text = &live.source[r.clone()];
                let token = InlineToken::new(token_id(*c), text.to_string());
                if let Ok(next) = content.clone().with_token(r.clone(), token) {
                    content = next;
                }
            }
        }
        let ok = editor.update(cx, |e, cx| e.set_tokens(content, cx)).is_ok();
        // Refused (several cursors, IME input): tried again on the next change.
        live.applied = ok.then_some(key);
    }

    /// `editor:toggle-source`: Live Preview or Source mode, for every note.
    pub(super) fn toggle_source_mode(&mut self, cx: &mut Context<Self>) {
        self.source_mode = !self.source_mode;
        let editors: Vec<_> = self.docs.values().map(|o| o.editor.clone()).collect();
        for editor in editors {
            self.update_live(&editor, cx);
        }
        self.status = Some(
            if self.source_mode {
                "Source mode"
            } else {
                "Live Preview"
            }
            .into(),
        );
        cx.notify();
    }
}

/// Ticks or unticks the task box at `range` (`[ ]` or `[x]`).
fn toggle_task(
    editor: &Entity<EditorState>,
    range: Range<usize>,
    checked: bool,
    window: &mut Window,
    cx: &mut App,
) {
    editor.update(cx, |state, cx| {
        let text = state.value().to_string();
        if range.end > text.len() || !text.is_char_boundary(range.start + 1) {
            return;
        }
        let inner = range.start + 1..range.start + 2;
        if !text.is_char_boundary(inner.end) || text[inner.clone()].is_empty() {
            return;
        }
        let utf16 = |i: usize| text[..i].encode_utf16().count();
        state.replace_text_in_range(
            Some(utf16(inner.start)..utf16(inner.end)),
            if checked { " " } else { "x" },
            window,
            cx,
        );
    });
}
