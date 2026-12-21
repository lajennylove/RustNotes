//! `.canvas` files (JSON Canvas): pan with a drag on the background or the
//! wheel, zoom with Ctrl+wheel, drag cards (a group takes its contents
//! along), double-click a note or link card to open it. Moves are saved at
//! once, rewriting only the moved cards' numbers and only if the file on
//! disk is still the one shown.

use super::{Shell, files};
use app_core::canvas::{self, Canvas, Geometry, NodeKind};
use app_core::reading;
use gpui::{
    AnyElement, AppContext as _, Bounds, Context, Entity, Hsla, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, Pixels,
    Point, ScrollEvent, Styled, Window, div, point, prelude::FluentBuilder, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::text::{TextView, TextViewState};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::SystemTime;

/// Below this zoom, cards show only their title.
const DETAIL_ZOOM: f32 = 0.35;
const MIN_ZOOM: f32 = 0.05;
const MAX_ZOOM: f32 = 4.0;

pub(super) fn is_canvas(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".canvas")
}

pub(super) struct CanvasDoc {
    /// The file as last read or written.
    text: String,
    etag: String,
    stamp: Option<(u64, Option<SystemTime>)>,
    /// Parsed from `text`; edits are computed against it.
    parsed: Result<Canvas, String>,
    /// What is drawn: `parsed` plus the drag in progress.
    shown: Canvas,
    /// Screen offset of canvas point (0, 0) from the view's corner.
    offset: (f32, f32),
    zoom: f32,
    fitted: bool,
    /// The view's bounds from the last paint.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<Drag>,
    /// Rendered Markdown per card id, with the Markdown it was made from.
    views: HashMap<String, (String, Entity<TextViewState>)>,
}

enum Drag {
    Pan {
        start: (f32, f32),
        offset: (f32, f32),
    },
    Move {
        start: (f32, f32),
        /// Cards being moved and where they started.
        from: Vec<(String, Geometry)>,
        moved: bool,
    },
}

fn geometry(n: &canvas::Node) -> Geometry {
    Geometry {
        x: n.x,
        y: n.y,
        width: n.width,
        height: n.height,
    }
}

fn xy(p: Point<Pixels>) -> (f32, f32) {
    (f32::from(p.x), f32::from(p.y))
}

impl CanvasDoc {
    fn load(vault: &vault::Vault, path: &str) -> Result<Self, String> {
        let content = vault
            .read(path)
            .map_err(|e| format!("Cannot open {path}: {e}"))?;
        let text = String::from_utf8_lossy(&content.bytes).into_owned();
        let parsed = Canvas::parse(&text);
        Ok(Self {
            shown: parsed.clone().unwrap_or_default(),
            parsed,
            text,
            etag: content.etag,
            stamp: super::stamp(vault, path),
            offset: (0.0, 0.0),
            zoom: 1.0,
            fitted: false,
            bounds: Rc::new(Cell::new(Bounds::default())),
            drag: None,
            views: HashMap::new(),
        })
    }

    /// Rereads the file, keeping the view.
    fn reload(&mut self, vault: &vault::Vault, path: &str) -> Result<(), String> {
        let fresh = Self::load(vault, path)?;
        self.text = fresh.text;
        self.etag = fresh.etag;
        self.stamp = fresh.stamp;
        self.shown = fresh.shown;
        self.parsed = fresh.parsed;
        self.drag = None;
        Ok(())
    }

    fn to_canvas(&self, window_pos: (f32, f32)) -> (f64, f64) {
        let origin = xy(self.bounds.get().origin);
        (
            ((window_pos.0 - origin.0 - self.offset.0) / self.zoom) as f64,
            ((window_pos.1 - origin.1 - self.offset.1) / self.zoom) as f64,
        )
    }

    /// Screen position (relative to the view) of a canvas point.
    fn to_view(&self, x: f64, y: f64) -> (f32, f32) {
        (
            x as f32 * self.zoom + self.offset.0,
            y as f32 * self.zoom + self.offset.1,
        )
    }

