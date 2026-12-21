//! PDF, audio and video embeds. In the reading view an embed alone on its
//! line arrives as a ```` ```rn-media ```` block (`app_core::reading`):
//!
//! - **PDF**: a header (pages, Open) and the pages, rendered by
//!   `diagram::pdf` on the background executor from `#page=N` on.
//! - **Audio**: MP3, WAV, FLAC and OGG play here (rodio, one track at a
//!   time on a thread of its own) with a play button and a progress bar to
//!   seek; other formats get a card that opens the system player.
//! - **Video**: a card that opens the system player (no inline video).
//!
//! Live Preview draws the same pieces as editor tokens (`live_preview.rs`).

use gpui::{
    App, AppContext as _, Bounds, Image, ImageFormat, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement, Pixels, Styled, StyledImage as _, Window, WindowId, canvas, div,
    img, prelude::FluentBuilder as _, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::text::{
    MarkdownNode, MarkdownParseContext, MarkdownPlugin, markdown_ast::Node,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;

/// Widest a PDF page is drawn, in pixels; pages render at twice that.
pub(super) const PAGE_WIDTH: f32 = 600.0;
/// Pages shown at most in the reading view.
const MAX_PAGES: usize = 10;
/// The height of the audio bar and of file cards.
pub(super) const BAR_HEIGHT: f32 = 40.0;

/// Each window's vault root, so blocks can find their files.
static ROOTS: LazyLock<Mutex<HashMap<WindowId, PathBuf>>> = LazyLock::new(Default::default);

pub(super) fn set_root(window: &Window, root: &Path) {
    ROOTS
        .lock()
        .unwrap()
        .insert(window.window_handle().window_id(), root.to_path_buf());
}

fn root_of(window: &Window) -> Option<PathBuf> {
    ROOTS
        .lock()
        .unwrap()
        .get(&window.window_handle().window_id())
        .cloned()
}

/// The absolute path of vault path `rel` under `root`.
pub(super) fn absolute(root: &Path, rel: &str) -> PathBuf {
    let mut abs = root.to_path_buf();
    abs.extend(rel.split('/'));
    abs
}

/// Counts finished background loads, so views waiting for one look again.
static FINISHED: AtomicU64 = AtomicU64::new(0);

pub(super) fn finished() -> u64 {
    FINISHED.load(Ordering::Relaxed)
}

/// Runs `work` on the background executor, then `done` with its result,
/// and redraws the windows.
fn in_background<T: Send + 'static>(
    cx: &mut App,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(T) + 'static,
) {
    let task = cx.background_spawn(async move { work() });
    cx.spawn(async move |cx| {
        done(task.await);
        FINISHED.fetch_add(1, Ordering::Relaxed);
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
}

// ---- PDF ----

#[derive(Clone)]
pub(super) enum Pdf {
    Pending,
    Ready {
        data: Arc<Vec<u8>>,
        /// Page sizes in points.
        sizes: Arc<Vec<(f32, f32)>>,
    },
    Failed(String),
}

static PDFS: LazyLock<Mutex<HashMap<PathBuf, Pdf>>> = LazyLock::new(Default::default);

/// The PDF at `path`, read and measured in the background first.
pub(super) fn pdf(path: &Path, cx: &mut App) -> Pdf {
    {
        let mut pdfs = PDFS.lock().unwrap();
        if let Some(p) = pdfs.get(path) {
            return p.clone();
        }
        if pdfs.len() > 50 {
            pdfs.retain(|_, p| matches!(p, Pdf::Pending));
        }
        pdfs.insert(path.to_path_buf(), Pdf::Pending);
    }
    let file = path.to_path_buf();
    let key = path.to_path_buf();
    in_background(
        cx,
        move || {
            let data = Arc::new(std::fs::read(&file).map_err(|e| e.to_string())?);
            let sizes = diagram::pdf::page_sizes(data.clone())?;
            Ok::<_, String>(Pdf::Ready {
                data,
                sizes: Arc::new(sizes),
            })
        },
        move |result| {
            let p = result.unwrap_or_else(Pdf::Failed);
            PDFS.lock().unwrap().insert(key, p);
        },
    );
    Pdf::Pending
}

#[derive(Clone)]
pub(super) enum Page {
    Pending,
    Ready(Arc<Image>),
    Failed,
}

type PageKey = (PathBuf, usize, u32);
static PAGES: LazyLock<Mutex<HashMap<PageKey, Page>>> = LazyLock::new(Default::default);

/// Page `index` of the PDF at `path`, `width` pixels wide, rendered in the
/// background first.
pub(super) fn pdf_page(
    path: &Path,
    data: &Arc<Vec<u8>>,
    index: usize,
    width: u32,
    cx: &mut App,
) -> Page {
    let key = (path.to_path_buf(), index, width);
    {
        let mut pages = PAGES.lock().unwrap();
        if let Some(p) = pages.get(&key) {
            return p.clone();
        }
        if pages.len() > 200 {
            pages.retain(|_, p| matches!(p, Page::Pending));
        }
        pages.insert(key.clone(), Page::Pending);
    }
    let data = data.clone();
    in_background(
        cx,
        move || diagram::pdf::render_page(data, index, width),
        move |result| {
            let page = match result {
                Ok(p) => Page::Ready(Arc::new(Image::from_bytes(ImageFormat::Png, p.png))),
                Err(_) => Page::Failed,
            };
            PAGES.lock().unwrap().insert(key, page);
        },
    );
    Page::Pending
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// A file's size for cards ("2.4 MB"), read once.
fn size_label(path: &Path) -> String {
    static SIZES: LazyLock<Mutex<HashMap<PathBuf, Option<u64>>>> = LazyLock::new(Default::default);
    let size = *SIZES
        .lock()
        .unwrap()
        .entry(path.to_path_buf())
        .or_insert_with(|| std::fs::metadata(path).ok().map(|m| m.len()));
    let Some(bytes) = size else {
        return "missing".into();
    };
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.1} MB", b / 1e6)
    } else {
        format!("{:.0} KB", (b / 1e3).max(1.0))
    }
}

/// A PDF in the reading view: header, then pages from `start` on.
fn pdf_view(path: &Path, start: usize, cx: &mut App) -> gpui::AnyElement {
    let state = pdf(path, cx);
    let name = name_of(path);
    let open = open_button(path.to_path_buf(), "Open", cx);
    let theme = cx.theme();
    let header = |detail: String| {
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_sm()
            .child(div().child("📄"))
            .child(
                div()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child(name.clone()),
            )
            .child(div().text_color(theme.muted_foreground).child(detail))
            .child(div().flex_1())
    };
    let frame = div()
        .w_full()
        .my_2()
        .p_2()
        .flex()
        .flex_col()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary);
    match state {
        Pdf::Pending => frame
            .child(header("Loading…".into()).child(open))
            .into_any_element(),
        Pdf::Failed(e) => frame
            .child(header(String::new()).child(open))
            .child(div().text_sm().text_color(theme.danger).child(e))
            .into_any_element(),
        Pdf::Ready { data, sizes } => {
            let total = sizes.len();
            let start = start.min(total.saturating_sub(1));
            let end = (start + MAX_PAGES).min(total);
            let detail = if start > 0 {
                format!("page {} of {total}", start + 1)
            } else {
                plural(total, "page")
            };
            let muted = theme.muted_foreground;
            let mut frame = frame.child(header(detail).child(open));
            for (i, &(w, h)) in sizes.iter().enumerate().take(end).skip(start) {
                let shown_h = PAGE_WIDTH * h / w.max(1.0);
                let page = pdf_page(path, &data, i, (PAGE_WIDTH * 2.0) as u32, cx);
                let slot = div()
                    .w(px(PAGE_WIDTH))
                    .max_w_full()
                    .h(px(shown_h))
                    .bg(gpui::white())
                    .shadow_sm();
                frame = frame.child(match page {
                    Page::Ready(image) => slot
                        .child(
                            img(image)
                                .w_full()
                                .h_full()
                                .object_fit(gpui::ObjectFit::Contain),
                        )
                        .into_any_element(),
                    Page::Pending | Page::Failed => slot.into_any_element(),
                });
            }
            if end < total {
                frame = frame.child(div().text_sm().text_color(muted).child(format!(
                    "{} more — open the PDF to see them.",
                    plural(total - end, "page")
                )));
            }
            frame.into_any_element()
        }
    }
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// A button that opens `path` in the system's app for it.
fn open_button(path: PathBuf, label: &'static str, cx: &App) -> gpui::Div {
    let theme = cx.theme();
    div()
        .px_2()
        .py_0p5()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .text_sm()
        .cursor_pointer()
        .child(label)
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            cx.open_with_system(&path);
        })
}

