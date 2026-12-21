//! File recovery: snapshots of notes in the OS state folder
//! (`app_core::recovery`), taken when a note is opened and saved, and a
//! picker that puts a snapshot's text back into the editor as one undo step.

use super::{Overlay, Pick, Shell};
use app_core::recovery::{self, Recovery};
use gpui::{Context, EntityInputHandler as _, SharedString, Window};

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// The store for this vault, with snapshots past their history removed (on
/// a background thread).
pub(super) fn open(root: &std::path::Path) -> Option<Recovery> {
    let dir = app_core::session::default_state_dir()?;
    let store = Recovery::new(&dir, root).ok()?;
    let pruner = store.clone();
    std::thread::spawn(move || pruner.prune(now_ms(), recovery::HISTORY_MS));
    Some(store)
}

impl Shell {
    /// Snapshots `text` of `path`; `interval` 0 takes one whenever the text
    /// differs from the newest snapshot.
    pub(super) fn snapshot(&self, path: &str, text: &str, interval: i64) {
        if let Some(store) = &self.recovery
            && path.to_ascii_lowercase().ends_with(".md")
        {
            let _ = store.snapshot(path, text, now_ms(), interval);
        }
    }

    pub(super) fn open_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.workspace.active_path().map(str::to_string) else {
            self.status = Some("Open a note to see its snapshots.".into());
            return;
        };
        if self.recovery.is_none() {
            self.status = Some("File recovery has no state folder on this system.".into());
            return;
        }
        // Snapshot the current text first, so a restore can be undone from
        // here too.
        if let Some(open) = self.docs.get(&path) {
            self.snapshot(&path, open.doc.text(), 0);
        }
        self.show_overlay(Overlay::Recovery { path }, window, cx);
    }

    pub(super) fn recovery_picks(&self, path: &str) -> Vec<(SharedString, Pick)> {
        let Some(store) = &self.recovery else {
            return Vec::new();
        };
        let current = self
            .docs
            .get(path)
            .map(|o| o.doc.text().to_string())
            .unwrap_or_default();
        let tz = jiff::tz::TimeZone::system();
        let list = store.list(path);
        if list.is_empty() {
            return vec![("No snapshots of this note yet".into(), Pick::Cancel)];
        }
        list.into_iter()
            .map(|s| {
                let when = jiff::Timestamp::from_millisecond(s.ms)
                    .map(|t| {
                        t.to_zoned(tz.clone())
                            .strftime("%b %d, %Y %H:%M:%S")
                            .to_string()
                    })
                    .unwrap_or_default();
                let delta = store
                    .read(path, s.ms)
                    .map(|t| recovery::line_delta(&current, &t))
                    .unwrap_or_default();
                (
                    format!("{when}  ·  {}  ·  {delta}", size(s.len)).into(),
                    Pick::Restore {
                        path: path.to_string(),
                        ms: s.ms,
                    },
                )
            })
            .collect()
    }

    /// Puts snapshot `ms` of `path` into its editor; only the changed bytes
    /// are replaced, so Undo brings the current text back.
    pub(super) fn restore_snapshot(
        &mut self,
        path: &str,
        ms: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(text) = self.recovery.as_ref().and_then(|s| s.read(path, ms).ok()) else {
            self.status = Some("That snapshot is gone.".into());
            return;
        };
        if self
            .workspace
            .pane()
            .active_tab()
            .is_some_and(|t| t.reading)
        {
            self.workspace.toggle_reading();
        }
        if !self.ensure_doc(path, window, cx) {
            return;
        }
        let Some(open) = self.docs.get(path) else {
            return;
        };
        open.editor.update(cx, |state, cx| {
            let old = state.value().to_string();
            let (range, new) = super::toolbar::minimal_edit(&old, 0..old.len(), &text);
            let utf16 = |i: usize| old[..i].encode_utf16().count();
            state.replace_text_in_range(
                Some(utf16(range.start)..utf16(range.end)),
                new,
                window,
                cx,
            );
        });
        self.focus_active_editor(window, cx);
        self.status = Some("Snapshot restored; Undo brings the previous text back.".into());
        cx.notify();
    }
}

fn size(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else {
        format!("{:.1} KB", n as f64 / 1024.0)
    }
}
