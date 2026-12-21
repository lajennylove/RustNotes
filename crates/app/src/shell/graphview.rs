//! The graph view (a tab, `graph:open`) and the local graph (a right
//! sidebar pane, `graph:open-local`): Obsidian's Graph view.
//!
//! The graph is built on the background executor from `live`'s texts (the
//! parses the Backlinks pane keeps) and `.obsidian/graph.json`; a layout
//! thread (`graph::layout::Runner`) moves the nodes and this view paints the
//! latest positions each frame while they move. Rebuilds after edits keep
//! the nodes where they were.
//!
//! Hover a node to highlight it and its links; click to open it (tags open
//! a search, unresolved links create their note, as in Obsidian); drag a
//! node to move it, drag the background to pan, scroll to zoom. The filter
//! toggles are written back to `graph.json` (etag-checked).

use super::Shell;
use ::graph::layout::{Forces, Layout, Point, Runner};
use ::graph::settings::{self, Settings};
use ::graph::{Graph, Kind, Local};
use gpui::{
    AnyElement, Bounds, Context, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, Pixels, ScrollDelta,
    ScrollEvent, SharedString, Styled, Task, TextAlign, TextRun, Window, div, point,
    prelude::FluentBuilder as _, px,
};
use gpui_component::ActiveTheme as _;
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Which graph: the tab's (whole vault) or the sidebar's (active note).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Which {
    Global,
    Local,
}

/// What a graph was built from: vault generation, settings version and,
/// for the local graph, the centre.
type Key = (u64, u64, Option<String>);

/// A built graph and what drawing it needs.
struct Built {
    graph: Graph,
    neighbours: Vec<Vec<u32>>,
    settings: Settings,
    /// The local graph's centre.
    center: Option<usize>,
}

#[derive(Clone, Copy)]
struct Camera {
    /// The layout point at the middle of the view.
    x: f32,
    y: f32,
    zoom: f32,
}

#[derive(Clone, Copy)]
struct Press {
    node: Option<usize>,
    at: (f32, f32),
    camera: Camera,
    moved: bool,
}

pub(super) struct GraphView {
    data: Option<Arc<Built>>,
    runner: Option<Runner>,
    /// What `data` was built from: vault generation, settings version and,
    /// for the local graph, the centre.
    key: Option<Key>,
    task: Option<(Key, Task<()>)>,
    camera: Camera,
    /// Fit the whole graph in view until the user pans or zooms.
    auto_fit: bool,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    hover: Option<usize>,
    press: Option<Press>,
    painted: u64,
    ticker: Option<Task<()>>,
    error: Option<SharedString>,
}

impl Default for GraphView {
    fn default() -> Self {
        GraphView {
            data: None,
            runner: None,
            key: None,
            task: None,
            camera: Camera {
                x: 0.0,
                y: 0.0,
                zoom: 1.0,
            },
            auto_fit: true,
            bounds: Rc::new(Cell::new(Bounds::default())),
            hover: None,
            press: None,
            painted: 0,
            ticker: None,
            error: None,
        }
    }
}

#[derive(Default)]
pub(super) struct Graphs {
    global: GraphView,
    local: GraphView,
    /// Bumped when graph.json is changed from here.
    version: u64,
}

impl Graphs {
    fn view(&mut self, which: Which) -> &mut GraphView {
        match which {
            Which::Global => &mut self.global,
            Which::Local => &mut self.local,
        }
    }
}

/// Node radius in layout units.
fn radius(degree: u32, size: f32) -> f32 {
    (1.5 + (degree as f32).sqrt() * 0.5).min(10.0) * size.max(0.1)
}

fn rgb(c: u32, alpha: f32) -> Hsla {
    let mut h: Hsla = gpui::rgb(c).into();
    h.a = alpha.clamp(0.0, 1.0);
    h
}

impl Shell {
    pub(super) fn open_graph(&mut self, cx: &mut Context<Self>) {
        self.workspace.open_graph();
        self.graphs.global.auto_fit = true;
        cx.notify();
    }

    pub(super) fn open_local_graph(&mut self, cx: &mut Context<Self>) {
        self.show_pane(super::panes::Pane::Graph, cx);
        self.graphs.local.auto_fit = true;
    }