/// A card for a file RustNotes does not play: icon, name, size and a
/// button that opens the system player.
pub(super) fn file_card(path: &Path, icon: &'static str, note: &str, cx: &App) -> gpui::Div {
    let theme = cx.theme();
    div()
        .h(px(BAR_HEIGHT))
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .text_sm()
        .child(div().child(icon))
        .child(
            div()
                .font_weight(gpui::FontWeight::BOLD)
                .child(name_of(path)),
        )
        .child(
            div()
                .text_color(theme.muted_foreground)
                .child(format!("{} · {note}", size_label(path))),
        )
        .child(div().flex_1())
        .child(open_button(path.to_path_buf(), "Play", cx))
}

// ---- Audio ----

/// Formats played here (rodio without symphonia; see the module docs).
pub(super) fn is_playable(path: &Path) -> bool {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase());
    matches!(ext.as_deref(), Some("mp3" | "wav" | "flac" | "ogg" | "oga"))
}

/// What the player is doing with one file.
#[derive(Clone, Debug, Default)]
pub(super) struct Playing {
    pub path: PathBuf,
    pub playing: bool,
    pub pos: Duration,
    pub total: Option<Duration>,
    pub error: Option<String>,
}

enum Cmd {
    Toggle(PathBuf),
    Seek(PathBuf, Duration),
}

