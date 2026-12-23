//! Auto-update and crash reports in the desktop app. The logic is in the
//! `update` crate (release feed, signature, download, install) and
//! `app_core::crash` (reports on disk, issue links); this module keeps the
//! app-wide state and draws it.
//!
//! Updates: once a day (when turned on and the build names a repository)
//! the latest release is looked up on the background executor; a newer one
//! shows in every window's status bar. Installing downloads the installer,
//! checks its hash, saves everything and quits while a helper installs it
//! and starts RustNotes again. Unsigned feeds only link to the release page.
//!
//! Crash reports: a panic hook writes a report to the state folder (never a
//! vault). On the next start the first window asks whether to send it,
//! which opens a prefilled GitHub issue for the user to review.

use super::{Overlay, Pick, Shell};
use app_core::crash;
use gpui::{App, Context, MouseButton, SharedString, Window, div, prelude::*};
use gpui_component::ActiveTheme as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const CHECK_EVERY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone)]
enum State {
    Idle,
    /// `manual`: asked for from the menu, so the outcome is shown.
    Checking {
        manual: bool,
    },
    UpToDate {
        manual: bool,
    },
    Failed {
        error: String,
        manual: bool,
    },
    Available(Box<update::Available>),
    Downloading {
        version: String,
        done: u64,
        total: u64,
    },
    Ready {
        version: String,
        file: PathBuf,
    },
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::Idle));
static CRASH_ASKED: AtomicBool = AtomicBool::new(false);

fn state() -> State {
    STATE.lock().unwrap().clone()
}

fn set_state(s: State) {
    *STATE.lock().unwrap() = s;
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn crash_dir() -> Option<PathBuf> {
    app_core::session::default_state_dir().map(|d| crash::dir(&d))
}

// -- Crash reports ----------------------------------------------------------

/// Writes a report for every panic that is not caught by a renderer's own
/// guard (`math::catching`, `diagram::catching`), then runs the default
/// hook.
pub fn install_crash_hook() {
    let Some(dir) = crash_dir() else {
        return;
    };
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !math::catching() && !diagram::catching() && !export::catching() {
            let _ = crash::write(&dir, &report_for(info));
        }
        previous(info);
    }));
}

fn report_for(info: &std::panic::PanicHookInfo) -> crash::Report {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".into());
    let location = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_default();
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    let vaults: Vec<PathBuf> = crate::windows::known()
        .vaults()
        .into_iter()
        .map(|e| e.path)
        .collect();
    crash::Report {
        time_ms: now_ms(),
        version: VERSION.into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        thread: std::thread::current().name().unwrap_or("unnamed").into(),
        message,
        location,
        backtrace: std::backtrace::Backtrace::force_capture().to_string(),
    }
    .redacted(home.as_deref(), &vaults)
}

/// Stops asking about reports already answered (`x.md` becomes `x.md.seen`;
/// the files stay for the user).
fn mark_seen(reports: &[PathBuf]) {
    for r in reports {
        let mut seen = r.clone().into_os_string();
        seen.push(".seen");
        let _ = std::fs::rename(r, seen);
    }
}

fn pending_reports() -> Vec<PathBuf> {
    crash_dir().map(|d| crash::pending(&d)).unwrap_or_default()
}

// -- Updates ----------------------------------------------------------------

fn install_kind() -> update::Install {
    std::env::current_exe()
        .map(|e| update::Install::detect(&e))
        .unwrap_or(update::Install::Dev)
}

/// Looks for an update at startup when turned on and not done in the last
/// day.
pub fn check_at_startup(cx: &mut App) {
    let settings = crate::windows::known();
    if update::Source::built_in().is_none() || !settings.updates_enabled() {
        return;
    }
    let due = settings
        .last_update_check()
        .is_none_or(|t| now_ms() - t >= CHECK_EVERY_MS);
    if due {
        check(false, cx);
    }
}

