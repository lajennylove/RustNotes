//! The application menu: a ☰ button at the top left of the window that
//! opens File, Edit, View, Go, Vaults, Preferences and Help submenus. Each
//! item runs a command id (the same path as the command palette and
//! hotkeys), so the menu never has logic of its own. Hotkeys are shown next
//! to the items, from `.obsidian/hotkeys.json` and the defaults.

use super::{Shell, Side};
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div,
};
use gpui_component::Sizable as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use std::path::PathBuf;

/// (label, command id); `None` is a separator.
type Entry = Option<(&'static str, &'static str)>;

const FILE: &[Entry] = &[
    Some(("New note", "file-explorer:new-file")),
    Some(("New tab", "workspace:new-tab")),
    Some(("New folder", "file-explorer:new-folder")),
    Some(("New base", "bases:new-file")),
    Some(("New unique note", "zk-prefixer")),
    None,
    Some(("Open quick switcher…", "switcher:open")),
    Some(("Open today's daily note", "daily-notes")),
    None,
    Some(("Save", "editor:save-file")),
    Some(("Rename file", "workspace:edit-file-title")),
    Some(("Move file to…", "file-explorer:move-file")),
    Some(("Delete file", "app:delete-file")),
    Some(("File recovery…", "file-recovery:open")),
    None,
    Some(("Export to PDF…", "workspace:export-pdf")),
    Some(("Export to HTML…", "rustnotes:export-html")),
    Some(("Import from Notion…", "rustnotes:import-notion")),
    None,
    Some(("Close tab", "workspace:close")),
];

const EDIT: &[Entry] = &[
    Some(("Bold", "editor:toggle-bold")),
    Some(("Italic", "editor:toggle-italics")),
    Some(("Highlight", "editor:toggle-highlight")),
    None,
    Some(("Insert link", "editor:insert-link")),
    Some(("Insert wikilink", "editor:insert-wikilink")),
    Some(("Insert external image", "rustnotes:insert-external-image")),
    Some(("Insert template…", "insert-template")),
    Some(("Insert base", "bases:insert")),
    Some(("Add file property", "markdown:add-metadata-property")),
    None,
    Some(("Search in vault", "global-search:open")),
];

const VIEW: &[Entry] = &[
    Some(("Toggle reading view", "markdown:toggle-preview")),
    Some(("Show/hide properties", "rustnotes:toggle-properties")),
    Some(("Live Preview/Source mode", "editor:toggle-source")),
    None,
    Some(("Toggle left sidebar", "app:toggle-left-sidebar")),
    Some(("Toggle right sidebar", "app:toggle-right-sidebar")),
    Some(("Split right", "workspace:split-vertical")),
    Some(("Stack tabs", "workspace:toggle-stacked-tabs")),
    None,
    Some(("Graph view", "graph:open")),
    Some(("Local graph", "graph:open-local")),
    Some(("Outline", "outline:open")),
    Some(("Backlinks", "backlink:open")),
    Some(("Outgoing links", "outgoing-links:open")),
    Some(("Tags", "tag-pane:open")),
    Some(("Calendar", "calendar:open")),
    Some(("Bookmarks", "bookmarks:open")),
];

const GO: &[Entry] = &[
    Some(("Back", "app:go-back")),
    Some(("Forward", "app:go-forward")),
    None,
    Some(("Next tab", "workspace:next-tab")),
    Some(("Previous tab", "workspace:previous-tab")),
    None,
    Some(("Previous daily note", "daily-notes:goto-prev")),
    Some(("Next daily note", "daily-notes:goto-next")),
    Some((
        "Reveal file in explorer",
        "file-explorer:reveal-active-file",
    )),
];

/// Most recent vaults listed in the Vaults menu.
const RECENT_VAULTS: usize = 8;

