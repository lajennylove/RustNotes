//! The few gpui-component icons the app shows, drawn for RustNotes (MIT,
//! like the rest of the app): the window buttons of the title bar on Windows
//! and Linux. Other icon paths load nothing, as before.

use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

const MINIMIZE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect x="5" y="11.25" width="14" height="1.5"/></svg>"#;

const MAXIMIZE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill-rule="evenodd" d="M5 5h14v14H5zM6.5 6.5v11h11v-11z"/></svg>"#;

const RESTORE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill-rule="evenodd" d="M5 8h11v11H5zM6.5 9.5v8h8v-8z"/><path d="M8 5h11v11h-1.5V6.5H8z"/></svg>"#;

const CLOSE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M6.06 5 12 10.94 17.94 5 19 6.06 13.06 12 19 17.94 17.94 19 12 13.06 6.06 19 5 17.94 10.94 12 5 6.06z"/></svg>"#;

const ICONS: [(&str, &str); 4] = [
    ("icons/window-minimize.svg", MINIMIZE),
    ("icons/window-maximize.svg", MAXIMIZE),
    ("icons/window-restore.svg", RESTORE),
    ("icons/window-close.svg", CLOSE),
];

pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(p, _)| *p == path)
            .map(|(_, svg)| Cow::Borrowed(svg.as_bytes())))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(ICONS
            .iter()
            .filter(|(p, _)| p.starts_with(path))
            .map(|(p, _)| SharedString::from(*p))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_icons_are_served_and_parse_as_svg() {
        for (path, _) in ICONS {
            let svg = Icons.load(path).unwrap().unwrap();
            usvg::Tree::from_data(&svg, &usvg::Options::default()).unwrap();
        }
        assert!(Icons.load("icons/other.svg").unwrap().is_none());
    }
}
