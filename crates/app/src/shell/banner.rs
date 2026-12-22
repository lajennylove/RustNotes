//! Note banners (`app_core::banner`, the Banners plugin's front matter): an
//! image across the full width of the note, above the reading view and the
//! editor. It scrolls away first: wheel turns over a note with a banner
//! fold it before the text moves, and unfold it again once the text is back
//! at the top, so banner and text move together as they do in Obsidian.
//! Images larger than [`MAX_SIDE`] are scaled down on the background
//! executor first: the GPU refuses textures that large and draws nothing.

use super::Shell;
use app_core::banner::{self, Banner, HEIGHT};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, Context, DispatchPhase, Entity, Image, ImageFormat,
    ImageSource, InteractiveElement as _, IntoElement, ObjectFit, ParentElement, Pixels,
    ScrollEvent, Styled, StyledImage as _, canvas, div, px,
};
use gpui_component::input::EditorState;
use gpui_component::text::TextViewState;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

/// The longest side drawn as is; larger images are scaled to fit it.
const MAX_SIDE: u32 = 4096;

/// A large image scaled down for drawing.
#[derive(Clone)]
enum Scaled {
    Pending,
    Ready(Arc<Image>),
    Failed,
}

type ScaledKey = (PathBuf, Option<SystemTime>);
static SCALED: LazyLock<Mutex<HashMap<ScaledKey, Scaled>>> = LazyLock::new(Default::default);

/// The image at `path` scaled to fit [`MAX_SIDE`], made in the background
/// first (the windows are redrawn when it is ready).
fn scaled(path: &Path, modified: Option<SystemTime>, cx: &mut App) -> Scaled {
    let key = (path.to_path_buf(), modified);
    {
        let mut all = SCALED.lock().unwrap();
        if let Some(s) = all.get(&key) {
            return s.clone();
        }
        if all.len() > 20 {
            all.retain(|_, s| matches!(s, Scaled::Pending));
        }
        all.insert(key.clone(), Scaled::Pending);
    }
    let file = path.to_path_buf();
    let task = cx.background_spawn(async move { scale_down(&file) });
    cx.spawn(async move |cx| {
        let done = match task.await {
            Some((format, bytes)) => Scaled::Ready(Arc::new(Image::from_bytes(format, bytes))),
            None => Scaled::Failed,
        };
        SCALED.lock().unwrap().insert(key, done);
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
    Scaled::Pending
}

/// The image file at `path` scaled to fit [`MAX_SIDE`] and encoded again:
/// JPEG, or PNG when it has transparency.
fn scale_down(path: &Path) -> Option<(ImageFormat, Vec<u8>)> {
    let picture = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let small = picture.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle);
    let mut out = std::io::Cursor::new(Vec::new());
    if small.color().has_alpha() {
        small.write_to(&mut out, image::ImageFormat::Png).ok()?;
        Some((ImageFormat::Png, out.into_inner()))
    } else {
        small
            .to_rgb8()
            .write_to(&mut out, image::ImageFormat::Jpeg)
            .ok()?;
        Some((ImageFormat::Jpeg, out.into_inner()))
    }
}

/// What the banner scrolls with.
#[derive(Clone)]
pub(super) enum Scroller {
    Editor(Entity<EditorState>),
    Reading(Entity<TextViewState>),
}

impl Scroller {
    fn at_top(&self, cx: &App) -> bool {
        let y = match self {
            Scroller::Editor(e) => f32::from(e.read(cx).scroll_offset().y),
            Scroller::Reading(v) => {
                f32::from(v.read(cx).list_state().scroll_px_offset_for_scrollbar().y)
            }
        };
        y.abs() < 0.5
    }
}

/// A note's banner image, found in the vault.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct BannerImage {
    banner: Banner,
    abs: PathBuf,
    width: f32,
    height: f32,
    /// The file's time, which keys its scaled-down copy.
    modified: Option<SystemTime>,
}

/// A note's banner as last found: the front matter and vault generation it
/// was looked up for, and the image (the previous one while a lookup runs).
#[derive(Default)]
pub(super) struct BannerEntry {
    key: (String, u64),
    image: Option<BannerImage>,
}

/// Banners by note path.
pub(super) type BannerCache = std::cell::RefCell<HashMap<String, BannerEntry>>;

/// How far a note's banner is folded (0 to [`HEIGHT`]) and the width it was
/// last drawn at.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Fold {
    folded: f32,
    width: f32,
}