static NOW: LazyLock<Mutex<Option<Playing>>> = LazyLock::new(Default::default);
static PLAYER: OnceLock<Mutex<mpsc::Sender<Cmd>>> = OnceLock::new();
static TICKING: AtomicBool = AtomicBool::new(false);

/// The player's state for `path`, if it is the file being played.
pub(super) fn audio_state(path: &Path) -> Option<Playing> {
    NOW.lock()
        .unwrap()
        .as_ref()
        .filter(|n| n.path == path)
        .cloned()
}

fn send(cmd: Cmd) {
    let player = PLAYER.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || run_player(&rx))
            .ok();
        Mutex::new(tx)
    });
    let _ = player.lock().unwrap().send(cmd);
}

/// Plays or pauses `path` (another file being played stops).
pub(super) fn toggle_audio(path: PathBuf, cx: &mut App) {
    send(Cmd::Toggle(path));
    tick(cx);
}

/// Jumps to `fraction` (0–1) of `path`, if it is playing and its length is
/// known.
fn seek_audio(path: &Path, fraction: f32, cx: &mut App) {
    let Some(total) = audio_state(path).and_then(|s| s.total) else {
        return;
    };
    send(Cmd::Seek(
        path.to_path_buf(),
        total.mul_f32(fraction.clamp(0.0, 1.0)),
    ));
    tick(cx);
}

/// Redraws the windows while something plays, so the time moves.
fn tick(cx: &mut App) {
    if TICKING.swap(true, Ordering::Relaxed) {
        return;
    }
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(250))
                .await;
            cx.update(|cx| cx.refresh_windows());
            if !NOW.lock().unwrap().as_ref().is_some_and(|n| n.playing) {
                break;
            }
        }
        TICKING.store(false, Ordering::Relaxed);
    })
    .detach();
}

