//! The app's own icons, drawn for RustNotes (MIT, like the rest of the app):
//! the title bar's window buttons (gpui-component asks for them by path) and
//! the file tree's per-type icons (`file_icon`). All are one-colour shapes;
//! the app tints them with theme colours. Other icon paths load nothing.

use app_core::tree::FileKind;
use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

const MINIMIZE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect x="5" y="11.25" width="14" height="1.5"/></svg>"#;

const MAXIMIZE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill-rule="evenodd" d="M5 5h14v14H5zM6.5 6.5v11h11v-11z"/></svg>"#;

const RESTORE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill-rule="evenodd" d="M5 8h11v11H5zM6.5 9.5v8h8v-8z"/><path d="M8 5h11v11h-1.5V6.5H8z"/></svg>"#;

const CLOSE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M6.06 5 12 10.94 17.94 5 19 6.06 13.06 12 19 17.94 17.94 19 12 13.06 6.06 19 5 17.94 10.94 12 5 6.06z"/></svg>"#;

/// A page with a folded corner, as an outline (file icons draw on it).
const PAGE: &str =
    r#"<path fill-rule="evenodd" d="M3 1h6.6L13 4.4V15H3zM4.2 2.2v11.6h7.6V5.4H8.6V2.2z"/>"#;

fn file_svg(kind: FileKind) -> String {
    let body = match kind {
        FileKind::Folder => r#"<path d="M1 3h5l1.6 1.6H15V13H1z"/>"#.to_string(),
        FileKind::FolderOpen => r#"<path d="M1 3h5l1.6 1.6H14v1.6H4L1 12.6z"/><path d="M4.6 7.4H16L13.2 13H1.2z"/>"#.to_string(),
        // "M↓" in a frame, the Markdown mark.
        FileKind::Note => r#"<path fill-rule="evenodd" d="M1.2 3.2h13.6a1.2 1.2 0 0 1 1.2 1.2v7.2a1.2 1.2 0 0 1-1.2 1.2H1.2A1.2 1.2 0 0 1 0 11.6V4.4a1.2 1.2 0 0 1 1.2-1.2zM1.3 4.5v7h13.4v-7z"/><path d="M2.6 10.4V5.6h1.4l1.3 1.8 1.3-1.8H8v4.8H6.6V7.7L5.3 9.4 4 7.7v2.7z"/><path d="M10.6 5.6h1.4v2.5h1.4l-2.1 2.4-2.1-2.4h1.4z"/>"#.to_string(),
        // Two cards and the edge between them.
        FileKind::Canvas => r#"<path fill-rule="evenodd" d="M1 1.5h7v5.5H1zM2.2 2.7v3.1h4.6V2.7z"/><path fill-rule="evenodd" d="M8 9h7v5.5H8zM9.2 10.2v3.1h4.6v-3.1z"/><path d="M3.9 7h1.2v4.2H8v1.2H3.9z"/>"#.to_string(),
        // A table with a header row.
        FileKind::Base => r#"<path fill-rule="evenodd" d="M1 2.5h14v11H1zM2.2 6.4v2.8h5.2V6.4zM8.6 6.4v2.8h5.2V6.4zM2.2 10.4v1.9h5.2v-1.9zM8.6 10.4v1.9h5.2v-1.9z"/>"#.to_string(),
        // A pencil.
        FileKind::Drawing => r#"<path d="M11.4 1.4l3.2 3.2-8.8 8.8-4.1.9.9-4.1z"/><path d="M1 15h14v-1H1z"/>"#.to_string(),
        // A frame with a hill and the sun.
        FileKind::Image => r#"<path fill-rule="evenodd" d="M1 2.5h14v11H1zM2.2 3.7v8.6h11.6V3.7z"/><path d="M3 11.4l3.1-4.1 2.3 2.8 1.6-1.9 3 3.2z"/><circle cx="10.8" cy="6.2" r="1.2"/>"#.to_string(),
        // A page with lines of text.
        FileKind::Pdf => format!(r#"{PAGE}<path d="M5.4 6h2.8v1.1H5.4zM5.4 8.3h5.2v1.1H5.4zM5.4 10.6h5.2v1.1H5.4z"/>"#),
        // A pair of musical notes.
        FileKind::Audio => r#"<path d="M5.6 2.6 14 1v9.3a2.1 2.1 0 1 1-1.3-1.9V3.8L6.9 4.9v7.3a2.1 2.1 0 1 1-1.3-1.9z"/>"#.to_string(),
        // A screen with a play button.
        FileKind::Video => r#"<path fill-rule="evenodd" d="M1 3h14v10H1zM6.2 5.4v5.2L10.6 8z"/>"#.to_string(),
        // A page with < >.
        FileKind::Code => format!(r#"{PAGE}<path d="M7.1 7.5 5.7 9l1.4 1.5-.8.8L4.1 9l2.2-2.3zM8.9 7.5l.8-.8L11.9 9l-2.2 2.3-.8-.8L10.3 9z"/>"#),
        // A page with a grid of values.
        FileKind::Data => format!(r#"{PAGE}<path d="M5.4 6.4h2v1.5h-2zM8.6 6.4h2v1.5h-2zM5.4 9.4h2v1.5h-2zM8.6 9.4h2v1.5h-2z"/>"#),
        // A page with a zip.
        FileKind::Archive => format!(r#"{PAGE}<path d="M6.8 2.2H8v1.2H6.8zM8 3.4h1.2v1.2H8zM6.8 4.6H8v1.2H6.8zM8 5.8h1.2V7H8zM6.6 7.6h2.8v3H6.6z"/>"#),
        FileKind::Other => PAGE.to_string(),
    };
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">{body}</svg>"#)
}

/// The asset path of a file-tree icon.
pub fn file_icon(kind: FileKind) -> SharedString {
    format!("icons/file/{}.svg", kind.name()).into()
}

const WINDOW_ICONS: [(&str, &str); 4] = [
    ("icons/window-minimize.svg", MINIMIZE),
    ("icons/window-maximize.svg", MAXIMIZE),
    ("icons/window-restore.svg", RESTORE),
    ("icons/window-close.svg", CLOSE),
];

/// Every icon: its path and its SVG, made once.
fn icons() -> &'static [(String, &'static [u8])] {
    static ALL: std::sync::OnceLock<Vec<(String, &'static [u8])>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        let mut out: Vec<(String, &'static [u8])> = WINDOW_ICONS
            .iter()
            .map(|(p, svg)| (p.to_string(), svg.as_bytes()))
            .collect();
        for kind in FileKind::ALL {
            let svg: &'static str = Box::leak(file_svg(kind).into_boxed_str());
            out.push((file_icon(kind).to_string(), svg.as_bytes()));
        }
        out
    })
}

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(icons()
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, svg)| Cow::Borrowed(*svg)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(icons()
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(p.clone()))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_are_served_and_parse_as_svg() {
        assert_eq!(icons().len(), WINDOW_ICONS.len() + FileKind::ALL.len());
        for (path, _) in icons() {
            let svg = Icons.load(path).unwrap().unwrap();
            usvg::Tree::from_data(&svg, &usvg::Options::default())
                .unwrap_or_else(|e| panic!("{path}: {e}"));
        }
        assert!(Icons.load("icons/other.svg").unwrap().is_none());
        assert!(Icons.load(&file_icon(FileKind::Note)).unwrap().is_some());
    }
}
