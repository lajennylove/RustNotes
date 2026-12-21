//! The right sidebar: Outline, Backlinks and Outgoing links of the active
//! note, and the vault's Tags (Obsidian's panes of the same names).
//!
//! Backlinks need every note, so they are worked out on the background
//! executor, from `live`'s cached texts, each note parsed once per version.

use super::Shell;
use app_core::backlinks::{self, Backlinks, Note};
use app_core::tags::{self, TagRow};
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement as _, Styled, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::ActiveTheme as _;
use rayon::prelude::*;
use std::collections::HashMap;
use std::hash::{Hash as _, Hasher as _};
use std::sync::{Arc, Mutex};

/// Most source notes listed per section; the rest are counted.
const MAX_GROUPS: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pane {
    Outline,
    Backlinks,
    Links,
    Tags,
    Graph,
    Calendar,
}

impl Pane {
    pub(super) fn name(self) -> &'static str {
        match self {
            Pane::Outline => "outline",
            Pane::Backlinks => "backlinks",
            Pane::Links => "links",
            Pane::Tags => "tags",
            Pane::Graph => "graph",
            Pane::Calendar => "calendar",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        [
            Pane::Outline,
            Pane::Backlinks,
            Pane::Links,
            Pane::Tags,
            Pane::Graph,
            Pane::Calendar,
        ]
        .into_iter()
        .find(|p| p.name() == name)
    }
}

/// Parsed notes by path, with the etag they were parsed at.
pub(super) type Parsed = HashMap<String, (String, Arc<Note>)>;

impl RightSidebar {
    /// The shared parse cache (the graph reuses it).
    pub(super) fn parsed(&self) -> Arc<Mutex<Parsed>> {
        self.parsed.clone()
    }
}

pub(super) struct RightSidebar {
    pub(super) shown: bool,
    pub(super) pane: Pane,
    /// Backlinks of `.0` as of vault generation `.1`.
    backlinks: Option<(String, u64, Arc<Backlinks>)>,
    task: Option<(String, u64, Task<()>)>,
    /// Parsed notes by path, with the etag they were parsed at.
    parsed: Arc<Mutex<Parsed>>,
    /// The active note's parse, keyed by path and a hash of its text.
    active: Option<(String, u64, Arc<ofm::Document>)>,
    /// The tag tree as of a vault generation, and its job.
    tags: Option<(u64, Arc<Vec<TagRow>>)>,
    tags_task: Option<(u64, Task<()>)>,
    pub(super) calendar: super::calendar::CalendarState,
}

impl Default for RightSidebar {
    fn default() -> Self {
        Self {
            shown: false,
            pane: Pane::Outline,
            backlinks: None,
            task: None,
            parsed: Default::default(),
            active: None,
            tags: None,
            tags_task: None,
            calendar: Default::default(),
        }
    }
}

impl Shell {
    pub(super) fn show_pane(&mut self, pane: Pane, cx: &mut Context<Self>) {
        self.right.shown = true;
        self.right.pane = pane;
        cx.notify();
    }

