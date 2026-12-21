//! WebAssembly plugins (`plugins` crate) in the app: loaded from the
//! plugins folder in the OS state folder (never from the vault) when a
//! window opens, their commands listed in the command palette as
//! "<Plugin>: <Command>". A command's actions are applied the usual way:
//! a selection change is one edit (one undo step), notes open as links do.

use super::{Pick, Shell};
use gpui::{Context, EntityInputHandler as _, SharedString, Window};
use gpui_component::input::EditorState;
use std::path::PathBuf;
use std::sync::Arc;

/// `<state>/plugins`, one folder per plugin.
pub(super) fn plugins_dir() -> Option<PathBuf> {
    app_core::session::default_state_dir().map(|d| d.join("plugins"))
}

/// Loads the installed plugins; a message for the status bar if some failed.
pub(super) fn load() -> (Arc<plugins::Host>, Option<String>) {
    let Some(dir) = plugins_dir() else {
        return (Arc::new(plugins::Host::new()), None);
    };
    let host = plugins::Host::load_dir(&dir);
    let warning = host
        .errors
        .first()
        .map(|(name, e)| format!("Plugin {name} was not loaded: {e}"));
    for (name, e) in &host.errors {
        eprintln!("plugin {name}: {e}");
    }
    (Arc::new(host), warning)
}

impl Shell {
    /// Plugin commands for the command palette.
    pub(super) fn plugin_picks(&self, query: &str) -> Vec<(SharedString, Pick)> {
        let all: Vec<(String, Pick)> = self
            .plugins
            .plugins
            .iter()
            .flat_map(|p| {
                p.commands.iter().map(|c| {
                    (
                        format!("{}: {}", p.manifest.name, c.name),
                        Pick::Plugin {
                            plugin: p.manifest.id.clone(),
                            command: c.id.clone(),
                        },
                    )
                })
            })
            .collect();
        if query.trim().is_empty() {
            return all.into_iter().map(|(l, p)| (l.into(), p)).collect();
        }
        let labels: Vec<&str> = all.iter().map(|(l, _)| l.as_str()).collect();
        app_core::fuzzy::rank(query, &labels, super::OVERLAY_RESULTS)
            .into_iter()
            .map(|(i, _)| (all[i].0.clone().into(), all[i].1.clone()))
            .collect()
    }

    pub(super) fn run_plugin(
        &mut self,
        plugin: &str,
        command: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.workspace.active_path().map(str::to_string);
        let reading = self.workspace.pane().active_tab().is_none_or(|t| t.reading);
        let editor = active
            .as_deref()
            .and_then(|p| self.docs.get(p))
            .filter(|_| !reading)
            .map(|o| o.editor.clone());
        let selection = editor.as_ref().and_then(|e| {
            let state = e.read(cx);
            let range = state.selected_range();
            (!range.is_empty()).then(|| state.value()[range].to_string())
        });
        let vault = self.vault.clone();
        let inputs = plugins::Inputs {
            active_note: active,
            selection,
            note_paths: self
                .live
                .files()
                .into_iter()
                .map(|f| f.rel)
                .filter(|p| p.ends_with(".md"))
                .collect(),
            read_note: Box::new(move |p| {
                vault
                    .read(p)
                    .ok()
                    .map(|c| String::from_utf8_lossy(&c.bytes).into_owned())
            }),
        };
        let (actions, logs) = match self.plugins.run(plugin, command, inputs) {
            Ok(r) => r,
            Err(e) => {
                self.status = Some(e.into());
                cx.notify();
                return;
            }
        };
        for line in logs {
            eprintln!("plugin {plugin}: {line}");
        }
        for action in actions {
            match action {
                plugins::Action::Status(s) => self.status = Some(s.into()),
                plugins::Action::OpenNote(p) => {
                    if self.live.files().iter().any(|f| f.rel == p) {
                        self.open(&p, false, window, cx);
                    } else {
                        self.status = Some(format!("{p} does not exist").into());
                    }
                }
                plugins::Action::ReplaceSelection(text) => match &editor {
                    Some(e) => replace_selection(e, &text, window, cx),
                    None => self.status = Some("The plugin needs a note open for editing.".into()),
                },
            }
        }
        cx.notify();
    }

    pub(super) fn open_plugins_folder(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = plugins_dir() else {
            return;
        };
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.status = Some(format!("Cannot create {}: {e}", dir.display()).into());
            return;
        }
        cx.open_with_system(&dir);
    }
}

/// Replaces the editor's selection with `text`, changing only the bytes
/// that differ, in one call (one undo step); the new text stays selected.
fn replace_selection(
    editor: &gpui::Entity<EditorState>,
    text: &str,
    window: &mut Window,
    cx: &mut Context<Shell>,
) {
    editor.update(cx, |state, cx| {
        let value = state.value().to_string();
        let sel = state.selected_range();
        let (range, new) = super::toolbar::minimal_edit(&value, sel.clone(), text);
        let utf16 = |i: usize| value[..i].encode_utf16().count();
        state.replace_text_in_range(Some(utf16(range.start)..utf16(range.end)), new, window, cx);
        state.set_selected_range(sel.start..sel.start + text.len(), cx);
    });
}
