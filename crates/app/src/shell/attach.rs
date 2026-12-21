//! Pasted images and dropped or pasted files become attachments of the
//! active note, saved where `.obsidian/app.json` puts attachments and
//! embedded at the cursor in the vault's link style (Obsidian's "Files and
//! links" settings).

use super::Shell;
use app_core::appsettings::{AppSettings, pasted_image_name};
use gpui::{ClipboardEntry, ClipboardItem, Context, ImageFormat, Window};
use std::path::{Path, PathBuf};

/// Something to attach: bytes with a file name, or a file on disk.
pub(super) enum Attachment {
    Bytes { name: String, bytes: Vec<u8> },
    File(PathBuf),
}

fn extension(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Svg => "svg",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        ImageFormat::Ico => "ico",
        ImageFormat::Pnm => "pnm",
    }
}

/// What a paste holds that should become attachments: copied files, or an
/// image when there is no text (copied text keeps pasting as text).
pub(super) fn from_clipboard(item: &ClipboardItem) -> Vec<Attachment> {
    let has_text = item.text().is_some_and(|t| !t.trim().is_empty());
    let now = jiff::Zoned::now().datetime();
    let mut out = Vec::new();
    for e in item.entries() {
        match e {
            ClipboardEntry::ExternalPaths(paths) => {
                out.extend(paths.paths().iter().cloned().map(Attachment::File));
            }
            ClipboardEntry::Image(img) if !has_text => out.push(Attachment::Bytes {
                name: pasted_image_name(now, extension(img.format)),
                bytes: img.bytes.clone(),
            }),
            _ => {}
        }
    }
    out
}

impl Shell {
    /// Saves `items` as attachments of the active note and embeds them at
    /// the cursor. Files already in the vault are only linked.
    pub(super) fn attach(
        &mut self,
        items: Vec<Attachment>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(note) = self.workspace.active_path().map(str::to_string) else {
            self.status = Some("Open a note to add attachments to it.".into());
            cx.notify();
            return;
        };
        if !note.to_ascii_lowercase().ends_with(".md") {
            return;
        }
        let settings = AppSettings::load(self.vault.root());
        let root: PathBuf = self.vault.root().to_path_buf();
        let mut targets = Vec::new();
        for item in items {
            let (name, bytes) = match item {
                Attachment::Bytes { name, bytes } => (name, bytes),
                Attachment::File(path) => {
                    if let Some(rel) = inside(&root, &path) {
                        targets.push(rel);
                        continue;
                    }
                    if path.is_dir() {
                        self.status = Some("Folders cannot be attached.".into());
                        continue;
                    }
                    let name = path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "attachment".into());
                    match std::fs::read(&path) {
                        Ok(b) => (name, b),
                        Err(e) => {
                            self.status = Some(format!("Cannot read {name}: {e}").into());
                            continue;
                        }
                    }
                }
            };
            let vault = self.vault.clone();
            let target = settings.attachment_path(&note, &name, &|p| {
                vault.resolve(p).is_ok_and(|a| a.exists())
            });
            match self.create_at(&target, &bytes) {
                Ok(()) => targets.push(target),
                Err(e) => self.status = Some(e.into()),
            }
        }
        if targets.is_empty() {
            cx.notify();
            return;
        }
        let table = resolve::LinkTable::new(self.live.files().into_iter().map(|f| f.rel));
        let embeds: Vec<String> = targets
            .iter()
            .map(|t| settings.embed(t, &note, &table))
            .collect();
        self.insert_text(embeds.join("\n"), window, cx);
        cx.notify();
    }
}

/// The vault path of `path` when it is inside the vault.
fn inside(root: &Path, path: &Path) -> Option<String> {
    let canon = std::fs::canonicalize(path).ok()?;
    let root = std::fs::canonicalize(root).ok()?;
    let rel = canon.strip_prefix(&root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}