    /// Starts a (re)build when the vault, the settings or the local
    /// graph's note changed.
    fn prepare_graph(&mut self, which: Which, cx: &mut Context<Self>) {
        let center = match which {
            Which::Global => None,
            Which::Local => match self.workspace.active_path() {
                Some(p) => Some(p.to_string()),
                None => return,
            },
        };
        let key = (self.live.generation(), self.graphs.version, center.clone());
        let view = self.graphs.view(which);
        if view.key.as_ref() == Some(&key) || view.task.as_ref().is_some_and(|(k, _)| *k == key) {
            return;
        }
        let live = self.live.clone();
        let parsed = self.right.parsed();
        let table = self.link_table();
        let vault = self.vault.clone();
        let task_key = key.clone();
        let task = cx.spawn(async move |this, cx| {
            let built = cx
                .background_executor()
                .spawn(async move {
                    let notes = super::panes::parse_all(&live, &parsed);
                    let files: Vec<String> = live.files().into_iter().map(|f| f.rel).collect();
                    let settings = match vault.read_config(settings::FILE) {
                        Ok(Some(c)) => Settings::parse(&String::from_utf8_lossy(&c.bytes)),
                        _ => Settings::default(),
                    };
                    let filter = (!settings.search.trim().is_empty())
                        .then(|| search::Query::parse(&settings.search, false).ok())
                        .flatten();
                    let groups: Vec<search::Query> = settings
                        .color_groups
                        .iter()
                        // A group whose query does not parse matches nothing.
                        .map(|g| {
                            search::Query::parse(&g.query, false).unwrap_or_else(|_| {
                                search::Query::parse("\"\u{0}\"", false).unwrap()
                            })
                        })
                        .collect();
                    let local = center.as_ref().map(|c| Local::around(c.clone()));
                    let inputs: Vec<::graph::NoteInput> = notes
                        .iter()
                        .map(|n| ::graph::NoteInput {
                            path: &n.path,
                            text: n.text(),
                            doc: &n.doc,
                        })
                        .collect();
                    let graph = ::graph::build(
                        &inputs,
                        &files,
                        &table,
                        &::graph::Options {
                            settings: &settings,
                            filter: filter.as_ref(),
                            groups: &groups,
                            local: local.as_ref(),
                        },
                    );
                    let center = center.as_ref().and_then(|c| graph.find(c));
                    Built {
                        neighbours: graph.neighbours(),
                        graph,
                        settings,
                        center,
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.graph_built(which, task_key, built);
                cx.notify();
            });
        });
        self.graphs.view(which).task = Some((key, task));
    }

    fn graph_built(&mut self, which: Which, key: Key, built: Built) {
        let view = self.graphs.view(which);
        view.task = None;
        // Keep nodes where they were: by id from the previous layout.
        let old: HashMap<&str, Point> = match (&view.data, &view.runner) {
            (Some(data), Some(runner)) => {
                let pos = runner.positions();
                data.graph
                    .nodes
                    .iter()
                    .zip(pos.iter())
                    .map(|(n, p)| (n.id.as_str(), *p))
                    .collect()
            }
            _ => HashMap::new(),
        };
        let kept = built
            .graph
            .nodes
            .iter()
            .filter(|n| old.contains_key(n.id.as_str()))
            .count();
        let mut layout = Layout::new(&built.graph, Forces::from_settings(&built.settings), |i| {
            old.get(built.graph.nodes[i].id.as_str()).copied()
        });
        if kept > 0 && kept * 10 >= built.graph.nodes.len() * 9 {
            layout.set_alpha(0.15);
        }
        drop(old);
        view.runner = Some(Runner::start(layout));
        view.data = Some(Arc::new(built));
        view.key = Some(key);
        view.hover = None;
        view.press = None;
        view.error = None;
    }

    /// Repaints every frame while the layout moves.
    fn ensure_graph_ticker(&mut self, which: Which, cx: &mut Context<Self>) {
        let view = self.graphs.view(which);
        let running = view.runner.as_ref().is_some_and(Runner::is_running);
        if !running || view.ticker.is_some() {
            return;
        }
        view.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let go_on = this
                    .update(cx, |this, cx| {
                        let view = this.graphs.view(which);
                        let Some(runner) = view.runner.as_ref() else {
                            view.ticker = None;
                            return false;
                        };
                        if runner.generation() != view.painted {
                            cx.notify();
                        }
                        if !runner.is_running() && runner.generation() == view.painted {
                            view.ticker = None;
                            return false;
                        }
                        true
                    })
                    .unwrap_or(false);
                if !go_on {
                    break;
                }
            }
        }));
    }

    fn to_layout(&self, which: Which, x: f32, y: f32) -> Point {
        let view = match which {
            Which::Global => &self.graphs.global,
            Which::Local => &self.graphs.local,
        };
        let b = view.bounds.get();
        let c = view.camera;
        let (ox, oy) = (f32::from(b.origin.x), f32::from(b.origin.y));
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        [
            c.x + (x - ox - w / 2.0) / c.zoom,
            c.y + (y - oy - h / 2.0) / c.zoom,
        ]
    }

    /// The node under a window position, if any.
    fn graph_hit(&self, which: Which, x: f32, y: f32) -> Option<usize> {
        let view = match which {
            Which::Global => &self.graphs.global,
            Which::Local => &self.graphs.local,
        };
        let (data, runner) = (view.data.as_ref()?, view.runner.as_ref()?);
        let p = self.to_layout(which, x, y);
        let pos = runner.positions();
        let slack = 4.0 / view.camera.zoom;
        let size = data.settings.node_size;
        let mut best = None;
        let mut best_d = f32::MAX;
        for (i, q) in pos.iter().enumerate() {
            let d = ((q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2)).sqrt();
            let r = radius(data.graph.nodes[i].degree, size) + slack;
            if d <= r && d < best_d {
                best = Some(i);
                best_d = d;
            }
        }
        best
    }

    fn graph_mouse_down(&mut self, which: Which, e: &MouseDownEvent, cx: &mut Context<Self>) {
        let (x, y) = (f32::from(e.position.x), f32::from(e.position.y));
        let node = self.graph_hit(which, x, y);
        let view = self.graphs.view(which);
        view.press = Some(Press {
            node,
            at: (x, y),
            camera: view.camera,
            moved: false,
        });
        cx.stop_propagation();
    }

    fn graph_mouse_move(&mut self, which: Which, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let (x, y) = (f32::from(e.position.x), f32::from(e.position.y));
        let pressed = self.graphs.view(which).press;
        let Some(mut press) = pressed.filter(|_| e.pressed_button == Some(MouseButton::Left))
        else {
            // Hover.
            let hit = self.graph_hit(which, x, y);
            let view = self.graphs.view(which);
            if view.press.is_some() {
                view.press = None;
            }
            if view.hover != hit {
                view.hover = hit;
                cx.notify();
            }
            return;
        };
        let (dx, dy) = (x - press.at.0, y - press.at.1);
        if !press.moved && dx * dx + dy * dy > 9.0 {
            press.moved = true;
        }
        if press.moved {
            match press.node {
                Some(i) => {
                    let p = self.to_layout(which, x, y);
                    let view = self.graphs.view(which);
                    if let Some(r) = view.runner.as_ref() {
                        r.drag(i, p);
                    }
                    view.hover = Some(i);
                    self.ensure_graph_ticker(which, cx);
                }
                None => {
                    let view = self.graphs.view(which);
                    view.auto_fit = false;
                    view.camera.x = press.camera.x - dx / press.camera.zoom;
                    view.camera.y = press.camera.y - dy / press.camera.zoom;
                }
            }
            cx.notify();
        }
        self.graphs.view(which).press = Some(press);
    }

    fn graph_mouse_up(
        &mut self,
        which: Which,
        e: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = self.graphs.view(which);
        let Some(press) = view.press.take() else {
            return;
        };
        if let (Some(i), true) = (press.node, press.moved) {
            if let Some(r) = view.runner.as_ref() {
                r.release(i);
            }
            return;
        }
        let Some(i) = press.node else { return };
        let Some(node) = view
            .data
            .as_ref()
            .and_then(|d| d.graph.nodes.get(i))
            .cloned()
        else {
            return;
        };
        // The graph tab stays: notes open beside it. In the sidebar, a click
        // opens in place (Ctrl/Cmd: new tab), like other links.
        let new_tab = which == Which::Global || e.modifiers.secondary(cx);
        match node.kind {
            Kind::Note | Kind::Attachment => {
                self.go_to("", Some(node.id.clone()), "", None, new_tab, window, cx)
            }
            Kind::Unresolved => self.go_to("", None, &node.id, None, new_tab, window, cx),
            Kind::Tag => {
                self.open_search(window, cx);
                let query = format!("tag:{}", node.id);
                self.search_input
                    .update(cx, |input, cx| input.set_value(query, window, cx));
                self.run_search(cx);
            }
        }
    }

    fn graph_scroll(&mut self, which: Which, e: &ScrollEvent, cx: &mut Context<Self>) {
        let dy = match e.delta {
            ScrollDelta::Pixels(p) => f32::from(p.y),
            ScrollDelta::Lines(l) => l.y * 40.0,
        };
        if dy == 0.0 {
            return;
        }
        let (x, y) = (f32::from(e.position.x), f32::from(e.position.y));
        let before = self.to_layout(which, x, y);
        let view = self.graphs.view(which);
        view.auto_fit = false;
        let zoom = (view.camera.zoom * (dy * 0.0025).exp()).clamp(0.02, 20.0);
        view.camera.zoom = zoom;
        // Keep the point under the pointer where it is.
        let after = self.to_layout(which, x, y);
        let view = self.graphs.view(which);
        view.camera.x += before[0] - after[0];
        view.camera.y += before[1] - after[1];
        cx.stop_propagation();
        cx.notify();
    }

    /// Turns a filter on or off in graph.json (rereading it first).
    fn toggle_graph_setting(&mut self, key: &'static str, cx: &mut Context<Self>) {
        let current = match self.vault.read_config(settings::FILE) {
            Ok(c) => c,
            Err(e) => {
                self.status = Some(format!("Cannot read graph.json: {e}").into());
                cx.notify();
                return;
            }
        };
        let text = current
            .as_ref()
            .map(|c| String::from_utf8_lossy(&c.bytes).into_owned());
        let now = Settings::parse(text.as_deref().unwrap_or("{}"));
        let value = match key {
            "showTags" => !now.show_tags,
            "showAttachments" => !now.show_attachments,
            "hideUnresolved" => !now.hide_unresolved,
            _ => !now.show_orphans,
        };
        let out = settings::set_bool(text.as_deref(), key, value);
        let etag = current.as_ref().map(|c| c.etag.as_str());
        match self
            .vault
            .write_config(settings::FILE, out.as_bytes(), etag)
        {
            Ok(_) => {
                self.graphs.version += 1;
                self.graphs.global.auto_fit = true;
                self.graphs.local.auto_fit = true;
            }
            Err(e) => self.status = Some(format!("Cannot save graph.json: {e}").into()),
        }
        cx.notify();
    }

    fn render_graph_controls(
        &self,
        which: Which,
        settings: &Settings,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let toggles = [
            ("showTags", "Tags", settings.show_tags),
            ("showAttachments", "Attachments", settings.show_attachments),
            (
                "hideUnresolved",
                "Existing files only",
                settings.hide_unresolved,
            ),
            ("showOrphans", "Orphans", settings.show_orphans),
        ];
        let id = match which {
            Which::Global => "graph-controls",
            Which::Local => "local-graph-controls",
        };
        div()
            .id(id)
            .absolute()
            .top_2()
            .right_2()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.background.opacity(0.92))
            .text_xs()
            .children(toggles.into_iter().map(|(key, label, on)| {
                div()
                    .id(SharedString::from(format!("{id}-{key}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .cursor_pointer()
                    .child(
                        div()
                            .w(px(12.))
                            .h(px(12.))
                            .rounded_sm()
                            .border_1()
                            .border_color(theme.muted_foreground)
                            .when(on, |d| d.bg(theme.primary)),
                    )
                    .child(label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.toggle_graph_setting(key, cx);
                        }),
                    )
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .into_any_element()
    }

    pub(super) fn render_graph(&mut self, which: Which, cx: &mut Context<Self>) -> AnyElement {
        self.prepare_graph(which, cx);
        self.ensure_graph_ticker(which, cx);
        let theme = cx.theme().clone();
        let view = self.graphs.view(which);
        let Some((data, runner)) = view.data.clone().zip(view.runner.as_ref()) else {
            let text = view
                .error
                .clone()
                .unwrap_or_else(|| "Building the graph…".into());
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child(text)
                .into_any_element();
        };
        let positions = runner.positions();
        view.painted = runner.generation();
        let n = data.graph.nodes.len();
        let size = data.settings.node_size;

        // Fit everything in view while the layout spreads out.
        let b = view.bounds.get();
        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
        if view.auto_fit && n > 0 && w > 0.0 {
            let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for (i, p) in positions.iter().enumerate() {
                let r = radius(data.graph.nodes[i].degree, size);
                x0 = x0.min(p[0] - r);
                y0 = y0.min(p[1] - r);
                x1 = x1.max(p[0] + r);
                y1 = y1.max(p[1] + r);
            }
            // Room at the sides for labels.
            let zoom = ((w - (w * 0.12).clamp(40.0, 160.0)).max(40.0) / (x1 - x0).max(1.0))
                .min((h - 40.0) / (y1 - y0).max(1.0))
                .clamp(0.02, 4.0);
            view.camera = Camera {
                x: (x0 + x1) / 2.0,
                y: (y0 + y1) / 2.0,
                zoom,
            };
        }
        let camera = view.camera;
        let hover = view.hover.filter(|&i| i < n);
        let lit: Vec<bool> = match hover {
            Some(i) => {
                let mut v = vec![false; n];
                v[i] = true;
                for &j in &data.neighbours[i] {
                    v[j as usize] = true;
                }
                v
            }
            None => Vec::new(),
        };

        // Colours from the theme, so every theme gets a matching graph.
        let note = theme.muted_foreground;
        let colors = Colors {
            note,
            unresolved: note.opacity(0.4),
            tag: theme.green,
            attachment: theme.yellow,
            accent: theme.primary,
            edge: theme.muted_foreground.opacity(0.35),
            edge_lit: theme.primary.opacity(0.9),
            label: theme.foreground,
            groups: data
                .settings
                .color_groups
                .iter()
                .map(|g| rgb(g.rgb, g.alpha))
                .collect(),
        };
        // Labels show once zoomed in far enough that links are long on
        // screen (small graphs always); "Text fade" moves that point.
        let label_zoom = if n <= 40 {
            0.0
        } else {
            4.0 / 1.6f32.powf(data.settings.text_fade)
        };
        let line_width = data.settings.line_size.max(0.1);
        let paint_data = data.clone();
        let bounds_cell = view.bounds.clone();
        let canvas = gpui::canvas(
            move |bounds, _, _| bounds_cell.set(bounds),
            move |bounds, (), window, cx| {
                paint_graph(
                    &paint_data,
                    &positions,
                    camera,
                    hover,
                    &lit,
                    &colors,
                    label_zoom,
                    line_width,
                    bounds,
                    window,
                    cx,
                );
            },
        )
        .absolute()
        .size_full();

        let controls = self.render_graph_controls(which, &data.settings, cx);
        let theme = cx.theme();
        let empty = n == 0;
        let id = match which {
            Which::Global => "graph-view",
            Which::Local => "local-graph-view",
        };
        div()
            .id(id)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme.background)
            .child(canvas)
            .when(empty, |d| {
                d.child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.muted_foreground)
                        .child("Nothing to show with these filters."),
                )
            })
            .child(controls)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.graph_mouse_down(which, e, cx)
                }),
            )
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                this.graph_mouse_move(which, e, cx)
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseUpEvent, window, cx| {
                    this.graph_mouse_up(which, e, window, cx)
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseUpEvent, window, cx| {
                    this.graph_mouse_up(which, e, window, cx)
                }),
            )
            .on_scroll(
                cx.listener(move |this, e: &ScrollEvent, _, cx| this.graph_scroll(which, e, cx)),
            )
            .into_any_element()
    }
}

