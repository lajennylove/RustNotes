//! `.base` files (Obsidian Bases) open in a base tab: the view switcher,
//! then the chosen view as a table, a list or cards. Read only: the file
//! is never rewritten. Views are computed on the background executor from
//! the Backlinks pane's parse cache and recomputed when the vault or the
//! file changes.

use super::Shell;
use ::bases::{Base, Cell, Data, FileInput, Output, Value};
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, StatefulInteractiveElement, Styled, StyledImage, Task, UniformListScrollHandle,
    Window, div, img, prelude::FluentBuilder, px, uniform_list,
};
use gpui_component::ActiveTheme as _;
use rayon::prelude::*;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;
use std::time::SystemTime;

const ROW_HEIGHT: f32 = 30.0;
const DEFAULT_WIDTH: f32 = 180.0;
/// Cards are laid out as plain elements: more would make the view slow.
const MAX_CARDS: usize = 300;

pub(super) fn is_base(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".base")
}

/// (vault generation, file text hash, view index)
type Key = (u64, u64, usize);

/// One line of a table or list: a group heading or a row.
#[derive(Clone, Copy)]
enum Item {
    Group(usize),
    Row(usize, usize),
}

pub(super) struct Shown {
    output: Output,
    data: Arc<VaultData>,
    items: Vec<Item>,
}

pub(super) struct BaseDoc {
    hash: u64,
    stamp: Option<(u64, Option<SystemTime>)>,
    parsed: Result<Base, String>,
    view: usize,
    shown: Option<(Key, Arc<Shown>)>,
    task: Option<(Key, Task<()>)>,
    scroll: UniformListScrollHandle,
}

