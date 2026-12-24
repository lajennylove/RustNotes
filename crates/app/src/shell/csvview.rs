//! `.csv` and `.tsv` files open in a table tab: the first row is drawn as
//! the header, a click selects a cell and gives the table the keyboard. Like
//! a spreadsheet: arrow keys move (the table scrolls to keep the cell in
//! view), Tab/Shift+Tab move right/left, Enter (or a double-click) edits the
//! cell and typing a character starts an edit that replaces it; while editing, Enter keeps the edit
//! and moves down, Tab keeps it and moves sideways, Esc drops it, and
//! leaving the cell keeps it. The toolbar adds or removes rows and columns. Every change is written at once with
//! `if_match` through `app_core::csv`, which rewrites only the bytes that
//! changed; outside changes reload the table.

use super::Shell;
use app_core::csv::{self, Table};
use gpui::App;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, ParentElement, ScrollHandle, ScrollStrategy,
    StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle, Window, div, point,
    prelude::FluentBuilder, px, uniform_list,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{Disableable as _, Sizable as _};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

gpui::actions!(csv_table, [NextCell, PreviousCell]);

/// The table's key context: Tab and Shift+Tab move between cells there
/// instead of moving the focus on (the root binds them for that).
const CONTEXT: &str = "CsvTable";

/// Binds Tab and Shift+Tab in tables. Call once at startup.
pub fn init(cx: &mut gpui::App) {
    cx.bind_keys([
        gpui::KeyBinding::new("tab", NextCell, Some(CONTEXT)),
        gpui::KeyBinding::new("shift-tab", PreviousCell, Some(CONTEXT)),
    ]);
}

const ROW_HEIGHT: f32 = 28.0;
const GUTTER: f32 = 48.0;
/// Files larger than this open in the system's app instead.
const MAX_BYTES: usize = 64 * 1024 * 1024;

pub(super) fn is_csv(path: &str) -> bool {
    csv::is_csv(path)
}

pub(super) struct CsvDoc {
    text: String,
    etag: String,
    stamp: Option<(u64, Option<SystemTime>)>,
    table: Arc<Table>,
    widths: Arc<Vec<f32>>,
    selected: Option<(usize, usize)>,
    scroll: UniformListScrollHandle,
    /// The table's keyboard focus (made on first draw).
    focus: Option<FocusHandle>,
    /// The table's sideways scroll (rows scroll in `scroll`).
    hscroll: ScrollHandle,
    /// Text shown but not yet handed to a write (see `csv_write`).
    pending: Option<String>,
    /// A write is running on the background executor.
    writing: bool,
}

/// The sideways scroll offset (≥ 0) that shows the cell from `left` to
/// `right` in a view `view` wide now scrolled to `shown`; `shown` itself if
/// the cell is already in view. The first column brings the row numbers back.
fn reveal(shown: f32, view: f32, left: f32, right: f32, first: bool) -> f32 {
    if first || left < shown {
        if first { 0.0 } else { left }
    } else if right > shown + view {
        // Wider than the view: show its start.
        (right - view).min(left)
    } else {
        shown
    }
}

/// The cell a key moves the selection to, if it is a move: arrows, Tab and
/// Shift+Tab (which wrap to the next or previous row, like a spreadsheet).
/// Stays inside `rows` × `columns`.
fn moved(
    (r, c): (usize, usize),
    key: &str,
    shift: bool,
    rows: usize,
    columns: usize,
) -> Option<(usize, usize)> {
    if rows == 0 || columns == 0 {
        return None;
    }
    let last_r = rows - 1;
    let last_c = columns - 1;
    Some(match (key, shift) {
        ("up", _) => (r.saturating_sub(1), c),
        ("down", _) => ((r + 1).min(last_r), c),
        ("left", _) => (r, c.saturating_sub(1)),
        ("right", _) => (r, (c + 1).min(last_c)),
        ("tab", false) if c < last_c => (r, c + 1),
        ("tab", false) if r < last_r => (r + 1, 0),
        ("tab", false) => (r, c),
        ("tab", true) if c > 0 => (r, c - 1),
        ("tab", true) if r > 0 => (r - 1, last_c),
        ("tab", true) => (r, c),
        _ => return None,
    })
}

