//! The Bookmarks tab of the left sidebar and the `bookmarks:*` commands.
//! `.obsidian/bookmarks.json` is shared with Obsidian: every change rereads
//! it, edits only what changed and writes it back if its etag still matches.

use super::{Shell, Side};
use app_core::bookmarks::{self, Bookmark, Bookmarks, Kind};
use gpui::StatefulInteractiveElement as _;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Styled,
    Window, div, prelude::FluentBuilder, px,
};
use gpui_component::{ActiveTheme, StyledExt as _};
use std::time::SystemTime;

/// What was last read from `bookmarks.json`.
#[derive(Default)]
pub(super) struct BookmarkFile {
    /// `None` until first read; then the parsed file or why it cannot be.
    data: Option<Result<Bookmarks, String>>,
    /// Modification time and size when read, to notice outside changes.
    stamp: Option<(SystemTime, u64)>,
}

/// bookmarks.json's modification time and size.
pub(super) fn bookmarks_stamp(vault: &vault::Vault) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(vault.root().join(".obsidian").join(bookmarks::FILE)).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

impl Shell {
    fn bookmarks_stamp(&self) -> Option<(SystemTime, u64)> {
        bookmarks_stamp(&self.vault)
    }

    /// Rereads the file if it changed since it was last read.
    pub(super) fn refresh_bookmarks(&mut self) -> bool {
        let stamp = self.bookmarks_stamp();
        self.refresh_bookmarks_at(stamp)
    }

    /// [`Shell::refresh_bookmarks`] with the file's time and size `stamp`
    /// already read (on the background executor).
    pub(super) fn refresh_bookmarks_at(&mut self, stamp: Option<(SystemTime, u64)>) -> bool {
        if self.bookmarks.data.is_some() && stamp == self.bookmarks.stamp {
            return false;
        }
        self.bookmarks.stamp = stamp;
        self.bookmarks.data = Some(match self.vault.read_config(bookmarks::FILE) {
            Ok(Some(c)) => Bookmarks::parse(&String::from_utf8_lossy(&c.bytes)),
            Ok(None) => Ok(Bookmarks::default()),
            Err(e) => Err(format!("Cannot read bookmarks.json: {e}")),
        });
        true
    }

    /// Applies `change` to the file on disk; `change` returns false when it
    /// had nothing to do. Retries once if another program wrote the file in
    /// between.
    fn edit_bookmarks(&mut self, change: impl Fn(&mut Bookmarks) -> bool) -> Result<bool, String> {
        for _ in 0..2 {
            let current = self
                .vault
                .read_config(bookmarks::FILE)
                .map_err(|e| format!("Cannot read bookmarks.json: {e}"))?;
            let (mut data, etag) = match current {
                Some(c) => (
                    Bookmarks::parse(&String::from_utf8_lossy(&c.bytes))?,
                    Some(c.etag),
                ),
                None => (Bookmarks::default(), None),
            };
            if !change(&mut data) {
                return Ok(false);
            }
            match self.vault.write_config(
                bookmarks::FILE,
                data.to_json().as_bytes(),
                etag.as_deref(),
            ) {
                Ok(_) => {
                    self.bookmarks.stamp = self.bookmarks_stamp();
                    self.bookmarks.data = Some(Ok(data));
                    return Ok(true);
                }
                Err(vault::VaultError::Conflict { .. }) => continue,
                Err(e) => return Err(format!("Cannot write bookmarks.json: {e}")),
            }
        }
        Err("bookmarks.json keeps changing; try again.".into())
    }

