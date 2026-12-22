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
//! ```` ```mermaid ```` blocks, Excalidraw drawings (embedded, or a drawing
//! note's own `## Drawing` block) and tables are drawn the same way
//! (`mermaid::finished`); a table's rows fit in its own lines.
//!
//! Callouts keep their text editable: the `> [!kind]` becomes the kind's
//! symbol (and name, without a title), the other lines' `> ` coloured bars,
//! and every row of the callout gets a tinted band (a line decoration).

use super::{Shell, csvview, math, media, mermaid};
use app_core::livepreview::{self, Align, Conceal, Object, Placed};
use gpui::{
    App, Context, Entity, EntityInputHandler as _, IntoElement, ParentElement, Styled, Window, div,
    img, prelude::FluentBuilder as _, px,
};
use gpui_base::input::{InlineToken, InlineTokenClickEvent, InlineTokenContext, InputContent};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{
    EditorState, LineDecoration, LineDecorationCollection, LineDecorationProvider, Spacer,
    SpacerProvider,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

/// Notes longer than this are shown as source, like styling (`STYLE_LIMIT`).
const LIMIT: usize = 256 * 1024;

/// Widest an image is drawn, in pixels.
const MAX_IMAGE_WIDTH: f32 = 640.0;

/// A PDF in the editor: a card this wide with a header this tall, showing
/// the top of its page, at most this tall.
const PDF_CARD_WIDTH: f32 = 420.0;
const PDF_HEADER: f32 = 30.0;
const PDF_PEEK: f32 = 300.0;

/// Widest an audio bar or video card is drawn, in pixels.
const MEDIA_WIDTH: f32 = 520.0;

/// Widest a diagram is drawn, in pixels (scaled down to fit).
const MAX_DIAGRAM_WIDTH: f32 = 720.0;

/// Separates the fields of an object token's id.
const SEP: char = '\u{1}';

/// What one editor shows: the replacements for its current text, and the
/// lines, mode and typeset formulas they were last applied for.
#[derive(Default)]
pub(super) struct Live {
    source: String,
    /// Replacements with the element each belongs to.
    conceals: Vec<(Range<usize>, Conceal, Range<usize>)>,
    objects: Vec<Placed>,
    /// Mode, the conceals and objects shown as source, typeset count, the
    /// cover (its line and image).
    #[allow(clippy::type_complexity)]
    applied: Option<(bool, Vec<usize>, u64, Option<(Range<usize>, String)>)>,
    /// A formula was still being typeset at the last update.
    waiting: bool,
    /// Image sizes read from file headers.
    sizes: HashMap<PathBuf, Option<(f32, f32)>>,
    /// The rows reserved below lines, read by the editor.
    spacers: Rc<RefCell<Vec<Spacer>>>,
    /// Callout rows and their kinds, read by the editor for tinted bands.
    bands: Rc<RefCell<Vec<(usize, &'static str)>>>,
    _bands: Option<LineDecorationCollection>,
}

#[cfg(test)]
impl Live {
    /// The objects (tables, formulas, diagrams…) as last applied: each
    /// block with whether it shows its source. `None` before the first
    /// update.
    pub(super) fn objects_shown(&self) -> Option<Vec<(Range<usize>, bool)>> {
        let (_, shown, ..) = self.applied.as_ref()?;
        let n = self.conceals.len();
        Some(
            self.objects
                .iter()
                .enumerate()
                .map(|(i, p)| (p.block.clone(), shown.contains(&(i + n))))
                .collect(),
        )
    }

    /// The element ranges whose markup shows as source.
    pub(super) fn conceals_shown(&self) -> Option<Vec<Range<usize>>> {
        let (_, shown, ..) = self.applied.as_ref()?;
        Some(
            shown
                .iter()
                .filter_map(|&i| self.conceals.get(i).map(|(_, _, e)| e.clone()))
                .collect(),
        )
    }
}

struct Bands(Rc<RefCell<Vec<(usize, &'static str)>>>);

impl LineDecorationProvider for Bands {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let bands = self.0.borrow();
        let from = bands.partition_point(|(r, _)| *r < rows.start);
        bands[from..]
            .iter()
            .take_while(|(r, _)| *r < rows.end)
            .map(|&(r, kind)| {
                LineDecoration::new(r)
                    .with_background(super::theme::callout_color(kind, cx).opacity(0.1))
            })
            .collect()
    }
}

/// A symbol per callout type.
fn callout_symbol(kind: &str) -> &'static str {
    match kind {
        "abstract" => "≡",
        "info" => "ℹ",
        "todo" => "☑",
        "tip" => "✦",
        "success" => "✓",
        "question" => "?",
        "warning" => "⚠",
        "failure" => "✗",
        "danger" => "ϟ",
        "bug" => "✱",
        "example" => "☰",
        "quote" => "❝",
        _ => "✎",
    }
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
        Conceal::Callout { .. } | Conceal::CalloutBar { .. } => "",
    }
}

/// A token's id: the kind's name rides along for callouts.
fn conceal_id(c: Conceal) -> String {
    match c {
        Conceal::Callout { kind, titled } => format!("callout{SEP}{kind}{SEP}{}", u8::from(titled)),
        Conceal::CalloutBar { kind } => format!("bar{SEP}{kind}"),
        other => token_id(other).to_string(),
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
        id if id.starts_with("callout") => {
            let mut f = id.split(SEP).skip(1);
            let kind = f.next().unwrap_or("note");
            let titled = f.next() == Some("1");
            let color = super::theme::callout_color(kind, cx);
            let mut name = kind.to_string();
            name[..1].make_ascii_uppercase();
            div()
                .h(h)
                .flex()
                .items_center()
                .gap_1()
                .pr_1()
                .text_color(color)
                .font_weight(gpui::FontWeight::BOLD)
                .child(div().w(px(3.)).h_full().bg(color).mr_2())
                .child(callout_symbol(kind))
                .when(!titled, |d| d.child(name))
                .into_any_element()
        }
        id if id.starts_with("bar") => {
            let kind = id.split(SEP).nth(1).unwrap_or("note");
            div()
                .h(h)
                .w(px(14.))
                .flex()
                .child(
                    div()
                        .w(px(3.))
                        .h_full()
                        .bg(super::theme::callout_color(kind, cx)),
                )
                .into_any_element()
        }
        id if id.starts_with("diagram") => render_diagram(id, token, cx),
        id if id.starts_with("table") => render_table(id, token, cx),
        id if id.starts_with("heading") => render_heading(id, token, cx),
        id if id.starts_with("pdf") => render_pdf(id, token, cx),
        id if id.starts_with("audio") || id.starts_with("video") => {
            let mut f = id.splitn(2, SEP);
            let kind = f.next().unwrap_or_default();
            let path = std::path::PathBuf::from(f.next().unwrap_or_default());
            let card = if kind == "audio" && media::is_playable(&path) {
                media::audio_bar(&path, false, cx)
            } else if kind == "audio" {
                media::file_card(&path, "🎵", "opens in the system player", cx)
            } else {
                media::file_card(&path, "🎬", "video", cx)
            };
            let width = f32::from(token.available_width()).min(MEDIA_WIDTH);
            div()
                .w(px(1.))
                .h(h)
                .relative()
                .cursor_pointer()
                .child(card.absolute().top(px(2.)).left_0().w(px(width)))
                .into_any_element()
        }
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

/// `diagram SEP kind SEP width SEP generation SEP source`: the diagram
/// centred from the row's top. `kind`: `m` Mermaid source, `s` a drawing's
/// block source, `f` a drawing file's path (embedded alone on its line, at
/// the left like an image), `F` the same in text (below the line).
fn render_diagram(id: &str, token: &InlineTokenContext, cx: &mut App) -> gpui::AnyElement {
    let h = token.line_height();
    let mut f = id.splitn(5, SEP).skip(1);
    let kind = f.next().unwrap_or_default();
    let width: f32 = f.next().and_then(|w| w.parse().ok()).unwrap_or(0.0);
    let generation: u64 = f.next().and_then(|g| g.parse().ok()).unwrap_or(0);
    let source = f.next().unwrap_or_default();
    let Ok(Some((image, w, ih))) = drawn(kind, source, generation, cx) else {
        return div().w(px(0.)).h(h).into_any_element();
    };
    // Narrower than planned when the editor is: the rows reserved below
    // were sized for `width`, so a shrunk diagram leaves a gap rather than
    // running past the editor's edge.
    let width = width.min(f32::from(token.available_width()) - 8.0).max(1.0);
    let (w, ih) = (width, ih * width / w);
    let (left, top) = match kind {
        "f" => (0.0, 2.0),
        "F" => (0.0, f32::from(h) + 4.0),
        _ => (
            ((f32::from(token.available_width()) - w) / 2.0).max(0.0),
            4.0,
        ),
    };
    div()
        .w(px(1.))
        .h(h)
        .relative()
        .child(
            img(image)
                .absolute()
                .top(px(top))
                .left(px(left))
                .w(px(w))
                .h(px(ih)),
        )
        .into_any_element()
}

/// `heading SEP level SEP text`: the heading in the interface font, larger
/// and bold, standing on its row (H1 and H2 rise into the spacer row above).
fn render_heading(id: &str, token: &InlineTokenContext, cx: &mut App) -> gpui::AnyElement {
    let theme = cx.theme();
    let h = token.line_height();
    let mut f = id.splitn(3, SEP).skip(1);
    let level = f.next().unwrap_or("1");
    let text = f.next().unwrap_or_default().to_string();
    let scale = match level {
        "1" => 1.6,
        "2" => 1.35,
        _ => 1.15,
    };
    let size = f32::from(theme.mono_font_size) * scale;
    let color = theme
        .highlight_theme
        .style
        .syntax
        .style("title")
        .and_then(|s| s.color)
        .unwrap_or(theme.foreground);
    div()
        .h(h)
        .max_w(token.available_width())
        .flex()
        .items_end()
        .child(
            div()
                .font_family(theme.font_family.clone())
                .text_size(px(size))
                .line_height(px(size * 1.25))
                .font_weight(gpui::FontWeight::BOLD)
                .text_color(color)
                .pb(px(1.))
                .truncate()
                .child(text),
        )
        .into_any_element()
}

/// `pdf SEP page SEP pages SEP width SEP height SEP path`: a card with the
/// file's name and page count over the top of one page.
fn render_pdf(id: &str, token: &InlineTokenContext, cx: &mut App) -> gpui::AnyElement {
    let h = token.line_height();
    let mut f = id.splitn(6, SEP).skip(1);
    let mut num = || f.next().and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
    let (page, pages, w, ph) = (num() as usize, num() as usize, num(), num());
    let path = std::path::PathBuf::from(id.splitn(6, SEP).nth(5).unwrap_or_default());
    let image = match media::pdf(&path, cx) {
        media::Pdf::Ready { data, .. } => {
            match media::pdf_page(&path, &data, page, (media::PAGE_WIDTH * 2.0) as u32, cx) {
                media::Page::Ready(image) => Some(image),
                _ => None,
            }
        }
        _ => None,
    };
    let theme = cx.theme();
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let detail = if page > 0 {
        format!("page {} of {pages}", page + 1)
    } else {
        format!("{pages} page{}", if pages == 1 { "" } else { "s" })
    };
    let card = div()
        .absolute()
        .top(px(2.))
        .left_0()
        .w(px(w))
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .overflow_hidden()
        .child(
            div()
                .h(px(PDF_HEADER))
                .px_2()
                .flex()
                .items_center()
                .gap_2()
                .text_sm()
                .child("📄")
                .child(div().font_weight(gpui::FontWeight::BOLD).child(name))
                .child(div().text_color(theme.muted_foreground).child(detail)),
        )
        .child(
            div()
                .h(px(ph.min(PDF_PEEK)))
                .bg(gpui::white())
                .overflow_hidden()
                .when_some(image, |d, image| d.child(img(image).w(px(w)).h(px(ph)))),
        );
    div()
        .w(px(1.))
        .h(h)
        .relative()
        .child(card)
        .into_any_element()
}

/// A diagram or drawing, by its token kind (see [`render_diagram`]).
#[allow(clippy::type_complexity)]
fn drawn(
    kind: &str,
    source: &str,
    generation: u64,
    cx: &mut App,
) -> Result<Option<(std::sync::Arc<gpui::Image>, f32, f32)>, ()> {
    match kind {
        "m" => mermaid::for_editor(source, cx),
        "s" => mermaid::scene_for_editor(source, cx),
        _ => mermaid::drawing_file_for_editor(std::path::Path::new(source), generation, cx),
    }
}

/// Separates a table token's rows and cells.
const ROW: char = '\u{2}';
const CELL: char = '\u{3}';

/// A table token's id: `table SEP aligns SEP widths SEP rows`.
fn table_id(align: &[Align], rows: &[Vec<String>], char_width: f32) -> String {
    let aligns: String = align
        .iter()
        .map(|a| match a {
            Align::Center => 'c',
            Align::Right => 'r',
            _ => 'l',
        })
        .collect();
    let widths: Vec<String> = (0..align.len())
        .map(|c| {
            let chars = rows
                .iter()
                .map(|r| r[c].chars().count())
                .max()
                .unwrap_or(0)
                .clamp(3, 48);
            format!("{}", chars as f32 * char_width + 20.0)
        })
        .collect();
    let rows: Vec<String> = rows.iter().map(|r| r.join(&CELL.to_string())).collect();
    format!(
        "table{SEP}{aligns}{SEP}{}{SEP}{}",
        widths.join(","),
        rows.join(&ROW.to_string())
    )
}

/// A table drawn from its header row down, one line per row (the delimiter
/// row's line stays free below it); narrowed to fit the editor.
fn render_table(id: &str, token: &InlineTokenContext, cx: &mut App) -> gpui::AnyElement {
    let theme = cx.theme();
    let h = token.line_height();
    let mut f = id.splitn(4, SEP).skip(1);
    let aligns: Vec<char> = f.next().unwrap_or_default().chars().collect();
    let mut widths: Vec<f32> = f
        .next()
        .unwrap_or_default()
        .split(',')
        .map(|w| w.parse().unwrap_or(40.0))
        .collect();
    let total: f32 = widths.iter().sum();
    let room = f32::from(token.available_width()) - 4.0;
    if total > room && total > 0.0 {
        widths.iter_mut().for_each(|w| *w *= room / total);
    }
    let rows = f.next().unwrap_or_default();
    let mut table = div()
        .absolute()
        .top_0()
        .left_0()
        .flex()
        .flex_col()
        .border_1()
        .border_color(theme.border)
        .rounded_sm()
        .bg(theme.background)
        .overflow_hidden();
    for (r, row) in rows.split(ROW).enumerate() {
        let mut line = div()
            .flex()
            .h(h)
            .when(r > 0, |d| d.border_t_1().border_color(theme.border));
        if r == 0 {
            line = line.bg(theme.secondary).font_weight(gpui::FontWeight::BOLD);
        }
        for (c, cell) in row.split(CELL).enumerate() {
            let w = widths.get(c).copied().unwrap_or(40.0);
            let cell_div = div()
                .w(px(w))
                .h_full()
                .px_2()
                .flex()
                .items_center()
                .overflow_hidden()
                .whitespace_nowrap()
                .when(c > 0, |d| d.border_l_1().border_color(theme.border))
                .map(|d| match aligns.get(c) {
                    Some('c') => d.justify_center(),
                    Some('r') => d.justify_end(),
                    _ => d,
                })
                .child(cell.to_string());
            line = line.child(cell_div);
        }
        table = table.child(line);
    }
    div()
        .w(px(1.))
        .h(h)
        .relative()
        .child(table)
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
    let Ok(Some((image, w, ih))) = math::for_editor(tex, display, cx) else {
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
        live: &mut Live,
        cx: &mut Context<Self>,
    ) {
        let shell = cx.entity().downgrade();
        let target = editor.downgrade();
        let click = Rc::new(
            move |e: &InlineTokenClickEvent, window: &mut Window, cx: &mut App| {
                let id = e.token().id().to_string();
                // Media cards act on a click: play or pause, open the video.
                if let Some(path) = id.strip_prefix(&format!("audio{SEP}")) {
                    media::toggle_audio(path.into(), cx);
                    return;
                }
                if let Some(path) = id.strip_prefix(&format!("video{SEP}")) {
                    cx.open_with_system(std::path::Path::new(path));
                    return;
                }
                let checked = match id.as_str() {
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
        let bands = Rc::new(Bands(live.bands.clone()));
        let collection = editor.update(cx, |e, cx| {
            e.set_app_token_presentation(Rc::new(render_token), Some(click));
            e.set_spacer_provider(Some(spacers), cx);
            e.create_line_decorations_collection(bands, cx)
        });
        live._bands = Some(collection);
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

    /// Applies Live Preview to `editor` when its text, the elements its
    /// selection touches or the typeset formulas changed since the last time.
    /// Only the elements the selection is in or next to show their source.
    pub(super) fn update_live(&mut self, editor: &Entity<EditorState>, cx: &mut Context<Self>) {
        let enabled = !self.source_mode;
        let table = self.link_table();
        let root = self.vault.root().to_path_buf();
        let line_height = f32::from(cx.theme().mono_font_size) * 1.5;
        let char_width = f32::from(cx.theme().mono_font_size) * 0.6;
        let generation = self.live.generation();
        // The first image plugins put above the note (Cover image), drawn
        // over the front matter's closing `---` line.
        let cover = if enabled {
            let path = self
                .docs
                .iter()
                .find(|(_, o)| o.editor == *editor)
                .map(|(p, _)| p.clone());
            path.and_then(|p| {
                let text = editor.read(cx).value().to_string();
                self.header_images(&p, &text, cx).first().cloned()
            })
        } else {
            None
        };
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
                (livepreview::elements(&text), livepreview::objects(&text))
            };
            live.source = text;
            live.applied = None;
        }
        // A click on a player or video card selects exactly it: it keeps
        // showing (the click plays, pauses or opens; see `install_live`).
        let on_card = live.objects.iter().any(|p| {
            p.range == selection
                && matches!(&p.object, Object::Media { kind, .. } if *kind != "pdf")
        });
        // A click on another object (image, formula, heading) selects its
        // source: put the cursor after it instead, which shows that source.
        if let Some(p) = live
            .objects
            .iter()
            .find(|p| p.range == selection)
            .filter(|_| !on_card)
        {
            selection = p.range.end..p.range.end;
            editor.update(cx, |e, cx| e.set_selected_range(selection.clone(), cx));
        }
        // A click on a checkbox selects exactly it: nothing is shown as
        // source, or the click would never complete.
        let on_token = on_card || live.conceals.iter().any(|(r, ..)| *r == selection);
        let near =
            |e: &Range<usize>| !on_token && selection.start <= e.end && e.start <= selection.end;
        // An object alone on its lines shows its source while the selection
        // is on them; one in text while the selection is in or next to it.
        let element = |p: &Placed| {
            if p.alone {
                p.block.clone()
            } else {
                p.range.clone()
            }
        };
        let shown_objects: Vec<usize> = (0..live.objects.len())
            .filter(|&i| near(&element(&live.objects[i])))
            .collect();
        // Markup inside an object shown as source stays source.
        let raw: Vec<Range<usize>> = shown_objects
            .iter()
            .map(|&i| live.objects[i].block.clone())
            .collect();
        let in_raw = |r: &Range<usize>| raw.iter().any(|b| b.start <= r.end && r.start <= b.end);
        let shown_conceals: Vec<usize> = (0..live.conceals.len())
            .filter(|&i| {
                let (r, _, e) = &live.conceals[i];
                near(e) || in_raw(r)
            })
            .collect();
        let shown: Vec<usize> = shown_conceals
            .iter()
            .copied()
            .chain(shown_objects.iter().map(|i| i + live.conceals.len()))
            .collect();
        // The cover: on the closing `---` line, unless the selection is on it.
        let cover = cover.and_then(|c| {
            let fm = ofm::frontmatter(&live.source)?;
            let block = &live.source[fm.range.clone()];
            let end = fm.range.start + block.trim_end_matches(['\n', '\r']).len();
            let start = live.source[..end].rfind('\n').map_or(0, |i| i + 1);
            let close = start..end;
            if near(&close) {
                return None;
            }
            let id = format!(
                "image{SEP}{}{SEP}{}{SEP}2{SEP}{}",
                c.width,
                c.height,
                c.abs.display()
            );
            Some((close, id, c.height + 4.0))
        });
        let key = (
            enabled,
            shown,
            math::finished() + mermaid::finished() + media::finished() + csvview::finished(),
            cover.as_ref().map(|(r, id, _)| (r.clone(), id.clone())),
        );
        if live.applied.as_ref() == Some(&key) {
            return;
        }
        let line_no = |at: usize| live.source[..at].matches('\n').count();
        let mut tokens: Vec<(Range<usize>, String)> = Vec::new();
        let mut spacers = Vec::new();
        let mut waiting = false;
        if enabled {
            for (i, p) in live.objects.iter().enumerate() {
                // Large headings keep their room while edited: no jumps.
                if let Object::Heading { level: 1 | 2, .. } = p.object {
                    spacers.push(Spacer::above(line_no(p.block.start), 1));
                }
                if shown_objects.contains(&i) {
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
                        let h = match math::for_editor(tex, *display, cx) {
                            Ok(Some((_, _, h))) => h,
                            Ok(None) => {
                                waiting = true;
                                continue;
                            }
                            // Shown as source.
                            Err(()) => continue,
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
                    Object::Diagram { source } | Object::Scene { source } => {
                        let kind = if matches!(p.object, Object::Diagram { .. }) {
                            "m"
                        } else {
                            "s"
                        };
                        let (w, h) = match drawn(kind, source, generation, cx) {
                            Ok(Some((_, w, h))) if w > 0.0 => (w, h),
                            Ok(None) => {
                                waiting = true;
                                continue;
                            }
                            // Shown as source.
                            _ => continue,
                        };
                        let shown = w.min(MAX_DIAGRAM_WIDTH);
                        let id =
                            format!("diagram{SEP}{kind}{SEP}{shown}{SEP}{generation}{SEP}{source}");
                        (id, h * shown / w + 8.0, false)
                    }
                    Object::Drawing { target, width } => {
                        let Some(path) = app_core::links::resolve_target(&table, target, &note)
                        else {
                            continue;
                        };
                        let mut abs = root.clone();
                        abs.extend(path.split('/'));
                        let (w, h) = match mermaid::drawing_file_for_editor(&abs, generation, cx) {
                            Ok(Some((_, w, h))) if w > 0.0 => (w, h),
                            Ok(None) => {
                                waiting = true;
                                continue;
                            }
                            _ => continue,
                        };
                        let shown = width.map_or(w, |x| x as f32).min(MAX_DIAGRAM_WIDTH);
                        let source = abs.display();
                        let kind = if p.alone { "f" } else { "F" };
                        let id =
                            format!("diagram{SEP}{kind}{SEP}{shown}{SEP}{generation}{SEP}{source}");
                        // In text, it goes below the line, like an image.
                        (id, h * shown / w + 8.0, !p.alone)
                    }
                    Object::Csv { target } => {
                        let Some(path) = app_core::links::resolve_target(&table, target, &note)
                        else {
                            continue;
                        };
                        let mut abs = root.clone();
                        abs.extend(path.split('/'));
                        let rows = match csvview::preview_for_editor(&abs, generation, cx) {
                            Ok(Some(rows)) => rows,
                            Ok(None) => {
                                waiting = true;
                                continue;
                            }
                            // Shown as the link.
                            Err(()) => continue,
                        };
                        let align = vec![Align::Default; rows[0].len()];
                        // Drawn from its own row down, one row per line.
                        let height = rows.len() as f32 * line_height;
                        (table_id(&align, &rows, char_width), height, false)
                    }
                    Object::Table { align, rows } => {
                        // Rows fit in the table's own lines.
                        (table_id(align, rows, char_width), 0.0, false)
                    }
                    Object::Heading { level, text } => {
                        (format!("heading{SEP}{level}{SEP}{text}"), 0.0, false)
                    }
                    Object::Media {
                        kind,
                        target,
                        subpath,
                    } => {
                        let Some(path) = app_core::links::resolve_target(&table, target, &note)
                        else {
                            continue;
                        };
                        let abs = media::absolute(&root, &path);
                        if *kind != "pdf" {
                            let id = format!("{kind}{SEP}{}", abs.display());
                            (id, media::BAR_HEIGHT + 4.0, false)
                        } else {
                            let sizes = match media::pdf(&abs, cx) {
                                media::Pdf::Ready { sizes, .. } => sizes,
                                media::Pdf::Pending => {
                                    waiting = true;
                                    continue;
                                }
                                media::Pdf::Failed(_) => continue,
                            };
                            let page = app_core::reading::pdf_start_page(subpath)
                                .min(sizes.len().saturating_sub(1));
                            let Some(&(pw, ph)) = sizes.get(page) else {
                                continue;
                            };
                            let w = PDF_CARD_WIDTH;
                            let h = w * ph / pw.max(1.0);
                            let total = sizes.len();
                            let id = format!(
                                "pdf{SEP}{page}{SEP}{total}{SEP}{w}{SEP}{h}{SEP}{}",
                                abs.display()
                            );
                            (id, PDF_HEADER + h.min(PDF_PEEK) + 6.0, false)
                        }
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
            if let Some((close, id, height)) = cover {
                let rows = ((height / line_height).ceil() as usize).saturating_sub(1);
                if rows > 0 {
                    spacers.push(Spacer::below(line_no(close.start), rows));
                }
                tokens.push((close, id));
            }
            let taken: Vec<Range<usize>> = tokens.iter().map(|(r, _)| r.clone()).collect();
            for (i, (r, c, _)) in live.conceals.iter().enumerate() {
                let covered = taken.iter().any(|t| t.start < r.end && r.start < t.end);
                if !covered && !shown_conceals.contains(&i) {
                    tokens.push((r.clone(), conceal_id(*c)));
                }
            }
        }
        let bands: Vec<(usize, &'static str)> = if enabled {
            live.conceals
                .iter()
                .filter_map(|(r, c, _)| match c {
                    Conceal::Callout { kind, .. } | Conceal::CalloutBar { kind } => {
                        Some((line_no(r.start), *kind))
                    }
                    _ => None,
                })
                .collect()
        } else {
            Vec::new()
        };
        if *live.bands.borrow() != bands {
            *live.bands.borrow_mut() = bands;
            editor.update(cx, |_, cx| cx.notify());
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
