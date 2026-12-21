//! Slash commands (Obsidian's core plugin "Slash commands", on when
//! `.obsidian/core-plugins.json` turns it on): a `/` typed at the start of a
//! line or after a space opens the command list; a pick removes the `/` and
//! runs the command, Esc keeps it.

use super::{Overlay, Shell};
use gpui::{Context, EntityInputHandler as _, Window};

/// Where a single `/` was just typed into `old` to make `new`, when it
/// starts a line or follows whitespace.
pub(super) fn typed_at(old: &str, new: &str) -> Option<usize> {
    if new.len() != old.len() + 1 {
        return None;
    }
    let at = old
        .bytes()
        .zip(new.bytes())
        .position(|(a, b)| a != b)
        .unwrap_or(old.len());
    if new.as_bytes()[at] != b'/' || old[at..] != new[at + 1..] {
        return None;
    }
    let before = old[..at].chars().next_back();
    before.is_none_or(char::is_whitespace).then_some(at)
}

impl Shell {
    pub(super) fn slash_typed(
        &mut self,
        path: String,
        at: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on = std::fs::read_to_string(self.vault.root().join(".obsidian/core-plugins.json"))
            .is_ok_and(|j| app_core::appsettings::core_plugin_enabled(&j, "slash-command"));
        if on && self.overlay.is_none() {
            self.show_overlay(Overlay::Slash { path, at }, window, cx);
        }
    }

    pub(super) fn run_slash(
        &mut self,
        path: &str,
        at: usize,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(open) = self.docs.get(path) {
            open.editor.update(cx, |state, cx| {
                let text = state.value().to_string();
                if text.get(at..at + 1) == Some("/") {
                    let u = text[..at].encode_utf16().count();
                    state.replace_text_in_range(Some(u..u + 1), "", window, cx);
                }
            });
        }
        self.focus_active_editor(window, cx);
        if app_core::commands::find(id).is_some() {
            self.run_command(id, window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::typed_at;

    #[test]
    fn slash_at_line_start_or_after_space() {
        assert_eq!(typed_at("", "/"), Some(0));
        assert_eq!(typed_at("a\n", "a\n/"), Some(2));
        assert_eq!(typed_at("a b", "a /b"), Some(2));
        assert_eq!(typed_at("ab", "a/b"), None);
        assert_eq!(typed_at("a", "ab"), None);
        assert_eq!(typed_at("", "//"), None);
    }
}