/// The audio thread: owns the output device and the player.
fn run_player(rx: &mpsc::Receiver<Cmd>) {
    let mut device: Option<rodio::MixerDeviceSink> = None;
    let mut current: Option<(rodio::Player, PathBuf)> = None;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Cmd::Toggle(path)) => match &current {
                Some((p, now)) if *now == path && !p.empty() => {
                    if p.is_paused() {
                        p.play();
                    } else {
                        p.pause();
                    }
                }
                _ => {
                    if let Some((p, _)) = current.take() {
                        p.stop();
                    }
                    let state = match start(&mut device, &path) {
                        Ok((p, total)) => {
                            current = Some((p, path.clone()));
                            Playing {
                                path,
                                playing: true,
                                total,
                                ..Default::default()
                            }
                        }
                        Err(e) => Playing {
                            path,
                            error: Some(e),
                            ..Default::default()
                        },
                    };
                    *NOW.lock().unwrap() = Some(state);
                }
            },
            Ok(Cmd::Seek(path, to)) => {
                if let Some((p, now)) = &current
                    && *now == path
                {
                    let _ = p.try_seek(to);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        if let Some((p, path)) = &current {
            let done = p.empty();
            if let Some(n) = NOW.lock().unwrap().as_mut().filter(|n| n.path == *path) {
                n.playing = !done && !p.is_paused();
                n.pos = if done { Duration::ZERO } else { p.get_pos() };
            }
            if done {
                current = None;
            }
        }
    }
}