fn hash(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

impl BaseDoc {
    fn load(vault: &vault::Vault, path: &str) -> Result<Self, String> {
        let content = vault
            .read(path)
            .map_err(|e| format!("Cannot open {path}: {e}"))?;
        let text = String::from_utf8_lossy(&content.bytes).into_owned();
        Ok(Self {
            hash: hash(&text),
            parsed: ::bases::parse(&text),

            stamp: super::stamp(vault, path),
            view: 0,
            shown: None,
            task: None,
            scroll: UniformListScrollHandle::new(),
        })
    }

    fn view_names(&self) -> Vec<String> {
        match &self.parsed {
            Ok(b) if !b.views.is_empty() => b.views.iter().map(|v| v.name.clone()).collect(),
            _ => vec!["Table".into()],
        }
    }

    fn kind(&self) -> &str {
        match &self.parsed {
            Ok(b) => b.views.get(self.view).map_or("table", |v| v.kind.as_str()),
            Err(_) => "table",
        }
    }
}

/// What bases and Dataview queries read: every vault file, and the
/// fields, lists and tasks Dataview reads from notes.
pub(super) struct VaultData {
    pub data: Data,
    pub pages: dql::Pages,
}

/// The vault data, shared by every base tab and note: ((vault generation,
/// with file times), data).
pub(super) type SharedData = Option<((u64, bool), Arc<VaultData>)>;

/// What rendering bases into a note needed: the data generation it used,
/// and whether (fresher) data should be built, with file times or not.
#[derive(Clone, Copy, Default)]
pub(super) struct Wanted {
    pub used: Option<u64>,
    pub want: Option<bool>,
}

/// Reads the vault's files into base data (on a background thread).
fn build_data(
    live: &live::LiveVault,
    vault: &vault::Vault,
    parsed: &std::sync::Mutex<super::panes::Parsed>,
    times: bool,
) -> VaultData {
    let notes = super::panes::parse_all(live, parsed);
    let by_path: HashMap<&str, &app_core::backlinks::Note> =
        notes.iter().map(|n| (n.path.as_str(), &**n)).collect();
    let files = live.files();
    let stamps: Vec<(Option<SystemTime>, Option<SystemTime>)> = if times {
        files
            .par_iter()
            .map(|f| {
                vault
                    .resolve(&f.rel)
                    .ok()
                    .and_then(|p| std::fs::metadata(p).ok())
                    .map_or((None, None), |m| (m.created().ok(), m.modified().ok()))
            })
            .collect()
    } else {
        vec![(None, None); files.len()]
    };
    let inputs: Vec<FileInput> = files
        .iter()
        .zip(&stamps)
        .map(|(f, (created, modified))| {
            let note = by_path.get(f.rel.as_str());
            FileInput {
                path: &f.rel,
                size: f.len,
                text: note.map(|n| n.text()),
                doc: note.map(|n| &n.doc),
                created: *created,
                modified: *modified,
            }
        })
        .collect();
    let data = Data::build(&inputs);
    let pages = dql::Pages::build(&data, &inputs);
    VaultData { data, pages }
}

impl Shell {
    pub(super) fn ensure_base(&mut self, path: &str) -> bool {
        if self.bases.contains_key(path) {
            return true;
        }
        match BaseDoc::load(&self.vault, path) {
            Ok(doc) => {
                self.bases.insert(path.to_string(), doc);
                true
            }
            Err(e) => {
                self.status = Some(e.into());
                false
            }
        }
    }

    /// Rereads shown bases whose file times in `stamps` changed. True if
    /// any did.
    pub(super) fn check_bases(
        &mut self,
        stamps: &std::collections::HashMap<String, super::Stamp>,
    ) -> bool {
        let shown = self.workspace.open_paths();
        let mut changed = false;
        for (path, doc) in self.bases.iter_mut() {
            if !shown.contains(&path.as_str()) || stamps.get(path).is_none_or(|s| *s == doc.stamp) {
                continue;
            }
            match BaseDoc::load(&self.vault, path) {
                Ok(fresh) => {
                    let view = doc.view;
                    *doc = fresh;
                    doc.view = view;
                }
                Err(e) => self.status = Some(e.into()),
            }
            changed = true;
        }
        changed
    }

    pub(super) fn release_unused_bases(&mut self) {
        let shown: Vec<String> = self
            .workspace
            .open_paths()
            .into_iter()
            .map(str::to_string)
            .collect();
        self.bases.retain(|p, _| shown.contains(p));
    }

    /// Builds the vault data for bases in the background, unless data for
    /// the current vault (with times when asked) exists or is being built.
    pub(super) fn request_base_data(&mut self, times: bool, cx: &mut Context<Self>) {
        let generation = self.live.generation();
        let fits = |&(g, t): &(u64, bool)| g == generation && (t || !times);
        if self.base_data.as_ref().is_some_and(|(k, _)| fits(k))
            || self.base_data_task.as_ref().is_some_and(|(k, _)| fits(k))
        {
            return;
        }
        let live = self.live.clone();
        let vault = self.vault.clone();
        let parsed = self.right.parsed();
        let key = (generation, times);
        let task = cx.spawn(async move |this, cx| {
            let data = cx
                .background_executor()
                .spawn(async move { Arc::new(build_data(&live, &vault, &parsed, times)) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.base_data_task.as_ref().is_some_and(|(k, _)| *k == key) {
                    this.base_data_task = None;
                }
                this.base_data = Some((key, data));
                cx.notify();
            });
        });
        self.base_data_task = Some((key, task));
    }

    /// A base shown inside a note (a ```` ```base ```` block or an embedded
    /// `.base` file), as Markdown. Uses the data at hand and notes in
    /// `base_wanted` what to build.
    pub(super) fn base_markdown(&self, yaml: &str, view: Option<&str>, source: &str) -> String {
        let base = match ::bases::parse(yaml) {
            Ok(b) => b,
            Err(e) => return format!("*{}*", app_core::reading::escape(&e)),
        };
        let Some(vd) = self.note_data(::bases::query::needs_times(&base)) else {
            return "*Loading base…*".into();
        };
        let data = &vd.data;
        let index = base.view_index(view);
        let out = ::bases::run(&base, index, data, data.index_of(source), ::bases::now());
        ::bases::query::markdown(&base, index, &out, data)
    }

    /// A Dataview query in a note (a ```` ```dataview ```` block, or an
    /// inline `` `= …` `` one), as Markdown, with its task lines' origins.
    pub(super) fn dataview_markdown(
        &self,
        src: &str,
        inline: bool,
        source: &str,
    ) -> (String, Vec<(String, u32)>) {
        let Some(vd) = self.note_data(dql::needs_times(src)) else {
            let md = if inline { "…" } else { "*Loading query…*" };
            return (md.into(), Vec::new());
        };
        let cx = dql::Ctx {
            data: &vd.data,
            pages: &vd.pages,
            this: vd.data.index_of(source),
            now: ::bases::now(),
        };
        if inline {
            (dql::inline_markdown(src, &cx), Vec::new())
        } else {
            dql::query_markdown_with_tasks(src, &cx)
        }
    }

    /// A Tasks plugin query (a ```` ```tasks ```` block), as Markdown, with
    /// its task lines' origins.
    pub(super) fn tasks_markdown(&self, src: &str, source: &str) -> (String, Vec<(String, u32)>) {
        let Some(vd) = self.note_data(false) else {
            return ("*Loading tasks…*".into(), Vec::new());
        };
        let cx = dql::Ctx {
            data: &vd.data,
            pages: &vd.pages,
            this: vd.data.index_of(source),
            now: ::bases::now(),
        };
        dql::tasks_markdown_with_tasks(src, &cx)
    }

    /// The vault data for rendering into a note, if there is any (with file
    /// times when asked); notes in `base_wanted` what to build.
    fn note_data(&self, times: bool) -> Option<&Arc<VaultData>> {
        let mut wanted = self.base_wanted.get();
        let data = self.base_data.as_ref().filter(|((_, t), _)| *t || !times);
        let Some(((generation, _), data)) = data else {
            wanted.want = Some(wanted.want.unwrap_or(false) || times);
            wanted.used = Some(0);
            self.base_wanted.set(wanted);
            return None;
        };
        if *generation != self.live.generation() {
            wanted.want = Some(wanted.want.unwrap_or(false) || times);
        }
        wanted.used = Some(*generation);
        self.base_wanted.set(wanted);
        Some(data)
    }

    /// Starts computing the base's current view if it is out of date.
    fn prepare_base(&mut self, path: &str, cx: &mut Context<Self>) {
        let generation = self.live.generation();
        let Some(doc) = self.bases.get_mut(path) else {
            return;
        };
        let Ok(base) = &doc.parsed else {
            return;
        };
        let key = (generation, doc.hash, doc.view);
        if doc.shown.as_ref().is_some_and(|(k, _)| *k == key)
            || doc.task.as_ref().is_some_and(|(k, _)| *k == key)
        {
            return;
        }
        let base = base.clone();
        let view = doc.view;
        let times = ::bases::query::needs_times(&base);
        let cached = self
            .base_data
            .as_ref()
            .filter(|((g, t), _)| *g == generation && (*t || !times))
            .map(|(_, d)| d.clone());
        let live = self.live.clone();
        let vault = self.vault.clone();
        let parsed = self.right.parsed();
        let this_path = path.to_string();
        let task_path = path.to_string();
        let task = cx.spawn(async move |this, cx| {
            let (data, output, fresh) = cx
                .background_executor()
                .spawn(async move {
                    let (data, fresh) = match cached {
                        Some(d) => (d, false),
                        None => (Arc::new(build_data(&live, &vault, &parsed, times)), true),
                    };
                    let me = data.data.index_of(&this_path);
                    let output = ::bases::run(&base, view, &data.data, me, ::bases::now());
                    (data, output, fresh)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if fresh {
                    this.base_data = Some(((generation, times), data.clone()));
                }
                let Some(doc) = this.bases.get_mut(&task_path) else {
                    return;
                };
                if doc.task.as_ref().is_some_and(|(k, _)| *k == key) {
                    doc.task = None;
                }
                let mut items = Vec::new();
                for (g, group) in output.groups.iter().enumerate() {
                    if !group.label.is_empty() {
                        items.push(Item::Group(g));
                    }
                    items.extend((0..group.rows.len()).map(|r| Item::Row(g, r)));
                }
                doc.shown = Some((
                    key,
                    Arc::new(Shown {
                        output,
                        data,
                        items,
                    }),
                ));
                cx.notify();
            });
        });
        doc.task = Some((key, task));
    }

    fn open_from_base(
        &mut self,
        path: &str,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if super::files::opens_in_app(path) {
            self.open(path, new_tab, window, cx);
        } else {
            self.open_attachment(path, cx);
        }
    }

    pub(super) fn render_base(&mut self, path: &str, cx: &mut Context<Self>) -> AnyElement {
        self.prepare_base(path, cx);
        let Some(doc) = self.bases.get(path) else {
            return div()
                .p_4()
                .child(format!("{path} is not loaded"))
                .into_any_element();
        };
        if let Err(e) = &doc.parsed {
            return div()
                .p_4()
                .text_color(cx.theme().danger)
                .child(format!("{path}: {e}"))
                .into_any_element();
        }
        let shown = doc.shown.as_ref().map(|(_, s)| s.clone());
        let busy = doc.task.is_some();
        let kind = doc.kind().to_string();
        let current = doc.view;
        let names = doc.view_names();
        let body = match shown.clone() {
            None => div().into_any_element(),
            Some(s) if s.output.matched == 0 => div()
                .p_4()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child("No files match this view.")
                .into_any_element(),
            Some(s) => match kind.as_str() {
                "cards" => self.render_cards(path, s, cx),
                "list" => self.render_base_list(path, s, cx),
                _ => self.render_table(path, s, cx),
            },
        };
        let theme = cx.theme();
        let tabs = names.into_iter().enumerate().map(|(i, name)| {
            let base_path = path.to_string();
            div()
                .id(("base-view", i))
                .px_2()
                .py(px(2.))
                .rounded_sm()
                .text_sm()
                .cursor_pointer()
                .when(i == current, |d| {
                    d.bg(theme.secondary).text_color(theme.foreground)
                })
                .when(i != current, |d| {
                    d.text_color(theme.muted_foreground)
                        .hover(|d| d.bg(theme.secondary_hover))
                })
                .child(name)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(doc) = this.bases.get_mut(&base_path) {
                        doc.view = i;
                        doc.scroll = UniformListScrollHandle::new();
                    }
                    cx.notify();
                }))
        });
        let count = match &shown {
            Some(s) if s.output.matched > s.output.rows().count() => format!(
                "{} of {} results",
                s.output.rows().count(),
                s.output.matched
            ),
            Some(s) if s.output.matched == 1 => "1 result".into(),
            Some(s) => format!("{} results", s.output.matched),
            None => "Loading…".into(),
        };
        let header = div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .children(tabs)
            .child(div().flex_1())
            .child(div().text_xs().text_color(theme.muted_foreground).child(
                if busy && shown.is_some() {
                    format!("{count} · updating")
                } else {
                    count
                },
            ));
        let errors = shown
            .as_ref()
            .map(|s| s.output.errors.clone())
            .unwrap_or_default()
            .into_iter()
            .map(|e| {
                div()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(e)
            });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .children(errors)
            .child(body)
            .into_any_element()
    }

    /// A cell: text, a clickable link, a checkbox or an error.
    fn render_cell(
        &self,
        shown: &Shown,
        row_file: u32,
        column: usize,
        cell: &Cell,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let data = &shown.data;
        let id = shown.output.columns[column].id.as_str();
        let value = match cell {
            Err(e) => {
                return div()
                    .truncate()
                    .text_color(theme.danger)
                    .child(format!("Error: {e}"))
                    .into_any_element();
            }
            Ok(v) => v,
        };
        // The file's own name opens it; links open their target.
        let target = match value {
            _ if matches!(id, "file.name" | "file.basename" | "file.path" | "file") => {
                Some(row_file)
            }
            Value::File(i) => Some(*i),
            Value::Link(l) => l.file,
            _ => None,
        };
        let text = ::bases::query::cell_text(id, row_file, value, &data.data);
        let link = super::theme::link_color(cx);
        let el = div().truncate().child(text);
        match target {
            Some(file) => {
                let path = data.data.files[file as usize].path.clone();
                el.text_color(link)
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                            let new_tab = e.modifiers.control || e.modifiers.platform;
                            this.open_from_base(&path, new_tab, window, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .into_any_element()
            }
            None => el.into_any_element(),
        }
    }

    fn render_table(
        &mut self,
        path: &str,
        shown: Arc<Shown>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let widths: Vec<f32> = shown
            .output
            .columns
            .iter()
            .map(|c| c.width.unwrap_or(DEFAULT_WIDTH))
            .collect();
        let total: f32 = widths.iter().sum::<f32>() + 16.0;
        let header = div()
            .flex()
            .h(px(ROW_HEIGHT))
            .items_center()
            .px_2()
            .border_b_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .text_xs()
            .text_color(theme.muted_foreground)
            .children(
                shown
                    .output
                    .columns
                    .iter()
                    .zip(&widths)
                    .map(|(c, w)| div().w(px(*w)).px_2().truncate().child(c.title.clone())),
            );
        let summaries = shown.output.summaries.iter().any(Option::is_some).then(|| {
            div()
                .flex()
                .h(px(ROW_HEIGHT))
                .items_center()
                .px_2()
                .border_t_1()
                .border_color(theme.border)
                .text_xs()
                .children(shown.output.summaries.iter().zip(&widths).map(|(s, w)| {
                    div()
                        .w(px(*w))
                        .px_2()
                        .truncate()
                        .children(s.as_ref().map(|(name, value)| {
                            div()
                                .flex()
                                .gap_1()
                                .child(div().text_color(theme.muted_foreground).child(name.clone()))
                                .child(value.clone())
                        }))
                }))
        });
        let scroll = self.bases.get(path).map(|d| d.scroll.clone());
        let list_shown = shown.clone();
        let list = uniform_list(
            "base-rows",
            shown.items.len(),
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                let shown = list_shown.clone();
                range
                    .filter_map(|i| shown.items.get(i).map(|item| (i, *item)))
                    .map(|(i, item)| this.render_table_line(&shown, i, item, &widths, cx))
                    .collect()
            }),
        )
        .flex_1()
        .when_some(scroll, |l, s| l.track_scroll(&s));
        div()
            .id("base-table")
            .flex_1()
            .min_h_0()
            .overflow_x_scroll()
            .child(
                div()
                    .w(px(total))
                    .min_w_full()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(list)
                    .children(summaries),
            )
            .into_any_element()
    }

    fn render_table_line(
        &self,
        shown: &Shown,
        index: usize,
        item: Item,
        widths: &[f32],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let line = div()
            .id(("base-line", index))
            .w_full()
            .flex()
            .h(px(ROW_HEIGHT))
            .items_center()
            .px_2()
            .text_sm();
        match item {
            Item::Group(g) => {
                let theme = cx.theme();
                let group = &shown.output.groups[g];
                line.font_weight(gpui::FontWeight::SEMIBOLD)
                    .bg(theme.secondary)
                    .child(group.label.clone())
                    .child(
                        div()
                            .ml_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(group.rows.len().to_string()),
                    )
                    .into_any_element()
            }
            Item::Row(g, r) => {
                let row = &shown.output.groups[g].rows[r];
                let cells: Vec<AnyElement> = row
                    .cells
                    .iter()
                    .enumerate()
                    .map(|(c, cell)| {
                        div()
                            .w(px(widths[c]))
                            .px_2()
                            .overflow_hidden()
                            .child(self.render_cell(shown, row.file, c, cell, cx))
                            .into_any_element()
                    })
                    .collect();
                let theme = cx.theme();
                line.border_b_1()
                    .border_color(theme.border.opacity(0.5))
                    .hover(|d| d.bg(theme.secondary_hover))
                    .children(cells)
                    .into_any_element()
            }
        }
    }

    fn render_base_list(
        &mut self,
        path: &str,
        shown: Arc<Shown>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scroll = self.bases.get(path).map(|d| d.scroll.clone());
        let list_shown = shown.clone();
        uniform_list(
            "base-list",
            shown.items.len(),
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                let shown = list_shown.clone();
                range
                    .filter_map(|i| shown.items.get(i).map(|item| (i, *item)))
                    .map(|(i, item)| {
                        let line = div()
                            .id(("base-item", i))
                            .w_full()
                            .flex()
                            .gap_2()
                            .h(px(ROW_HEIGHT))
                            .items_center()
                            .px_4()
                            .text_sm();
                        match item {
                            Item::Group(g) => line
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(shown.output.groups[g].label.clone())
                                .into_any_element(),
                            Item::Row(g, r) => {
                                let row = &shown.output.groups[g].rows[r];
                                let muted = cx.theme().muted_foreground;
                                let mut parts: Vec<AnyElement> =
                                    vec![div().text_color(muted).child("•").into_any_element()];
                                for (c, cell) in row.cells.iter().enumerate() {
                                    if c > 0 {
                                        if matches!(cell, Ok(v) if v.is_empty()) {
                                            continue;
                                        }
                                        parts.push(
                                            div().text_color(muted).child("·").into_any_element(),
                                        );
                                    }
                                    parts.push(this.render_cell(&shown, row.file, c, cell, cx));
                                }
                                line.children(parts).into_any_element()
                            }
                        }
                    })
                    .collect()
            }),
        )
        .flex_1()
        .when_some(scroll, |l, s| l.track_scroll(&s))
        .into_any_element()
    }

    fn render_cards(
        &mut self,
        _path: &str,
        shown: Arc<Shown>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut sections: Vec<AnyElement> = Vec::new();
        let mut n = 0;
        let mut image_index = 0;
        for (g, group) in shown.output.groups.iter().enumerate() {
            let theme = cx.theme();
            if !group.label.is_empty() {
                sections.push(
                    div()
                        .px_4()
                        .pt_3()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(group.label.clone())
                        .into_any_element(),
                );
            }
            let mut cards: Vec<AnyElement> = Vec::new();
            for (r, row) in group.rows.iter().enumerate() {
                let image = shown.output.images.get(image_index).cloned().flatten();
                image_index += 1;
                if n >= MAX_CARDS {
                    continue;
                }
                n += 1;
                let theme = cx.theme();
                let (bg, border, muted) = (theme.background, theme.border, theme.muted_foreground);
                let picture = image.and_then(|p| self.vault.resolve(&p).ok()).map(|full| {
                    div().h(px(120.)).w_full().overflow_hidden().child(
                        img(full)
                            .w_full()
                            .h(px(120.))
                            .object_fit(gpui::ObjectFit::Cover),
                    )
                });
                let mut fields: Vec<AnyElement> = Vec::new();
                for (c, cell) in row.cells.iter().enumerate() {
                    let content = self.render_cell(&shown, row.file, c, cell, cx);
                    if c == 0 {
                        fields.push(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(content)
                                .into_any_element(),
                        );
                    } else {
                        if matches!(cell, Ok(v) if v.is_empty()) {
                            continue;
                        }
                        fields.push(
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(shown.output.columns[c].title.clone()),
                                )
                                .child(div().text_sm().child(content))
                                .into_any_element(),
                        );
                    }
                }
                cards.push(
                    div()
                        .id(("base-card", g * 100_000 + r))
                        .w(px(220.))
                        .rounded_md()
                        .border_1()
                        .border_color(border)
                        .bg(bg)
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .children(picture)
                        .child(div().p_2().flex().flex_col().gap_1().children(fields))
                        .into_any_element(),
                );
            }
            sections.push(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_3()
                    .p_4()
                    .children(cards)
                    .into_any_element(),
            );
        }
        let total = shown.output.rows().count();
        if total > MAX_CARDS {
            let theme = cx.theme();
            sections.push(
                div()
                    .px_4()
                    .pb_4()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("Showing the first {MAX_CARDS} of {total} cards."))
                    .into_any_element(),
            );
        }
        div()
            .id("base-cards")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .children(sections)
            .into_any_element()
    }
}