    pub(super) fn bookmark_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = jiff::Timestamp::now().as_millisecond();
        let active = self.workspace.active_path().map(str::to_string);
        let result = match id {
            "bookmarks:open" => {
                self.sidebar = true;
                self.side = Side::Bookmarks;
                self.refresh_bookmarks();
                cx.notify();
                return;
            }
            "bookmarks:bookmark-current-search" => {
                let query = self.search_input.read(cx).value().trim().to_string();
                if query.is_empty() {
                    Err("Type a search first.".to_string())
                } else {
                    self.edit_bookmarks(|b| {
                        b.add_search(&query, now);
                        true
                    })
                    .map(|_| format!("Bookmarked the search {query}."))
                }
            }
            _ => match active {
                None => Err("Open a note first.".to_string()),
                Some(path) if id == "bookmarks:unbookmark-current-view" => self
                    .edit_bookmarks(|b| b.remove_file(&path))
                    .map(|removed| {
                        if removed {
                            format!("Removed the bookmark of {path}.")
                        } else {
                            format!("{path} is not bookmarked.")
                        }
                    }),
                Some(path) => self
                    .edit_bookmarks(|b| {
                        let new = !b.has_file(&path);
                        if new {
                            b.add_file(&path, None, now);
                        }
                        new
                    })
                    .map(|added| {
                        if added {
                            format!("Bookmarked {path}.")
                        } else {
                            format!("{path} is already bookmarked.")
                        }
                    }),
            },
        };
        self.status = Some(result.unwrap_or_else(|e| e).into());
        self.focus_active_editor(window, cx);
        cx.notify();
    }

    /// Keeps bookmarks pointing at a moved file or folder, as Obsidian does.
    pub(super) fn bookmarks_moved(&mut self, from: &str, to: &str) {
        if let Err(e) = self.edit_bookmarks(|b| b.rename(from, to)) {
            self.status = Some(e.into());
        }
    }

    fn open_bookmark(&mut self, b: &Bookmark, window: &mut Window, cx: &mut Context<Self>) {
        match &b.kind {
            Kind::File { path, subpath } => {
                if !self.vault.resolve(path).is_ok_and(|p| p.is_file()) {
                    self.status = Some(format!("{path} no longer exists.").into());
                } else {
                    let sub = subpath
                        .as_deref()
                        .map(|s| s.trim_start_matches('#').to_string())
                        .filter(|s| !s.is_empty());
                    self.go_to("", Some(path.clone()), "", sub, false, window, cx);
                }
            }
            Kind::Folder { path } => {
                self.expanded.insert(path.clone());
                self.reveal(path);
            }
            Kind::Search { query } => {
                self.open_search(window, cx);
                let query = query.clone();
                self.search_input
                    .update(cx, |input, cx| input.set_value(query, window, cx));
                self.run_search(cx);
            }
            Kind::Url { url } => cx.open_url(url),
            Kind::Group { .. } => {}
            Kind::Other { kind } => {
                self.status = Some(format!("RustNotes cannot open {kind} bookmarks yet.").into())
            }
        }
        cx.notify();
    }

    pub(super) fn render_bookmarks(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let message = |text: String| {
            div()
                .p_3()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
                .into_any_element()
        };
        let items = match &self.bookmarks.data {
            None => return message("Loading…".into()),
            Some(Err(e)) => return message(e.clone()),
            Some(Ok(b)) => b.items(),
        };
        if items.is_empty() {
            return message(
                "No bookmarks yet. Use \"Bookmarks: Bookmark…\" in the command palette.".into(),
            );
        }
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut next_id = 0usize;
        self.bookmark_rows(&items, 0, &mut next_id, &mut rows, cx);
        div()
            .id("bookmarks")
            .flex_1()
            .overflow_y_scroll()
            .py_1()
            .children(rows)
            .into_any_element()
    }

    fn bookmark_rows(
        &self,
        items: &[Bookmark],
        depth: usize,
        next_id: &mut usize,
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        for b in items {
            let theme = cx.theme();
            let id = *next_id;
            *next_id += 1;
            let group = matches!(b.kind, Kind::Group { .. });
            let missing = match &b.kind {
                Kind::File { path, .. } | Kind::Folder { path } => {
                    !self.vault.resolve(path).is_ok_and(|p| p.exists())
                }
                _ => false,
            };
            let hint = match &b.kind {
                Kind::Folder { .. } => Some("folder"),
                Kind::Search { .. } => Some("search"),
                Kind::Url { .. } => Some("link"),
                Kind::Other { .. } => Some("not supported"),
                _ => None,
            };
            let item = b.clone();
            rows.push(
                div()
                    .id(("bookmark", id))
                    .flex()
                    .items_center()
                    .gap_2()
                    .pl(px(12. + 16. * depth as f32))
                    .pr_2()
                    .py(px(3.))
                    .text_sm()
                    .when(group, |d| d.font_semibold())
                    .when(missing, |d| {
                        d.text_color(theme.muted_foreground).line_through()
                    })
                    .when(!group, |d| d.hover(|d| d.bg(theme.secondary)))
                    .child(div().flex_1().truncate().child(b.label()))
                    .when_some(hint, |d, h| {
                        d.child(div().text_xs().text_color(theme.muted_foreground).child(h))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                            this.open_bookmark(&item, window, cx)
                        }),
                    )
                    .into_any_element(),
            );
            if let Kind::Group { items } = &b.kind {
                self.bookmark_rows(items, depth + 1, next_id, rows, cx);
            }
        }
    }
}
