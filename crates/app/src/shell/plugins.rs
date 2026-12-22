//! WebAssembly plugins (`plugins` crate) in the app: loaded from the
//! plugins folder in the OS state folder (never from the vault), once for
//! the whole app ([`Plugins`], a global every window reads), leaving out
//! those turned off in Settings ▸ Plugins (`"disabledPlugins"` in
//! settings.json); [`reload`] after installing, removing or switching one.
//! Their commands are listed in the command palette as
//! "<Plugin>: <Command>". A command's actions are applied the usual way:
//! a selection change is one edit (one undo step), notes open as links do.
//! Plugins with `view:header` put images above notes ([`Shell::header_images`],
//! drawn by the reading view and Live Preview).

use super::{Pick, Shell};
use gpui::{App, Context, EntityInputHandler as _, Global, SharedString, Window};
use gpui_component::input::EditorState;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// `<state>/plugins`, one folder per plugin.
pub(super) fn plugins_dir() -> Option<PathBuf> {
    app_core::session::default_state_dir().map(|d| d.join("plugins"))
}

/// The plugins every window uses.
pub(super) struct Plugins {
    pub(super) host: Arc<plugins::Host>,
    /// Counts reloads, so cached results (header images) are redone.
    pub(super) generation: u64,
}

impl Global for Plugins {}

/// The settings file's list of plugins turned off.
pub(super) fn disabled() -> Vec<String> {
    crate::windows::known().disabled_plugins()
}

fn load_host() -> plugins::Host {
    match plugins_dir() {
        Some(dir) => plugins::Host::load_dir_except(&dir, &disabled()),
        None => plugins::Host::new(),
    }
}

/// Loads the plugins the first time a window opens; a message for the
/// status bar if some failed.
pub(super) fn ensure_loaded(cx: &mut App) -> Option<String> {
    if cx.has_global::<Plugins>() {
        return None;
    }
    let host = load_host();
    let warning = host
        .errors
        .first()
        .map(|(name, e)| format!("Plugin {name} was not loaded: {e}"));
    for (name, e) in &host.errors {
        eprintln!("plugin {name}: {e}");
    }
    cx.set_global(Plugins {
        host: Arc::new(host),
        generation: 0,
    });
    warning
}

/// Loads the plugins again (after an install, removal or switch) and
/// redraws every window.
pub(super) fn reload(cx: &mut App) {
    let generation = cx.try_global::<Plugins>().map_or(0, |p| p.generation + 1);
    cx.set_global(Plugins {
        host: Arc::new(load_host()),
        generation,
    });
    cx.refresh_windows();
}

pub(super) fn host(cx: &App) -> Arc<plugins::Host> {
    cx.try_global::<Plugins>()
        .map(|p| p.host.clone())
        .unwrap_or_else(|| Arc::new(plugins::Host::new()))
}

fn generation(cx: &App) -> u64 {
    cx.try_global::<Plugins>().map_or(0, |p| p.generation)
}

/// An image a plugin shows above a note.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct HeaderImage {
    pub(super) abs: PathBuf,
    pub(super) width: f32,
    pub(super) height: f32,
}

/// Header images of one note, and what they were made from: the front
/// matter, the vault's file list generation and the plugins' generation.
pub(super) type HeaderCache = std::cell::RefCell<
    std::collections::HashMap<String, ((String, u64, u64), Rc<Vec<HeaderImage>>)>,
>;

const IMAGE_EXTENSIONS: [&str; 8] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "avif"];

impl Shell {
    /// Plugin commands for the command palette.
    pub(super) fn plugin_picks(&self, query: &str, cx: &App) -> Vec<(SharedString, Pick)> {
        let host = host(cx);
        let all: Vec<(String, Pick)> = host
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
        let text = active
            .as_deref()
            .and_then(|p| self.docs.get(p))
            .map(|o| o.doc.text().to_string())
            .unwrap_or_default();
        let (property, resolve_link) = self.lookups(active.as_deref().unwrap_or_default(), &text);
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
            property,
            resolve_link,
        };
        let (actions, logs) = match host(cx).run(plugin, command, inputs) {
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
                // Only from rn_note_header.
                plugins::Action::HeaderImage { .. } => {}
            }
        }
        cx.notify();
    }

    /// A note's properties and links, for plugins: the property's values
    /// (one per line) and the vault file a link from the note points to.
    fn lookups(&self, path: &str, text: &str) -> (plugins::Lookup, plugins::Lookup) {
        let raw = ofm::frontmatter(text).map(|f| f.raw).unwrap_or_default();
        let props = ofm::properties(&raw);
        let property: plugins::Lookup = Box::new(move |name| {
            let p = props
                .iter()
                .find(|p| p.key == name)
                .or_else(|| props.iter().find(|p| p.key.eq_ignore_ascii_case(name)))?;
            (!p.null).then(|| p.values.join("\n"))
        });
        let table = self.link_table();
        let source = path.to_string();
        let resolve_link: plugins::Lookup = Box::new(move |link| {
            let target = app_core::links::property_link_target(link)?;
            app_core::links::resolve_target(&table, &target, &source)
        });
        (property, resolve_link)
    }

    /// Images the plugins put above the note `path` (text `text`), at
    /// their drawn size. Plugins run again only when the front matter, the
    /// vault's files or the plugins change.
    pub(super) fn header_images(&self, path: &str, text: &str, cx: &App) -> Rc<Vec<HeaderImage>> {
        let raw = ofm::frontmatter(text).map(|f| f.raw).unwrap_or_default();
        let key = (raw, self.live.generation(), generation(cx));
        if let Some((k, images)) = self.header_cache.borrow().get(path)
            && *k == key
        {
            return images.clone();
        }
        let host = host(cx);
        let images = if key.0.is_empty() || !host.plugins.iter().any(|p| p.header) {
            Vec::new()
        } else {
            let make = || {
                let (property, resolve_link) = self.lookups(path, text);
                plugins::Inputs {
                    active_note: Some(path.to_string()),
                    property,
                    resolve_link,
                    ..plugins::Inputs::default()
                }
            };
            let (actions, errors) = host.note_header(&make);
            for e in errors {
                eprintln!("plugin: {e}");
            }
            actions
                .into_iter()
                .filter_map(|a| match a {
                    plugins::Action::HeaderImage {
                        path,
                        max_width,
                        max_height,
                    } => self.header_image(&path, max_width as f32, max_height as f32),
                    _ => None,
                })
                .collect()
        };
        let images = Rc::new(images);
        self.header_cache
            .borrow_mut()
            .insert(path.to_string(), (key, images.clone()));
        images
    }

    /// An image file of the vault, scaled to fit `max_w` × `max_h`.
    fn header_image(&self, path: &str, max_w: f32, max_h: f32) -> Option<HeaderImage> {
        let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
        if !IMAGE_EXTENSIONS.contains(&ext.as_str()) {
            return None;
        }
        let abs = self.vault.resolve(path).ok()?;
        let (w, h) = match imagesize::size(&abs) {
            Ok(s) if s.width > 0 && s.height > 0 => (s.width as f32, s.height as f32),
            // SVGs and others without a readable header: a square.
            _ => (max_w, max_h),
        };
        let scale = (max_w / w).min(max_h / h).min(1.0);
        Some(HeaderImage {
            abs,
            width: (w * scale).round().max(1.0),
            height: (h * scale).round().max(1.0),
        })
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
