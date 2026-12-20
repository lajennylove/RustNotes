//! The main window: file list, panes with tabs, editors, quick switcher,
//! command palette and status bar.

use app_core::commands::{self, COMMANDS};
use app_core::document::{DiskReaction, DiskState, Document, SaveOutcome};
use app_core::fuzzy;
use app_core::hotkeys::{KeyPress, Keymap};
use app_core::workspace::Workspace;
use gpui::{
    Context, Entity, KeyDownEvent, MouseButton, SharedString, Subscription, Window, div,
    prelude::*, px, uniform_list,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Editor, EditorState, Input, InputEvent, InputState};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

/// Obsidian saves about two seconds after typing stops.
const AUTOSAVE_AFTER: Duration = Duration::from_secs(2);
/// How often open notes are checked for outside changes (works on network
/// shares, where change notifications are unreliable).
const TICK: Duration = Duration::from_millis(700);
const OVERLAY_RESULTS: usize = 50;

struct OpenDoc {
    doc: Document,
    editor: Entity<EditorState>,
    /// Size and modification time last seen on disk.
    stamp: Option<(u64, Option<SystemTime>)>,
    last_edit: Option<Instant>,
    _subscription: Subscription,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Overlay {
    Switcher,
    Palette,
}

#[derive(Debug, Clone)]
enum Pick {
    Open(String),
    Create(String),
    Command(&'static str),
}

pub struct Shell {
    vault: Arc<vault::Vault>,
    live: Arc<live::LiveVault>,
    workspace: Workspace,
    docs: HashMap<String, OpenDoc>,
    keymap: Keymap,
    overlay: Option<Overlay>,
    overlay_input: Entity<InputState>,
    picks: Vec<(SharedString, Pick)>,
    selected: usize,
    status: Option<SharedString>,
    sidebar: bool,
    notes: Arc<[live::FileRef]>,
    _subscriptions: Vec<Subscription>,
}

fn stamp(vault: &vault::Vault, path: &str) -> Option<(u64, Option<SystemTime>)> {
    let meta = std::fs::metadata(vault.resolve(path).ok()?).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

fn key_press(event: &KeyDownEvent) -> KeyPress {
    let k = &event.keystroke;
    let key = match k.key.as_str() {
        "left" => "arrowleft",
        "right" => "arrowright",
        "up" => "arrowup",
        "down" => "arrowdown",
        other => other,
    };
    KeyPress {
        ctrl: k.modifiers.control,
        meta: k.modifiers.platform,
        alt: k.modifiers.alt,
        shift: k.modifiers.shift,
        key: key.to_lowercase(),
    }
}

fn file_name(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(".md").unwrap_or(name)
}

impl Shell {
    pub fn new(vault: vault::Vault, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let vault = Arc::new(vault);
        let live = Arc::new(
            live::LiveVault::open(vault.root(), live::Options::default())
                .expect("vault folder is readable"),
        );
        let hotkeys = std::fs::read_to_string(vault.root().join(".obsidian/hotkeys.json")).ok();
        let (keymap, warning) = Keymap::new(hotkeys.as_deref(), cfg!(target_os = "macos"));

        let overlay_input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(&overlay_input, window, Self::on_overlay_input);

        // Background tick: autosave and outside-change checks.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this.update_in(cx, |s, window, cx| s.tick(window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        let notes = live.markdown_under("");
        Shell {
            vault,
            live,
            workspace: Workspace::default(),
            docs: HashMap::new(),
            keymap,
            overlay: None,
            overlay_input,
            picks: Vec::new(),
            selected: 0,
            status: warning.map(Into::into),
            sidebar: true,
            notes,
            _subscriptions: vec![subscription],
        }
    }

    // -- Documents ---------------------------------------------------------

    fn ensure_doc(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.docs.contains_key(path) {
            return true;
        }
        let doc = match Document::open(&self.vault, path) {
            Ok(d) => d,
            Err(e) => {
                self.status = Some(format!("Cannot open {path}: {e}").into());
                return false;
            }
        };
        let text = doc.text().to_string();
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("markdown")
                .soft_wrap(true);
            state.set_value(text, window, cx);
            state
        });
        let owned = path.to_string();
        let subscription = cx.subscribe_in(
            &editor,
            window,
            move |this: &mut Self, editor, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = editor.read(cx).value().to_string();
                    if let Some(open) = this.docs.get_mut(&owned) {
                        open.doc.set_text(value);
                        open.last_edit = Some(Instant::now());
                        cx.notify();
                    }
                }
            },
        );
        self.docs.insert(
            path.to_string(),
            OpenDoc {
                stamp: stamp(&self.vault, path),
                doc,
                editor,
                last_edit: None,
                _subscription: subscription,
            },
        );
        true
    }

    fn open(&mut self, path: &str, new_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ensure_doc(path, window, cx) {
            cx.notify();
            return;
        }
        if new_tab {
            self.workspace.open_in_new_tab(path);
        } else {
            self.workspace.open(path);
        }
        self.focus_active_editor(window, cx);
        self.release_unused_docs();
        cx.notify();
    }

    fn focus_active_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.workspace.active_path().and_then(|p| self.docs.get(p)) {
            open.editor.update(cx, |e, cx| e.focus(window, cx));
        }
    }

    /// Saves and forgets documents no tab shows any more.
    fn release_unused_docs(&mut self) {
        let shown: Vec<String> = self
            .workspace
            .open_paths()
            .into_iter()
            .map(str::to_string)
            .collect();
        let vault = self.vault.clone();
        let mut status = None;
        self.docs.retain(|path, open| {
            if shown.contains(path) {
                return true;
            }
            match open.doc.save(&vault) {
                Ok(SaveOutcome::Conflict) => {
                    status = Some(format!("{path} changed on disk; keeping it open"));
                    true
                }
                Ok(_) => false,
                Err(e) => {
                    status = Some(format!("Cannot save {path}: {e}"));
                    true
                }
            }
        });
        if let Some(s) = status {
            self.status = Some(s.into());
        }
    }

    fn save(&mut self, path: &str) {
        let Some(open) = self.docs.get_mut(path) else {
            return;
        };
        match open.doc.save(&self.vault) {
            Ok(SaveOutcome::Saved) => {
                open.stamp = stamp(&self.vault, path);
                open.last_edit = None;
                self.live.refresh_paths(&[path]);
            }
            Ok(SaveOutcome::Unchanged) => open.last_edit = None,
            Ok(SaveOutcome::Conflict) => {
                open.last_edit = None;
                self.status = Some(
                    format!("{path} changed outside RustNotes. Choose which version to keep.")
                        .into(),
                );
            }
            Err(e) => self.status = Some(format!("Cannot save {path}: {e}").into()),
        }
    }

    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<String> = self.docs.keys().cloned().collect();
        let mut changed = false;
        for path in paths {
            let due = self.docs[&path]
                .last_edit
                .is_some_and(|t| t.elapsed() >= AUTOSAVE_AFTER);
            if due {
                self.save(&path);
                changed = true;
            }
            let now = stamp(&self.vault, &path);
            let open = self.docs.get_mut(&path).unwrap();
            if now == open.stamp {
                continue;
            }
            open.stamp = now;
            match open.doc.disk_changed(&self.vault) {
                Ok(DiskReaction::Reloaded) => {
                    let text = open.doc.text().to_string();
                    open.editor.update(cx, |e, cx| e.set_value(text, window, cx));
                    changed = true;
                }
                Ok(DiskReaction::Conflict) => {
                    self.status = Some(format!("{path} changed outside RustNotes.").into());
                    changed = true;
                }
                Ok(DiskReaction::Deleted) => {
                    self.status = Some(
                        format!("{path} was deleted or moved outside RustNotes; saving recreates it.")
                            .into(),
                    );
                    changed = true;
                }
                Ok(DiskReaction::Unchanged) => {}
                Err(e) => self.status = Some(format!("Cannot read {path}: {e}").into()),
            }
        }
        let notes = self.live.markdown_under("");
        if !Arc::ptr_eq(&notes, &self.notes) {
            self.notes = notes;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    fn resolve_conflict(&mut self, keep_mine: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.workspace.active_path().map(str::to_string) else {
            return;
        };
        let Some(open) = self.docs.get_mut(&path) else {
            return;
        };
        if keep_mine {
            match open.doc.keep_mine(&self.vault) {
                Ok(SaveOutcome::Conflict) => {
                    self.status = Some("The file changed again; review it and retry.".into());
                }
                Ok(_) => {
                    open.stamp = stamp(&self.vault, &path);
                    self.status = None;
                }
                Err(e) => self.status = Some(format!("Cannot save {path}: {e}").into()),
            }
        } else {
            open.doc.take_theirs();
            let text = open.doc.text().to_string();
            open.editor.update(cx, |e, cx| e.set_value(text, window, cx));
            open.stamp = stamp(&self.vault, &path);
            self.status = None;
        }
        cx.notify();
    }

    fn create_note(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let base = name.trim().trim_end_matches(".md");
        let base = if base.is_empty() { "Untitled" } else { base };
        let mut path = format!("{base}.md");
        let mut n = 1;
        while self.vault.resolve(&path).map(|p| p.exists()).unwrap_or(true) {
            path = format!("{base} {n}.md");
            n += 1;
            if n > 10_000 {
                return;
            }
        }
        match self.vault.create(&path, b"") {
            Ok(_) => {
                self.live.refresh_paths(&[path.as_str()]);
                self.notes = self.live.markdown_under("");
                self.open(&path, false, window, cx);
            }
            Err(e) => self.status = Some(format!("Cannot create {path}: {e}").into()),
        }
    }

    // -- Commands ----------------------------------------------------------

    fn run_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match id {
            "switcher:open" => self.show_overlay(Overlay::Switcher, window, cx),
            "command-palette:open" => self.show_overlay(Overlay::Palette, window, cx),
            "editor:save-file" => {
                if let Some(p) = self.workspace.active_path().map(str::to_string) {
                    self.save(&p);
                }
            }
            "file-explorer:new-file" => self.create_note("Untitled", window, cx),
            "workspace:new-tab" => self.workspace.new_tab(),
            "workspace:close" => {
                self.workspace.close_active_tab();
                self.release_unused_docs();
                self.focus_active_editor(window, cx);
            }
            "workspace:next-tab" => {
                self.workspace.next_tab();
                self.focus_active_editor(window, cx);
            }
            "workspace:previous-tab" => {
                self.workspace.previous_tab();
                self.focus_active_editor(window, cx);
            }
            "workspace:toggle-pin" => self.workspace.toggle_pin(),
            "workspace:split-vertical" => {
                self.workspace.split_right();
                self.focus_active_editor(window, cx);
            }
            "app:go-back" | "app:go-forward" => {
                if id == "app:go-back" {
                    self.workspace.go_back();
                } else {
                    self.workspace.go_forward();
                }
                if let Some(p) = self.workspace.active_path().map(str::to_string) {
                    self.ensure_doc(&p, window, cx);
                }
                self.focus_active_editor(window, cx);
            }
            "app:toggle-left-sidebar" => self.sidebar = !self.sidebar,
            "global-search:open" => {
                self.status = Some("Search pane: coming next (use the quick switcher for now).".into());
            }
            _ => {}
        }
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let press = key_press(event);
        if self.overlay.is_some() {
            let plain = !press.ctrl && !press.meta && !press.alt;
            match press.key.as_str() {
                "escape" => {
                    self.hide_overlay(window, cx);
                    cx.stop_propagation();
                    return;
                }
                "arrowdown" if plain => {
                    self.selected = (self.selected + 1).min(self.picks.len().saturating_sub(1));
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "arrowup" if plain => {
                    self.selected = self.selected.saturating_sub(1);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "enter" => {
                    let new_tab = press.ctrl || press.meta;
                    self.choose(self.selected, new_tab, window, cx);
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }
        if let Some(command) = self.keymap.lookup(&press) {
            self.run_command(command, window, cx);
            cx.stop_propagation();
        }
    }

    // -- Quick switcher and command palette --------------------------------

    fn show_overlay(&mut self, kind: Overlay, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = Some(kind);
        let placeholder = match kind {
            Overlay::Switcher => "Find or create a note…",
            Overlay::Palette => "Select a command…",
        };
        self.overlay_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx);
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        self.refresh_picks(cx);
    }

    fn hide_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = None;
        self.focus_active_editor(window, cx);
        cx.notify();
    }

    fn on_overlay_input(
        &mut self,
        _input: &Entity<InputState>,
        event: &InputEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(event, InputEvent::Change) {
            self.refresh_picks(cx);
        }
    }

    fn refresh_picks(&mut self, cx: &mut Context<Self>) {
        let query = self.overlay_input.read(cx).value().to_string();
        self.selected = 0;
        self.picks = match self.overlay {
            None => Vec::new(),
            Some(Overlay::Switcher) => {
                let paths: Vec<&str> = self.notes.iter().map(|f| f.rel.as_str()).collect();
                let mut picks: Vec<(SharedString, Pick)> = if query.trim().is_empty() {
                    // Open notes first, then the vault in order.
                    let mut seen = Vec::new();
                    for p in self.workspace.open_paths() {
                        seen.push(p.to_string());
                    }
                    for p in paths.iter().take(OVERLAY_RESULTS) {
                        if !seen.iter().any(|s| s == p) {
                            seen.push(p.to_string());
                        }
                    }
                    seen.into_iter()
                        .take(OVERLAY_RESULTS)
                        .map(|p| (p.clone().into(), Pick::Open(p)))
                        .collect()
                } else {
                    fuzzy::rank(&query, &paths, OVERLAY_RESULTS)
                        .into_iter()
                        .map(|(i, _)| (paths[i].to_string().into(), Pick::Open(paths[i].to_string())))
                        .collect()
                };
                let exact = paths
                    .iter()
                    .any(|p| file_name(p).eq_ignore_ascii_case(query.trim()));
                if !query.trim().is_empty() && !exact {
                    picks.push((
                        format!("Create new note: {}", query.trim()).into(),
                        Pick::Create(query.trim().to_string()),
                    ));
                }
                picks
            }
            Some(Overlay::Palette) => {
                let names: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
                let order: Vec<usize> = if query.trim().is_empty() {
                    (0..COMMANDS.len()).collect()
                } else {
                    fuzzy::rank(&query, &names, OVERLAY_RESULTS)
                        .into_iter()
                        .map(|(i, _)| i)
                        .collect()
                };
                order
                    .into_iter()
                    .map(|i| {
                        let c = &COMMANDS[i];
                        let keys: Vec<String> = self
                            .keymap
                            .hotkeys(c.id)
                            .iter()
                            .map(|h| h.label(cfg!(target_os = "macos")))
                            .collect();
                        let label = if keys.is_empty() {
                            c.name.to_string()
                        } else {
                            format!("{}    {}", c.name, keys.join(", "))
                        };
                        (label.into(), Pick::Command(c.id))
                    })
                    .collect()
            }
        };
        cx.notify();
    }

    fn choose(&mut self, index: usize, new_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, pick)) = self.picks.get(index).cloned() else {
            return;
        };
        self.overlay = None;
        match pick {
            Pick::Open(p) => self.open(&p, new_tab, window, cx),
            Pick::Create(name) => self.create_note(&name, window, cx),
            Pick::Command(id) => {
                self.focus_active_editor(window, cx);
                if commands::find(id).is_some() {
                    self.run_command(id, window, cx);
                }
            }
        }
        cx.notify();
    }

    // -- Rendering ---------------------------------------------------------

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let count = self.notes.len();
        let active = self.workspace.active_path().map(str::to_string);
        div()
            .w(px(260.))
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(
                div()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(format!("{count} notes")),
            )
            .child(
                uniform_list(
                    "file-list",
                    count,
                    cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                        let theme = cx.theme();
                        range
                            .map(|i| {
                                let path = this.notes[i].rel.clone();
                                let depth = path.matches('/').count();
                                let selected = active.as_deref() == Some(path.as_str());
                                let label = file_name(&path).to_string();
                                let click_path = path.clone();
                                div()
                                    .id(i)
                                    .pl(px(12. + depth as f32 * 12.))
                                    .pr_2()
                                    .py(px(2.))
                                    .text_sm()
                                    .truncate()
                                    .when(selected, |d| d.bg(theme.accent))
                                    .hover(|d| d.bg(theme.secondary_hover))
                                    .child(label)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, e: &gpui::MouseDownEvent, window, cx| {
                                            let new_tab = e.modifiers.control || e.modifiers.platform;
                                            this.open(&click_path, new_tab, window, cx);
                                        }),
                                    )
                            })
                            .collect()
                    }),
                )
                .flex_1(),
            )
    }

    fn render_pane(&self, index: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let pane = &self.workspace.panes[index];
        let focused = index == self.workspace.active_pane;
        let tabs = pane.tabs.iter().enumerate().map(|(t, tab)| {
            let active = t == pane.active;
            let dirty = tab
                .path
                .as_deref()
                .and_then(|p| self.docs.get(p))
                .is_some_and(|o| o.doc.is_dirty());
            let title = tab
                .path
                .as_deref()
                .map(file_name)
                .unwrap_or("New tab")
                .to_string();
            div()
                .id(("tab", index * 10_000 + t))
                .px_3()
                .py_1()
                .text_sm()
                .border_r_1()
                .border_color(theme.border)
                .when(active, |d| d.bg(theme.background))
                .when(!active, |d| d.text_color(theme.muted_foreground))
                .child(format!(
                    "{}{}{title}",
                    if tab.pinned { "📌 " } else { "" },
                    if dirty { "● " } else { "" }
                ))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                        this.workspace.select_tab(index, t);
                        this.focus_active_editor(window, cx);
                        cx.notify();
                    }),
                )
        });
        let body = match pane.active_tab().and_then(|t| t.path.as_deref()) {
            Some(path) => match self.docs.get(path) {
                Some(open) => div()
                    .flex_1()
                    .min_h_0()
                    .child(Editor::new(&open.editor).h_full().bordered(false))
                    .into_any_element(),
                None => div().p_4().child(format!("{path} is not loaded")).into_any_element(),
            },
            None => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child("No file is open. Ctrl+O: quick switcher, Ctrl+N: new note")
                .into_any_element(),
        };
        div()
            .id(("pane", index))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .when(index > 0, |d| d.border_l_1().border_color(theme.border))
            .child(
                div()
                    .flex()
                    .bg(theme.tab_bar)
                    .border_b_1()
                    .border_color(if focused { theme.ring } else { theme.border })
                    .children(tabs),
            )
            .child(body)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _window, cx| {
                    this.workspace.focus_pane(index);
                    cx.notify();
                }),
            )
    }

    fn render_status(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let active = self.workspace.active_path().map(str::to_string);
        let conflict = active
            .as_deref()
            .and_then(|p| self.docs.get(p))
            .is_some_and(|o| matches!(o.doc.disk_state(), DiskState::Conflict { .. }));
        let dirty = active
            .as_deref()
            .and_then(|p| self.docs.get(p))
            .is_some_and(|o| o.doc.is_dirty());
        let watch = if self.live.is_watching() {
            "watching"
        } else {
            "polling"
        };
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_1()
            .text_xs()
            .border_t_1()
            .border_color(theme.border)
            .text_color(theme.muted_foreground)
            .when_some(active.clone(), |d, path| {
                d.child(path).child(if dirty { "unsaved" } else { "saved" })
            })
            .when(conflict, |d| {
                d.child(
                    div()
                        .id("keep-mine")
                        .px_2()
                        .rounded_sm()
                        .bg(theme.danger)
                        .text_color(theme.danger_foreground)
                        .child("Keep mine")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                                this.resolve_conflict(true, window, cx)
                            }),
                        ),
                )
                .child(
                    div()
                        .id("take-theirs")
                        .px_2()
                        .rounded_sm()
                        .bg(theme.secondary)
                        .child("Take theirs")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                                this.resolve_conflict(false, window, cx)
                            }),
                        ),
                )
            })
            .child(div().flex_1())
            .children(self.status.clone())
            .child(format!("{} notes, {watch}", self.notes.len()))
    }

    fn render_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let rows = self.picks.iter().enumerate().map(|(i, (label, _))| {
            div()
                .id(("pick", i))
                .px_3()
                .py_1()
                .text_sm()
                .rounded_sm()
                .when(i == self.selected, |d| d.bg(theme.accent))
                .child(label.clone())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &gpui::MouseDownEvent, window, cx| {
                        let new_tab = e.modifiers.control || e.modifiers.platform;
                        this.choose(i, new_tab, window, cx);
                    }),
                )
        });
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(80.))
            .child(
                div()
                    .id("overlay")
                    .w(px(640.))
                    .max_h(px(480.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_lg()
                    .shadow_lg()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .child(Input::new(&self.overlay_input))
                    .child(div().id("picks").flex().flex_col().overflow_y_scroll().children(rows)),
            )
    }
}

impl Render for Shell {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panes: Vec<_> = (0..self.workspace.panes.len())
            .map(|i| self.render_pane(i, cx).into_any_element())
            .collect();
        let theme = cx.theme();
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .capture_key_down(cx.listener(Self::on_key))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(self.sidebar, |d| d.child(self.render_sidebar(cx)))
                    .children(panes),
            )
            .child(self.render_status(cx))
            .when(self.overlay.is_some(), |d| d.child(self.render_overlay(cx)))
    }
}