/// The cell being edited.
pub(super) struct CsvEdit {
    path: String,
    row: usize,
    column: usize,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// Column widths from the longest values (first 2000 rows), within limits.
fn widths(table: &Table) -> Vec<f32> {
    let mut chars = vec![3usize; table.columns()];
    for row in table.rows.iter().take(2000) {
        for (i, c) in row.cells.iter().enumerate() {
            let longest = c
                .value
                .lines()
                .map(|l| l.chars().count())
                .max()
                .unwrap_or(0);
            chars[i] = chars[i].max(longest);
        }
    }
    chars
        .into_iter()
        .map(|n| (n as f32 * 7.5 + 20.0).clamp(70.0, 320.0))
        .collect()
}

impl CsvDoc {
    fn load(vault: &vault::Vault, path: &str) -> Result<Self, String> {
        let content = vault
            .read(path)
            .map_err(|e| format!("Cannot open {path}: {e}"))?;
        if content.bytes.len() > MAX_BYTES {
            return Err(format!("{path} is too large to show here."));
        }
        let text = String::from_utf8(content.bytes)
            .map_err(|_| format!("{path} is not UTF-8 text; open it in another app."))?;
        let mut doc = CsvDoc {
            text: String::new(),
            etag: content.etag,
            stamp: super::stamp(vault, path),
            table: Arc::new(Table::parse("", ',')),
            widths: Arc::new(Vec::new()),
            selected: None,
            scroll: UniformListScrollHandle::new(),
            focus: None,
            hscroll: ScrollHandle::new(),
            pending: None,
            writing: false,
        };
        doc.set_text(path, text);
        Ok(doc)
    }

    fn set_text(&mut self, path: &str, text: String) {
        let table = Table::parse(&text, csv::delimiter_for(path, &text));
        self.widths = Arc::new(widths(&table));
        self.table = Arc::new(table);
        self.text = text;
        if let Some((r, c)) = self.selected
            && (r >= self.table.rows.len() || c >= self.table.columns())
        {
            self.selected = None;
        }
    }
}

impl Shell {
    pub(super) fn ensure_csv(&mut self, path: &str) -> bool {
        if self.csvs.contains_key(path) {
            return true;
        }
        match CsvDoc::load(&self.vault, path) {
            Ok(doc) => {
                self.csvs.insert(path.to_string(), doc);
                true
            }
            Err(e) => {
                self.status = Some(e.into());
                false
            }
        }
    }

    /// Reloads shown tables whose file times in `stamps` changed, unless
    /// a cell is being edited or our own write is still on its way. True if
    /// any did.
    pub(super) fn check_csvs(
        &mut self,
        stamps: &std::collections::HashMap<String, super::Stamp>,
    ) -> bool {
        let shown = self.workspace.open_paths();
        let editing = self.csv_edit.as_ref().map(|e| e.path.clone());
        let vault = self.vault.clone();
        let mut changed = false;
        for (path, doc) in self.csvs.iter_mut() {
            if !shown.contains(&path.as_str())
                || editing.as_deref() == Some(path.as_str())
                || doc.writing
                || doc.pending.is_some()
            {
                continue;
            }
            if stamps.get(path).is_some_and(|s| *s != doc.stamp) {
                match CsvDoc::load(&vault, path) {
                    Ok(fresh) => {
                        doc.etag = fresh.etag;
                        doc.stamp = fresh.stamp;
                        doc.set_text(path, fresh.text);
                    }
                    Err(e) => self.status = Some(e.into()),
                }
                changed = true;
            }
        }
        changed
    }

    pub(super) fn release_unused_csvs(&mut self) {
        let shown: Vec<String> = self
            .workspace
            .open_paths()
            .into_iter()
            .map(str::to_string)
            .collect();
        self.csvs.retain(|p, _| shown.contains(p));
        if self
            .csv_edit
            .as_ref()
            .is_some_and(|e| !shown.contains(&e.path))
        {
            self.csv_edit = None;
        }
    }

