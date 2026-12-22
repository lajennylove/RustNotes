//! App-wide actions that work in every window, and with none open: Quit on
//! every OS, and on macOS the menu bar (application and Window menus) with
//! Hide, Hide Others, Show All, Minimize and Zoom.
//!
//! Vault windows also run `rustnotes:quit` through their own keymap (so
//! `.obsidian/hotkeys.json` can add keys for it); this binding is what the
//! vault manager, and macOS with no window open, rely on.

use gpui::{App, KeyBinding, actions};
use std::sync::atomic::{AtomicBool, Ordering};

actions!(rustnotes, [Quit, Hide, HideOthers, ShowAll, Minimize, Zoom]);

static QUITTING: AtomicBool = AtomicBool::new(false);

/// Quits once, however many key handlers asked (each window's keymap and
/// the app-wide binding may both see the same press). Every vault window
/// saves its notes through its `on_app_quit` hook.
pub fn quit(cx: &mut App) {
    if !QUITTING.swap(true, Ordering::SeqCst) {
        cx.quit();
    }
}

pub fn init(cx: &mut App) {
    cx.on_action(|_: &Quit, cx| quit(cx));
    cx.bind_keys(bindings());
    if cfg!(target_os = "macos") {
        mac_menus(cx);
    }
}

/// The app-wide key bindings. `KeyBinding::new` panics on a keystroke it
/// cannot parse, and it does not know `secondary-` (no OS given), so the
/// keys are spelled per platform; a test builds them on every OS.
fn bindings() -> Vec<KeyBinding> {
    if cfg!(target_os = "macos") {
        vec![
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-h", Hide, None),
            KeyBinding::new("cmd-alt-h", HideOthers, None),
            KeyBinding::new("cmd-m", Minimize, None),
        ]
    } else {
        vec![KeyBinding::new("ctrl-q", Quit, None)]
    }
}

fn mac_menus(cx: &mut App) {
    use gpui::{Menu, MenuItem, SystemMenuType};
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Minimize, cx| {
        if let Some(w) = cx.active_window() {
            let _ = w.update(cx, |_, window, _| window.minimize_window());
        }
    });
    cx.on_action(|_: &Zoom, cx| {
        if let Some(w) = cx.active_window() {
            let _ = w.update(cx, |_, window, _| window.zoom_window());
        }
    });
    cx.set_menus([
        Menu {
            name: "RustNotes".into(),
            items: vec![
                MenuItem::os_submenu("Services", SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Hide RustNotes", Hide),
                MenuItem::action("Hide Others", HideOthers),
                MenuItem::action("Show All", ShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit RustNotes", Quit),
            ],
            disabled: false,
        },
        Menu {
            name: "Window".into(),
            items: vec![
                MenuItem::action("Minimize", Minimize),
                MenuItem::action("Zoom", Zoom),
            ],
            disabled: false,
        },
    ]);
}

#[cfg(test)]
mod tests {
    #[test]
    fn key_bindings_parse() {
        assert!(!super::bindings().is_empty());
        for keys in ["cmd-q", "cmd-h", "cmd-alt-h", "cmd-m", "ctrl-q"] {
            gpui::Keystroke::parse(keys).unwrap();
        }
    }
}
