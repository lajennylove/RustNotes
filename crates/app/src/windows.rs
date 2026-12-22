//! The app's windows: one per open vault, plus the vault manager. Opening a
//! vault that already has a window brings that window forward.

use crate::{loading, manager};
use app_core::settings::{self, Settings};
use app_core::vaults;
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Global, Task, WindowBounds, WindowHandle,
    WindowOptions, px, size,
};
use gpui_component::{Root, TitleBar};
use std::path::{Path, PathBuf};

/// The app id on Linux (Wayland app id, X11 WM_CLASS): desktops match it to
/// `rustnotes.desktop` for the icon and name.
const APP_ID: &str = "rustnotes";

#[derive(Default)]
struct Open {
    vaults: Vec<(PathBuf, AnyWindowHandle)>,
    manager: Option<AnyWindowHandle>,
}

impl Global for Open {}

pub fn init(cx: &mut App) {
    cx.set_global(Open::default());
    cx.on_window_closed(|cx, id| {
        let open = cx.global_mut::<Open>();
        open.vaults.retain(|(_, w)| w.window_id() != id);
        if open.manager.is_some_and(|w| w.window_id() == id) {
            open.manager = None;
        }
    })
    .detach();
}

/// Options for every app window: the app draws its own title bar
/// (gpui-component's `TitleBar`, themed, with the window buttons on Windows
/// and Linux and the traffic lights inside it on macOS), so the content uses
/// the whole window. Linux windows draw their own frame for it (`Root` adds
/// the border, shadow and resize edges). `title` is still the OS window
/// title (taskbar, window switcher).
fn window_options(bounds: Bounds<gpui::Pixels>, title: String) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some(title.into()),
            ..TitleBar::title_bar_options()
        }),
        app_id: Some(APP_ID.into()),
        window_decorations: cfg!(target_os = "linux").then_some(gpui::WindowDecorations::Client),
        ..TitleBar::window_options()
    }
}

/// Where app-wide settings (and the vault list) live, if anywhere.
pub fn settings_file() -> Option<PathBuf> {
    app_core::session::default_state_dir().map(|d| settings::settings_file(&d))
}

/// The known vaults, as saved.
pub fn known() -> Settings {
    settings_file()
        .map(|f| Settings::load(&f))
        .unwrap_or_default()
}

/// Rereads the settings, changes them and writes them back.
pub fn update_settings(change: impl FnOnce(&mut Settings)) -> Result<(), String> {
    let file = settings_file().ok_or("No folder for app settings on this system.")?;
    Settings::update(&file, change)
        .map(|_| ())
        .map_err(|e| format!("Cannot save the vault list: {e}"))
}

/// Whether a vault has a window open.
pub fn is_open(path: &Path, cx: &App) -> bool {
    cx.global::<Open>()
        .vaults
        .iter()
        .any(|(p, _)| vaults::same(p, path))
}

/// Opens a vault in a new window, or brings its window forward. The task
/// finishes once the window is there.
pub fn open_vault(path: &Path, cx: &mut App) -> Result<Task<()>, String> {
    let path = vaults::absolute(path);
    let existing = cx
        .global::<Open>()
        .vaults
        .iter()
        .find(|(p, _)| vaults::same(p, &path))
        .map(|(_, w)| *w);
    // A failure to record the vault must not stop it from opening.
    let _ = update_settings(|s| s.touch_vault(&path, vaults::now_ms()));
    if let Some(window) = existing {
        let _ = window.update(cx, |_, window, _| window.activate_window());
        return Ok(Task::ready(()));
    }
    // The folder is checked and read in the background (`loading.rs`): a
    // network share can take many seconds to answer, and the window shows a
    // loading screen meanwhile. Failures close it and show the manager.
    let title = vaults::name(&path);
    let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
    let task = cx.open_window(
        window_options(bounds, format!("{title} - RustNotes")),
        move |window, cx| {
            let handle = window.window_handle();
            cx.global_mut::<Open>().vaults.push((path.clone(), handle));
            let view = cx.new(|cx| loading::VaultWindow::new(path, window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        },
    );
    Ok(cx.spawn(async move |_| {
        if let Err(e) = task.await {
            eprintln!("cannot open window: {e}");
        }
    }))
}

/// Shows the vault manager, bringing it forward if it is open, with an
/// optional message (such as why a vault could not open).
pub fn open_manager(message: Option<String>, cx: &mut App) {
    open_manager_task(message, cx).detach();
}

/// [`open_manager`], finishing once the manager's window is there (close
/// another window only then: with no window left, Windows quits the app).
pub fn open_manager_task(message: Option<String>, cx: &mut App) -> Task<()> {
    if let Some(window) = cx.global::<Open>().manager {
        let shown = window
            .update(cx, |root, window, cx| {
                window.activate_window();
                if let (Some(m), Ok(root)) = (message.clone(), root.downcast::<Root>())
                    && let Ok(view) = root.read(cx).view().clone().downcast::<manager::Manager>()
                {
                    view.update(cx, |v, cx| v.show_error(m, cx));
                }
            })
            .is_ok();
        if shown {
            return Task::ready(());
        }
    }
    let bounds = Bounds::centered(None, size(px(880.), px(560.)), cx);
    let task: Task<anyhow::Result<WindowHandle<Root>>> = cx.open_window(
        window_options(bounds, "Vaults - RustNotes".into()),
        move |window, cx| {
            cx.global_mut::<Open>().manager = Some(window.window_handle());
            let view = cx.new(|cx| manager::Manager::new(message, window, cx));
            cx.new(|cx| Root::new(view, window, cx))
        },
    );
    cx.spawn(async move |_| {
        if let Err(e) = task.await {
            eprintln!("cannot open the vault manager: {e}");
        }
    })
}