fn start(
    device: &mut Option<rodio::MixerDeviceSink>,
    path: &Path,
) -> Result<(rodio::Player, Option<Duration>), String> {
    use rodio::Source as _;
    if device.is_none() {
        let mut d = rodio::DeviceSinkBuilder::open_default_sink()
            .map_err(|e| format!("No sound output ({e})"))?;
        d.log_on_drop(false);
        *device = Some(d);
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let source =
        rodio::Decoder::try_from(file).map_err(|e| format!("This file cannot be played ({e})"))?;
    let total = source.total_duration();
    let player = rodio::Player::connect_new(device.as_ref().expect("opened above").mixer());
    player.append(source);
    Ok((player, total))
}

/// An audio file's length, read in the background from its header (the
/// player's own once it plays). `None` while unknown.
fn length_of(path: &Path, cx: &mut App) -> Option<Duration> {
    static LENGTHS: LazyLock<Mutex<HashMap<PathBuf, Option<Option<Duration>>>>> =
        LazyLock::new(Default::default);
    {
        let mut lengths = LENGTHS.lock().unwrap();
        match lengths.get(path) {
            Some(known) => return known.flatten(),
            None => {
                lengths.insert(path.to_path_buf(), None);
            }
        }
    }
    let file = path.to_path_buf();
    let key = path.to_path_buf();
    in_background(
        cx,
        move || {
            use rodio::Source as _;
            let f = std::fs::File::open(&file).ok()?;
            rodio::Decoder::try_from(f).ok()?.total_duration()
        },
        move |length| {
            LENGTHS.lock().unwrap().insert(key, Some(length));
        },
    );
    None
}

fn clock(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// The audio bar: play/pause, name, progress and time. `interactive`:
/// its own button and bar take clicks (the reading view); in the editor the
/// token's click plays or pauses instead.
pub(super) fn audio_bar(path: &Path, interactive: bool, cx: &mut App) -> gpui::Div {
    let mut state = audio_state(path).unwrap_or_default();
    if state.total.is_none() {
        state.total = length_of(path, cx);
    }
    let theme = cx.theme();
    let fraction = match state.total {
        Some(t) if !t.is_zero() => (state.pos.as_secs_f32() / t.as_secs_f32()).clamp(0.0, 1.0),
        _ => 0.0,
    };
    let time = match (state.total, state.pos.is_zero() && !state.playing) {
        (Some(t), true) => clock(t),
        (Some(t), false) => format!("{} / {}", clock(state.pos), clock(t)),
        (None, _) => clock(state.pos),
    };
    let button_path = path.to_path_buf();
    let button = div()
        .size(px(26.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(theme.primary)
        .text_color(theme.primary_foreground)
        .text_xs()
        .cursor_pointer()
        .child(if state.playing { "⏸" } else { "▶" })
        .when(interactive, |b| {
            b.on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                toggle_audio(button_path.clone(), cx);
            })
        });
    let bounds: Rc<Cell<Bounds<Pixels>>> = Rc::default();
    let measured = bounds.clone();
    let seek_path = path.to_path_buf();
    let bar = div()
        .flex_1()
        .h(px(6.))
        .rounded_full()
        .bg(theme.border)
        .relative()
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .w(gpui::relative(fraction))
                .rounded_full()
                .bg(theme.primary),
        )
        .child(
            canvas(move |b, _, _| measured.set(b), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        .when(interactive, |d| {
            d.cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |e, _, cx| {
                    cx.stop_propagation();
                    let b = bounds.get();
                    let width = f32::from(b.size.width);
                    if width > 0.0 {
                        let x = f32::from(e.position.x - b.origin.x);
                        seek_audio(&seek_path, x / width, cx);
                    }
                })
        });
    div()
        .h(px(BAR_HEIGHT))
        .px_2()
        .flex()
        .items_center()
        .gap_3()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .bg(theme.secondary)
        .text_sm()
        .child(button)
        .child(
            div()
                .max_w(px(220.))
                .truncate()
                .font_weight(gpui::FontWeight::BOLD)
                .child(name_of(path)),
        )
        .child(bar)
        .child(
            div()
                .text_color(theme.muted_foreground)
                .child(match &state.error {
                    Some(e) => e.clone(),
                    None => time,
                }),
        )
}

// ---- The reading view's block ----

pub(super) struct Media;

impl MarkdownPlugin for Media {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "rn-media"
    }

    fn parse(&self, node: &Node, _cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let Node::Code(code) = node else {
            return None;
        };
        if code.lang.as_deref() != Some("rn-media") {
            return None;
        }
        let (_, path, _) = app_core::reading::media_block(&code.value)?;
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        Some(MarkdownNode::new("rn-media", code.value.clone()).text(name))
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let block = node.data::<String>().cloned().unwrap_or_default();
        let (Some(root), Some((kind, rel, sub))) =
            (root_of(window), app_core::reading::media_block(&block))
        else {
            return div().into_any_element();
        };
        let path = absolute(&root, rel);
        let row = div().w_full().my_2();
        match kind {
            "pdf" => pdf_view(&path, app_core::reading::pdf_start_page(sub), cx),
            "audio" if is_playable(&path) => {
                row.child(audio_bar(&path, true, cx)).into_any_element()
            }
            "audio" => row
                .child(file_card(&path, "🎵", "opens in the system player", cx))
                .into_any_element(),
            _ => row
                .child(file_card(&path, "🎬", "video", cx))
                .into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mono 16-bit WAV file of `seconds` of silence.
    fn wav(seconds: u32) -> Vec<u8> {
        let rate = 8000u32;
        let data = rate * 2 * seconds;
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // PCM
        out.extend_from_slice(&1u16.to_le_bytes()); // mono
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * 2).to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data.to_le_bytes());
        out.resize(out.len() + data as usize, 0);
        out
    }

    #[test]
    fn audio_files_decode_with_their_length() {
        use rodio::Source as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tone.wav");
        std::fs::write(&path, wav(3)).unwrap();
        assert!(is_playable(&path));
        let decoder = rodio::Decoder::try_from(std::fs::File::open(&path).unwrap()).unwrap();
        assert_eq!(decoder.total_duration(), Some(Duration::from_secs(3)));
        assert!(!is_playable(Path::new("talk.m4a")));
        assert_eq!(clock(Duration::from_secs(65)), "1:05");
        assert_eq!(clock(Duration::from_secs(3725)), "1:02:05");
    }
}
