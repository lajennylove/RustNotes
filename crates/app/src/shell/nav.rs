//! Following links from the editor, and keeping the window's layout between
//! runs (in the OS app-data folder, never in the vault).

use super::{Shell, Side};
use app_core::links;
use app_core::session::{self, Session};
use gpui::{Context, Window};
use gpui_component::input::Position;

impl Shell {
    /// Obsidian's "Follow link under cursor" (`new_tab`: "Open link under
    /// cursor in new tab"). An unresolved link creates its note, as in Obsidian.
    pub(super) fn follow_link(
        &mut self,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self.workspace.active_path().map(str::to_string) else {
            return;
        };
        let Some(open) = self.docs.get(&source) else {
            return;
        };
        let offset = open.editor.read(cx).cursor();
        let Some(link) = links::link_at(open.doc.text(), offset) else {
            self.status = Some("No link under the cursor.".into());
            cx.notify();
            return;
        };
        let target = if link.target.is_empty() {
            Some(source.clone())
        } else {
            let table = resolve::LinkTable::new(self.live.files().into_iter().map(|f| f.rel));
            links::resolve_target(&table, &link.target, &source)
        };
        self.go_to(
            &source,
            target,
            &link.target,
            link.subpath,
            new_tab,
            window,
            cx,
        );
    }

    /// Opens a resolved link target (`None`: unresolved, so the note named
    /// `raw` is created, as in Obsidian) and jumps to its subpath.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn go_to(
        &mut self,
        source: &str,
        target: Option<String>,
        raw: &str,
        subpath: Option<String>,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = match target {
            Some(p) if super::files::opens_in_app(&p) => p,
            Some(p) => {
                self.open_attachment(&p, cx);
                return;
            }
            None => {
                let path = links::new_note_path(raw);
                if let Err(e) = self.create_at(&path, b"") {
                    self.status = Some(e.into());
                    cx.notify();
                    return;
                }
                self.status = Some(format!("Created {path}.").into());
                path
            }
        };
        if path != source {
            self.open(&path, new_tab, window, cx);
        }
        if let Some(sub) = subpath {
            self.jump_to(&path, &sub, window, cx);
        }
        cx.notify();
    }

    /// Creates an empty note (and its folders) for an unresolved link.
    pub(super) fn create_at(&mut self, path: &str, content: &[u8]) -> Result<(), String> {
        if let Some(i) = path.rfind('/') {
            let folder = &path[..i];
            let exists = self
                .vault
                .resolve(folder)
                .map(|p| p.is_dir())
                .unwrap_or(false);
            if !exists {
                self.new_folder_quiet(folder)?;
            }
        }
        self.vault
            .create(path, content)
            .map_err(|e| format!("Cannot create {path}: {e}"))?;
        self.live.refresh_paths(&[path]);
        self.rebuild_tree();
        Ok(())
    }

    /// Moves the cursor to a heading or `^block` of an open note.
    fn jump_to(&mut self, path: &str, subpath: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.docs.get(path) else {
            return;
        };
        match links::locate(open.doc.text(), subpath) {
            Some(at) => self.jump_to_offset(path, at, window, cx),
            None => self.status = Some(format!("#{subpath} was not found in {path}.").into()),
        }
    }

    /// Puts the cursor of `path`'s editor at byte `at`, and in the reading
    /// view scrolls that block to the top.
    pub(super) fn jump_to_offset(
        &mut self,
        path: &str,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reading = self
            .workspace
            .pane()
            .active_tab()
            .is_some_and(|t| t.reading);
        let Some(open) = self.docs.get_mut(path) else {
            return;
        };
        // The editor's own text: the document copy follows it a moment
        // later, after an edit made just now.
        open.editor.update(cx, |e, cx| {
            let text = e.value().to_string();
            let (line, col) = links::line_col(&text, at.min(text.len()));
            e.set_cursor_position(Position::new(line, col), window, cx)
        });
        if reading {
            open.reveal = Some((at, std::time::Instant::now()));
        } else {
            gpui::Focusable::focus_handle(&open.editor, cx).focus(window, cx);
        }
    }

    // -- Session -----------------------------------------------------------

    pub(super) fn session(&self) -> Session {
        Session {
            workspace: self.workspace.clone(),
            expanded: {
                let mut e: Vec<String> = self.expanded.iter().cloned().collect();
                e.sort();
                e
            },
            sidebar: self.sidebar,
            search_side: self.side == Side::Search,
            right: self.right.shown.then(|| self.right.pane.name().to_string()),
        }
    }

    /// Restores the last layout for this vault, if one was saved.
    pub(super) fn restore_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.session_file.clone() else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(&file) else {
            return;
        };
        let vault = self.vault.clone();
        let exists = |p: &str| vault.resolve(p).map(|p| p.is_file()).unwrap_or(false);
        let Some(s) = Session::from_json(&text, exists) else {
            return;
        };
        self.workspace = s.workspace;
        self.expanded = s.expanded.into_iter().collect();
        self.sidebar = s.sidebar;
        if let Some(pane) = s.right.as_deref().and_then(super::panes::Pane::from_name) {
            self.right.shown = true;
            self.right.pane = pane;
        }
        self.side = if s.search_side {
            Side::Search
        } else {
            Side::Files
        };
        self.refresh_rows();
        let shown: Vec<String> = self
            .workspace
            .panes
            .iter()
            .filter_map(|p| p.active_tab()?.path.clone())
            .collect();
        for path in shown {
            self.ensure_doc(&path, window, cx);
        }
        self.saved_session = self.session().to_json();
    }

    /// Writes the layout when it changed since the last write.
    pub(super) fn save_session(&mut self) {
        let Some(file) = self.session_file.clone() else {
            return;
        };
        let json = self.session().to_json();
        if json == self.saved_session {
            return;
        }
        match session::save(&file, &json, self.vault.root()) {
            Ok(()) => self.saved_session = json,
            Err(e) => {
                // Keep running; say so once.
                self.session_file = None;
                self.status = Some(format!("Cannot save the window layout: {e}").into());
            }
        }
    }

    /// Saves every unsaved note and the layout (window closing, app quitting).
    pub(super) fn save_everything(&mut self) {
        let paths: Vec<String> = self
            .docs
            .iter()
            .filter(|(_, o)| o.doc.is_dirty())
            .map(|(p, _)| p.clone())
            .collect();
        for p in paths {
            self.save(&p);
        }
        self.save_session();
    }
}