    /// Zooms to show every card, at most at 100 %.
    fn fit(&mut self) {
        let size = self.bounds.get().size;
        let (w, h) = (f32::from(size.width), f32::from(size.height));
        if w < 1.0 || h < 1.0 {
            return;
        }
        self.fitted = true;
        let Some((x0, y0, x1, y1)) = self.shown.bounds() else {
            self.offset = (w / 2.0, h / 2.0);
            return;
        };
        let pad = 40.0;
        let (bw, bh) = ((x1 - x0) as f32, (y1 - y0) as f32);
        self.zoom = ((w - 2.0 * pad) / bw.max(1.0))
            .min((h - 2.0 * pad) / bh.max(1.0))
            .clamp(MIN_ZOOM, 1.0);
        self.offset = (
            w / 2.0 - (x0 as f32 + bw / 2.0) * self.zoom,
            h / 2.0 - (y0 as f32 + bh / 2.0) * self.zoom,
        );
    }
}

impl Shell {
    pub(super) fn ensure_canvas(&mut self, path: &str) -> bool {
        if self.canvases.contains_key(path) {
            return true;
        }
        match CanvasDoc::load(&self.vault, path) {
            Ok(doc) => {
                self.canvases.insert(path.to_string(), doc);
                true
            }
            Err(e) => {
                self.status = Some(e.into());
                false
            }
        }
    }

    /// Reloads shown canvases that changed on disk. True if any did.
    pub(super) fn check_canvases(&mut self) -> bool {
        let shown = self.workspace.open_paths();
        let mut changed = false;
        let vault = self.vault.clone();
        for (path, doc) in self.canvases.iter_mut() {
            if doc.drag.is_some() || !shown.contains(&path.as_str()) {
                continue;
            }
            if super::stamp(&vault, path) != doc.stamp {
                if let Err(e) = doc.reload(&vault, path) {
                    self.status = Some(e.into());
                }
                changed = true;
            }
        }
        changed
    }

    pub(super) fn release_unused_canvases(&mut self) {
        let shown: Vec<String> = self
            .workspace
            .open_paths()
            .into_iter()
            .map(str::to_string)
            .collect();
        self.canvases.retain(|p, _| shown.contains(p));
    }

    /// Keeps each card's rendered Markdown current.
    fn prepare_canvas(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(doc) = self.canvases.get(path) else {
            return;
        };
        if doc.zoom < DETAIL_ZOOM {
            return;
        }
        let wanted: Vec<(String, String)> = doc
            .shown
            .nodes
            .iter()
            .filter_map(|n| {
                let md = match &n.kind {
                    NodeKind::Text { text } => self.render_reading(path, text).markdown,
                    NodeKind::File { file, subpath } if files::is_note(file) => {
                        let sub = subpath.as_deref().map(|s| s.trim_start_matches('#'));
                        self.preview_markdown(&reading::file_url(file, sub))
                    }
                    NodeKind::File { file, .. } if super::reading::is_image(file) => {
                        format!("![]({})", reading::file_url(file, None))
                    }
                    _ => return None,
                };
                Some((n.id.clone(), md))
            })
            .collect();
        let doc = self.canvases.get_mut(path).expect("checked above");
        for (id, md) in wanted {
            match doc.views.get_mut(&id) {
                Some((old, _)) if *old == md => {}
                Some((old, view)) => {
                    view.update(cx, |v, cx| v.set_text(&md, cx));
                    *old = md;
                }
                None => {
                    let view = cx.new(|cx| TextViewState::markdown(&md, cx));
                    doc.views.insert(id, (md, view));
                }
            }
        }
    }

    fn canvas_mouse_down(
        &mut self,
        path: &str,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.canvases.get_mut(path) else {
            return;
        };
        let pos = xy(e.position);
        let (x, y) = doc.to_canvas(pos);
        let hit = doc.shown.node_at(x, y).cloned();
        if e.click_count >= 2 {
            if let Some(node) = hit {
                match node.kind {
                    NodeKind::File { file, subpath } => {
                        let sub = subpath
                            .map(|s| s.trim_start_matches('#').to_string())
                            .filter(|s| !s.is_empty());
                        self.go_to(path, Some(file), "", sub, true, window, cx);
                    }
                    NodeKind::Link { url } => cx.open_url(&url),
                    _ => {}
                }
            }
            return;
        }
        doc.drag = Some(match hit {
            Some(node) => Drag::Move {
                start: pos,
                from: doc
                    .shown
                    .moving_with(&node.id)
                    .into_iter()
                    .filter_map(|id| doc.shown.node(&id).map(|n| (id.clone(), geometry(n))))
                    .collect(),
                moved: false,
            },
            None => Drag::Pan {
                start: pos,
                offset: doc.offset,
            },
        });
        cx.notify();
    }

