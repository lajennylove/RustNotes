//! The main window: file explorer, search pane, panes with tabs, editors,
//! quick switcher, command palette and status bar.

mod about;
mod attach;
mod banner;
mod bases;
mod bookmarks;
mod calendar;
mod canvas;
mod csvview;
mod drag;
#[cfg(test)]
mod e2e;
mod export;
mod extensions;
mod files;
mod graphview;
mod import;
mod live_preview;
mod math;
mod media;
mod menu;
mod mermaid;
mod nav;
mod panes;
mod periodic;
mod plugin_manager;
mod plugins;
mod props;
mod reading;
mod recovery;
mod search;
mod shortcuts;
mod slash;
mod stack;
mod styling;
pub mod theme;

/// App-wide key bindings of the shell's views. Call once at startup.
pub fn init(cx: &mut gpui::App) {
    csvview::init(cx);
}
mod theme_editor;
mod toolbar;
pub mod updates;

use app_core::commands::{self, COMMANDS};
use app_core::document::{DiskReaction, DiskState, Document, SaveOutcome};
use app_core::fuzzy;
use app_core::hotkeys::{KeyPress, Keymap};
use app_core::tree::{FileTree, Row};
use app_core::workspace::Workspace;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, KeyDownEvent, MouseButton, SharedString,
    Subscription, Task, UniformListScrollHandle, Window, div, prelude::*, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Editor, EditorState, Input, InputEvent, InputState, Position};
use std::collections::{HashMap, HashSet};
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
    /// The reading view, made when the note is first shown in it.
    reading: Option<reading::ReadingCache>,
    /// A note offset the reading view should scroll to, and since when.
    reveal: Option<(usize, Instant)>,
    /// The properties panel of the reading view.
    props: Option<props::PropsPanel>,
    /// The editor's styling of Obsidian syntax ([`styling`]).
    decorations: gpui_component::input::TextDecorationCollection,
    /// `==highlight==` fills ([`styling`]).
    fills: gpui_component::input::RangeDecorationCollection,
    /// The text or vault changed since it was styled.
    restyle: bool,
    styled_generation: u64,
    /// Live Preview tokens for this editor ([`live`]).
    live: live_preview::Live,
    /// An autosave is being written on the background executor.
    saving: bool,
    _subscription: Subscription,
    _live_observer: Subscription,
}

#[derive(Debug, Clone, PartialEq)]
enum Overlay {
    Switcher,
    Palette,
    /// Pick a template to insert at the cursor.
    Template,
    /// Pick a theme.
    Theme,
    /// Type a new path for a note (moves it when the folder part changes).
    Rename {
        from: String,
    },
    /// Pick a destination folder.
    MoveTo {
        from: String,
    },
    NewFolder {
        parent: String,
    },
    ConfirmDelete {
        path: String,
    },
    /// Type a new path for a folder (moves it when the parent part changes).
    RenameFolder {
        from: String,
    },
    ConfirmDeleteFolder {
        path: String,
    },
    /// Snapshots of a note to restore.
    Recovery {
        path: String,
    },
    /// Commands for a `/` typed at byte `at` of note `path`.
    Slash {
        path: String,
        at: usize,
    },
    /// Text for a new card at `at` (canvas coordinates), or for card `id`.
    CanvasText {
        path: String,
        id: Option<String>,
        at: (f64, f64),
    },
    /// A file to put on a canvas at `at`.
    CanvasFile {
        path: String,
        at: (f64, f64),
    },
    /// File-explorer context menu at a window position.
    Menu {
        x: f32,
        y: f32,
    },
    /// A crash report from an earlier run: send it or not.
    CrashReport {
        path: std::path::PathBuf,
    },
    /// A newer version is available or downloaded.
    Update,
}

impl Overlay {
    fn has_input(&self) -> bool {
        !matches!(
            self,
            Overlay::Menu { .. }
                | Overlay::ConfirmDelete { .. }
                | Overlay::ConfirmDeleteFolder { .. }
                | Overlay::CrashReport { .. }
                | Overlay::Update
        )
    }

    /// Prompts submit what was typed rather than a pick.
    fn submits_text(&self) -> bool {
        matches!(
            self,
            Overlay::Rename { .. }
                | Overlay::NewFolder { .. }
                | Overlay::RenameFolder { .. }
                | Overlay::CanvasText { .. }
        )
    }
}

