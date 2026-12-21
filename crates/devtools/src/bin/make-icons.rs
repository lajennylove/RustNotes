//! Builds the app icons for every platform from one square-ish source image
//! (a rounded square on a plain black background):
//!
//! `make-icons <source.png> <out-dir>`
//!
//! Writes into `<out-dir>`:
//! - `rustnotes.png`: 1024 px master, cut to a rounded square with
//!   transparent corners;
//! - `windows/rustnotes.ico`: 16–256 px (embedded in the exe by the app's
//!   `build.rs`);
//! - `macos/RustNotes.icns`: 16–1024 px on Apple's grid (824 px body on a
//!   1024 px canvas, soft shadow);
//! - `linux/hicolor/<n>x<n>/apps/rustnotes.png`: 16–512 px.

use image::{Rgba, RgbaImage, imageops::FilterType};
use std::path::Path;

/// Finds the rounded square: the bounding box of pixels brighter than the
/// black background.
fn find_body(img: &RgbaImage) -> (u32, u32, u32, u32) {
    let (w, h) = img.dimensions();
    let bright = |x: u32, y: u32| {
        let p = img.get_pixel(x, y);
        p[0] as u32 + p[1] as u32 + p[2] as u32 > 24
    };
    let col = |x: u32| (0..h).step_by(2).filter(|&y| bright(x, y)).count() > (h as usize / 8);
    let row = |y: u32| (0..w).step_by(2).filter(|&x| bright(x, y)).count() > (w as usize / 8);
    let left = (0..w)
        .find(|&x| col(x))
        .expect("an icon on a dark background");
    let right = (0..w).rev().find(|&x| col(x)).unwrap();
    let top = (0..h).find(|&y| row(y)).unwrap();
    let bottom = (0..h).rev().find(|&y| row(y)).unwrap();
    (left, top, right + 1, bottom + 1)
}

/// Coverage (0–1) of pixel (x, y) by a rounded square of `size` with corner
/// `radius`, inset by `inset` on each side; anti-aliased by distance.
fn rounded_coverage(x: f32, y: f32, size: f32, radius: f32, inset: f32) -> f32 {
    let half = size / 2.0 - inset;
    let (px, py) = ((x + 0.5 - size / 2.0).abs(), (y + 0.5 - size / 2.0).abs());
    let (qx, qy) = (px - (half - radius), py - (half - radius));
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let dist = outside + qx.max(qy).min(0.0) - radius;
    (0.5 - dist).clamp(0.0, 1.0)
}

fn premultiply(img: &mut RgbaImage) {
    for p in img.pixels_mut() {
        let a = p[3] as u32;
        for c in 0..3 {
            p[c] = ((p[c] as u32 * a + 127) / 255) as u8;
        }
    }
}

fn unpremultiply(img: &mut RgbaImage) {
    for p in img.pixels_mut() {
        let a = p[3] as u32;
        for c in 0..3 {
            if let Some(v) = (p[c] as u32 * 255 + a / 2).checked_div(a) {
                p[c] = v.min(255) as u8;
            }
        }
    }
}

/// Resizes with premultiplied alpha, so edges do not pick up the colour of
/// transparent pixels.
fn resize(img: &RgbaImage, size: u32) -> RgbaImage {
    let mut pre = img.clone();
    premultiply(&mut pre);
    let mut out = image::imageops::resize(&pre, size, size, FilterType::Lanczos3);
    unpremultiply(&mut out);
    out
}

/// The master: the body cut out and scaled to 1024 px, corners transparent.
fn master(src: &RgbaImage) -> RgbaImage {
    const SIZE: u32 = 1024;
    let (l, t, r, b) = find_body(src);
    let body = image::imageops::crop_imm(src, l, t, r - l, b - t).to_image();
    let mut pre = body;
    premultiply(&mut pre);
    // The body is within ~1.5 % of square: scaling it to a square is invisible.
    let mut out = image::imageops::resize(&pre, SIZE, SIZE, FilterType::Lanczos3);
    unpremultiply(&mut out);
    // The source's own corner radius is ~23 % of its width; a slightly
    // rounder mask, a little inside the edge, leaves no dark fringe.
    let (size, radius, inset) = (SIZE as f32, SIZE as f32 * 0.25, SIZE as f32 * 0.006);
    for (x, y, p) in out.enumerate_pixels_mut() {
        let c = rounded_coverage(x as f32, y as f32, size, radius, inset);
        p[3] = (p[3] as f32 * c).round() as u8;
    }
    out
}

/// `body` scaled to `fraction` of a transparent `size` canvas, centred.
fn on_canvas(body: &RgbaImage, size: u32, fraction: f32) -> RgbaImage {
    let inner = ((size as f32 * fraction).round() as u32).max(1);
    let scaled = resize(body, inner);
    let mut canvas = RgbaImage::from_pixel(size, size, Rgba([0, 0, 0, 0]));
    let off = ((size - inner) / 2) as i64;
    image::imageops::overlay(&mut canvas, &scaled, off, off);
    canvas
}

