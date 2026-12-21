//! Live Preview in the editor (`app_core::livepreview`): markup on the lines
//! the cursor is not on is replaced by inline tokens: hidden, or drawn as
//! bullets, checkboxes and quote bars. The text itself never changes; the
//! tokens are recomputed whenever the text or the cursor's lines change, so
//! the line being edited always shows its source. `editor:toggle-source`
//! switches to plain Source mode.
//!
//! Image embeds and formulas are tokens too, drawing the image or the
//! typeset formula over their source. Anything taller than a line extends
//! downward over spacer rows the editor reserves below it (and over the
//! hidden lines of a `$$` block). A formula shows its source until it is
//! typeset; the editor looks again when one finishes (`math::finished`).

use super::{Shell, math};
use app_core::livepreview::{self, Conceal, Object, Placed};
use gpui::{
    App, Context, Entity, EntityInputHandler as _, IntoElement, ParentElement, Styled, Window, div,
    img, px,
};
use gpui_base::input::{InlineToken, InlineTokenClickEvent, InlineTokenContext, InputContent};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{EditorState, Spacer, SpacerProvider};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

/// Notes longer than this are shown as source, like styling (`STYLE_LIMIT`).
const LIMIT: usize = 256 * 1024;

/// Widest an image is drawn, in pixels.
const MAX_IMAGE_WIDTH: f32 = 640.0;

/// Separates the fields of an object token's id.
const SEP: char = '\u{1}';

/// What one editor shows: the replacements for its current text, and the
/// lines, mode and typeset formulas they were last applied for.
#[derive(Default)]
pub(super) struct Live {
    source: String,
    conceals: Vec<(Range<usize>, Conceal)>,
    objects: Vec<Placed>,
    applied: Option<(bool, Range<usize>, u64)>,
    /// A formula was still being typeset at the last update.
    waiting: bool,
    /// Image sizes read from file headers.
    sizes: HashMap<PathBuf, Option<(f32, f32)>>,
    /// The rows reserved below lines, read by the editor.
    spacers: Rc<RefCell<Vec<Spacer>>>,
}

struct Spacers(Rc<RefCell<Vec<Spacer>>>);

impl SpacerProvider for Spacers {
    fn spacers(&self, lines: Range<usize>, _: &App) -> Vec<Spacer> {
        self.0
            .borrow()
            .iter()
            .filter(|s| lines.contains(&s.line()))
            .cloned()
            .collect()
    }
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
        id if id.starts_with("image") => render_image(id, h),
        id if id.starts_with("math") => render_math(id, token, cx),
        _ => div().w(px(0.)).h(h).into_any_element(),
    }
}

/// `image SEP width SEP height SEP top SEP path`: the image from `top`
/// below the row's top, its token one pixel wide.
fn render_image(id: &str, h: gpui::Pixels) -> gpui::AnyElement {
    let mut f = id.split(SEP).skip(1);
    let mut num = || f.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
    let (w, ih, top) = (num(), num(), num());
    let path = PathBuf::from(id.split(SEP).nth(4).unwrap_or_default());
    div()
        .w(px(1.))
        .h(h)
        .relative()
        .child(
            img(path)
                .absolute()
                .top(px(top))
                .left_0()
                .w(px(w))
                .h(px(ih))
                .rounded_sm(),
        )
        .into_any_element()
}

/// `math SEP display SEP alone SEP tex`: a formula alone on its lines is
/// drawn centred from the row's top down; one in text sits in the line.
fn render_math(id: &str, token: &InlineTokenContext, cx: &mut App) -> gpui::AnyElement {
    let h = token.line_height();
    let mut f = id.splitn(4, SEP).skip(1);
    let display = f.next() == Some("1");
    let alone = f.next() == Some("1");
    let tex = f.next().unwrap_or_default();
    let Some((image, w, ih)) = math::for_editor(tex, display, cx) else {
        return div().w(px(0.)).h(h).into_any_element();
    };
    if display && alone {
        let left = ((f32::from(token.available_width()) - w) / 2.0).max(0.0);
        return div()
            .w(px(1.))
            .h(h)
            .relative()
            .child(
                img(image)
                    .absolute()
                    .top(px(2.))
                    .left(px(left))
                    .w(px(w))
                    .h(px(ih)),
            )
            .into_any_element();
    }
    // In a line: no taller than a little over the line.
    let scale = (f32::from(h) * 1.3 / ih).min(1.0);
    div()
        .h(h)
        .flex()
        .items_center()
        .child(img(image).w(px(w * scale)).h(px(ih * scale)))
        .into_any_element()
}

impl Shell {
    /// Draws this editor's tokens our way; a checkbox click toggles it.
    pub(super) fn install_live(
        &self,
        editor: &Entity<EditorState>,
        live: &Live,
        cx: &mut Context<Self>,
    ) {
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
        let spacers = Rc::new(Spacers(live.spacers.clone()));
        editor.update(cx, |e, cx| {
            e.set_app_token_presentation(Rc::new(render_token), Some(click));
            e.set_spacer_provider(Some(spacers), cx);
        });
    }

    /// Editors still waiting for a formula look again (after one finished).
    pub(super) fn prepare_live(&mut self, cx: &mut Context<Self>) {
        let waiting: Vec<_> = self
            .docs
            .values()
            .filter(|o| o.live.waiting)
            .map(|o| o.editor.clone())
            .collect();
        for editor in waiting {
            self.update_live(&editor, cx);
        }
    }