    fn canvas_mouse_move(&mut self, path: &str, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(doc) = self.canvases.get_mut(path) else {
            return;
        };
        if e.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let pos = xy(e.position);
        let zoom = doc.zoom;
        match &mut doc.drag {
            Some(Drag::Pan { start, offset }) => {
                doc.offset = (offset.0 + pos.0 - start.0, offset.1 + pos.1 - start.1);
            }
            Some(Drag::Move { start, from, moved }) => {
                let (dx, dy) = ((pos.0 - start.0) / zoom, (pos.1 - start.1) / zoom);
                if !*moved && dx.abs() * zoom < 3.0 && dy.abs() * zoom < 3.0 {
                    return;
                }
                *moved = true;
                for (id, g) in from.iter() {
                    if let Some(n) = doc.shown.nodes.iter_mut().find(|n| &n.id == id) {
                        n.x = (g.x + dx as f64).round();
                        n.y = (g.y + dy as f64).round();
                    }
                }
            }
            None => return,
        }
        cx.notify();
    }

    fn canvas_mouse_up(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(doc) = self.canvases.get_mut(path) else {
            return;
        };
        let Some(Drag::Move {
            from, moved: true, ..
        }) = doc.drag.take()
        else {
            return;
        };
        let changes: Vec<(String, Geometry)> = from
            .iter()
            .filter_map(|(id, _)| doc.shown.node(id).map(|n| (id.clone(), geometry(n))))
            .collect();
        let new_text = doc
            .parsed
            .as_ref()
            .ok()
            .and_then(|c| c.with_geometry(&doc.text, &changes));
        let vault = self.vault.clone();
        let result = match new_text {
            None => Err("This canvas could not be edited; it was not changed.".to_string()),
            Some(text) => match vault.write(path, text.as_bytes(), Some(&doc.etag)) {
                Ok(etag) => {
                    doc.etag = etag;
                    doc.parsed = Canvas::parse(&text);
                    doc.text = text;
                    doc.stamp = super::stamp(&vault, path);
                    Ok(())
                }
                Err(vault::VaultError::Conflict { .. }) => {
                    Err(format!("{path} changed on disk; the move was undone."))
                }
                Err(e) => Err(format!("Cannot save {path}: {e}")),
            },
        };
        if let Err(e) = result {
            // Show the file as it is now.
            if let Err(e2) = doc.reload(&vault, path) {
                self.status = Some(e2.into());
            } else {
                self.status = Some(e.into());
            }
        }
        cx.notify();
    }