/// Box blur of the alpha channel (three passes approximate a Gaussian).
fn blur_alpha(alpha: &mut [f32], w: usize, h: usize, radius: usize) {
    let mut tmp = vec![0.0; alpha.len()];
    for _ in 0..3 {
        for y in 0..h {
            for x in 0..w {
                let (a, b) = (x.saturating_sub(radius), (x + radius).min(w - 1));
                let sum: f32 = alpha[y * w + a..=y * w + b].iter().sum();
                tmp[y * w + x] = sum / (b - a + 1) as f32;
            }
        }
        for x in 0..w {
            for y in 0..h {
                let (a, b) = (y.saturating_sub(radius), (y + radius).min(h - 1));
                let sum: f32 = (a..=b).map(|yy| tmp[yy * w + x]).sum();
                alpha[y * w + x] = sum / (b - a + 1) as f32;
            }
        }
    }
}

/// The macOS icon: Apple's grid (824 px body on 1024) with a soft shadow
/// below, as Big Sur-style icons have.
fn macos_icon(body: &RgbaImage) -> RgbaImage {
    const SIZE: u32 = 1024;
    let fg = on_canvas(body, SIZE, 824.0 / 1024.0);
    let (w, h) = (SIZE as usize, SIZE as usize);
    let mut alpha: Vec<f32> = fg.pixels().map(|p| p[3] as f32 / 255.0).collect();
    blur_alpha(&mut alpha, w, h, 10);
    let mut out = RgbaImage::from_pixel(SIZE, SIZE, Rgba([0, 0, 0, 0]));
    let shift = 12usize;
    for y in 0..h {
        for x in 0..w {
            let a = if y >= shift {
                alpha[(y - shift) * w + x]
            } else {
                0.0
            };
            out.put_pixel(
                x as u32,
                y as u32,
                Rgba([0, 0, 0, (a * 0.35 * 255.0) as u8]),
            );
        }
    }
    image::imageops::overlay(&mut out, &fg, 0, 0);
    out
}

fn png_bytes(img: &RgbaImage) -> Vec<u8> {
    let mut buf = std::io::Cursor::new(Vec::new());
    img.write_to(&mut buf, image::ImageFormat::Png)
        .expect("PNG encodes");
    buf.into_inner()
}

/// An `.icns` file: the `icns` header, then one PNG per size type.
fn icns(master: &RgbaImage) -> Vec<u8> {
    const TYPES: &[(&[u8; 4], u32)] = &[
        (b"icp4", 16),
        (b"icp5", 32),
        (b"ic11", 32),
        (b"icp6", 64),
        (b"ic12", 64),
        (b"ic07", 128),
        (b"ic08", 256),
        (b"ic13", 256),
        (b"ic09", 512),
        (b"ic14", 512),
        (b"ic10", 1024),
    ];
    let mut body = Vec::new();
    for (kind, size) in TYPES {
        let png = png_bytes(&resize(master, *size));
        body.extend_from_slice(*kind);
        body.extend_from_slice(&(png.len() as u32 + 8).to_be_bytes());
        body.extend_from_slice(&png);
    }
    let mut out = b"icns".to_vec();
    out.extend_from_slice(&(body.len() as u32 + 8).to_be_bytes());
    out.extend_from_slice(&body);
    out
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).expect("output folder");
    std::fs::write(path, bytes).unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
    println!("{}", path.display());
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [src, out] = args.as_slice() else {
        eprintln!("usage: make-icons <source.png> <out-dir>");
        std::process::exit(2);
    };
    let src = image::open(src).expect("readable image").to_rgba8();
    let out = Path::new(out);
    let body = master(&src);
    write(&out.join("rustnotes.png"), &png_bytes(&body));

    // Windows and Linux: the body with a small margin, as their app icons
    // have (and so the rounded corners are not clipped by the shell).
    const MARGIN: f32 = 0.9375;
    let frames: Vec<image::codecs::ico::IcoFrame> = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]
        .iter()
        .map(|&s| {
            let img = on_canvas(&body, s, MARGIN);
            image::codecs::ico::IcoFrame::as_png(
                img.as_raw(),
                s,
                s,
                image::ExtendedColorType::Rgba8,
            )
            .expect("ICO frame")
        })
        .collect();
    let mut ico = Vec::new();
    image::codecs::ico::IcoEncoder::new(&mut ico)
        .encode_images(&frames)
        .expect("ICO encodes");
    write(&out.join("windows/rustnotes.ico"), &ico);

    write(&out.join("macos/RustNotes.icns"), &icns(&macos_icon(&body)));

    for s in [16, 22, 24, 32, 48, 64, 128, 256, 512] {
        let img = on_canvas(&body, s, MARGIN);
        write(
            &out.join(format!("linux/hicolor/{s}x{s}/apps/rustnotes.png")),
            &png_bytes(&img),
        );
    }
}