impl Shell {
    /// The banner of note `path` (text `text`), if its image is in the vault.
    /// The file is measured on the background executor (on a network share
    /// that takes a tenth of a second or more), never while drawing: until
    /// then the previous banner, if any, stays.
    fn banner_image(&self, path: &str, text: &str, cx: &mut Context<Self>) -> Option<BannerImage> {
        let raw = ofm::frontmatter(text).map(|f| f.raw).unwrap_or_default();
        let key = (raw, self.live.generation());
        let mut cache = self.banner_cache.borrow_mut();
        let entry = cache.entry(path.to_string()).or_default();
        if entry.key == key {
            return entry.image.clone();
        }
        entry.key = key.clone();
        let target = banner::from_frontmatter(&key.0).and_then(|banner| {
            let table = self.link_table();
            let file = app_core::links::resolve_target(&table, &banner.target, path)?;
            Some((banner, self.vault.resolve(&file).ok()?))
        });
        let Some((banner, abs)) = target else {
            entry.image = None;
            return None;
        };
        let task = cx.background_spawn(async move {
            let size = imagesize::size(&abs)
                .ok()
                .filter(|s| s.width > 0 && s.height > 0)?;
            let modified = std::fs::metadata(&abs).and_then(|m| m.modified()).ok();
            Some(BannerImage {
                banner,
                abs,
                width: size.width as f32,
                height: size.height as f32,
                modified,
            })
        });
        let path = path.to_string();
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |s, cx| {
                let mut cache = s.banner_cache.borrow_mut();
                if let Some(entry) = cache.get_mut(&path)
                    && entry.key == key
                    && entry.image != found
                {
                    entry.image = found;
                    drop(cache);
                    cx.notify();
                }
            });
        })
        .detach();
        entry.image.clone()
    }

    /// The banner element of note `path` (text `text`), drawn above its view;
    /// [`Shell::banner_area`] folds it.
    pub(super) fn render_banner(
        &self,
        path: &str,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let image = self.banner_image(path, text, cx)?;
        let fold = self.banner_folds.get(path).copied().unwrap_or_default();
        let shown = (HEIGHT - fold.folded).max(0.0);
        let source: Option<ImageSource> = if image.width.max(image.height) > MAX_SIDE as f32 {
            match scaled(&image.abs, image.modified, cx) {
                Scaled::Ready(small) => Some(small.into()),
                Scaled::Pending | Scaled::Failed => None,
            }
        } else {
            Some(image.abs.clone().into())
        };
        let picture = source.filter(|_| fold.width > 0.0).map(|source| {
            let (left, top, w, h) =
                banner::cover(&image.banner, image.width, image.height, fold.width);
            gpui::img(source)
                .absolute()
                .left(px(left))
                .top(px(top - fold.folded))
                .w(px(w))
                .h(px(h))
                .object_fit(ObjectFit::Fill)
        });
        let shell = cx.entity().downgrade();
        let measured = path.to_string();
        let measure = canvas(
            move |bounds: Bounds<Pixels>, _, cx| {
                let width = f32::from(bounds.size.width);
                let _ = shell.update(cx, |s, cx| {
                    let f = s.banner_folds.entry(measured.clone()).or_default();
                    if (f.width - width).abs() > 0.5 {
                        f.width = width;
                        cx.notify();
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(px(1.));
        Some(
            div()
                .id("note-banner")
                .relative()
                .flex_none()
                .w_full()
                .h(px(shown))
                .overflow_hidden()
                .children(picture)
                .child(measure)
                .into_any_element(),
        )
    }

    /// Wraps the view of a note with a banner (`body`, the banner on top):
    /// wheel turns over it fold the banner before `scroller` scrolls, and
    /// unfold it once `scroller` is back at the top.
    pub(super) fn banner_area(
        &self,
        path: &str,
        body: AnyElement,
        scroller: Scroller,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = cx.entity().downgrade();
        let path = path.to_string();
        let wheel = canvas(
            |bounds: Bounds<Pixels>, _, _| bounds,
            move |_, area, window, _| {
                let shell = shell.clone();
                let path = path.clone();
                let scroller = scroller.clone();
                // Capture phase: seen before the views below scroll.
                window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || !area.contains(&e.position) {
                        return;
                    }
                    let dy = f32::from(e.delta.pixel_delta(window.line_height()).y);
                    let at_top = scroller.at_top(cx);
                    let _ = shell.update(cx, |s, cx| {
                        let f = s.banner_folds.entry(path.clone()).or_default();
                        let next = if dy < 0.0 && f.folded < HEIGHT {
                            (f.folded - dy).min(HEIGHT)
                        } else if dy > 0.0 && f.folded > 0.0 && at_top {
                            (f.folded - dy).max(0.0)
                        } else {
                            return;
                        };
                        f.folded = next;
                        cx.stop_propagation();
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(body)
            .child(wheel)
            .into_any_element()
    }
}
