//! RustNotes desktop app: `rustnotes-app <path-to-vault>`.
//!
//! The UI is a thin GPUI shell over `app_core` (documents, workspace,
//! commands, hotkeys) and the core crates. Editing uses gpui-component's
//! code editor (Apache-2.0) with Markdown highlighting.

mod shell;

use gpui::{App, AppContext as _, Bounds, TaskExt as _, WindowBounds, WindowOptions, px, size};
use std::path::PathBuf;

fn main() {
    let Some(path) = std::env::args().nth(1).map(PathBuf::from) else {
        eprintln!("usage: rustnotes-app <path-to-vault>");
        std::process::exit(2);
    };
    let vault = match vault::Vault::open(&path) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("cannot open vault {}: {e}", path.display());
            std::process::exit(1);
        }
    };

    gpui_platform::application().run(move |cx: &mut App| {
        gpui_component::init(cx);
        shell::theme::init(cx);
        let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
        let title = vault
            .root()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "RustNotes".into());
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(gpui::TitlebarOptions {
                    title: Some(format!("{title} - RustNotes").into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|cx| shell::Shell::new(vault, window, cx));
                cx.new(|cx| gpui_component::Root::new(view, window, cx))
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