    /// Starts working out backlinks when the active note or the vault
    /// changed while the Backlinks pane is shown.
    pub(super) fn prepare_panes(&mut self, cx: &mut Context<Self>) {
        if self.right.shown && self.right.pane == Pane::Tags {
            self.prepare_tags(cx);
            return;
        }
        if !self.right.shown || self.right.pane != Pane::Backlinks {
            return;
        }
        let Some(path) = self.workspace.active_path().map(str::to_string) else {
            return;
        };
        let generation = self.live.generation();
        let current = |p: &str, g: u64| p == path && g == generation;
        if self
            .right
            .backlinks
            .as_ref()
            .is_some_and(|(p, g, _)| current(p, *g))
            || self
                .right
                .task
                .as_ref()
                .is_some_and(|(p, g, _)| current(p, *g))
        {
            return;
        }
        let aliases = self
            .docs
            .get(&path)
            .and_then(|o| ofm::parse(o.doc.text()).frontmatter)
            .map(|f| f.aliases)
            .unwrap_or_default();
        let live = self.live.clone();
        let parsed = self.right.parsed.clone();
        let table = self.link_table();
        let target = path.clone();
        let task = cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move {
                    let notes = parse_all(&live, &parsed);
                    backlinks::backlinks(&target, &aliases, &notes, &table)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .right
                    .task
                    .as_ref()
                    .is_some_and(|(p, g, _)| *p == path && *g == generation)
                {
                    this.right.task = None;
                }
                this.right.backlinks = Some((path, generation, Arc::new(found)));
                cx.notify();
            });
        });
        self.right.task = Some((
            self.workspace.active_path().unwrap_or_default().to_string(),
            generation,
            task,
        ));
    }

    /// Counts the vault's tags on the background executor when the vault
    /// changed.
    fn prepare_tags(&mut self, cx: &mut Context<Self>) {
        let generation = self.live.generation();
        if self
            .right
            .tags
            .as_ref()
            .is_some_and(|(g, _)| *g == generation)
            || self
                .right
                .tags_task
                .as_ref()
                .is_some_and(|(g, _)| *g == generation)
        {
            return;
        }
        let live = self.live.clone();
        let parsed = self.right.parsed.clone();
        let task = cx.spawn(async move |this, cx| {
            let rows = cx
                .background_executor()
                .spawn(async move {
                    let notes = parse_all(&live, &parsed);
                    tags::tree(notes.iter().map(|n| n.doc.all_tags()))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this
                    .right
                    .tags_task
                    .as_ref()
                    .is_some_and(|(g, _)| *g == generation)
                {
                    this.right.tags_task = None;
                }
                this.right.tags = Some((generation, Arc::new(rows)));
                cx.notify();
            });
        });
        self.right.tags_task = Some((generation, task));
    }

    fn render_tags(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some((_, rows)) = self.right.tags.clone() else {
            return self.empty("Counting tags…", cx);
        };
        if rows.is_empty() {
            return self.empty("No tags in this vault.", cx);
        }
        let theme = cx.theme();
        let mut list = div().flex().flex_col().pt_1();
        for (i, row) in rows.iter().enumerate() {
            let tag = row.tag.clone();
            list = list.child(
                div()
                    .id(("tag-row", i))
                    .flex()
                    .justify_between()
                    .gap_2()
                    .pl(px(6. + 14. * row.depth as f32))
                    .pr_2()
                    .py(px(3.))
                    .rounded_sm()
                    .text_sm()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme.secondary))
                    .child(div().truncate().child(format!("#{}", row.name)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(row.notes.to_string()),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                            this.search_tag(&tag, window, cx)
                        }),
                    ),
            );
        }
        list.into_any_element()
    }

    /// The active note's parse, redone only when its text changed.
    fn active_doc(&mut self) -> Option<(String, Arc<ofm::Document>)> {
        let path = self.workspace.active_path()?.to_string();
        let text = self.docs.get(&path)?.doc.text();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut h);
        let hash = h.finish();
        if let Some((p, k, d)) = &self.right.active
            && *p == path
            && *k == hash
        {
            return Some((path, d.clone()));
        }
        let doc = Arc::new(ofm::parse(text));
        self.right.active = Some((path.clone(), hash, doc.clone()));
        Some((path, doc))
    }

    /// Opens `path` and puts the cursor at byte `at`.
    fn open_at(&mut self, path: &str, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.active_path() != Some(path) {
            self.open(path, false, window, cx);
        }
        self.jump_to_offset(path, at, window, cx);
        cx.notify();
    }

    pub(super) fn render_right_sidebar(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.active_doc();
        let pane = self.right.pane;
        let body: AnyElement = match (pane, &active) {
            (Pane::Tags, _) => self.render_tags(cx),
            (Pane::Calendar, _) => self.render_calendar(cx),
            (_, None) => self.empty("No note is open.", cx),
            (Pane::Graph, Some(_)) => self.render_graph(super::graphview::Which::Local, cx),
            (Pane::Outline, Some((path, doc))) => self.render_outline(path, doc, cx),
            (Pane::Links, Some((path, doc))) => self.render_links(path, doc, cx),
            (Pane::Backlinks, Some((path, _))) => self.render_backlinks(path, cx),
        };
        let mut graph_body = Some(body);
        let theme = cx.theme();
        let tab = |id: &'static str, label: &'static str, which: Pane| {
            let on = pane == which;
            div()
                .id(id)
                .px_2()
                .py_1()
                .text_sm()
                .rounded_sm()
                .when(on, |d| d.bg(theme.secondary))
                .when(!on, |d| d.text_color(theme.muted_foreground))
                .child(label)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                        this.show_pane(which, cx)
                    }),
                )
        };
        div()
            .w(px(300.))
            .h_full()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .child(tab("pane-outline", "Outline", Pane::Outline))
                    .child(tab("pane-backlinks", "Backlinks", Pane::Backlinks))
                    .child(tab("pane-links", "Links", Pane::Links))
                    .child(tab("pane-tags", "Tags", Pane::Tags))
                    .child(tab("pane-graph", "Graph", Pane::Graph))
                    .child(tab("pane-calendar", "Calendar", Pane::Calendar)),
            )
            .when(pane == Pane::Graph, |d| {
                d.child(div().flex_1().min_h_0().child(graph_body.take().unwrap()))
            })
            .when(pane != Pane::Graph, |d| {
                d.child(
                    div()
                        .id("right-pane-body")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px_2()
                        .pb_4()
                        .child(graph_body.take().unwrap()),
                )
            })
    }

    fn empty(&self, text: impl Into<SharedString>, cx: &mut Context<Self>) -> AnyElement {
        div()
            .p_2()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(text.into())
            .into_any_element()
    }

    fn section(&self, title: String, cx: &mut Context<Self>) -> AnyElement {
        div()
            .pt_3()
            .pb_1()
            .px_1()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(title)
            .into_any_element()
    }

    fn render_outline(
        &self,
        path: &str,
        doc: &ofm::Document,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if doc.headings.is_empty() {
            return self.empty("No headings.", cx);
        }
        let theme = cx.theme();
        let top = doc.headings.iter().map(|h| h.level).min().unwrap_or(1);
        let mut list = div().flex().flex_col().pt_1();
        for (i, h) in doc.headings.iter().enumerate() {
            let path = path.to_string();
            let at = h.range.start;
            list = list.child(
                div()
                    .id(("outline", i))
                    .pl(px(8. + 14. * f32::from(h.level - top)))
                    .pr_1()
                    .py(px(3.))
                    .text_sm()
                    .rounded_sm()
                    .hover(|d| d.bg(theme.secondary))
                    .cursor_pointer()
                    .child(SharedString::from(h.text.clone()))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.open_at(&path, at, window, cx)),
                    ),
            );
        }
        list.into_any_element()
    }

    fn render_links(&self, path: &str, doc: &ofm::Document, cx: &mut Context<Self>) -> AnyElement {
        let table = self.link_table();
        let out = backlinks::outgoing(path, doc, &table);
        if out.is_empty() {
            return self.empty("No outgoing links.", cx);
        }
        let (found, missing): (Vec<_>, Vec<_>) = out.into_iter().partition(|o| o.path.is_some());
        let mut list = div().flex().flex_col();
        for (title, items) in [("Links", found), ("Unresolved", missing)] {
            if items.is_empty() {
                continue;
            }
            list = list.child(self.section(format!("{title} ({})", items.len()), cx));
            for (i, o) in items.into_iter().enumerate() {
                let theme = cx.theme();
                let label = match &o.path {
                    Some(p) => resolve::strip_md(p).to_string(),
                    None => o.target.clone(),
                };
                let source = path.to_string();
                let unresolved = o.path.is_none();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("out-{title}-{i}")))
                        .flex()
                        .gap_2()
                        .px_1()
                        .py(px(3.))
                        .text_sm()
                        .rounded_sm()
                        .hover(|d| d.bg(theme.secondary))
                        .cursor_pointer()
                        .when(unresolved, |d| d.text_color(theme.muted_foreground))
                        .child(div().flex_1().child(label))
                        .when(o.count > 1, |d| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(o.count.to_string()),
                            )
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.go_to(&source, o.path.clone(), &o.target, None, false, window, cx)
                        })),
                );
            }
        }
        list.into_any_element()
    }

    fn render_backlinks(&self, path: &str, cx: &mut Context<Self>) -> AnyElement {
        let Some((_, _, found)) = self.right.backlinks.as_ref().filter(|(p, _, _)| p == path)
        else {
            return self.empty("Finding backlinks…", cx);
        };
        let found = found.clone();
        let mut list = div().flex().flex_col();
        let sections = [
            ("Linked mentions", &found.linked),
            ("Unlinked mentions", &found.unlinked),
        ];
        for (title, groups) in sections {
            let count: usize = groups.iter().map(|g| g.mentions.len()).sum();
            list = list.child(self.section(format!("{title} ({count})"), cx));
            if groups.is_empty() {
                list = list.child(self.empty("None.", cx));
            }
            for (gi, group) in groups.iter().take(MAX_GROUPS).enumerate() {
                let theme = cx.theme();
                list = list.child(
                    div()
                        .px_1()
                        .pt_2()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(resolve::strip_md(&group.source).to_string()),
                );
                for (mi, m) in group.mentions.iter().enumerate() {
                    let source = group.source.clone();
                    let at = m.range.start;
                    list = list.child(
                        div()
                            .id(SharedString::from(format!("bl-{title}-{gi}-{mi}")))
                            .mx_1()
                            .my(px(2.))
                            .px_2()
                            .py_1()
                            .text_xs()
                            .rounded_sm()
                            .bg(theme.background)
                            .hover(|d| d.bg(theme.secondary))
                            .cursor_pointer()
                            .child(m.context.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_at(&source, at, window, cx)
                            })),
                    );
                }
            }
            if groups.len() > MAX_GROUPS {
                let more = format!("and {} more notes", groups.len() - MAX_GROUPS);
                list = list.child(self.empty(more, cx));
            }
        }
        list.into_any_element()
    }
}

/// Every Markdown note, parsed, reusing the parses of unchanged notes.
pub(super) fn parse_all(live: &live::LiveVault, parsed: &Mutex<Parsed>) -> Vec<Arc<Note>> {
    let files = live.markdown_under("");
    let known = parsed.lock().unwrap().clone();
    let notes: Vec<(String, String, Arc<Note>)> = files
        .par_iter()
        .filter_map(|f| {
            let data = live.load(f).ok()?;
            if let Some((etag, note)) = known.get(&f.rel)
                && *etag == data.etag
            {
                return Some((f.rel.clone(), etag.clone(), note.clone()));
            }
            let etag = data.etag.clone();
            Some((
                f.rel.clone(),
                etag,
                Arc::new(Note::new(f.rel.clone(), data)),
            ))
        })
        .collect();
    let mut cache = parsed.lock().unwrap();
    cache.clear();
    cache.extend(
        notes
            .iter()
            .map(|(p, e, n)| (p.clone(), (e.clone(), n.clone()))),
    );
    notes.into_iter().map(|(_, _, n)| n).collect()
}