#[derive(Debug, Clone)]
enum Pick {
    Open(String),
    InsertTemplate(String),
    /// A theme by name; `None` follows the system.
    Theme(Option<String>),
    OpenNewTab(String),
    /// Copies a vault path, or the full path on disk when `full`.
    CopyPath {
        path: String,
        full: bool,
    },
    /// Shows a file or folder in the system's file manager.
    Reveal(String),
    Create(String),
    Command(&'static str),
    NewNoteIn(String),
    MoveTo {
        from: String,
        to: String,
    },
    Delete(String),
    DeleteFolder(String),
    Restore {
        path: String,
        ms: i64,
    },
    /// Runs a command picked after typing `/`, removing the `/` first.
    Slash {
        path: String,
        at: usize,
        id: &'static str,
    },
    CanvasEditText {
        path: String,
        id: String,
        text: String,
    },
    CanvasDelete {
        path: String,
        id: String,
    },
    CanvasAddFile {
        path: String,
        file: String,
        at: (f64, f64),
    },
    Plugin {
        plugin: String,
        command: String,
    },
    /// Opens another overlay (a prompt or picker).
    Ask(Overlay),
    Cancel,
    SendCrash(std::path::PathBuf),
    ShowCrash(std::path::PathBuf),
    DismissCrashes,
    NeverAskCrashes,
    Update(updates::UpdateAction),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Files,
    Search,
    Bookmarks,
}

pub struct Shell {
    vault: Arc<vault::Vault>,
    live: Arc<live::LiveVault>,
    /// Embedded MCP server: journaled move/delete with link updates. `None`
    /// when the folder has no `.obsidian` (file actions are then off).
    server: Option<Arc<mcp::Server>>,
    /// A move, rename or delete is running on the background executor
    /// (`Shell::tool_in_background`); autosaves wait for it.
    file_action: bool,
    tree: FileTree,
    rows: Vec<Row>,
    expanded: HashSet<String>,
    seen_generation: u64,
    /// Open notes' sizes and times are being read on the background executor.
    checking_disk: bool,
    tree_scroll: UniformListScrollHandle,
    side: Side,
    bookmarks: bookmarks::BookmarkFile,
    /// Open `.canvas` files, by path.
    canvases: HashMap<String, canvas::CanvasDoc>,
    /// `.csv`/`.tsv` tables (`csvview.rs`) and the cell being edited.
    csvs: HashMap<String, csvview::CsvDoc>,
    csv_edit: Option<csvview::CsvEdit>,
    /// Open `.base` files, by path, and the vault data they share.
    bases: HashMap<String, bases::BaseDoc>,
    base_data: bases::SharedData,
    base_data_task: Option<((u64, bool), Task<()>)>,
    /// What the last reading render needed from `base_data`.
    base_wanted: std::cell::Cell<bases::Wanted>,
    search_input: Entity<InputState>,
    search: search::SearchState,
    search_task: Option<Task<()>>,
    tree_task: Option<Task<()>>,
    /// Focus for the window itself, so keys reach the shell when no editor
    /// or text field has focus (menus, confirmations, empty tabs).
    focus: FocusHandle,
    /// Where the window layout is kept (outside the vault), if anywhere.
    session_file: Option<std::path::PathBuf>,
    /// Snapshots of notes (file recovery), outside the vault.
    recovery: Option<app_core::recovery::Recovery>,
    saved_session: String,
    workspace: Workspace,
    docs: HashMap<String, OpenDoc>,
    /// See [`Shell::link_table`].
    link_table: std::cell::RefCell<Option<(u64, std::sync::Arc<resolve::LinkTable>)>>,
    keymap: Keymap,
    overlay: Option<Overlay>,
    overlay_input: Entity<InputState>,
    picks: Vec<(SharedString, Pick)>,
    selected: usize,
    status: Option<SharedString>,
    sidebar: bool,
    right: panes::RightSidebar,
    graphs: graphview::Graphs,
    /// Editors show Source mode instead of Live Preview.
    source_mode: bool,
    /// The reading view shows properties (app-wide `readingProperties`).
    show_properties: bool,
    /// Scroll state of stacked panes, by pane index.
    stacks: HashMap<usize, stack::Stack>,
    shortcuts: Option<shortcuts::Shortcuts>,
    /// WebAssembly plugins from the plugins folder.
    /// Images plugins show above notes, by note path.
    header_cache: plugins::HeaderCache,
    /// Note banners by note path, and how far each is folded.
    banner_cache: banner::BannerCache,
    banner_folds: HashMap<String, banner::Fold>,
    theme_preview: theme::Preview,
    notes: Arc<[live::FileRef]>,
    _subscriptions: Vec<Subscription>,
}

/// A file's size and modification time, as [`stamp`] reads them.
type Stamp = Option<(u64, Option<SystemTime>)>;

fn stamp(vault: &vault::Vault, path: &str) -> Stamp {
    let meta = std::fs::metadata(vault.resolve(path).ok()?).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

fn key_press(event: &KeyDownEvent) -> KeyPress {
    let k = &event.keystroke;
    let key = match k.key.as_str() {
        "left" => "arrowleft",
        "right" => "arrowright",
        "space" => " ",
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

/// Everything a vault window needs from the file system before it can show
/// the vault, read off the UI thread (`Prepared::load`): on a network share
/// that is asleep or reconnecting the first touch can take many seconds, and
/// the window shows a loading screen meanwhile (`loading.rs`).
pub struct Prepared {
    vault: vault::Vault,
    source_mode: bool,
    hotkeys: Option<String>,
    session_file: Option<std::path::PathBuf>,
    session: Option<app_core::session::Session>,
    recovery: Option<app_core::recovery::Recovery>,
    server: Option<Arc<mcp::Server>>,
    live: Arc<live::LiveVault>,
    warning: Option<String>,
}

impl Prepared {
    /// Opens the vault at `path` (absolute). Blocks: run it in the background.
    pub fn load(path: &std::path::Path) -> Result<Prepared, String> {
        if !path.is_dir() {
            return Err(format!(
                "{} is not a folder (moved, deleted or offline?).",
                path.display()
            ));
        }
        let vault =
            vault::Vault::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
        let source_mode = app_core::appsettings::AppSettings::load(vault.root()).source_mode;
        let hotkeys = std::fs::read_to_string(vault.root().join(".obsidian/hotkeys.json")).ok();
        let mut warning = None;

        // Share the server's watcher; finish any write an earlier crash left
        // half done before showing files.
        let root = std::fs::canonicalize(vault.root()).unwrap_or_else(|_| vault.root().into());
        let session_file = app_core::session::default_state_dir()
            .map(|dir| app_core::session::session_file(&dir, &root));
        let session = session_file.as_ref().and_then(|file| {
            let text = std::fs::read_to_string(file).ok()?;
            let exists = |p: &str| vault.resolve(p).map(|p| p.is_file()).unwrap_or(false);
            app_core::session::Session::from_json(&text, exists)
        });
        let recovery = recovery::open(&root);
        // List in the background: on a network share that can take seconds,
        // and the window should not wait for it.
        let options = live::Options {
            background_scan: true,
            ..live::Options::default()
        };
        let (server, live) = match mcp::Server::with_options(
            vec![(files::VAULT_ID.into(), root)],
            options.clone(),
        ) {
            Ok(server) => {
                // In the background: waiting for another writer's lock (a
                // network share, iCloud) must not hold the window. Writes wait.
                server.recover_in_background();
                let live = server.live(files::VAULT_ID).expect("configured vault");
                (Some(Arc::new(server)), live)
            }
            Err(e) => {
                warning = Some(format!("File actions are off: {e}"));
                let live = live::LiveVault::open(vault.root(), options)
                    .map_err(|e| format!("Cannot list {}: {e}", path.display()))?;
                (None, Arc::new(live))
            }
        };
        Ok(Prepared {
            vault,
            source_mode,
            hotkeys,
            session_file,
            session,
            recovery,
            server,
            live,
            warning,
        })
    }
}

impl Shell {
    pub fn new(prepared: Prepared, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Prepared {
            vault,
            source_mode,
            hotkeys,
            session_file,
            session,
            recovery,
            server,
            live,
            mut warning,
        } = prepared;
        media::set_root(window, vault.root());
        let vault = Arc::new(vault);
        let (keymap, keymap_warning) = Keymap::new(hotkeys.as_deref(), cfg!(target_os = "macos"));
        let plugin_warning = plugins::ensure_loaded(cx);
        warning = warning.or(keymap_warning).or(plugin_warning);

        let overlay_input = cx.new(|cx| InputState::new(window, cx));
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search in all files…"));
        let subscriptions = vec![
            cx.subscribe_in(&overlay_input, window, Self::on_overlay_input),
            cx.subscribe_in(&search_input, window, Self::on_search_input),
            // Unsaved edits must survive quitting within the autosave delay.
            cx.on_app_quit(|this: &mut Self, _cx| {
                this.save_everything();
                // File actions release the vault's write lock on a thread;
                // leave none behind for obsidian-mcp to wait out.
                mcp::txn::wait_for_unlocks();
                async {}
            }),
        ];
        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_window, cx| {
            let _ = weak.update(cx, |this, _cx| this.save_everything());
            true
        });

        // Background tick: autosave and outside-change checks.
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if this
                    .update_in(cx, |s, window, cx| s.tick(window, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let notes: Arc<[live::FileRef]> = Arc::from(Vec::new());
        let mut shell = Shell {
            vault,
            live,
            server,
            file_action: false,
            tree: FileTree::build([], []),
            rows: Vec::new(),
            expanded: HashSet::new(),
            seen_generation: 0,
            checking_disk: false,
            tree_scroll: UniformListScrollHandle::new(),
            side: Side::Files,
            bookmarks: Default::default(),
            canvases: HashMap::new(),
            csvs: HashMap::new(),
            csv_edit: None,
            bases: HashMap::new(),
            base_data: None,
            base_data_task: None,
            base_wanted: Default::default(),
            search_input,
            search: Default::default(),
            search_task: None,
            tree_task: None,
            focus: cx.focus_handle(),
            session_file,
            recovery,
            saved_session: String::new(),
            workspace: Workspace::default(),
            docs: HashMap::new(),
            link_table: Default::default(),
            keymap,
            overlay: None,
            overlay_input,
            picks: Vec::new(),
            selected: 0,
            status: warning.map(Into::into),
            sidebar: true,
            right: Default::default(),
            graphs: Default::default(),
            source_mode,
            show_properties: crate::windows::known().show_properties(),
            stacks: HashMap::new(),
            shortcuts: None,
            header_cache: Default::default(),
            banner_cache: Default::default(),
            banner_folds: HashMap::new(),
            theme_preview: Default::default(),
            notes,
            _subscriptions: subscriptions,
        };
        if shell.live.is_ready() {
            shell.rebuild_tree();
        } else {
            shell.rebuild_tree_in_background(cx);
        }
        shell.load_vault_themes(cx);
        shell.restore_session(session, window, cx);
        shell.focus.focus(window, cx);
        shell.focus_active_editor(window, cx);
        cx.defer_in(window, |this, window, cx| {
            this.ask_about_crashes(window, cx)
        });
        shell
    }

    // -- Documents ---------------------------------------------------------

    fn ensure_doc(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.docs.contains_key(path) {
            return true;
        }
        if canvas::is_canvas(path) {
            return self.ensure_canvas(path);
        }
        if bases::is_base(path) {
            return self.ensure_base(path);
        }
        if csvview::is_csv(path) {
            return self.ensure_csv(path);
        }
        let doc = match Document::open(&self.vault, path) {
            Ok(d) => d,
            Err(e) => {
                self.status = Some(format!("Cannot open {path}: {e}").into());
                return false;
            }
        };
        let text = doc.text().to_string();
        // The text as found, so edits made here can be taken back later.
        self.snapshot(path, &text, 0);
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("markdown")
                .soft_wrap(true);
            state.set_value(text, window, cx);
            state
        });
        let shell = cx.entity().downgrade();
        let (decorations, fills) = editor.update(cx, |e, cx| {
            e.lsp_mut().hover_provider = Some(std::rc::Rc::new(styling::LinkHover {
                shell,
                editor: cx.entity().downgrade(),
            }));
            // Providers set after the text take effect only after a refresh.
            e.refresh(cx);
            (
                e.create_decorations_collection(Vec::new(), cx),
                e.create_range_decorations_collection(Vec::new(), cx),
            )
        });
        let subscription = cx.subscribe_in(
            &editor,
            window,
            move |this: &mut Self, editor, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = editor.read(cx).value().to_string();
                    // Looked up by editor, so renames need no bookkeeping here.
                    if let Some(open) = this.docs.values_mut().find(|o| &o.editor == editor) {
                        let slash = slash::typed_at(open.doc.text(), &value);
                        open.doc.set_text(value);
                        open.last_edit = Some(Instant::now());
                        open.restyle = true;
                        let path = open.doc.path().to_string();
                        if let Some(at) = slash {
                            this.slash_typed(path, at, window, cx);
                        }
                        cx.notify();
                    }
                }
            },
        );
        // Live Preview follows every change of text or cursor.
        let mut live = live_preview::Live::default();
        self.install_live(&editor, &mut live, cx);
        let live_observer = cx.observe(&editor, |this: &mut Self, editor, cx| {
            this.update_live(&editor, cx);
        });
        self.docs.insert(
            path.to_string(),
            OpenDoc {
                stamp: stamp(&self.vault, path),
                doc,
                editor: editor.clone(),
                last_edit: None,
                reading: None,
                reveal: None,
                props: None,
                decorations,
                fills,
                restyle: true,
                styled_generation: 0,
                live,
                saving: false,
                _subscription: subscription,
                _live_observer: live_observer,
            },
        );
        self.update_live(&editor, cx);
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
        self.ensure_shown_docs(window, cx);
        // In the reading view the (hidden) editor must not take keystrokes.
        let reading = self
            .workspace
            .pane()
            .active_tab()
            .is_some_and(|t| t.reading);
        match self.workspace.active_path().and_then(|p| self.docs.get(p)) {
            Some(open) if !reading => open.editor.update(cx, |e, cx| e.focus(window, cx)),
            _ => self.focus.focus(window, cx),
        }
    }

    /// Loads the note of every tab on screen (all of a stacked pane's).
    pub(super) fn ensure_shown_docs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown: Vec<String> = self
            .workspace
            .shown_tabs()
            .into_iter()
            .filter_map(|(p, t)| self.workspace.panes[p].tabs[t].path.clone())
            .collect();
        for path in shown {
            self.ensure_doc(&path, window, cx);
        }
    }