    fn canvas_scroll(&mut self, path: &str, e: &ScrollEvent, cx: &mut Context<Self>) {
        let Some(doc) = self.canvases.get_mut(path) else {
            return;
        };
        let delta = xy(e.delta.pixel_delta(px(20.)));
        if e.modifiers.control || e.modifiers.platform {
            let factor = (1.0 + delta.1 / 400.0).clamp(0.5, 2.0);
            let zoom = (doc.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
            // Keep the point under the pointer still.
            let origin = xy(doc.bounds.get().origin);
            let (mx, my) = (
                e.position.x.as_f32() - origin.0,
                e.position.y.as_f32() - origin.1,
            );
            let k = zoom / doc.zoom;
            doc.offset = (mx - (mx - doc.offset.0) * k, my - (my - doc.offset.1) * k);
            doc.zoom = zoom;
        } else {
            doc.offset = (doc.offset.0 + delta.0, doc.offset.1 + delta.1);
        }
        cx.notify();
    }

    pub(super) fn render_canvas(&mut self, path: &str, cx: &mut Context<Self>) -> AnyElement {
        if let Some(doc) = self.canvases.get_mut(path)
            && !doc.fitted
        {
            doc.fit();
        }
        self.prepare_canvas(path, cx);
        let Some(doc) = self.canvases.get(path) else {
            return div()
                .p_4()
                .child(format!("{path} is not loaded"))
                .into_any_element();
        };
        let theme = cx.theme();
        if let Err(e) = &doc.parsed {
            return div()
                .p_4()
                .text_color(theme.danger)
                .child(format!("{path}: {e}"))
                .into_any_element();
        }
        let zoom = doc.zoom;
        let detail = zoom >= DETAIL_ZOOM;
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let card_bg = theme.background;
        let border = theme.border;
        let color_of = |c: Option<canvas::Color>, fallback: Hsla| -> Hsla {
            c.map_or(fallback, |c| super::theme::canvas_color(c, cx))
        };

        // Edges, in view coordinates.
        struct Line {
            from: (f32, f32),
            from_n: (f64, f64),
            to: (f32, f32),
            to_n: (f64, f64),
            from_arrow: bool,
            to_arrow: bool,
            color: Hsla,
        }
        let mut lines = Vec::new();
        let mut labels = Vec::new();
        for e in &doc.shown.edges {
            let (Some(a), Some(b)) = (doc.shown.node(&e.from), doc.shown.node(&e.to)) else {
                continue;
            };
            let (pa, sa) = canvas::anchor(a, e.from_side, b.center());
            let (pb, sb) = canvas::anchor(b, e.to_side, a.center());
            let color = color_of(e.color, muted);
            if let Some(label) = &e.label {
                let mid = doc.to_view((pa.0 + pb.0) / 2.0, (pa.1 + pb.1) / 2.0);
                labels.push((mid, label.clone(), color));
            }
            lines.push(Line {
                from: doc.to_view(pa.0, pa.1),
                from_n: sa.normal(),
                to: doc.to_view(pb.0, pb.1),
                to_n: sb.normal(),
                from_arrow: e.from_arrow,
                to_arrow: e.to_arrow,
                color,
            });
        }
        let bounds_cell = doc.bounds.clone();
        let edges = gpui::canvas(
            move |bounds, _, _| bounds_cell.set(bounds),
            move |bounds, (), window, _| {
                let o = xy(bounds.origin);
                let at = |p: (f32, f32)| point(px(o.0 + p.0), px(o.1 + p.1));
                let width = (2.0 * zoom).clamp(1.0, 3.0);
                for l in &lines {
                    let dist = ((l.to.0 - l.from.0).powi(2) + (l.to.1 - l.from.1).powi(2)).sqrt();
                    let reach = (dist * 0.4).clamp(20.0 * zoom, 200.0 * zoom);
                    let c1 = (
                        l.from.0 + l.from_n.0 as f32 * reach,
                        l.from.1 + l.from_n.1 as f32 * reach,
                    );
                    let c2 = (
                        l.to.0 + l.to_n.0 as f32 * reach,
                        l.to.1 + l.to_n.1 as f32 * reach,
                    );
                    let mut path = PathBuilder::stroke(px(width));
                    path.move_to(at(l.from));
                    path.cubic_bezier_to(at(l.to), at(c1), at(c2));
                    if let Ok(p) = path.build() {
                        window.paint_path(p, l.color);
                    }
                    let size = (10.0 * zoom).clamp(4.0, 14.0);
                    for (on, tip, n) in
                        [(l.to_arrow, l.to, l.to_n), (l.from_arrow, l.from, l.from_n)]
                    {
                        if !on {
                            continue;
                        }
                        // The arrow points into the card, against the side's normal.
                        let (nx, ny) = (n.0 as f32, n.1 as f32);
                        let base = (tip.0 + nx * size, tip.1 + ny * size);
                        let (px_, py_) = (-ny * size * 0.5, nx * size * 0.5);
                        let mut head = PathBuilder::fill();
                        head.move_to(at(tip));
                        head.line_to(at((base.0 + px_, base.1 + py_)));
                        head.line_to(at((base.0 - px_, base.1 - py_)));
                        head.close();
                        if let Ok(p) = head.build() {
                            window.paint_path(p, l.color);
                        }
                    }
                }
            },
        )
        .absolute()
        .size_full();

        let font = (16.0 * zoom).max(1.0);
        let root = self.vault.root().to_path_buf();
        let cards = doc.shown.nodes.iter().map(|n| {
            let (x, y) = doc.to_view(n.x, n.y);
            let (w, h) = (n.width as f32 * zoom, n.height as f32 * zoom);
            let accent = color_of(n.color, border);
            let base = div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .rounded(px((8.0 * zoom).max(1.0)))
                .border(px((2.0 * zoom).clamp(1.0, 2.0)))
                .border_color(accent);
            match &n.kind {
                NodeKind::Group { label } => base
                    .bg(n.color.map_or(muted.opacity(0.06), |c| {
                        super::theme::canvas_color(c, cx).opacity(0.08)
                    }))
                    .child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .top(px(-(font * 1.6)))
                            .text_size(px(font))
                            .text_color(fg)
                            .whitespace_nowrap()
                            .child(label.clone().unwrap_or_default()),
                    )
                    .into_any_element(),
                kind => {
                    let title = match kind {
                        NodeKind::File { file, subpath } => Some(format!(
                            "{}{}",
                            file.rsplit('/')
                                .next()
                                .unwrap_or(file)
                                .trim_end_matches(".md"),
                            subpath.as_deref().unwrap_or("")
                        )),
                        NodeKind::Link { url } => Some(url.clone()),
                        NodeKind::Other { kind } => Some(kind.clone()),
                        _ => None,
                    };
                    let body: Option<AnyElement> = if !detail {
                        None
                    } else if let Some((_, view)) = doc.views.get(&n.id) {
                        Some(
                            TextView::new(view)
                                .markdown_extensions(super::reading::EXTENSIONS.clone())
                                .image_source(super::reading::image_resolver(root.clone()))
                                .into_any_element(),
                        )
                    } else if let NodeKind::File { file, .. } = kind {
                        Some(
                            div()
                                .text_color(muted)
                                .child(format!("{file} cannot be shown"))
                                .into_any_element(),
                        )
                    } else {
                        None
                    };
                    let tint = n
                        .color
                        .map(|c| super::theme::canvas_color(c, cx).opacity(0.07));
                    base.bg(card_bg)
                        .overflow_hidden()
                        .child(
                            div()
                                .size_full()
                                .when_some(tint, |d, t| d.bg(t))
                                .flex()
                                .flex_col()
                                .text_size(px(font))
                                .text_color(fg)
                                .when_some(title, |d, t| {
                                    d.child(
                                        div()
                                            .px(px(12.0 * zoom))
                                            .py(px(6.0 * zoom))
                                            .border_b_1()
                                            .border_color(border)
                                            .text_color(muted)
                                            .truncate()
                                            .child(t),
                                    )
                                })
                                .when_some(body, |d, b| {
                                    d.child(
                                        div()
                                            .flex_1()
                                            .min_h_0()
                                            .overflow_hidden()
                                            .p(px(12.0 * zoom))
                                            .child(b),
                                    )
                                }),
                        )
                        .into_any_element()
                }
            }
        });
        let labels = labels.into_iter().map(|((x, y), text, color)| {
            div().absolute().left(px(x)).top(px(y)).child(
                div()
                    .relative()
                    .left(px(-50.))
                    .top(px(-(font * 0.8)))
                    .w(px(100.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px_1()
                            .bg(card_bg)
                            .text_size(px(font * 0.9))
                            .text_color(color)
                            .whitespace_nowrap()
                            .child(text),
                    ),
            )
        });
        let empty = doc.shown.nodes.is_empty();
        let p1 = path.to_string();
        let p2 = path.to_string();
        let p3 = path.to_string();
        let p4 = path.to_string();
        let p5 = path.to_string();
        div()
            .id("canvas-view")
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .bg(theme.secondary.opacity(0.4))
            .child(edges)
            .children(cards)
            .children(labels)
            .when(empty, |d| {
                d.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(muted)
                        .child("This canvas is empty."),
                )
            })
            .capture_any_mouse_down(cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                if e.button == MouseButton::Left {
                    this.canvas_mouse_down(&p1, e, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                this.canvas_mouse_move(&p2, e, cx)
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseUpEvent, _, cx| this.canvas_mouse_up(&p3, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseUpEvent, _, cx| this.canvas_mouse_up(&p4, cx)),
            )
            .on_scroll(
                cx.listener(move |this, e: &ScrollEvent, _, cx| this.canvas_scroll(&p5, e, cx)),
            )
            .into_any_element()
    }
}