impl Shell {
    /// The ☰ button and its menu.
    pub(super) fn render_app_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let shell = cx.entity().downgrade();
        let keys = self.hotkey_labels();
        let current = self.vault.root().to_path_buf();
        let side = self.sidebar.then_some(self.side);
        Button::new("app-menu")
            .ghost()
            .xsmall()
            .label("☰")
            .tooltip("Menu")
            .dropdown_menu(move |menu, window, cx| {
                let section = |title: &'static str, entries: &'static [Entry]| {
                    let shell = shell.clone();
                    let keys = keys.clone();
                    move |mut menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                        for entry in entries {
                            menu = match entry {
                                None => menu.separator(),
                                Some((label, id)) => menu.item(command_item(
                                    label,
                                    id,
                                    keys.get(*id).cloned(),
                                    shell.clone(),
                                )),
                            };
                        }
                        let _ = title;
                        menu
                    }
                };
                let vaults = {
                    let shell = shell.clone();
                    let current = current.clone();
                    move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
                        vault_menu(menu, &current, shell.clone())
                    }
                };
                let prefs = {
                    let shell = shell.clone();
                    move |menu: PopupMenu, window: &mut Window, cx: &mut Context<PopupMenu>| {
                        preferences_menu(menu, shell.clone(), window, cx)
                    }
                };
                let help = section("Help", HELP);
                let panel = |label: &'static str, which: Side| {
                    let shell = shell.clone();
                    PopupMenuItem::new(mark(side == Some(which), label)).on_click(
                        move |_, window, cx| {
                            let _ =
                                shell.update(cx, |shell, cx| shell.show_side(which, window, cx));
                        },
                    )
                };
                menu.min_w(gpui::px(200.))
                    .item(panel("Files", Side::Files))
                    .item(panel("Search", Side::Search))
                    .item(panel("Bookmarks", Side::Bookmarks))
                    .separator()
                    .submenu("File", window, cx, section("File", FILE))
                    .submenu("Edit", window, cx, section("Edit", EDIT))
                    .submenu("View", window, cx, section("View", VIEW))
                    .submenu("Go", window, cx, section("Go", GO))
                    .separator()
                    .submenu("Vaults", window, cx, vaults)
                    .submenu("Preferences", window, cx, prefs)
                    .submenu("Help", window, cx, help)
            })
            .into_any_element()
    }

    /// Hotkey text per command id, for the menu.
    fn hotkey_labels(&self) -> std::rc::Rc<std::collections::HashMap<&'static str, String>> {
        let mut out = std::collections::HashMap::new();
        for c in app_core::commands::COMMANDS {
            if let Some(k) = self.keymap.hotkeys(c.id).first() {
                out.insert(c.id, k.label(cfg!(target_os = "macos")));
            }
        }
        std::rc::Rc::new(out)
    }
}

const HELP: &[Entry] = &[
    Some(("Command palette…", "command-palette:open")),
    Some(("Change theme…", "theme:switch")),
    None,
    Some(("Check for updates…", "rustnotes:check-for-updates")),
    Some(("Crash reports…", "rustnotes:open-crash-reports")),
    None,
    Some(("About RustNotes", "rustnotes:about")),
];

fn command_item(
    label: &'static str,
    id: &'static str,
    keys: Option<String>,
    shell: WeakEntity<Shell>,
) -> PopupMenuItem {
    let text = match keys {
        Some(k) => format!("{label}    {k}"),
        None => label.to_string(),
    };
    PopupMenuItem::new(text).on_click(move |_, window, cx| {
        let _ = shell.update(cx, |shell, cx| shell.run_command(id, window, cx));
    })
}

/// Manage vaults, then the most recently opened ones (the current one
/// checked).
fn vault_menu(
    mut menu: PopupMenu,
    current: &std::path::Path,
    shell: WeakEntity<Shell>,
) -> PopupMenu {
    let manage = shell.clone();
    menu = menu
        .item(
            PopupMenuItem::new("Manage vaults…").on_click(move |_, window, cx| {
                let _ = manage.update(cx, |shell, cx| {
                    shell.run_command("app:open-vault", window, cx)
                });
            }),
        )
        .separator();
    let settings = crate::windows::known();
    let entries = settings.vaults();
    if entries.is_empty() {
        return menu.item(PopupMenuItem::new("No other vaults yet").disabled(true));
    }
    for entry in entries.into_iter().take(RECENT_VAULTS) {
        let path: PathBuf = entry.path.clone();
        let is_current = app_core::vaults::same(&entry.path, current);
        menu = menu.item(
            PopupMenuItem::new(mark(is_current, &entry.name())).on_click(move |_, _, cx| {
                match crate::windows::open_vault(&path, cx) {
                    Ok(task) => task.detach(),
                    Err(e) => crate::windows::open_manager(Some(e), cx),
                }
            }),
        );
    }
    menu
}

