//! Drag and drop: files and folders in the tree (moved with link updates,
//! like Obsidian), and tabs between positions and panes.

use super::Shell;
use super::files::{join, parent};
use gpui::{Context, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, px};
use gpui_component::ActiveTheme as _;

/// A file or folder dragged from the tree.
#[derive(Debug, Clone)]
pub(super) struct DraggedPath {
    pub path: String,
    pub is_dir: bool,
    pub name: SharedString,
}

/// A tab being dragged.
#[derive(Debug, Clone)]
pub(super) struct DraggedTab {
    pub pane: usize,
    pub tab: usize,
    pub title: SharedString,
}

/// What follows the pointer while dragging.
pub(super) struct DragGhost(pub SharedString);

impl Render for DragGhost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_2()
            .py(px(2.))
            .rounded_md()
            .text_sm()
            .bg(theme.popover)
            .border_1()
            .border_color(theme.border)
            .shadow_md()
            .child(self.0.clone())
    }
}

impl Shell {
    /// Drops a tree item into `folder` ("" is the vault root).
    pub(super) fn drop_path(
        &mut self,
        dragged: &DraggedPath,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = dragged.path.as_str();
        if parent(path) == folder {
            return;
        }
        if dragged.is_dir && (folder == path || folder.starts_with(&format!("{path}/"))) {
            self.status = Some("A folder cannot move into itself.".into());
            cx.notify();
            return;
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        let to = join(folder, name);
        if dragged.is_dir {
            self.move_folder(path, &to, window, cx);
        } else {
            self.move_file(path, &to, window, cx);
        }
        if !folder.is_empty() {
            self.expanded.insert(folder.to_string());
            self.refresh_rows();
        }
    }

    /// Drops a tab before position `index` of pane `pane`.
    pub(super) fn drop_tab(
        &mut self,
        dragged: &DraggedTab,
        pane: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace
            .move_tab(dragged.pane, dragged.tab, pane, index);
        self.focus_active_editor(window, cx);
        cx.notify();
    }
}