    /// Saves and forgets documents no tab shows any more.
    fn release_unused_docs(&mut self) {
        self.release_unused_canvases();
        self.release_unused_csvs();
        self.release_unused_bases();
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
                let text = open.doc.text().to_string();
                self.live.refresh_paths(&[path]);
                self.snapshot(path, &text, app_core::recovery::INTERVAL_MS);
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
        for path in &paths {
            self.save_in_background(path, false, cx);
        }
        // File times are read off the UI thread: on a network share each
        // look can take a tenth of a second or more.
        if !self.checking_disk {
            self.checking_disk = true;
            let vault = self.vault.clone();
            // Obsidian may change bookmarks.json while both are open.
            let marks = self.side == Side::Bookmarks && self.sidebar;
            // Shown tables, canvases and bases are checked the same way.
            let others: Vec<String> = self
                .workspace
                .open_paths()
                .into_iter()
                .filter(|p| {
                    self.csvs.contains_key(*p)
                        || self.canvases.contains_key(*p)
                        || self.bases.contains_key(*p)
                })
                .map(str::to_string)
                .collect();
            let task = cx.background_spawn(async move {
                let look = |p: String| {
                    let s = stamp(&vault, &p);
                    (p, s)
                };
                let stamps = paths.into_iter().map(look).collect::<Vec<_>>();
                let others = others.into_iter().map(look).collect::<HashMap<_, _>>();
                let marks = marks.then(|| bookmarks::bookmarks_stamp(&vault));
                (stamps, others, marks)
            });
            cx.spawn_in(window, async move |this, cx| {
                let (stamps, others, marks) = task.await;
                let _ = this.update_in(cx, |s, window, cx| {
                    s.checking_disk = false;
                    let mut changed = s.check_canvases(&others);
                    changed |= s.check_csvs(&others);
                    changed |= s.check_bases(&others);
                    if let Some(stamp) = marks {
                        changed |= s.refresh_bookmarks_at(stamp);
                    }
                    for (path, now) in stamps {
                        if s.docs.get(&path).is_some_and(|o| !o.saving) {
                            changed |= s.react_to_disk(&path, now, window, cx);
                        }
                    }
                    if changed {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        if self.live.generation() != self.seen_generation {
            self.rebuild_tree_in_background(cx);
        }
        self.save_session();
    }

    /// Saves `path` on the background executor: autosave once typing has
    /// stopped, or at once when `now` (Save). The UI thread never waits on
    /// the disk, which on a network share can stall for minutes. A Save
    /// while a save is running makes the next tick save again.
    fn save_in_background(&mut self, path: &str, now: bool, cx: &mut Context<Self>) {
        let file_action = self.file_action;
        let Some(open) = self.docs.get_mut(path) else {
            return;
        };
        // While a file action runs, a note may be moving: save it after.
        if open.saving || file_action {
            if now && open.doc.is_dirty() {
                open.last_edit = Instant::now().checked_sub(AUTOSAVE_AFTER);
            }
            return;
        }
        let due = open
            .last_edit
            .is_some_and(|t| t.elapsed() >= AUTOSAVE_AFTER);
        if !(due || now && open.doc.is_dirty()) {
            return;
        }
        open.saving = true;
        open.last_edit = None;
        let mut copy = open.doc.clone();
        let (vault, live, rel) = (self.vault.clone(), self.live.clone(), path.to_string());
        let task = cx.background_spawn(async move {
            let outcome = copy.save(&vault);
            let now = stamp(&vault, &rel);
            if matches!(outcome, Ok(SaveOutcome::Saved)) {
                live.refresh_paths(&[&rel]);
            }
            (copy, outcome, now)
        });
        let path = path.to_string();
        cx.spawn(async move |this, cx| {
            let (copy, outcome, now) = task.await;
            let _ = this.update(cx, |s, cx| {
                let Some(open) = s.docs.get_mut(&path) else {
                    return;
                };
                open.saving = false;
                open.doc.adopt_save(&copy);
                match outcome {
                    Ok(SaveOutcome::Saved) => {
                        open.stamp = now;
                        s.snapshot(&path, copy.text(), app_core::recovery::INTERVAL_MS);
                    }
                    Ok(SaveOutcome::Unchanged) => {}
                    Ok(SaveOutcome::Conflict) => {
                        s.status = Some(
                            format!(
                                "{path} changed outside RustNotes. Choose which version to keep."
                            )
                            .into(),
                        );
                    }
                    Err(e) => {
                        // Tried again by a later tick.
                        open.last_edit = Some(Instant::now());
                        s.status = Some(format!("Cannot save {path}: {e}").into());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves `path` if it has unsaved edits, then reacts to changes on disk.
    /// Blocks: for moves and the like, not for every tick.
    fn check_disk(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut changed = false;
        if self
            .docs
            .get(path)
            .is_some_and(|o| o.last_edit.is_some() && !o.saving)
        {
            self.save(path);
            changed = true;
        }
        let now = stamp(&self.vault, path);
        changed | self.react_to_disk(path, now, window, cx)
    }

    /// Reacts to `path`'s file size and time `now`: a clean note reloads, an
    /// edited one reports the conflict. True if anything changed.
    fn react_to_disk(
        &mut self,
        path: &str,
        now: Option<(u64, Option<SystemTime>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut changed = false;
        let path = path.to_string();
        let Some(open) = self.docs.get_mut(&path) else {
            return false;
        };
        if now == open.stamp {
            return changed;
        }
        open.stamp = now;
        match open.doc.disk_changed(&self.vault) {
            Ok(DiskReaction::Reloaded) => {
                open.restyle = true;
                let text = open.doc.text().to_string();
                open.editor.update(cx, |e, cx| {
                    let old = e.value().to_string();
                    let at = app_core::links::shift_offset(&old, &text, e.cursor());
                    let (line, col) = app_core::links::line_col(&text, at);
                    e.set_value(text, window, cx);
                    e.set_cursor_position(Position::new(line, col), window, cx);
                });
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
        changed
    }

    /// After a move the note's bytes may differ (its links were rebased):
    /// forget the stamp and check now, so the editor shows what is on disk.
    pub(crate) fn recheck(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.docs.get_mut(path) {
            open.stamp = None;
        }
        self.check_disk(path, window, cx);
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
            open.restyle = true;
            let text = open.doc.text().to_string();
            open.editor
                .update(cx, |e, cx| e.set_value(text, window, cx));
            open.stamp = stamp(&self.vault, &path);
            self.status = None;
        }
        cx.notify();
    }

    /// Where new notes go: "Default location for new notes" in
    /// `.obsidian/app.json` (the vault root unless set).
    fn new_note_folder(&self) -> String {
        let folder = app_core::appsettings::AppSettings::load(self.vault.root())
            .new_note_folder(self.workspace.active_path());
        let exists = folder.is_empty() || self.vault.resolve(&folder).is_ok_and(|p| p.is_dir());
        if exists { folder } else { String::new() }
    }

    fn create_note(
        &mut self,
        folder: &str,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create_file(folder, name, "md", b"", window, cx);
    }

    /// Creates `folder/name.ext` (numbered if taken) and opens it.
    fn create_file(
        &mut self,
        folder: &str,
        name: &str,
        ext: &str,
        content: &[u8],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let suffix = format!(".{ext}");
        let name = name.trim().trim_end_matches(suffix.as_str());
        let name = if name.is_empty() { "Untitled" } else { name };
        let base = if folder.is_empty() {
            name.to_string()
        } else {
            format!("{folder}/{name}")
        };
        let mut path = format!("{base}{suffix}");
        let mut n = 1;
        while self
            .vault
            .resolve(&path)
            .map(|p| p.exists())
            .unwrap_or(true)
        {
            path = format!("{base} {n}{suffix}");
            n += 1;
            if n > 10_000 {
                return;
            }
        }
        match self.vault.create(&path, content) {
            Ok(_) => {
                self.live.refresh_paths(&[path.as_str()]);
                self.rebuild_tree();
                self.reveal(&path);
                self.open(&path, false, window, cx);
            }
            Err(e) => self.status = Some(format!("Cannot create {path}: {e}").into()),
        }
    }

    // -- Commands ----------------------------------------------------------

    fn close_tab(&mut self, pane: usize, tab: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.close_tab(pane, tab);
        self.release_unused_docs();
        self.focus_active_editor(window, cx);
        cx.notify();
    }

    fn run_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.format_command(id, window, cx) {
            return;
        }
        match id {
            "switcher:open" => self.show_overlay(Overlay::Switcher, window, cx),
            "command-palette:open" => self.show_overlay(Overlay::Palette, window, cx),
            "editor:save-file" => {
                if let Some(p) = self.workspace.active_path().map(str::to_string) {
                    self.save_in_background(&p, true, cx);
                }
            }
            "file-explorer:new-file" => {
                let folder = self.new_note_folder();
                self.create_note(&folder, "Untitled", window, cx)
            }
            "bases:new-file" => {
                // Next to the active file, as Obsidian does.
                let folder = self
                    .workspace
                    .active_path()
                    .map(|p| files::parent(p).to_string())
                    .unwrap_or_default();
                self.create_file(
                    &folder,
                    "Untitled",
                    "base",
                    ::bases::NEW_BASE.as_bytes(),
                    window,
                    cx,
                )
            }
            "bases:insert" => {
                self.insert_text(format!("```base\n{}```\n", ::bases::NEW_BASE), window, cx)
            }
            "file-explorer:new-folder" => self.show_overlay(
                Overlay::NewFolder {
                    parent: String::new(),
                },
                window,
                cx,
            ),
            "workspace:edit-file-title" | "file-explorer:move-file" | "app:delete-file" => {
                match self.workspace.active_path().map(str::to_string) {
                    Some(from) => {
                        let kind = match id {
                            "workspace:edit-file-title" => Overlay::Rename { from },
                            "file-explorer:move-file" => Overlay::MoveTo { from },
                            _ => Overlay::ConfirmDelete { path: from },
                        };
                        self.show_overlay(kind, window, cx);
                    }
                    None => self.status = Some("No file is open.".into()),
                }
            }
            "file-explorer:reveal-active-file" => {
                if let Some(p) = self.workspace.active_path().map(str::to_string) {
                    self.reveal(&p);
                }
            }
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
            "workspace:undo-close-pane" => {
                if self.workspace.reopen_closed_tab() {
                    self.focus_active_editor(window, cx);
                } else {
                    self.status = Some("No closed tab to reopen.".into());
                }
            }
            "workspace:goto-last-tab" => {
                self.workspace.goto_last_tab();
                self.focus_active_editor(window, cx);
            }
            id if id.starts_with("workspace:goto-tab-") => {
                if let Some(n) = id["workspace:goto-tab-".len()..]
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n >= 1)
                {
                    self.workspace.goto_tab(n - 1);
                    self.focus_active_editor(window, cx);
                }
            }
            "workspace:close-window" => {
                // `remove_window` skips `on_window_should_close`: save first.
                self.save_everything();
                window.remove_window();
                return;
            }
            "window:zoom-in" | "window:zoom-out" | "window:reset-zoom" => self.zoom_command(id, cx),
            "rustnotes:quit" => {
                crate::appmenu::quit(cx);
                return;
            }
            "workspace:toggle-pin" => self.workspace.toggle_pin(),
            "editor:toggle-source" => self.toggle_source_mode(cx),
            "workspace:toggle-stacked-tabs" => {
                self.workspace.toggle_stacked();
                self.focus_active_editor(window, cx);
            }
            "markdown:add-metadata-property" => self.open_add_property(window, cx),
            "markdown:toggle-preview" => {
                self.workspace.toggle_reading();
                self.focus_active_editor(window, cx);
            }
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
            "app:toggle-right-sidebar" => self.right.shown = !self.right.shown,
            "graph:open" => self.open_graph(cx),
            "graph:open-local" => self.open_local_graph(cx),
            "outline:open" => self.show_pane(panes::Pane::Outline, cx),
            "tag-pane:open" => self.show_pane(panes::Pane::Tags, cx),
            "calendar:open" => self.show_pane(panes::Pane::Calendar, cx),
            "zk-prefixer" => self.create_unique(window, cx),
            "file-recovery:open" => self.open_recovery(window, cx),
            "backlink:open" => self.show_pane(panes::Pane::Backlinks, cx),
            "outgoing-links:open" => self.show_pane(panes::Pane::Links, cx),
            "bookmarks:open"
            | "bookmarks:bookmark-current-view"
            | "bookmarks:unbookmark-current-view"
            | "bookmarks:bookmark-current-search" => self.bookmark_command(id, window, cx),
            "daily-notes" => self.open_daily(None, window, cx),
            "daily-notes:goto-prev" => self.open_daily(Some(false), window, cx),
            "daily-notes:goto-next" => self.open_daily(Some(true), window, cx),
            "insert-template" => self.open_template_picker(window, cx),
            "theme:switch" => self.open_theme_picker(window, cx),
            "app:open-vault" => crate::windows::open_manager(None, cx),
            "app:open-settings" => self.open_shortcuts(window, cx),
            "rustnotes:open-plugins-folder" => self.open_plugins_folder(cx),
            "rustnotes:open-theme-settings" => {
                self.open_settings(shortcuts::Page::Themes, window, cx)
            }
            "rustnotes:toggle-properties" => self.toggle_properties(cx),
            "rustnotes:about" => self.open_settings(shortcuts::Page::About, window, cx),
            "rustnotes:import-notion" => self.import_notion(window, cx),
            "workspace:export-pdf" => self.export_note(true, window, cx),
            "rustnotes:export-html" => self.export_note(false, window, cx),
            "rustnotes:open-extensions" => {
                self.open_settings(shortcuts::Page::Extensions, window, cx)
            }
            "rustnotes:open-plugin-settings" => {
                self.open_settings(shortcuts::Page::Plugins, window, cx)
            }
            "rustnotes:check-for-updates" => self.check_for_updates(cx),
            "rustnotes:toggle-update-checks" => {
                let on = crate::windows::known().updates_enabled();
                self.set_update_checks(!on, cx)
            }
            "rustnotes:open-crash-reports" => self.open_crash_reports(cx),
            "insert-current-date" => self.insert_now(false, window, cx),
            "insert-current-time" => self.insert_now(true, window, cx),
            "global-search:open" => self.open_search(window, cx),
            "editor:follow-link" => self.follow_link(false, window, cx),
            "editor:open-link-in-new-leaf" => self.follow_link(true, window, cx),
            _ => {}
        }
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let press = key_press(event);
        if self.shortcuts.is_some() {
            if self.shortcuts_key(&press, window, cx) {
                cx.stop_propagation();
            }
            // No commands while hotkeys are being edited.
            return;
        }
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
                    self.preview_selected_theme(cx);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "arrowup" if plain => {
                    self.selected = self.selected.saturating_sub(1);
                    self.preview_selected_theme(cx);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                "enter" if self.overlay.as_ref().is_some_and(Overlay::submits_text) => {
                    self.submit_prompt(window, cx);
                    cx.stop_propagation();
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
        let (placeholder, value) = match &kind {
            Overlay::Switcher => ("Find or create a note…", String::new()),
            Overlay::Palette => ("Select a command…", String::new()),
            Overlay::Template => ("Find a template…", String::new()),
            Overlay::Theme => ("Choose a theme…", String::new()),
            Overlay::Recovery { .. } => ("Snapshots, newest first…", String::new()),
            Overlay::Slash { .. } => ("Run a command…", String::new()),
            Overlay::CanvasText { id: None, .. } => ("Text for the new card", String::new()),
            Overlay::CanvasText { .. } => ("Card text", String::new()),
            Overlay::CanvasFile { .. } => ("Find a note or file to add…", String::new()),
            Overlay::Rename { from } => (
                "New name (include folders to move it)",
                // Notes hide `.md`; other files show their extension.
                from.strip_suffix(".md").unwrap_or(from).to_string(),
            ),
            Overlay::MoveTo { .. } => ("Type a folder…", String::new()),
            Overlay::RenameFolder { from } => ("New folder path", from.clone()),
            Overlay::NewFolder { .. } => ("Folder name", String::new()),
            Overlay::ConfirmDelete { .. }
            | Overlay::ConfirmDeleteFolder { .. }
            | Overlay::CrashReport { .. }
            | Overlay::Update
            | Overlay::Menu { .. } => ("", String::new()),
        };
        let has_input = kind.has_input();
        self.overlay = Some(kind);
        self.overlay_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx);
            input.set_value(value, window, cx);
            if has_input {
                input.focus(window, cx);
            }
        });
        if !has_input {
            self.focus.focus(window, cx);
        }
        self.refresh_picks(cx);
    }

    /// Enter in a text prompt (rename, new folder).
    fn submit_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.overlay_input.read(cx).value().to_string();
        match self.overlay.take() {
            Some(Overlay::Rename { from }) => self.move_file(&from, &text, window, cx),
            Some(Overlay::RenameFolder { from }) => self.move_folder(&from, &text, window, cx),
            Some(Overlay::NewFolder { parent }) => {
                self.new_folder(&parent, &text, cx);
                self.focus_active_editor(window, cx);
            }
            Some(Overlay::CanvasText { path, id, at }) => {
                self.submit_card_text(&path, id, at, &text, cx);
            }
            other => self.overlay = other,
        }
        cx.notify();
    }

    fn hide_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay = None;
        // Closing the theme picker without a choice goes back to the saved
        // theme.
        self.end_theme_preview(cx);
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
        self.picks = match &self.overlay {
            None
            | Some(
                Overlay::Rename { .. }
                | Overlay::NewFolder { .. }
                | Overlay::RenameFolder { .. }
                | Overlay::CanvasText { .. },
            ) => Vec::new(),
            Some(Overlay::CanvasFile { path, at }) => self.canvas_file_picks(path, *at, &query),
            // The menu's entries are set when it opens.
            Some(Overlay::Menu { .. }) => self.picks.clone(),
            Some(Overlay::MoveTo { from }) => self.folder_picks(from, &query),
            Some(Overlay::Template) => self.template_picks(&query),
            Some(Overlay::Theme) => {
                let picks = self.theme_picks(&query, cx);
                // Start on the current theme, so opening previews nothing.
                if query.trim().is_empty() {
                    let current = theme::saved_theme();
                    self.selected = picks
                        .iter()
                        .position(|(_, p)| matches!(p, Pick::Theme(n) if *n == current))
                        .unwrap_or(0);
                }
                picks
            }
            Some(Overlay::Recovery { path }) => {
                let q = query.to_lowercase();
                self.recovery_picks(path)
                    .into_iter()
                    .filter(|(label, _)| label.to_lowercase().contains(&q))
                    .collect()
            }
            Some(Overlay::ConfirmDelete { path }) => vec![
                (
                    if files::is_note(path) {
                        format!("Move {path} to the trash").into()
                    } else {
                        format!("Delete {path} (rustnotes recovery can restore it)").into()
                    },
                    Pick::Delete(path.clone()),
                ),
                ("Cancel".into(), Pick::Cancel),
            ],
            Some(Overlay::CrashReport { path }) => self.crash_picks(path),
            Some(Overlay::Update) => self.update_picks(),
            Some(Overlay::ConfirmDeleteFolder { path }) => vec![
                (
                    format!("Move {path} and everything in it to the trash").into(),
                    Pick::DeleteFolder(path.clone()),
                ),
                ("Cancel".into(), Pick::Cancel),
            ],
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
                        .map(|(i, _)| {
                            (
                                paths[i].to_string().into(),
                                Pick::Open(paths[i].to_string()),
                            )
                        })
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
            Some(Overlay::Slash { path, at }) => {
                let (path, at) = (path.clone(), *at);
                self.command_picks(&query, |id| Pick::Slash {
                    path: path.clone(),
                    at,
                    id,
                })
            }
            Some(Overlay::Palette) => {
                let mut picks = self.plugin_picks(&query, cx);
                picks.extend(self.command_picks(&query, Pick::Command));
                picks
            }
        };
        self.preview_selected_theme(cx);
        cx.notify();
    }

    /// Commands ranked for `query`, each as `wrap(id)`.
    fn command_picks(
        &self,
        query: &str,
        wrap: impl Fn(&'static str) -> Pick,
    ) -> Vec<(SharedString, Pick)> {
        let names: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
        let order: Vec<usize> = if query.trim().is_empty() {
            (0..COMMANDS.len()).collect()
        } else {
            fuzzy::rank(query, &names, OVERLAY_RESULTS)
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
                (label.into(), wrap(c.id))
            })
            .collect()
    }

    fn choose(&mut self, index: usize, new_tab: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, pick)) = self.picks.get(index).cloned() else {
            return;
        };
        self.overlay = None;
        match pick {
            Pick::Open(p) => self.open(&p, new_tab, window, cx),
            Pick::InsertTemplate(t) => self.insert_template(&t, window, cx),
            Pick::Theme(name) => self.choose_theme(name, cx),
            Pick::Restore { path, ms } => self.restore_snapshot(&path, ms, window, cx),
            Pick::Slash { path, at, id } => self.run_slash(&path, at, id, window, cx),
            Pick::CanvasEditText { path, id, text } => {
                self.edit_card_text(&path, &id, &text, window, cx)
            }
            Pick::CanvasDelete { path, id } => self.delete_card(&path, &id, cx),
            Pick::CanvasAddFile { path, file, at } => self.add_file_card(&path, &file, at, cx),
            Pick::Plugin { plugin, command } => {
                self.focus_active_editor(window, cx);
                self.run_plugin(&plugin, &command, window, cx)
            }
            Pick::OpenNewTab(p) => self.open(&p, true, window, cx),
            Pick::CopyPath { path, full } => {
                let text = if full {
                    self.full_path(&path).display().to_string()
                } else {
                    path
                };
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.clone()));
                self.status = Some(format!("Copied {text}").into());
            }
            Pick::Reveal(path) => cx.reveal_path(&self.full_path(&path)),
            Pick::Create(name) => {
                let folder = self.new_note_folder();
                self.create_note(&folder, &name, window, cx)
            }
            Pick::NewNoteIn(folder) => self.create_note(&folder, "Untitled", window, cx),
            Pick::MoveTo { from, to } => self.move_file(&from, &to, window, cx),
            Pick::Delete(path) => self.delete_file(&path, window, cx),
            Pick::DeleteFolder(path) => self.delete_folder(&path, window, cx),
            Pick::Ask(kind) => self.show_overlay(kind, window, cx),
            Pick::Update(action) => {
                self.focus_active_editor(window, cx);
                self.run_update(action, cx)
            }
            p @ (Pick::SendCrash(_)
            | Pick::ShowCrash(_)
            | Pick::DismissCrashes
            | Pick::NeverAskCrashes) => {
                self.focus_active_editor(window, cx);
                self.run_crash_pick(p, cx)
            }
            Pick::Cancel => self.focus_active_editor(window, cx),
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

    /// Shows a left sidebar panel (from the ☰ menu).
    fn show_side(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar = true;
        match side {
            Side::Search => self.open_search(window, cx),
            Side::Bookmarks => self.run_command("bookmarks:open", window, cx),
            Side::Files => {
                self.side = Side::Files;
                cx.notify();
            }
        }
    }

    /// The window's title bar (the app draws it, see `windows::window_options`):
    /// the ☰ menu, the vault and the active note; drag it to move the window.
    fn render_title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let menu = self.render_app_menu(cx);
        let theme = cx.theme();
        let note = self.workspace.active_path().map(file_name);
        gpui_component::TitleBar::new().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(menu)
                .min_w_0()
                .overflow_hidden()
                .text_sm()
                .child(app_core::vaults::name(self.vault.root()))
                .when_some(note, |d, n| {
                    d.child(div().text_color(theme.muted_foreground).child("/"))
                        .child(
                            div()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(n.to_string()),
                        )
                }),
        )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        // The panel shown is picked from the ☰ menu; the header names it.
        let title = match self.side {
            Side::Files => "Files",
            Side::Search => "Search",
            Side::Bookmarks => "Bookmarks",
        };
        let header = div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .child(div().px_1().text_sm().child(title))
            .child(div().flex_1())
            .when(self.side == Side::Files, |d| {
                d.child(
                    div()
                        .id("new-note")
                        .px_2()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .hover(|d| d.text_color(theme.foreground))
                        .child("+")
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                                this.run_command("file-explorer:new-file", window, cx)
                            }),
                        ),
                )
            });
        let body = match self.side {
            Side::Files => self.render_files_area(cx).into_any_element(),
            Side::Search => self.render_search(cx).into_any_element(),
            Side::Bookmarks => self.render_bookmarks(cx),
        };
        let theme = cx.theme();
        // The vault switcher, as in Obsidian: the vault's name at the bottom.
        let switcher = div()
            .id("vault-switcher")
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(theme.border)
            .text_sm()
            .cursor_pointer()
            .hover(|d| d.bg(theme.secondary))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .child(app_core::vaults::name(self.vault.root())),
            )
            .child(div().text_color(theme.muted_foreground).child("⇅"))
            .tooltip(|window, cx| {
                gpui_component::tooltip::Tooltip::new("Manage vaults").build(window, cx)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                    this.run_command("app:open-vault", window, cx)
                }),
            );
        div()
            .w(px(260.))
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .child(header)
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
            .child(switcher)
    }

    /// What tab `t` of pane `index` shows below the tab bar: a special view
    /// (graph, canvas, base) built by the caller, the reading view, or the
    /// editor with its toolbar.
    fn render_tab_body(
        &self,
        index: usize,
        t: usize,
        special: Option<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab = &self.workspace.panes[index].tabs[t];
        let reading_view = Some(tab)
            .filter(|t| t.reading)
            .and_then(|t| t.path.as_deref())
            .filter(|p| self.docs.contains_key(*p))
            .map(|p| self.render_reading_view(p, cx));
        let toolbar = self.render_toolbar(index, t, cx);
        let theme = cx.theme();
        match tab.path.as_deref() {
            None if special.is_some() => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .children(special)
                .into_any_element(),
            Some(_) if special.is_some() => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .children(special)
                .into_any_element(),
            Some(_) if reading_view.is_some() => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .children(reading_view)
                .into_any_element(),
            Some(path) => match self.docs.get(path) {
                Some(open) => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .children(toolbar)
                    // Enter in a table adds a row (Live Preview) and on a
                    // list item starts the next one, before the editor
                    // would only split the line.
                    .capture_action(cx.listener({
                        let editor = open.editor.clone();
                        move |this, action: &gpui_base::input::Enter, window, cx| {
                            if !action.secondary
                                && !action.shift
                                && this.smart_enter(&editor, window, cx)
                            {
                                cx.stop_propagation();
                            }
                        }
                    }))
                    // Tab and Shift+Tab move between table cells.
                    .capture_action(cx.listener({
                        let editor = open.editor.clone();
                        move |this, _: &gpui_base::input::IndentInline, window, cx| {
                            if this.table_tab(&editor, false, window, cx) {
                                cx.stop_propagation();
                            }
                        }
                    }))
                    .capture_action(cx.listener({
                        let editor = open.editor.clone();
                        move |this, _: &gpui_base::input::OutdentInline, window, cx| {
                            if this.table_tab(&editor, true, window, cx) {
                                cx.stop_propagation();
                            }
                        }
                    }))
                    .child(div().flex_1().min_h_0().child({
                        let banner = self.render_banner(path, open.doc.text(), cx);
                        let shell = cx.entity().downgrade();
                        let editor = Editor::new(&open.editor).h_full().bordered(false).on_paste(
                            move |item, window, cx| {
                                let items = attach::from_clipboard(item);
                                if items.is_empty() {
                                    return false;
                                }
                                // After the paste action: the editor is
                                // still being updated here.
                                let shell = shell.clone();
                                window.defer(cx, move |window, cx| {
                                    shell.update(cx, |s, cx| s.attach(items, window, cx)).ok();
                                });
                                true
                            },
                        );
                        match banner {
                            Some(banner) => self.banner_area(
                                path,
                                div()
                                    .size_full()
                                    .flex()
                                    .flex_col()
                                    .child(banner)
                                    .child(div().flex_1().min_h_0().child(editor))
                                    .into_any_element(),
                                banner::Scroller::Editor(open.editor.clone()),
                                cx,
                            ),
                            None => editor.into_any_element(),
                        }
                    }))
                    // Files dropped on the editor become attachments.
                    .on_drop(
                        cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                            let items = paths
                                .paths()
                                .iter()
                                .cloned()
                                .map(attach::Attachment::File)
                                .collect();
                            this.attach(items, window, cx);
                        }),
                    )
                    // Ctrl/Cmd+click follows a link (the click has already
                    // moved the cursor onto it).
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, e: &gpui::MouseUpEvent, window, cx| {
                            if e.modifiers.control || e.modifiers.platform {
                                this.follow_link(false, window, cx);
                            }
                        }),
                    )
                    .into_any_element(),
                None => div()
                    .p_4()
                    .child(format!("{path} is not loaded"))
                    .into_any_element(),
            },
            None => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted_foreground)
                .child("No file is open. Ctrl+O: quick switcher, Ctrl+N: new note")
                .into_any_element(),
        }
    }

    fn render_pane(
        &self,
        index: usize,
        mut special: HashMap<usize, AnyElement>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let pane = &self.workspace.panes[index];
        // Built first: they need `cx` mutably, the rest borrows the theme.
        let bodies: Vec<(usize, AnyElement)> = pane
            .shown()
            .into_iter()
            .map(|t| (t, self.render_tab_body(index, t, special.remove(&t), cx)))
            .collect();
        let body = if pane.stacked {
            self.render_stack(index, bodies, cx)
        } else {
            bodies
                .into_iter()
                .next()
                .map(|(_, b)| b)
                .unwrap_or_else(|| div().flex_1().into_any_element())
        };
        let theme = cx.theme();
        let focused = index == self.workspace.active_pane;
        let tabs = pane.tabs.iter().enumerate().map(|(t, tab)| {
            let active = t == pane.active;
            let dirty = tab
                .path
                .as_deref()
                .and_then(|p| self.docs.get(p))
                .is_some_and(|o| o.doc.is_dirty());
            let title = match tab.path.as_deref() {
                Some(p) => file_name(p),
                None if tab.graph => "Graph view",
                None => "New tab",
            }
            .to_string();
            let dragged = drag::DraggedTab {
                pane: index,
                tab: t,
                title: title.clone().into(),
            };
            div()
                .id(("tab", index * 10_000 + t))
                .on_drag(dragged, |d: &drag::DraggedTab, _, _, cx| {
                    cx.new(|_| drag::DragGhost(d.title.clone()))
                })
                .drag_over::<drag::DraggedTab>({
                    let c = theme.drop_target;
                    move |style, _, _, _| style.bg(c)
                })
                .on_drop(cx.listener(move |this, d: &drag::DraggedTab, window, cx| {
                    this.drop_tab(d, index, t, window, cx);
                }))
                .px_3()
                .py_1()
                .text_sm()
                .border_r_1()
                .border_color(theme.border)
                .when(active, |d| d.bg(theme.background))
                .when(!active, |d| d.text_color(theme.muted_foreground))
                .flex()
                .items_center()
                .gap_2()
                .child(format!(
                    "{}{}{title}",
                    if tab.pinned { "📌 " } else { "" },
                    if dirty { "● " } else { "" }
                ))
                .when(!tab.pinned, |d| {
                    d.child(
                        div()
                            .id(("close-tab", index * 10_000 + t))
                            .px_1()
                            .rounded_sm()
                            .text_color(theme.muted_foreground)
                            .hover(|d| d.bg(theme.secondary_hover).text_color(theme.foreground))
                            .child("×")
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                                    this.close_tab(index, t, window, cx);
                                    cx.stop_propagation();
                                }),
                            ),
                    )
                })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                        this.workspace.select_tab(index, t);
                        this.focus_active_editor(window, cx);
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                        this.close_tab(index, t, window, cx);
                    }),
                )
        });
        // In the reading view: hide or show the properties (tags included)
        // above the text.
        let props_toggle = pane
            .active_tab()
            .filter(|t| t.reading && t.path.as_deref().is_some_and(files::is_note))
            .map(|_| {
                let label = if self.show_properties {
                    "Hide properties"
                } else {
                    "Show properties"
                };
                div()
                    .id(("props-toggle", index))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .hover(|d| d.bg(theme.secondary_hover).text_color(theme.foreground))
                    .child("🏷")
                    .child(label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                            this.workspace.focus_pane(index);
                            this.run_command("rustnotes:toggle-properties", window, cx);
                            cx.stop_propagation();
                        }),
                    )
            });
        // Source/reading switch for a note, like Obsidian's button at the
        // end of the tab header: it shows the mode a click switches to.
        let mode_toggle = pane
            .active_tab()
            .filter(|t| t.path.as_deref().is_some_and(files::is_note))
            .map(|t| {
                let (glyph, label) = if t.reading {
                    ("✎", "Edit")
                } else {
                    ("📖", "Read")
                };
                div()
                    .id(("mode-toggle", index))
                    .flex()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .hover(|d| d.bg(theme.secondary_hover).text_color(theme.foreground))
                    .child(glyph)
                    .child(label)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                            this.workspace.focus_pane(index);
                            this.run_command("markdown:toggle-preview", window, cx);
                            cx.stop_propagation();
                        }),
                    )
            });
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
                    .children(tabs)
                    // The empty end of the bar: drop a tab there to put it last.
                    .child(
                        div()
                            .id(("tab-bar-end", index))
                            .flex_1()
                            .min_h(px(28.))
                            .drag_over::<drag::DraggedTab>({
                                let c = theme.drop_target;
                                move |style, _, _, _| style.bg(c)
                            })
                            .on_drop(cx.listener(move |this, d: &drag::DraggedTab, window, cx| {
                                this.drop_tab(d, index, usize::MAX, window, cx);
                            })),
                    )
                    .children(props_toggle)
                    .children(mode_toggle),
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
        let watch = if !self.live.is_ready() {
            "loading vault…"
        } else if self.live.is_watching() {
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
                // Bases are read only: nothing to save. Tables save each
                // change at once.
                let state = if bases::is_base(&path) {
                    "read only"
                } else if csvview::is_csv(&path) {
                    "saved"
                } else if dirty {
                    "unsaved"
                } else {
                    "saved"
                };
                let words = (!bases::is_base(&path))
                    .then(|| self.docs.get(&path))
                    .flatten()
                    .map(|o| {
                        let (w, c) = app_core::words::count(o.doc.text());
                        format!(
                            "{w} word{}  {c} character{}",
                            if w == 1 { "" } else { "s" },
                            if c == 1 { "" } else { "s" }
                        )
                    });
                d.child(path)
                    .child(state)
                    .when_some(words, |d, w| d.child(w))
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
            .children(self.render_update_status(cx))
            .children(self.status.clone())
            .child(format!("{} notes, {watch}", self.notes.len()))
    }

    fn render_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let Some(kind) = &self.overlay else {
            return div().into_any_element();
        };
        let rows = self.picks.iter().enumerate().map(|(i, (label, _))| {
            div()
                .id(("pick", i))
                .px_3()
                .py_1()
                .text_sm()
                .rounded_sm()
                .when(i == self.selected, |d| d.bg(theme.accent))
                .hover(|d| d.bg(theme.secondary_hover))
                // Hovering a theme previews it, like moving there with the keys.
                .when(matches!(kind, Overlay::Theme), |d| {
                    d.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                        if *hovered && this.selected != i {
                            this.selected = i;
                            this.preview_selected_theme(cx);
                            cx.notify();
                        }
                    }))
                })
                .child(label.clone())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, e: &gpui::MouseDownEvent, window, cx| {
                        let new_tab = e.modifiers.control || e.modifiers.platform;
                        this.choose(i, new_tab, window, cx);
                    }),
                )
        });
        let title = match kind {
            Overlay::Rename { .. } => Some("Rename (Enter to confirm)"),
            Overlay::NewFolder { .. } => Some("New folder (Enter to create)"),
            Overlay::MoveTo { .. } => Some("Move file to…"),
            Overlay::ConfirmDelete { .. } => Some("Delete file"),
            Overlay::RenameFolder { .. } => Some("Rename folder (Enter to confirm)"),
            Overlay::ConfirmDeleteFolder { .. } => Some("Delete folder"),
            Overlay::CrashReport { .. } => {
                Some("RustNotes closed unexpectedly last time. Send a crash report?")
            }
            Overlay::Update => Some("Update RustNotes"),
            _ => None,
        };
        let panel = div()
            .id("overlay")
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
            .when_some(title, |d, t| {
                d.child(
                    div()
                        .px_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(t),
                )
            })
            .when(kind.has_input(), |d| {
                d.child(Input::new(&self.overlay_input))
            })
            .child(
                div()
                    .id("picks")
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .children(rows),
            );
        // Clicking outside closes the overlay.
        let backdrop = div()
            .id("backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                    this.hide_overlay(window, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                    this.hide_overlay(window, cx)
                }),
            );
        match kind {
            Overlay::Menu { x, y } => backdrop
                .child(
                    panel
                        .absolute()
                        .left(px(*x))
                        .top(px(*y))
                        .w(px(220.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                )
                .into_any_element(),
            _ => backdrop
                .flex()
                .justify_center()
                .items_start()
                .pt(px(80.))
                .child(
                    panel
                        .w(px(640.))
                        .max_h(px(480.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                )
                .into_any_element(),
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_reading(window, cx);
        self.prepare_styling(cx);
        self.prepare_live(cx);
        self.prepare_panes(cx);
        let right = self
            .right
            .shown
            .then(|| self.render_right_sidebar(cx).into_any_element());
        self.prepare_stacks();
        let panes: Vec<_> = (0..self.workspace.panes.len())
            .map(|i| {
                // Views that need `&mut self`, per tab on screen.
                let mut special: HashMap<usize, AnyElement> = HashMap::new();
                for t in self.workspace.panes[i].shown() {
                    let tab = &self.workspace.panes[i].tabs[t];
                    let view = if tab.graph {
                        Some(self.render_graph(graphview::Which::Global, cx))
                    } else {
                        match tab.path.clone() {
                            Some(p) if self.canvases.contains_key(&p) => {
                                Some(self.render_canvas(&p, cx))
                            }
                            Some(p) if self.bases.contains_key(&p) => {
                                Some(self.render_base(&p, cx))
                            }
                            Some(p) if self.csvs.contains_key(&p) => Some(self.render_csv(&p, cx)),
                            _ => None,
                        }
                    };
                    if let Some(v) = view {
                        special.insert(t, v);
                    }
                }
                self.render_pane(i, special, cx).into_any_element()
            })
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
            // Zero-size, so clicks never move focus here; keys pressed while
            // it has focus still pass through this root's key handler.
            .child(div().size_0().track_focus(&self.focus))
            .child(self.render_title_bar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(self.sidebar, |d| d.child(self.render_sidebar(cx)))
                    .children(panes)
                    .children(right),
            )
            .child(self.render_status(cx))
            .when(self.overlay.is_some(), |d| d.child(self.render_overlay(cx)))
            .when(self.shortcuts.is_some(), |d| {
                d.child(self.render_shortcuts(cx))
            })
    }
}