    /// Applies Live Preview to `editor` when its text, the lines its
    /// selection touches or the typeset formulas changed since the last time.
    pub(super) fn update_live(&mut self, editor: &Entity<EditorState>, cx: &mut Context<Self>) {
        let enabled = !self.source_mode;
        let table = self.link_table();
        let root = self.vault.root().to_path_buf();
        let line_height = f32::from(cx.theme().mono_font_size) * 1.5;
        let Some(open) = self.docs.values_mut().find(|o| o.editor == *editor) else {
            return;
        };
        let note = open.doc.path().to_string();
        let (text, mut selection) = {
            let e = editor.read(cx);
            (e.value().to_string(), e.selected_range())
        };
        let live = &mut open.live;
        if live.source != text {
            (live.conceals, live.objects) = if text.len() > LIMIT {
                (Vec::new(), Vec::new())
            } else {
                (livepreview::conceals(&text), livepreview::objects(&text))
            };
            live.source = text;
            live.applied = None;
        }
        // A click on an image or formula selects its source: put the cursor
        // after it instead, which shows that source for editing.
        if let Some(p) = live.objects.iter().find(|p| p.range == selection) {
            selection = p.range.end..p.range.end;
            editor.update(cx, |e, cx| e.set_selected_range(selection.clone(), cx));
        }
        // A click on a checkbox selects exactly it: the line keeps its
        // tokens, or the click would never complete.
        let on_token = live.conceals.iter().any(|(r, _)| *r == selection);
        let mut lines = if on_token {
            usize::MAX..usize::MAX
        } else {
            livepreview::touched_lines(&live.source, selection)
        };
        // A `$$` block is shown as source as a whole.
        for p in &live.objects {
            if p.block.start <= lines.end && lines.start <= p.block.end {
                lines = lines.start.min(p.block.start)..lines.end.max(p.block.end);
            }
        }
        let key = (enabled, lines.clone(), math::finished());
        if live.applied.as_ref() == Some(&key) {
            return;
        }
        let touched = |r: &Range<usize>| r.start <= lines.end && lines.start <= r.end;
        let line_no = |at: usize| live.source[..at].matches('\n').count();
        let mut tokens: Vec<(Range<usize>, String)> = Vec::new();
        let mut spacers = Vec::new();
        let mut waiting = false;
        if enabled {
            for p in &live.objects {
                if touched(&p.block) {
                    continue;
                }
                // Rows the object covers, from its own row down; the rest
                // are spacer rows below its last line.
                let own_rows = live.source[p.block.clone()].matches('\n').count() + 1;
                let (id, height, below) = match &p.object {
                    Object::Image { target, width } => {
                        let Some(path) = app_core::links::resolve_target(&table, target, &note)
                        else {
                            continue;
                        };
                        let mut abs = root.clone();
                        abs.extend(path.split('/'));
                        let size = *live.sizes.entry(abs.clone()).or_insert_with(|| {
                            imagesize::size(&abs)
                                .ok()
                                .map(|s| (s.width as f32, s.height as f32))
                        });
                        let Some((nw, nh)) = size.filter(|(w, h)| *w > 0.0 && *h > 0.0) else {
                            continue;
                        };
                        let w = width.map_or(nw, |w| w as f32).min(MAX_IMAGE_WIDTH);
                        let h = w * nh / nw;
                        let top = if p.alone { 2.0 } else { line_height + 2.0 };
                        let id = format!("image{SEP}{w}{SEP}{h}{SEP}{top}{SEP}{}", abs.display());
                        (id, h + 4.0, !p.alone)
                    }
                    Object::Math { tex, display } => {
                        let Some((_, _, h)) = math::for_editor(tex, *display, cx) else {
                            waiting = true;
                            continue;
                        };
                        let alone = *display && p.alone;
                        let id = format!(
                            "math{SEP}{}{SEP}{}{SEP}{tex}",
                            u8::from(*display),
                            u8::from(alone)
                        );
                        // In a line, a formula takes no extra rows.
                        (id, if alone { h + 4.0 } else { 0.0 }, false)
                    }
                };
                let needed = (height / line_height).ceil() as usize;
                let rows = if below {
                    needed
                } else {
                    needed.saturating_sub(own_rows)
                };
                if rows > 0 {
                    spacers.push(Spacer::below(line_no(p.block.end), rows));
                }
                tokens.push((p.range.clone(), id));
                tokens.extend(p.hidden.iter().map(|r| (r.clone(), "hide".to_string())));
            }
            let taken: Vec<Range<usize>> = tokens.iter().map(|(r, _)| r.clone()).collect();
            for (r, c) in &live.conceals {
                // Tokens on the lines being edited would hide what is typed.
                let covered = taken.iter().any(|t| t.start < r.end && r.start < t.end);
                if !touched(r) && !covered {
                    tokens.push((r.clone(), token_id(*c).to_string()));
                }
            }
        }
        tokens.sort_by_key(|(r, _)| r.start);
        let mut content = InputContent::new(live.source.clone());
        for (r, id) in tokens {
            let token = InlineToken::new(id, live.source[r.clone()].to_string());
            if let Ok(next) = content.clone().with_token(r, token) {
                content = next;
            }
        }
        let ok = editor.update(cx, |e, cx| e.set_tokens(content, cx)).is_ok();
        live.waiting = waiting;
        if *live.spacers.borrow() != spacers {
            *live.spacers.borrow_mut() = spacers;
            editor.update(cx, |e, cx| e.refresh_spacers(cx));
        }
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