    /// Applies an edit computed from the table: shown at once, written on
    /// the background executor (a network share takes a second or more).
    fn csv_change(
        &mut self,
        path: &str,
        edit: impl FnOnce(&Table, &str) -> Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.csvs.get_mut(path) else {
            return;
        };
        let Some(text) = edit(&doc.table, &doc.text) else {
            return;
        };
        doc.set_text(path, text.clone());
        doc.pending = Some(text);
        self.csv_write(path, cx);
        cx.notify();
    }

    /// Writes the table's newest text if no write is running. Writes go one
    /// at a time, each checked against the etag the previous one left, so
    /// quick edits are written in order and only the latest text is.
    fn csv_write(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(doc) = self.csvs.get_mut(path) else {
            return;
        };
        if doc.writing {
            return;
        }
        let Some(text) = doc.pending.take() else {
            return;
        };
        doc.writing = true;
        let (vault, live, rel, etag) = (
            self.vault.clone(),
            self.live.clone(),
            path.to_string(),
            doc.etag.clone(),
        );
        let task = cx.background_spawn(async move {
            match vault.write(&rel, text.as_bytes(), Some(&etag)) {
                Ok(etag) => {
                    live.refresh_paths(&[&rel]);
                    Ok((etag, super::stamp(&vault, &rel)))
                }
                // The file as it is now, to show instead (`CsvDoc` stays on
                // the UI thread).
                Err(e) => {
                    let fresh = vault.read(&rel).ok().and_then(|c| {
                        String::from_utf8(c.bytes)
                            .ok()
                            .map(|text| (text, c.etag, super::stamp(&vault, &rel)))
                    });
                    Err((e, fresh))
                }
            }
        });
        let path = path.to_string();
        cx.spawn(async move |this, cx| {
            let written = task.await;
            let _ = this.update(cx, |s, cx| {
                let Some(doc) = s.csvs.get_mut(&path) else {
                    return;
                };
                doc.writing = false;
                match written {
                    Ok((etag, stamp)) => {
                        doc.etag = etag;
                        doc.stamp = stamp;
                        s.csv_write(&path, cx);
                    }
                    Err((e, fresh)) => {
                        s.status = Some(
                            match e {
                                vault::VaultError::Conflict { .. } => format!(
                                    "{path} changed on disk; reloaded it, the edit was not saved."
                                ),
                                e => format!("Cannot save {path}: {e}"),
                            }
                            .into(),
                        );
                        doc.pending = None;
                        if let Some((text, etag, stamp)) = fresh {
                            doc.etag = etag;
                            doc.stamp = stamp;
                            doc.set_text(&path, text);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn csv_start_edit(
        &mut self,
        path: &str,
        row: usize,
        column: usize,
        replace: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.csv_finish_edit(true, cx);
        let Some(doc) = self.csvs.get_mut(path) else {
            return;
        };
        doc.selected = Some((row, column));
        // Typing into a selected cell replaces it, like a spreadsheet.
        let value = replace.unwrap_or_else(|| doc.table.value(row, column).to_string());
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(value, window, cx);
            state
        });
        let p = path.to_string();
        let subscription = cx.subscribe_in(
            &input,
            window,
            move |this: &mut Self, _, event: &InputEvent, window, cx| match event {
                // Like a spreadsheet: Enter keeps the edit and goes down.
                InputEvent::PressEnter { .. } => {
                    this.csv_finish_edit(true, cx);
                    this.csv_select_moved(&p, "down", false, window, cx);
                }
                InputEvent::Blur => {
                    this.csv_finish_edit(true, cx);
                    cx.notify();
                }
                _ => {}
            },
        );
        input.update(cx, |i, cx| i.focus(window, cx));
        self.csv_edit = Some(CsvEdit {
            path: path.to_string(),
            row,
            column,
            input,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// Ends the cell edit, writing it when `keep`.
    pub(super) fn csv_finish_edit(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(edit) = self.csv_edit.take() else {
            return;
        };
        if keep {
            let value = edit.input.read(cx).value().to_string();
            self.csv_change(
                &edit.path,
                |t, text| t.set(text, edit.row, edit.column, &value),
                cx,
            );
        }
        cx.notify();
    }

    /// The selected cell of `path` (tests).
    #[cfg(test)]
    pub(super) fn csv_selected(&self, path: &str) -> Option<(usize, usize)> {
        self.csvs.get(path).and_then(|d| d.selected)
    }

    /// How far the table is scrolled sideways (tests).
    #[cfg(test)]
    pub(super) fn csv_scroll_x(&self, path: &str) -> f32 {
        self.csvs
            .get(path)
            .map_or(0.0, |d| -d.hscroll.offset().x.as_f32())
    }

    /// The cell being edited, as `(path, row, column)` (tests).
    #[cfg(test)]
    pub(super) fn csv_editing(&self) -> Option<(String, usize, usize)> {
        self.csv_edit
            .as_ref()
            .map(|e| (e.path.clone(), e.row, e.column))
    }

    /// Selects a cell and gives the table the keyboard, as a click does (tests).
    #[cfg(test)]
    pub(super) fn csv_click(
        &mut self,
        path: &str,
        cell: (usize, usize),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(doc) = self.csvs.get_mut(path) {
            doc.selected = Some(cell);
        }
        self.csv_focus(path, window, cx);
        cx.notify();
    }

    /// Gives the table the keyboard.
    fn csv_focus(&self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = self.csvs.get(path).and_then(|d| d.focus.as_ref()) {
            window.focus(focus, cx);
        }
    }

    /// Moves the selection by a key ([`moved`]), scrolls it into view and
    /// gives the table the keyboard. False if the key is not a move.
    fn csv_select_moved(
        &mut self,
        path: &str,
        key: &str,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(doc) = self.csvs.get_mut(path) else {
            return false;
        };
        let from = doc.selected.unwrap_or((0, 0));
        let Some(to) = moved(from, key, shift, doc.table.rows.len(), doc.table.columns()) else {
            return false;
        };
        doc.selected = Some(to);
        doc.scroll.scroll_to_item(to.0, ScrollStrategy::Nearest);
        // Columns scroll in their own container: keep the cell in view.
        let view = doc.hscroll.bounds().size.width.as_f32();
        if view > 0.0 && to.1 < doc.widths.len() {
            let left = GUTTER + doc.widths[..to.1].iter().sum::<f32>();
            let right = left + doc.widths[to.1];
            let offset = doc.hscroll.offset();
            let shown = -offset.x.as_f32();
            let next = reveal(shown, view, left, right, to.1 == 0);
            if next != shown {
                doc.hscroll.set_offset(point(px(-next), offset.y));
            }
        }
        self.csv_focus(path, window, cx);
        cx.notify();
        true
    }

    /// Tab (`back`: Shift+Tab): keeps an edit in progress, then moves to the
    /// next (previous) cell.
    /// Tab moves sideways; while a cell is edited it keeps the edit and
    /// goes on editing the next cell, so a row can be typed in one go.
    fn csv_tab(&mut self, path: &str, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let editing = self.csv_edit.as_ref().is_some_and(|ed| ed.path == path);
        self.csv_finish_edit(true, cx);
        self.csv_select_moved(path, "tab", back, window, cx);
        if editing && let Some((r, c)) = self.csvs.get(path).and_then(|d| d.selected) {
            self.csv_start_edit(path, r, c, None, window, cx);
        }
    }

    /// Keys on the table: arrows move, Enter starts an edit; in the cell
    /// being edited, Esc drops the edit. Other keys while editing belong to
    /// the cell's text field. Tab comes as actions (see [`init`]).
    fn csv_key(
        &mut self,
        path: &str,
        e: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = e.keystroke.key.as_str();
        let m = &e.keystroke.modifiers;
        // Ctrl+Alt is AltGr on Windows, which types characters such as @.
        let alt_gr = m.control && m.alt;
        if m.platform || m.function || ((m.control || m.alt) && !alt_gr) {
            return;
        }
        if self.csv_edit.as_ref().is_some_and(|ed| ed.path == path) {
            match key {
                "escape" => {
                    self.csv_finish_edit(false, cx);
                    self.csv_focus(path, window, cx);
                }
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        let selected = self.csvs.get(path).and_then(|d| d.selected);
        // A typed character (not Enter, Tab and the like) starts an edit
        // that replaces the cell. The key press is handled here, so the
        // platform does not also send the character as text input.
        let typed = e
            .keystroke
            .key_char
            .as_deref()
            .filter(|t| !t.is_empty() && !t.chars().any(char::is_control));
        let handled = match (key, selected, typed) {
            ("enter", Some((r, c)), _) => {
                self.csv_start_edit(path, r, c, None, window, cx);
                true
            }
            ("enter", None, _) => self.csv_select_moved(path, "up", false, window, cx),
            (_, Some((r, c)), Some(text)) => {
                let text = text.to_string();
                self.csv_start_edit(path, r, c, Some(text), window, cx);
                true
            }
            _ if alt_gr => false,
            _ => self.csv_select_moved(path, key, m.shift, window, cx),
        };
        if handled {
            cx.stop_propagation();
        }
    }

    fn csv_toolbar(&self, path: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let doc = &self.csvs[path];
        let selected = doc.selected;
        let rows = doc.table.rows.len();
        let columns = doc.table.columns();
        let delimiter = match doc.table.delimiter {
            ',' => "comma",
            ';' => "semicolon",
            '\t' => "tab",
            _ => "other",
        };
        let button =
            |id: &'static str, label: &'static str| Button::new(id).ghost().xsmall().label(label);
        let p = path.to_string();
        let add_row = cx.listener(move |this, _, _, cx| {
            let at = this
                .csvs
                .get(&p)
                .and_then(|d| d.selected)
                .map_or(usize::MAX, |(r, _)| r + 1);
            this.csv_change(&p, |t, text| Some(t.insert_row(text, at)), cx);
            cx.notify();
        });
        let p = path.to_string();
        let add_column = cx.listener(move |this, _, _, cx| {
            let at = this
                .csvs
                .get(&p)
                .map(|d| d.selected.map_or(d.table.columns(), |(_, c)| c + 1))
                .unwrap_or(0);
            this.csv_change(&p, |t, text| Some(t.insert_column(text, at)), cx);
            cx.notify();
        });
        let p = path.to_string();
        let remove_row = cx.listener(move |this, _, _, cx| {
            if let Some((r, _)) = this.csvs.get(&p).and_then(|d| d.selected) {
                this.csv_change(&p, |t, text| t.remove_row(text, r), cx);
            }
            cx.notify();
        });
        let p = path.to_string();
        let remove_column = cx.listener(move |this, _, _, cx| {
            if let Some((_, c)) = this.csvs.get(&p).and_then(|d| d.selected) {
                this.csv_change(&p, |t, text| Some(t.remove_column(text, c)), cx);
            }
            cx.notify();
        });
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(button("csv-add-row", "+ Row").on_click(add_row))
            .child(button("csv-add-column", "+ Column").on_click(add_column))
            .child(
                button("csv-remove-row", "Delete row")
                    .disabled(selected.is_none())
                    .on_click(remove_row),
            )
            .child(
                button("csv-remove-column", "Delete column")
                    .disabled(selected.is_none())
                    .on_click(remove_column),
            )
            .child(div().flex_1())
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{rows} rows · {columns} columns · {delimiter}-separated · arrows move, Enter edits"
                    )),
            )
            .into_any_element()
    }

    pub(super) fn render_csv(&mut self, path: &str, cx: &mut Context<Self>) -> AnyElement {
        let focus = match self.csvs.get_mut(path) {
            Some(doc) => doc.focus.get_or_insert_with(|| cx.focus_handle()).clone(),
            None => cx.focus_handle(),
        };
        let Some(doc) = self.csvs.get(path) else {
            return div()
                .p_4()
                .child(format!("{path} is not loaded"))
                .into_any_element();
        };
        let table = doc.table.clone();
        let widths = doc.widths.clone();
        let scroll = doc.scroll.clone();
        let hscroll = doc.hscroll.clone();
        let total: f32 = GUTTER + widths.iter().sum::<f32>() + 16.0;
        let toolbar = self.csv_toolbar(path, cx);
        let list_path = path.to_string();
        let list = uniform_list(
            "csv-rows",
            table.rows.len().max(1),
            cx.processor(move |this, range: Range<usize>, _window, cx| {
                range
                    .map(|r| this.render_csv_row(&list_path, &table, &widths, r, cx))
                    .collect()
            }),
        )
        .flex_1()
        .track_scroll(&scroll);
        let p = path.to_string();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(
                div()
                    .id("csv-table")
                    .flex_1()
                    .min_h_0()
                    .overflow_x_scroll()
                    .track_scroll(&hscroll)
                    .track_focus(&focus)
                    .key_context(CONTEXT)
                    .on_key_down(cx.listener({
                        let p = p.clone();
                        move |this, e: &KeyDownEvent, window, cx| {
                            this.csv_key(&p, e, window, cx);
                        }
                    }))
                    .on_action(cx.listener({
                        let p = p.clone();
                        move |this, _: &NextCell, window, cx| this.csv_tab(&p, false, window, cx)
                    }))
                    .on_action(cx.listener({
                        let p = p.clone();
                        move |this, _: &PreviousCell, window, cx| this.csv_tab(&p, true, window, cx)
                    }))
                    // In the cell being edited, Tab belongs to the table, not
                    // to the text field (which would indent).
                    .capture_action(cx.listener({
                        let p = p.clone();
                        move |this, _: &gpui_base::input::IndentInline, window, cx| {
                            if this.csv_edit.as_ref().is_some_and(|e| e.path == p) {
                                this.csv_tab(&p, false, window, cx);
                                cx.stop_propagation();
                            }
                        }
                    }))
                    .capture_action(cx.listener({
                        let p = p.clone();
                        move |this, _: &gpui_base::input::OutdentInline, window, cx| {
                            if this.csv_edit.as_ref().is_some_and(|e| e.path == p) {
                                this.csv_tab(&p, true, window, cx);
                                cx.stop_propagation();
                            }
                        }
                    }))
                    .child(
                        div()
                            .w(px(total))
                            .min_w_full()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(list),
                    ),
            )
            .into_any_element()
    }

    fn render_csv_row(
        &self,
        path: &str,
        table: &Table,
        widths: &[f32],
        r: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let selected = self.csvs.get(path).and_then(|d| d.selected);
        let editing = self
            .csv_edit
            .as_ref()
            .filter(|e| e.path == path && e.row == r)
            .map(|e| (e.column, e.input.clone()));
        let header = r == 0;
        let cells = (0..widths.len()).map(|c| {
            let is_selected = selected == Some((r, c));
            let cell = div()
                .id(("csv-cell", r * widths.len() + c))
                .w(px(widths[c]))
                .h_full()
                .flex()
                .items_center()
                .px_2()
                .overflow_hidden()
                .border_r_1()
                .border_color(theme.border.opacity(0.5))
                .when(is_selected, |d| {
                    d.border_1().border_color(theme.primary).bg(theme.secondary)
                });
            match &editing {
                Some((col, input)) if *col == c => cell
                    .px_0()
                    .child(Input::new(input).xsmall().appearance(false))
                    .into_any_element(),
                _ => {
                    let value = table.value(r, c);
                    // One line per cell; line breaks show as ⏎.
                    let shown = if value.contains(['\n', '\r']) {
                        value.replace("\r\n", " ⏎ ").replace(['\n', '\r'], " ⏎ ")
                    } else {
                        value.to_string()
                    };
                    let p = path.to_string();
                    cell.child(div().truncate().child(shown))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                if e.click_count >= 2 {
                                    this.csv_start_edit(&p, r, c, None, window, cx);
                                } else {
                                    this.csv_finish_edit(true, cx);
                                    if let Some(doc) = this.csvs.get_mut(&p) {
                                        doc.selected = Some((r, c));
                                    }
                                    this.csv_focus(&p, window, cx);
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            }),
                        )
                        .into_any_element()
                }
            }
        });
        div()
            .id(("csv-row", r))
            .w_full()
            .flex()
            .h(px(ROW_HEIGHT))
            .text_sm()
            .border_b_1()
            .border_color(theme.border.opacity(0.5))
            .when(header, |d| {
                d.bg(theme.secondary)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
            })
            .child(
                div()
                    .w(px(GUTTER))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .pr_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .bg(theme.secondary)
                    .child((r + 1).to_string()),
            )
            .children(cells)
            .into_any_element()
    }
}

/// Embedded tables for Live Preview, keyed by file and vault generation:
/// `None` while the file is read in the background, then the rows shown
/// (`None` if it could not be read).
type Previews = HashMap<(PathBuf, u64), Option<Option<Arc<Vec<Vec<String>>>>>>;
static PREVIEWS: LazyLock<Mutex<Previews>> = LazyLock::new(Default::default);
static FINISHED: AtomicU64 = AtomicU64::new(0);

/// Changes whenever a background read finishes (editors waiting redraw).
pub(super) fn finished() -> u64 {
    FINISHED.load(Ordering::Relaxed)
}

/// The rows of an embedded table for the editor: `Ok(None)` while it is
/// read, `Err` when it cannot be shown.
#[allow(clippy::type_complexity)]
pub(super) fn preview_for_editor(
    path: &Path,
    generation: u64,
    cx: &mut App,
) -> Result<Option<Arc<Vec<Vec<String>>>>, ()> {
    let key = (path.to_path_buf(), generation);
    let known = {
        let mut previews = PREVIEWS.lock().unwrap();
        let known = previews.get(&key).cloned();
        if known.is_none() {
            previews.retain(|(_, g), _| *g == generation);
            previews.insert(key.clone(), None);
        }
        known
    };
    match known {
        Some(Some(Some(rows))) => Ok(Some(rows)),
        Some(Some(None)) => Err(()),
        Some(None) => Ok(None),
        None => {
            let file = key.0.clone();
            let task = cx.background_spawn(async move {
                let bytes = std::fs::read(&file).ok()?;
                if bytes.len() > MAX_BYTES {
                    return None;
                }
                let text = String::from_utf8(bytes).ok()?;
                let name = file.to_string_lossy();
                let (mut rows, total) = csv::preview(&name, &text, csv::EMBED_ROWS);
                if rows.is_empty() {
                    return None;
                }
                if total > rows.len() {
                    let mut more = vec![String::new(); rows[0].len()];
                    more[0] = format!("… {} more rows", total - rows.len());
                    rows.push(more);
                }
                Some(Arc::new(rows))
            });
            cx.spawn(async move |cx| {
                // `None`: not readable, so it stays a link.
                let rows = task.await;
                PREVIEWS.lock().unwrap().insert(key, Some(rows));
                FINISHED.fetch_add(1, Ordering::Relaxed);
                cx.update(|cx| cx.refresh_windows());
            })
            .detach();
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{moved, reveal};

    #[test]
    fn the_selected_cell_is_scrolled_into_view() {
        // A 300 px view scrolled to 0.
        assert_eq!(reveal(0.0, 300.0, 100.0, 200.0, false), 0.0);
        // Past the right edge: its right edge lines up with the view's.
        assert_eq!(reveal(0.0, 300.0, 250.0, 400.0, false), 100.0);
        // Left of the view: its left edge lines up.
        assert_eq!(reveal(200.0, 300.0, 120.0, 220.0, false), 120.0);
        // The first column shows the row numbers too.
        assert_eq!(reveal(200.0, 300.0, 48.0, 120.0, true), 0.0);
        // Wider than the view: its start shows.
        assert_eq!(reveal(0.0, 100.0, 50.0, 400.0, false), 50.0);
    }

    #[test]
    fn keys_move_like_a_spreadsheet() {
        // 3 rows × 2 columns.
        assert_eq!(moved((0, 0), "up", false, 3, 2), Some((0, 0)));
        assert_eq!(moved((0, 0), "down", false, 3, 2), Some((1, 0)));
        assert_eq!(moved((2, 1), "down", false, 3, 2), Some((2, 1)));
        assert_eq!(moved((1, 0), "right", false, 3, 2), Some((1, 1)));
        assert_eq!(moved((1, 1), "right", false, 3, 2), Some((1, 1)));
        assert_eq!(moved((1, 1), "left", false, 3, 2), Some((1, 0)));
        // Tab wraps to the next row, Shift+Tab to the previous one.
        assert_eq!(moved((0, 1), "tab", false, 3, 2), Some((1, 0)));
        assert_eq!(moved((1, 0), "tab", true, 3, 2), Some((0, 1)));
        assert_eq!(moved((2, 1), "tab", false, 3, 2), Some((2, 1)));
        assert_eq!(moved((0, 0), "a", false, 3, 2), None);
        assert_eq!(moved((0, 0), "down", false, 0, 0), None);
    }
}