struct Colors {
    note: Hsla,
    unresolved: Hsla,
    tag: Hsla,
    attachment: Hsla,
    accent: Hsla,
    edge: Hsla,
    edge_lit: Hsla,
    label: Hsla,
    groups: Vec<Hsla>,
}

/// Most labels drawn at once (the biggest nodes win).
const MAX_LABELS: usize = 400;

#[allow(clippy::too_many_arguments)]
fn paint_graph(
    data: &Built,
    pos: &[Point],
    cam: Camera,
    hover: Option<usize>,
    lit: &[bool],
    colors: &Colors,
    label_zoom: f32,
    line_width: f32,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut gpui::App,
) {
    let (ox, oy) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
    let (w, h) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let to_screen = |p: Point| {
        (
            ox + w / 2.0 + (p[0] - cam.x) * cam.zoom,
            oy + h / 2.0 + (p[1] - cam.y) * cam.zoom,
        )
    };
    let inside =
        |x: f32, y: f32, m: f32| x >= ox - m && x <= ox + w + m && y >= oy - m && y <= oy + h + m;
    let dimmed = hover.is_some();
    let size = data.settings.node_size;

    // Links: one path per colour, so thousands are one draw each.
    let width = (line_width * cam.zoom.sqrt()).clamp(0.5, 3.0);
    let mut normal = PathBuilder::stroke(px(width));
    let mut lit_path = PathBuilder::stroke(px((width * 1.6).min(4.0)));
    let (mut any_normal, mut any_lit) = (false, false);
    for &(a, b) in &data.graph.edges {
        let (a, b) = (a as usize, b as usize);
        let (pa, pb) = (to_screen(pos[a]), to_screen(pos[b]));
        // Skip links wholly off one side of the view.
        if (pa.0 < ox && pb.0 < ox)
            || (pa.0 > ox + w && pb.0 > ox + w)
            || (pa.1 < oy && pb.1 < oy)
            || (pa.1 > oy + h && pb.1 > oy + h)
        {
            continue;
        }
        let on = hover.is_some_and(|hv| hv == a || hv == b);
        let path = if on { &mut lit_path } else { &mut normal };
        path.move_to(point(px(pa.0), px(pa.1)));
        path.line_to(point(px(pb.0), px(pb.1)));
        if on {
            any_lit = true;
        } else {
            any_normal = true;
        }
    }
    let edge = if dimmed {
        colors.edge.opacity(0.35)
    } else {
        colors.edge
    };
    if any_normal && let Ok(p) = normal.build() {
        window.paint_path(p, edge);
    }
    if any_lit && let Ok(p) = lit_path.build() {
        window.paint_path(p, colors.edge_lit);
    }

    // Nodes.
    let mut label_candidates: Vec<(usize, f32, f32, f32)> = Vec::new();
    for (i, node) in data.graph.nodes.iter().enumerate() {
        let (x, y) = to_screen(pos[i]);
        let r = (radius(node.degree, size) * cam.zoom).max(1.5);
        if !inside(x, y, r) {
            continue;
        }
        let mut color = match (node.kind, node.group) {
            (Kind::Note, Some(g)) => colors.groups.get(g).copied().unwrap_or(colors.note),
            (Kind::Note, None) => colors.note,
            (Kind::Unresolved, _) => colors.unresolved,
            (Kind::Tag, _) => colors.tag,
            (Kind::Attachment, _) => colors.attachment,
        };
        if Some(i) == hover || Some(i) == data.center {
            color = colors.accent;
        } else if dimmed && !lit.get(i).copied().unwrap_or(false) {
            color = color.opacity(0.25);
        }
        let quad = gpui::fill(
            Bounds::new(
                point(px(x - r), px(y - r)),
                gpui::size(px(2.0 * r), px(2.0 * r)),
            ),
            color,
        )
        .corner_radii(px(r));
        window.paint_quad(quad);
        let wants_label = cam.zoom >= label_zoom
            || Some(i) == hover
            || Some(i) == data.center
            || lit.get(i).copied().unwrap_or(false);
        if wants_label {
            label_candidates.push((i, x, y + r + 2.0, node.degree as f32));
        }
    }

    // Labels: biggest nodes first, up to a limit; fade in with zoom.
    label_candidates.sort_by(|a, b| b.3.total_cmp(&a.3));
    let font = window.text_style().font();
    let font_size = px(12.0);
    let fade = if label_zoom <= 0.0 {
        1.0
    } else {
        ((cam.zoom - label_zoom) / (label_zoom * 0.5)).clamp(0.0, 1.0)
    };
    for &(i, x, y, _) in label_candidates.iter().take(MAX_LABELS) {
        let node = &data.graph.nodes[i];
        let strong =
            Some(i) == hover || Some(i) == data.center || lit.get(i).copied().unwrap_or(false);
        let mut color = colors.label;
        if !strong {
            color = color.opacity(if dimmed { 0.3 * fade } else { fade });
        }
        if color.a <= 0.01 {
            continue;
        }
        let text: SharedString = node.label.clone().into();
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text, font_size, &[run], None);
        let lw = f32::from(line.width);
        let _ = line.paint(
            point(px(x - lw / 2.0), px(y)),
            px(16.0),
            TextAlign::Left,
            None,
            window,
            cx,
        );
    }
}
