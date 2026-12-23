//! RustNotes desktop app: `rustnotes-app [path-to-vault]`.
//!
//! Without a path it reopens the vault used last, or shows the vault
//! manager. The UI is a thin GPUI shell over `app_core` (documents,
//! workspace, commands, hotkeys) and the core crates. Editing uses
//! gpui-component's code editor (Apache-2.0) with Markdown highlighting.

// A GUI program on Windows: no console window beside the app. Debug builds
// keep the console for their log output.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod appmenu;
mod icons;
mod loading;
mod manager;
mod shell;
mod windows;

use gpui::App;
use std::path::PathBuf;

fn main() {
    shell::updates::install_crash_hook();
    let arg = std::env::args().nth(1).map(PathBuf::from);
    // The title bar's window buttons (`icons.rs`).
    let app = gpui_platform::application().with_assets(icons::Icons);
    // macOS keeps the app running with no windows: clicking its Dock icon
    // then shows the vault manager.
    app.on_reopen(|cx: &mut App| {
        if cx.windows().is_empty() {
            windows::open_manager(None, cx);
        }
    });
    app.run(move |cx: &mut App| {
        gpui_component::init(cx);
        shell::theme::init(cx);
        shell::init(cx);
        appmenu::init(cx);
        windows::init(cx);
        // Not checked here: a vault on a sleeping network share would keep
        // every window from showing. Its window checks it in the background.
        let target = arg.or_else(|| windows::known().last_vault());
        match target {
            Some(path) => match windows::open_vault(&path, cx) {
                Ok(task) => task.detach(),
                Err(e) => windows::open_manager(Some(e), cx),
            },
            None => windows::open_manager(None, cx),
        }
        cx.activate(true);
        shell::updates::check_at_startup(cx);
    });
}