/// A text check mark: gpui-component's check icon needs icon assets the
/// app does not ship.
fn mark(on: bool, label: &str) -> String {
    format!("{}{label}", if on { "✓  " } else { "    " })
}

/// Themes, checked by the current choice.
fn preferences_menu(
    menu: PopupMenu,
    shell: WeakEntity<Shell>,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let current = super::theme::saved_theme();
    let mut names: Vec<(String, Option<String>)> = vec![("Follow system appearance".into(), None)];
    for name in super::theme::all_names(cx) {
        names.push((name.clone(), Some(name)));
    }
    let palette = shell.clone();
    menu.submenu("Theme", window, cx, move |mut menu, _, cx| {
        // A menu closed while an entry is hovered sends no hover end: put
        // the saved theme back when it goes (a choice has ended the preview
        // already).
        let released = shell.clone();
        cx.on_release(move |_, cx| {
            let _ = released.update(cx, |shell, cx| shell.end_theme_preview(cx));
        })
        .detach();
        for (i, (label, name)) in names.clone().into_iter().enumerate() {
            let checked = name == current;
            let text = mark(checked, &label);
            // Hovering an entry previews its theme; leaving the entries puts
            // the saved theme back unless one is clicked.
            let hover_shell = shell.clone();
            let hover_name = name.clone();
            let row = PopupMenuItem::element(move |_, _| {
                let shell = hover_shell.clone();
                let name = hover_name.clone();
                div()
                    .id(("theme-entry", i))
                    .w_full()
                    .child(text.clone())
                    .on_hover(move |hovered: &bool, _, cx| {
                        let name = name.clone();
                        let hovered = *hovered;
                        let _ = shell.update(cx, |shell, cx| {
                            if hovered {
                                shell.preview_theme(name, cx);
                            } else {
                                shell.end_theme_preview_soon(cx);
                            }
                        });
                    })
            });
            let shell = shell.clone();
            menu = menu.item(row.on_click(move |_, _, cx| {
                let name = name.clone();
                let _ = shell.update(cx, |shell, cx| shell.choose_theme(name, cx));
            }));
        }
        menu
    })
    .item(PopupMenuItem::new("Hotkeys…").on_click({
        let palette = palette.clone();
        move |_, window, cx| {
            let _ = palette.update(cx, |shell, cx| {
                shell.run_command("app:open-settings", window, cx)
            });
        }
    }))
    .item(PopupMenuItem::new("Extensions…").on_click({
        let palette = palette.clone();
        move |_, window, cx| {
            let _ = palette.update(cx, |shell, cx| {
                shell.run_command("rustnotes:open-extensions", window, cx)
            });
        }
    }))
    .item(PopupMenuItem::new("Edit themes…").on_click({
        let palette = palette.clone();
        move |_, window, cx| {
            let _ = palette.update(cx, |shell, cx| {
                shell.run_command("rustnotes:open-theme-settings", window, cx)
            });
        }
    }))
    .item(PopupMenuItem::new("Plugins…").on_click({
        let palette = palette.clone();
        move |_, window, cx| {
            let _ = palette.update(cx, |shell, cx| {
                shell.run_command("rustnotes:open-plugin-settings", window, cx)
            });
        }
    }))
    .item(
        PopupMenuItem::new(mark(
            crate::windows::known().updates_enabled(),
            "Check for updates automatically",
        ))
        .on_click(move |_, window, cx| {
            let _ = palette.update(cx, |shell, cx| {
                shell.run_command("rustnotes:toggle-update-checks", window, cx)
            });
        }),
    )
}