fn check(manual: bool, cx: &mut App) {
    let Some(source) = update::Source::built_in() else {
        set_state(State::Failed {
            error: "this build has no release feed".into(),
            manual,
        });
        cx.refresh_windows();
        return;
    };
    if matches!(
        state(),
        State::Checking { .. } | State::Downloading { .. } | State::Ready { .. }
    ) {
        return;
    }
    set_state(State::Checking { manual });
    cx.refresh_windows();
    let task = cx.background_spawn(async move { update::check(&source, VERSION, &install_kind()) });
    cx.spawn(async move |cx| {
        let result = task.await;
        let ok = result.is_ok();
        set_state(match result {
            Ok(None) => State::UpToDate { manual },
            Ok(Some(found)) => State::Available(Box::new(found)),
            Err(error) => State::Failed { error, manual },
        });
        if ok {
            let _ = crate::windows::update_settings(|s| s.set_last_update_check(now_ms()));
        }
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
}

fn download(cx: &mut App) {
    let State::Available(found) = state() else {
        return;
    };
    let (Some(asset), Some(dir)) = (
        found.asset.clone(),
        app_core::session::default_state_dir().map(|d| d.join("updates")),
    ) else {
        return;
    };
    let version = found.manifest.version.clone();
    set_state(State::Downloading {
        version: version.clone(),
        done: 0,
        total: asset.size,
    });
    let v = version.clone();
    let task = cx.background_spawn(async move {
        update::download(&asset, &dir, &|done, total| {
            set_state(State::Downloading {
                version: v.clone(),
                done,
                total,
            })
        })
    });
    // Redraws the progress while the download runs.
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            if !matches!(state(), State::Downloading { .. }) {
                break;
            }
            cx.update(|cx| cx.refresh_windows());
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        let result = task.await;
        set_state(match result {
            Ok(file) => State::Ready { version, file },
            Err(error) => State::Failed {
                error,
                manual: true,
            },
        });
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
}

/// Starts the installer helper and quits (everything is saved on quit).
fn restart(file: &Path, cx: &mut App) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    match update::install(&install_kind(), file, &exe, std::process::id())? {
        update::Started::Quit => cx.quit(),
        update::Started::OpenFile(f) => cx.open_with_system(&f),
    }
    Ok(())
}

impl Shell {
    /// Asks once per run, in the first window, about crash reports left
    /// by an earlier run.
    pub(super) fn ask_about_crashes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.is_some() || CRASH_ASKED.swap(true, Ordering::Relaxed) {
            return;
        }
        if !crate::windows::known().ask_about_crashes() {
            return;
        }
        if let Some(path) = pending_reports().pop() {
            self.show_overlay(Overlay::CrashReport { path }, window, cx);
        }
    }

    pub(super) fn crash_picks(&self, path: &Path) -> Vec<(SharedString, Pick)> {
        let mut out: Vec<(SharedString, Pick)> = Vec::new();
        if update::Source::built_in().is_some() {
            out.push((
                "Send it (opens a GitHub issue for you to review first)".into(),
                Pick::SendCrash(path.to_path_buf()),
            ));
        }
        out.push((
            "Show the report".into(),
            Pick::ShowCrash(path.to_path_buf()),
        ));
        out.push(("Don't send".into(), Pick::DismissCrashes));
        out.push((
            "Never ask about crash reports".into(),
            Pick::NeverAskCrashes,
        ));
        out
    }

    pub(super) fn update_picks(&self) -> Vec<(SharedString, Pick)> {
        let mut out: Vec<(SharedString, Pick)> = Vec::new();
        match state() {
            State::Available(found) => {
                let v = &found.manifest.version;
                if found.installable(&install_kind()) {
                    out.push((
                        format!("Download and install RustNotes {v}").into(),
                        Pick::Update(UpdateAction::Download),
                    ));
                } else if !found.verified {
                    out.push((
                        "This release is not signed: download it from its page".into(),
                        Pick::Update(UpdateAction::Page),
                    ));
                }
                if let Some(note) = found.manifest.notes.lines().find(|l| !l.trim().is_empty()) {
                    let note: String = note.chars().take(90).collect();
                    out.push((
                        format!("What's new: {note}").into(),
                        Pick::Update(UpdateAction::Page),
                    ));
                }
            }
            State::Ready { version, .. } => out.push((
                format!("Restart and install RustNotes {version}").into(),
                Pick::Update(UpdateAction::Restart),
            )),
            _ => {}
        }
        out.push((
            "Open the release page".into(),
            Pick::Update(UpdateAction::Page),
        ));
        out.push(("Later".into(), Pick::Cancel));
        out.push((
            "Stop checking for updates".into(),
            Pick::Update(UpdateAction::TurnOff),
        ));
        out
    }

    pub(super) fn run_crash_pick(&mut self, pick: Pick, cx: &mut Context<Self>) {
        match pick {
            Pick::SendCrash(path) => {
                if let (Some(source), Some((title, body))) =
                    (update::Source::built_in(), crash::read(&path))
                {
                    cx.open_url(&crash::issue_url(&source.repo, &title, &body));
                }
                mark_seen(&pending_reports());
            }
            Pick::ShowCrash(path) => cx.open_with_system(&path),
            Pick::DismissCrashes => mark_seen(&pending_reports()),
            Pick::NeverAskCrashes => {
                mark_seen(&pending_reports());
                if let Err(e) = crate::windows::update_settings(|s| s.set_never_ask_about_crashes())
                {
                    self.status = Some(e.into());
                }
            }
            _ => {}
        }
    }

    pub(super) fn run_update(&mut self, action: UpdateAction, cx: &mut Context<Self>) {
        match action {
            UpdateAction::Download => download(cx),
            UpdateAction::Restart => {
                if let State::Ready { file, .. } = state()
                    && let Err(e) = restart(&file, cx)
                {
                    self.status = Some(format!("Cannot install the update: {e}").into());
                }
            }
            UpdateAction::Page => {
                if let Some(s) = update::Source::built_in() {
                    cx.open_url(&s.release_page());
                }
            }
            UpdateAction::TurnOff => self.set_update_checks(false, cx),
        }
    }

    pub(super) fn set_update_checks(&mut self, on: bool, cx: &mut Context<Self>) {
        match crate::windows::update_settings(|s| s.set_updates_enabled(on)) {
            Ok(()) => {
                if !on && !matches!(state(), State::Downloading { .. } | State::Ready { .. }) {
                    set_state(State::Idle);
                }
                self.status = Some(
                    if on {
                        "RustNotes will check for updates once a day"
                    } else {
                        "Update checks are off (Help ▸ Check for updates… still works)"
                    }
                    .into(),
                );
            }
            Err(e) => self.status = Some(e.into()),
        }
        cx.notify();
    }

    pub(super) fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        check(true, cx);
    }

    pub(super) fn open_crash_reports(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = crash_dir() else {
            return;
        };
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.status = Some(format!("Cannot create {}: {e}", dir.display()).into());
            return;
        }
        cx.open_with_system(&dir);
    }

    /// The update notice for the status bar, if there is one to show.
    pub(super) fn render_update_status(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (text, clickable): (String, bool) = match state() {
            State::Idle
            | State::Checking { manual: false }
            | State::UpToDate { manual: false }
            | State::Failed { manual: false, .. } => return None,
            State::Checking { manual: true } => ("Checking for updates…".into(), false),
            State::UpToDate { manual: true } => {
                (format!("RustNotes {VERSION} is up to date"), false)
            }
            State::Failed { error, .. } => (format!("Update: {error}"), false),
            State::Available(found) => {
                (format!("Update {} available", found.manifest.version), true)
            }
            State::Downloading {
                version,
                done,
                total,
            } => (
                match (done * 100).checked_div(total) {
                    Some(percent) => format!("Downloading {version}… {percent}%"),
                    None => format!("Downloading {version}… {} MB", done / 1_000_000),
                },
                false,
            ),
            State::Ready { .. } => ("Restart to update".into(), true),
        };
        let theme = cx.theme();
        Some(
            div()
                .id("update-status")
                .px_2()
                .rounded_sm()
                .when(clickable, |d| {
                    d.bg(theme.primary)
                        .text_color(theme.primary_foreground)
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                                this.show_overlay(Overlay::Update, window, cx)
                            }),
                        )
                })
                .child(text),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UpdateAction {
    Download,
    Restart,
    Page,
    TurnOff,
}
