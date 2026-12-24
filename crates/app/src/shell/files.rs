//! File explorer: folder tree, context menu and file actions.
//!
//! Move and delete go through the built-in MCP server's tools, so they use
//! the same journal, lock and link rewriting as `rustnotes mcp` and
//! obsidian-mcp (and can be undone with `rustnotes recovery`).

use super::drag::{DragGhost, DraggedPath};
use super::{Overlay, Pick, Shell};
use app_core::document::SaveOutcome;
use app_core::tree::{self, FileKind, FileTree};
use gpui::{
    ClickEvent, Context, MouseButton, MouseDownEvent, ScrollStrategy, Window, div, prelude::*, px,
    uniform_list,
};
use gpui_component::ActiveTheme as _;
use serde_json::{Value, json};

/// Vault id used for the embedded MCP server.
pub(super) const VAULT_ID: &str = "vault";

/// A file-tree icon's colour, from the active theme.
fn file_icon_color(kind: FileKind, theme: &gpui_component::Theme) -> gpui::Hsla {
    match kind {
        FileKind::Folder | FileKind::FolderOpen => theme.muted_foreground,
        FileKind::Note => theme.blue,
        FileKind::Canvas => theme.magenta,
        FileKind::Base => theme.cyan,
        FileKind::Drawing => theme.yellow,
        FileKind::Image => theme.green,
        FileKind::Pdf => theme.red,
        FileKind::Audio => theme.magenta_light,
        FileKind::Video => theme.red_light,
        FileKind::Code => theme.yellow_light,
        FileKind::Data => theme.cyan_light,
        FileKind::Archive | FileKind::Other => theme.muted_foreground,
    }
}

pub(super) fn is_note(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".md")
}

/// Files RustNotes shows in a tab of its own (the rest open in the
/// system's app).
pub(super) fn opens_in_app(path: &str) -> bool {
    is_note(path)
        || super::canvas::is_canvas(path)
        || super::bases::is_base(path)
        || super::csvview::is_csv(path)
}

