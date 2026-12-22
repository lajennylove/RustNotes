//! Note banners, as the Banners community plugin writes them in front
//! matter (from its README): `banner` names the image (`"![[image.jpg]]"`,
//! `"[[image.jpg]]"`, a Markdown link or a plain path), `banner_x` and
//! `banner_y` (0 to 1, default 0.5) say which part of the image stays in
//! view when it is cropped to the banner's shape. The banner spans the
//! note's full width at [`HEIGHT`] pixels, the plugin's default.

/// The banner's height in pixels (the plugin's default).
pub const HEIGHT: f32 = 250.0;

/// A note's banner.
#[derive(Debug, Clone, PartialEq)]
pub struct Banner {
    /// The link target, as `links::property_link_target` returns it.
    pub target: String,
    /// Horizontal focus, 0 (left edge) to 1 (right edge).
    pub x: f32,
    /// Vertical focus, 0 (top) to 1 (bottom).
    pub y: f32,
}

/// The banner a note's front matter (`ofm::Frontmatter::raw`) sets, if any.
/// Web images are left out: the app does not fetch them.
pub fn from_frontmatter(raw: &str) -> Option<Banner> {
    let props = ofm::properties(raw);
    let value = |key: &str| {
        props
            .iter()
            .find(|p| p.key == key && !p.null)
            .and_then(|p| p.values.first())
            .map(|v| v.trim().to_string())
    };
    let target = crate::links::property_link_target(&value("banner")?)?;
    let focus = |key: &str| {
        value(key)
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .map_or(0.5, |v| v.clamp(0.0, 1.0))
    };
    Some(Banner {
        target,
        x: focus("banner_x"),
        y: focus("banner_y"),
    })
}

/// Where an `image_w` × `image_h` image goes so it covers a `width` ×
/// [`HEIGHT`] banner, keeping the focus point in view: its left and top
/// offsets (zero or negative) and its drawn width and height.
pub fn cover(banner: &Banner, image_w: f32, image_h: f32, width: f32) -> (f32, f32, f32, f32) {
    let scale = (width / image_w).max(HEIGHT / image_h);
    let (w, h) = (image_w * scale, image_h * scale);
    (-(w - width) * banner.x, -(h - HEIGHT) * banner.y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_banners_plugin_keys() {
        let b = from_frontmatter("banner: \"![[astronaut.jpg]]\"\nbanner_y: 0.404\n").unwrap();
        assert_eq!(b.target, "astronaut.jpg");
        assert_eq!((b.x, b.y), (0.5, 0.404));
        let b = from_frontmatter("banner: \"[[Banners/sky.png|Sky]]\"\nbanner_x: 2\n").unwrap();
        assert_eq!(b.target, "Banners/sky.png");
        assert_eq!(b.x, 1.0);
        assert_eq!(
            from_frontmatter("banner: img/a.webp").unwrap().target,
            "img/a.webp"
        );
    }

    #[test]
    fn no_banner_without_a_local_image() {
        assert_eq!(from_frontmatter("title: x\n"), None);
        assert_eq!(from_frontmatter("banner:\n"), None);
        assert_eq!(
            from_frontmatter("banner: https://example.com/a.jpg\n"),
            None
        );
    }

    #[test]
    fn the_image_covers_the_banner_around_its_focus() {
        let b = Banner {
            target: String::new(),
            x: 0.5,
            y: 0.4,
        };
        // A wide pane: the image is scaled to the width and cropped in height.
        let (left, top, w, h) = cover(&b, 1600.0, 900.0, 1600.0);
        assert_eq!((left, w, h), (0.0, 1600.0, 900.0));
        assert!((top - -(650.0 * 0.4)).abs() < 1e-3);
        // A narrow pane: scaled to the height and cropped at the sides.
        let (left, top, w, h) = cover(&b, 1600.0, 900.0, 200.0);
        assert!(top.abs() < 1e-3 && (h - HEIGHT).abs() < 1e-3);
        assert!((w - 444.444).abs() < 1e-2 && (left - -(w - 200.0) / 2.0).abs() < 1e-3);
    }
}