pub(super) fn parent(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

pub(super) fn join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

impl Shell {
    /// Opens a file RustNotes does not show itself (a PDF, a picture, a
    /// recording) in the system's default app.
    pub(super) fn open_attachment(&mut self, path: &str, cx: &mut Context<Self>) {
        match self.vault.resolve(path) {
            Ok(full) => cx.open_with_system(&full),
            Err(e) => self.status = Some(format!("Cannot open {path}: {e}").into()),
        }
        cx.notify();
    }

    pub(super) fn rebuild_tree(&mut self) {
        self.seen_generation = self.live.generation();
        let files = self.live.files();
        let folders = self.live.folders();
        self.tree = FileTree::build(
            files.iter().map(|f| f.rel.as_str()),
            folders.iter().map(String::as_str),
        );
        self.notes = self.live.markdown_under("");
        self.refresh_rows();
    }

    /// Rebuilds the tree off the UI thread (about 25 ms for 50k files), for
    /// changes noticed by the watcher, including our own saves.
    pub(super) fn rebuild_tree_in_background(&mut self, cx: &mut Context<Self>) {
        if self.tree_task.is_some() {
            return;
        }
        let generation = self.live.generation();
        let live = self.live.clone();
        self.tree_task = Some(cx.spawn(async move |this, cx| {
            let (tree, notes) = cx
                .background_executor()
                .spawn(async move {
                    let files = live.files();
                    let folders = live.folders();
                    let tree = FileTree::build(
                        files.iter().map(|f| f.rel.as_str()),
                        folders.iter().map(String::as_str),
                    );
                    (tree, live.markdown_under(""))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.tree_task = None;
                // A synchronous rebuild may have produced something newer.
                if generation >= this.seen_generation {
                    this.seen_generation = generation;
                    this.tree = tree;
                    this.notes = notes;
                    this.refresh_rows();
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn refresh_rows(&mut self) {
        self.rows = self.tree.visible_rows(&self.expanded);
    }

    fn toggle_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_string());
        }
        self.refresh_rows();
        cx.notify();
    }

    pub(super) fn reveal(&mut self, path: &str) {
        for folder in tree::ancestors(path) {
            self.expanded.insert(folder.to_string());
        }
        self.refresh_rows();
        if let Some(i) = self.rows.iter().position(|r| r.path == path) {
            self.tree_scroll.scroll_to_item(i, ScrollStrategy::Center);
        }
        self.sidebar = true;
        self.side = super::Side::Files;
    }

    /// Runs one of the built-in server's tools on this vault.
    fn tool(&self, name: &str, args: Value) -> Result<Value, String> {
        self.run_tool(|server, args| server.call_tool(name, args), args)
    }

    fn run_tool(
        &self,
        call: impl FnOnce(&mcp::Server, &Value) -> Value,
        mut args: Value,
    ) -> Result<Value, String> {
        let server = self.server.as_ref().ok_or_else(|| {
            "File actions need an Obsidian vault (a folder with .obsidian).".to_string()
        })?;
        args["vault"] = json!(VAULT_ID);
        let out = call(server, &args);
        if out["structuredContent"]["ok"] == json!(true) {
            Ok(out["structuredContent"]["data"].clone())
        } else {
            Err(out["content"][0]["text"]
                .as_str()
                .unwrap_or("The action failed.")
                .to_string())
        }
    }

    /// Saves unsaved edits to `path` before another tool rewrites or moves it.
    fn settle(&mut self, path: &str) -> bool {
        let Some(open) = self.docs.get_mut(path) else {
            return true;
        };
        if !open.doc.is_dirty() {
            return true;
        }
        match open.doc.save(&self.vault) {
            Ok(SaveOutcome::Conflict) => {
                self.status =
                    Some(format!("{path} changed outside RustNotes; resolve that first.").into());
                false
            }
            Ok(_) => {
                open.last_edit = None;
                true
            }
            Err(e) => {
                self.status = Some(format!("Cannot save {path}: {e}").into());
                false
            }
        }
    }

    /// Runs a server tool on the background executor, then `done` on the UI
    /// thread. Journaled writes take seconds on a network share, so the
    /// window must not wait for them. One file action at a time; autosaves
    /// wait meanwhile (a note may be moving).
    fn tool_in_background(
        &mut self,
        doing: String,
        call: impl FnOnce(&mcp::Server, &Value) -> Value + Send + 'static,
        mut args: Value,
        done: impl FnOnce(&mut Self, Result<Value, String>, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_action {
            self.status = Some("Another file action is still running.".into());
            cx.notify();
            return;
        }
        let Some(server) = self.server.clone() else {
            self.status =
                Some("File actions need an Obsidian vault (a folder with .obsidian).".into());
            cx.notify();
            return;
        };
        self.file_action = true;
        self.status = Some(doing.into());
        cx.notify();
        args["vault"] = json!(VAULT_ID);
        let task = cx.background_spawn(async move {
            let out = call(&server, &args);
            if out["structuredContent"]["ok"] == json!(true) {
                Ok(out["structuredContent"]["data"].clone())
            } else {
                Err(out["content"][0]["text"]
                    .as_str()
                    .unwrap_or("The action failed.")
                    .to_string())
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |s, window, cx| {
                s.file_action = false;
                match result {
                    Ok(data) => done(s, Ok(data), window, cx),
                    Err(e) => {
                        s.status = Some(e.into());
                        done(s, Err(String::new()), window, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn move_file(
        &mut self,
        from: &str,
        to: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let to = to.trim().trim_matches('/');
        if !is_note(from) {
            self.move_attachment(from, to, window, cx);
            return;
        }
        let to = if is_note(to) {
            to.to_string()
        } else {
            format!("{to}.md")
        };
        if to == from || to == ".md" {
            return;
        }
        if !self.settle(from) {
            cx.notify();
            return;
        }
        let from = from.to_string();
        self.tool_in_background(
            format!("Moving {from}…"),
            |server, args| server.move_note_for_app(args),
            json!({ "source": from, "destination": to, "update_links": true }),
            move |this, result, window, cx| {
                let Ok(data) = result else { return };
                let to = data["destination"].as_str().unwrap_or(&to).to_string();
                let updated = data["updated_backlinks"].as_array().map_or(0, Vec::len);
                this.workspace.rename(&from, &to);
                this.bookmarks_moved(&from, &to);
                if let Some(store) = &this.recovery {
                    let _ = store.rename(&from, &to);
                }
                if let Some(mut open) = this.docs.remove(&from) {
                    open.doc.set_path(to.clone());
                    this.docs.insert(to.clone(), open);
                    this.recheck(&to, window, cx);
                }
                this.rebuild_tree();
                this.reveal(&to);
                this.status = Some(
                    match updated {
                        0 => format!("Moved to {to}."),
                        1 => format!("Moved to {to}; updated links in 1 note."),
                        n => format!("Moved to {to}; updated links in {n} notes."),
                    }
                    .into(),
                );
                this.focus_active_editor(window, cx);
            },
            window,
            cx,
        );
    }

    /// Renames or moves a file that is not a note; embeds of it are updated.
    /// A name typed without an extension keeps the old one.
    fn move_attachment(
        &mut self,
        from: &str,
        to: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = to.rsplit('/').next().unwrap_or(to);
        let to = match from.rsplit_once('.') {
            Some((_, ext)) if !name.contains('.') && !name.is_empty() => format!("{to}.{ext}"),
            _ => to.to_string(),
        };
        if to.is_empty() || to == from {
            return;
        }
        // Embeds anywhere may be rewritten, so save every unsaved note first.
        let all: Vec<String> = self.docs.keys().cloned().collect();
        if !all.iter().all(|p| self.settle(p)) {
            cx.notify();
            return;
        }
        let from = from.to_string();
        self.tool_in_background(
            format!("Moving {from}…"),
            |server, args| server.move_file_for_app(args),
            json!({ "source": from, "destination": to }),
            move |this, result, _, _| {
                let Ok(data) = result else { return };
                let to = data["destination"].as_str().unwrap_or(&to).to_string();
                let updated = data["updated_backlinks"].as_array().map_or(0, Vec::len);
                this.bookmarks_moved(&from, &to);
                this.rebuild_tree();
                this.reveal(&to);
                this.status = Some(
                    format!(
                        "Moved to {to}; updated links in {}.",
                        plural(updated, "note")
                    )
                    .into(),
                );
            },
            window,
            cx,
        );
    }

    pub(super) fn delete_file(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let path = path.to_string();
        if !is_note(&path) {
            self.tool_in_background(
                format!("Deleting {path}…"),
                |server, args| server.delete_file_for_app(args),
                json!({ "path": path }),
                move |this, result, window, cx| {
                    if result.is_ok() {
                        this.rebuild_tree();
                        this.status = Some(
                            format!("Deleted {path} (rustnotes recovery list can restore it).")
                                .into(),
                        );
                    }
                    this.focus_active_editor(window, cx);
                },
                window,
                cx,
            );
            return;
        }
        self.tool_in_background(
            format!("Deleting {path}…"),
            |server, args| server.call_tool("obsidian_delete_note", args),
            json!({ "path": path, "mode": "trash", "reason": "Deleted in RustNotes" }),
            move |this, result, window, cx| {
                if result.is_err() {
                    return;
                }
                this.workspace.remove(&path);
                this.docs.remove(&path);
                this.rebuild_tree();
                this.status = Some(
                    format!("Moved {path} to the trash (rustnotes recovery list can restore it).")
                        .into(),
                );
                if let Some(p) = this.workspace.active_path().map(str::to_string) {
                    this.ensure_doc(&p, window, cx);
                }
                this.focus_active_editor(window, cx);
            },
            window,
            cx,
        );
    }

    /// Open notes inside `folder`.
    fn open_under(&self, folder: &str) -> Vec<String> {
        let prefix = format!("{folder}/");
        self.docs
            .keys()
            .filter(|p| p.starts_with(&prefix))
            .cloned()
            .collect()
    }

    pub(super) fn move_folder(
        &mut self,
        from: &str,
        to: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let to = to.trim().trim_matches('/').to_string();
        if to.is_empty() || to == from {
            return;
        }
        // Links anywhere may be rewritten, so save every unsaved note first.
        let all: Vec<String> = self.docs.keys().cloned().collect();
        if !all.iter().all(|p| self.settle(p)) {
            cx.notify();
            return;
        }
        let from = from.to_string();
        self.tool_in_background(
            format!("Moving {from}…"),
            |server, args| server.move_folder_for_app(args),
            json!({ "source": from, "destination": to }),
            move |this, result, window, cx| {
                let Ok(data) = result else { return };
                let to = data["destination"].as_str().unwrap_or(&to).to_string();
                if let Some(store) = &this.recovery {
                    let _ = store.rename_folder(&from, &to);
                }
                let renamed = |p: &str| format!("{to}{}", &p[from.len()..]);
                // Notes opened meanwhile count too.
                for old in this.open_under(&from) {
                    let new = renamed(&old);
                    this.workspace.rename(&old, &new);
                    if let Some(mut doc) = this.docs.remove(&old) {
                        doc.doc.set_path(new.clone());
                        this.docs.insert(new.clone(), doc);
                        this.recheck(&new, window, cx);
                    }
                }
                this.bookmarks_moved(&from, &to);
                let prefix = format!("{from}/");
                let expanded: Vec<String> = this.expanded.drain().collect();
                this.expanded = expanded
                    .into_iter()
                    .map(|p| {
                        if p == from || p.starts_with(&prefix) {
                            renamed(&p)
                        } else {
                            p
                        }
                    })
                    .collect();
                // Open notes elsewhere whose links changed were saved first,
                // so they are clean and reload on the next poll.
                this.rebuild_tree();
                this.reveal(&to);
                let files = data["moved_files"].as_u64().unwrap_or(0);
                let updated = data["updated_backlinks"].as_array().map_or(0, Vec::len);
                this.status = Some(
                    format!(
                        "Moved {from} to {to} ({}); updated links in {}.",
                        plural(files as usize, "file"),
                        plural(updated, "other note")
                    )
                    .into(),
                );
                this.focus_active_editor(window, cx);
            },
            window,
            cx,
        );
    }

    pub(super) fn delete_folder(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = path.to_string();
        self.tool_in_background(
            format!("Deleting {path}…"),
            |server, args| server.delete_folder_for_app(args),
            json!({ "path": path, "reason": "Deleted in RustNotes" }),
            move |this, result, window, cx| {
                let Ok(data) = result else { return };
                for p in this.open_under(&path) {
                    this.workspace.remove(&p);
                    this.docs.remove(&p);
                }
                let prefix = format!("{path}/");
                this.expanded
                    .retain(|d| *d != path && !d.starts_with(&prefix));
                this.rebuild_tree();
                let files = data["deleted_files"].as_u64().unwrap_or(0);
                this.status = Some(
                    format!(
                        "Moved {path} ({}) to the trash (rustnotes recovery list can restore it).",
                        plural(files as usize, "file")
                    )
                    .into(),
                );
                if let Some(p) = this.workspace.active_path().map(str::to_string) {
                    this.ensure_doc(&p, window, cx);
                }
                this.focus_active_editor(window, cx);
            },
            window,
            cx,
        );
    }

    /// Creates `path` and any missing parents, reporting errors to the caller.
    pub(super) fn new_folder_quiet(&mut self, path: &str) -> Result<(), String> {
        self.tool(
            "obsidian_create_directory",
            json!({ "path": path, "recursive": true }),
        )
        .map(|_| ())
    }

    pub(super) fn new_folder(&mut self, parent: &str, name: &str, cx: &mut Context<Self>) {
        let name = name.trim().trim_matches('/');
        if name.is_empty() {
            return;
        }
        let path = join(parent, name);
        match self.tool("obsidian_create_directory", json!({ "path": path })) {
            Ok(_) => {
                self.live.refresh_paths(&[&path]);
                self.rebuild_tree();
                self.reveal(&path);
                self.expanded.insert(path);
                self.refresh_rows();
            }
            Err(e) => self.status = Some(e.into()),
        }
        cx.notify();
    }

    /// The file's or folder's full path on disk.
    pub(super) fn full_path(&self, path: &str) -> std::path::PathBuf {
        let mut abs = self.vault.root().to_path_buf();
        abs.extend(path.split('/').filter(|part| !part.is_empty()));
        abs
    }

    /// Context-menu entries for a row.
    pub(super) fn menu_picks(&self, path: &str, is_dir: bool) -> Vec<(gpui::SharedString, Pick)> {
        let p = path.to_string();
        if is_dir {
            vec![
                ("New note".into(), Pick::NewNoteIn(p.clone())),
                (
                    "New folder".into(),
                    Pick::Ask(Overlay::NewFolder { parent: p.clone() }),
                ),
                (
                    "Rename folder…".into(),
                    Pick::Ask(Overlay::RenameFolder { from: p.clone() }),
                ),
                (
                    "Copy path from vault folder".into(),
                    Pick::CopyPath {
                        path: p.clone(),
                        full: false,
                    },
                ),
                (
                    "Copy full path".into(),
                    Pick::CopyPath {
                        path: p.clone(),
                        full: true,
                    },
                ),
                (REVEAL_LABEL.into(), Pick::Reveal(p.clone())),
                (
                    "Delete folder".into(),
                    Pick::Ask(Overlay::ConfirmDeleteFolder { path: p }),
                ),
            ]
        } else if is_note(path) {
            vec![
                ("Open in new tab".into(), Pick::OpenNewTab(p.clone())),
                (
                    "Rename…".into(),
                    Pick::Ask(Overlay::Rename { from: p.clone() }),
                ),
                (
                    "Move file to…".into(),
                    Pick::Ask(Overlay::MoveTo { from: p.clone() }),
                ),
                (
                    "Copy path from vault folder".into(),
                    Pick::CopyPath {
                        path: p.clone(),
                        full: false,
                    },
                ),
                (
                    "Copy full path".into(),
                    Pick::CopyPath {
                        path: p.clone(),
                        full: true,
                    },
                ),
                (REVEAL_LABEL.into(), Pick::Reveal(p.clone())),
                (
                    "Delete".into(),
                    Pick::Ask(Overlay::ConfirmDelete { path: p }),
                ),
            ]
        } else {
            vec![
                (
                    "Rename…".into(),
                    Pick::Ask(Overlay::Rename { from: p.clone() }),
                ),
                (
                    "Move file to…".into(),
                    Pick::Ask(Overlay::MoveTo { from: p.clone() }),
                ),
                (
                    "Copy path from vault folder".into(),
                    Pick::CopyPath {
                        path: p.clone(),
                        full: false,
                    },
                ),
                (
                    "Copy full path".into(),
                    Pick::CopyPath {
                        path: p.clone(),
                        full: true,
                    },
                ),
                (REVEAL_LABEL.into(), Pick::Reveal(p.clone())),
                (
                    "Delete".into(),
                    Pick::Ask(Overlay::ConfirmDelete { path: p }),
                ),
            ]
        }
    }

    /// Folder choices for "Move file to…", best match first.
    pub(super) fn folder_picks(&self, from: &str, query: &str) -> Vec<(gpui::SharedString, Pick)> {
        let mut folders: Vec<String> = vec![String::new()];
        folders.extend(self.live.folders());
        let current = parent(from);
        folders.retain(|f| f != current);
        let label = |f: &str| {
            if f.is_empty() {
                "/".to_string()
            } else {
                f.to_string()
            }
        };
        let name = from.rsplit('/').next().unwrap_or(from).to_string();
        let order: Vec<usize> = if query.trim().is_empty() {
            (0..folders.len()).take(super::OVERLAY_RESULTS).collect()
        } else {
            app_core::fuzzy::rank(query, &folders, super::OVERLAY_RESULTS)
                .into_iter()
                .map(|(i, _)| i)
                .collect()
        };
        order
            .into_iter()
            .map(|i| {
                (
                    label(&folders[i]).into(),
                    Pick::MoveTo {
                        from: from.to_string(),
                        to: join(&folders[i], &name),
                    },
                )
            })
            .collect()
    }

    pub(super) fn render_files(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.workspace.active_path().map(str::to_string);
        uniform_list(
            "file-tree",
            self.rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let theme = cx.theme();
                range
                    .filter_map(|i| this.rows.get(i).map(|r| (i, r.clone())))
                    .map(|(i, row)| {
                        let selected = active.as_deref() == Some(row.path.as_str());
                        let kind = FileKind::of(&row.path, row.is_dir, row.expanded);
                        let path = row.path.clone();
                        let menu_path = row.path.clone();
                        let is_dir = row.is_dir;
                        let dragged = DraggedPath {
                            path: row.path.clone(),
                            is_dir,
                            name: row.name.clone().into(),
                        };
                        // Dropping on a folder moves into it; on a file, next to it.
                        let target = if is_dir {
                            row.path.clone()
                        } else {
                            parent(&row.path).to_string()
                        };
                        let drop_color = theme.drop_target;
                        div()
                            .id(i)
                            .pl(px(10. + row.depth as f32 * 14.))
                            .pr_2()
                            .py(px(2.))
                            .text_sm()
                            .flex()
                            .items_center()
                            .gap_1()
                            .overflow_hidden()
                            .when(selected, |d| d.bg(theme.accent))
                            .when(!row.is_dir && !is_note(&row.path), |d| {
                                d.text_color(theme.muted_foreground)
                            })
                            .hover(|d| d.bg(theme.secondary_hover))
                            .child(
                                gpui::svg()
                                    .path(crate::icons::file_icon(kind))
                                    .size(px(14.))
                                    .flex_none()
                                    .text_color(file_icon_color(kind, theme)),
                            )
                            .child(div().min_w_0().truncate().child(row.name.clone()))
                            .on_drag(dragged, |d: &DraggedPath, _, _, cx| {
                                cx.new(|_| DragGhost(d.name.clone()))
                            })
                            .drag_over::<DraggedPath>(move |style, _, _, _| style.bg(drop_color))
                            .on_drop(cx.listener(move |this, d: &DraggedPath, window, cx| {
                                this.drop_path(d, &target, window, cx);
                            }))
                            // On click (not press), so that dragging does not open the note.
                            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                if is_dir {
                                    this.toggle_folder(&path, cx);
                                } else if opens_in_app(&path) {
                                    let m = e.modifiers();
                                    let new_tab = m.control || m.platform;
                                    this.open(&path, new_tab, window, cx);
                                } else {
                                    this.open_attachment(&path, cx);
                                }
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                    this.focus.focus(window, cx);
                                    this.picks = this.menu_picks(&menu_path, is_dir);
                                    this.selected = 0;
                                    this.overlay = Some(Overlay::Menu {
                                        x: f32::from(e.position.x),
                                        y: f32::from(e.position.y),
                                    });
                                    cx.notify();
                                }),
                            )
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.tree_scroll)
        .flex_1()
    }

    /// The tree, plus the space below it as a drop target for the vault root.
    pub(super) fn render_files_area(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .id("files-area")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .drag_over::<DraggedPath>({
                let c = theme.drop_target;
                move |style, _, _, _| style.bg(c)
            })
            .on_drop(cx.listener(|this, d: &DraggedPath, window, cx| {
                this.drop_path(d, "", window, cx);
            }))
            .child(self.render_files(cx))
    }
}

fn plural(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

/// The context-menu entry that shows a file in the system's file manager,
/// named the way each system names it.
pub(super) const REVEAL_LABEL: &str = if cfg!(target_os = "windows") {
    "Show in Explorer"
} else if cfg!(target_os = "macos") {
    "Reveal in Finder"
} else {
    "Show in file manager"
};
