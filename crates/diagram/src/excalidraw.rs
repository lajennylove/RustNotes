//! Excalidraw drawings to SVG, read only. Obsidian's Excalidraw plugin
//! keeps a drawing in a Markdown note (`*.excalidraw.md`, frontmatter
//! `excalidraw-plugin`) whose `## Drawing` section holds the scene as a
//! ```` ```json ```` block or, by default, ```` ```compressed-json ```` (the
//! JSON compressed with LZ-String's `compressToBase64`, split over lines).
//! The scene format is Excalidraw's public `.excalidraw` JSON.
//!
//! Shapes are drawn clean (no hand-drawn roughness): rectangles, diamonds,
//! ellipses, lines, arrows, free drawing, text and frames; images show as
//! a dashed placeholder.

use crate::Rendered;
use serde_json::Value;
use std::fmt::Write as _;

/// The scene JSON from a drawing block: `kind` is the block's language
/// (`json` or `compressed-json`).
pub fn scene(kind: &str, data: &str) -> Result<String, String> {
    match kind {
        "compressed-json" => {
            let packed: String = data.chars().filter(|c| !c.is_whitespace()).collect();
            decompress_from_base64(&packed)
                .ok_or_else(|| "the compressed drawing could not be read".to_string())
        }
        _ => Ok(data.to_string()),
    }
}

/// LZ-String's `decompressFromBase64`, from the algorithm's description.
pub fn decompress_from_base64(input: &str) -> Option<String> {
    const KEY: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/=";
    let mut value = [0u32; 256];
    for (i, &c) in KEY.iter().enumerate() {
        value[c as usize] = i as u32;
    }
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return Some(String::new());
    }
    let units = decompress(bytes.len(), 32, |i| {
        bytes.get(i).map_or(0, |&b| value[b as usize])
    })?;
    String::from_utf16(&units).ok()
}

fn decompress(length: usize, reset: u32, next: impl Fn(usize) -> u32) -> Option<Vec<u16>> {
    struct Bits<F> {
        val: u32,
        position: u32,
        index: usize,
        reset: u32,
        next: F,
    }
    impl<F: Fn(usize) -> u32> Bits<F> {
        fn read(&mut self, n: u32) -> u32 {
            let mut bits = 0;
            for i in 0..n {
                let bit = self.val & self.position;
                self.position >>= 1;
                if self.position == 0 {
                    self.position = self.reset;
                    self.val = (self.next)(self.index);
                    self.index += 1;
                }
                if bit > 0 {
                    bits |= 1 << i;
                }
            }
            bits
        }
    }
    let mut data = Bits {
        val: next(0),
        position: reset,
        index: 1,
        reset,
        next,
    };
    // Entries 0..=2 are the codes for "8-bit char", "16-bit char", "end".
    let mut dict: Vec<Vec<u16>> = vec![Vec::new(), Vec::new(), Vec::new()];
    let mut enlarge_in: u32 = 4;
    let mut num_bits: u32 = 3;
    let first = match data.read(2) {
        0 => data.read(8) as u16,
        1 => data.read(16) as u16,
        _ => return Some(Vec::new()),
    };
    dict.push(vec![first]);
    let mut w = vec![first];
    let mut result = w.clone();
    loop {
        if data.index > length {
            return None;
        }
        let mut c = data.read(num_bits) as usize;
        match c {
            0 | 1 => {
                let ch = data.read(if c == 0 { 8 } else { 16 }) as u16;
                dict.push(vec![ch]);
                c = dict.len() - 1;
                enlarge_in -= 1;
            }
            2 => return Some(result),
            _ => {}
        }
        if enlarge_in == 0 {
            enlarge_in = 1 << num_bits;
            num_bits += 1;
        }
        let entry = if c < dict.len() {
            dict[c].clone()
        } else if c == dict.len() {
            let mut e = w.clone();
            e.push(w[0]);
            e
        } else {
            return None;
        };
        result.extend_from_slice(&entry);
        let mut add = w;
        add.push(entry[0]);
        dict.push(add);
        enlarge_in -= 1;
        w = entry;
        if enlarge_in == 0 {
            enlarge_in = 1 << num_bits;
            num_bits += 1;
        }
    }
}

fn num(e: &Value, key: &str) -> f64 {
    e.get(key).and_then(Value::as_f64).unwrap_or(0.0)
}

fn text_of<'a>(e: &'a Value, key: &str) -> Option<&'a str> {
    e.get(key).and_then(Value::as_str)
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A colour attribute value: Excalidraw's `transparent` becomes `none`.
fn paint(c: Option<&str>) -> String {
    match c {
        None | Some("") | Some("transparent") => "none".into(),
        Some(c) => xml(c),
    }
}

fn points(e: &Value) -> Vec<(f64, f64)> {
    e.get("points")
        .and_then(Value::as_array)
        .map(|ps| {
            ps.iter()
                .filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?)))
                .collect()
        })
        .unwrap_or_default()
}

/// The element's box in scene coordinates.
fn extent(e: &Value) -> (f64, f64, f64, f64) {
    let (x, y) = (num(e, "x"), num(e, "y"));
    let ps = points(e);
    if ps.is_empty() {
        let (w, h) = (num(e, "width"), num(e, "height"));
        return (x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h));
    }
    let mut b = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for (px, py) in ps {
        b = (
            b.0.min(x + px),
            b.1.min(y + py),
            b.2.max(x + px),
            b.3.max(y + py),
        );
    }
    b
}

fn arrowhead(out: &mut String, tip: (f64, f64), from: (f64, f64), size: f64, style: &str) {
    let (dx, dy) = (tip.0 - from.0, tip.1 - from.1);
    let len = (dx * dx + dy * dy).sqrt();
    if len == 0.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let back = (tip.0 - ux * size, tip.1 - uy * size);
    let (nx, ny) = (-uy * size * 0.5, ux * size * 0.5);
    let a = (back.0 + nx, back.1 + ny);
    let b = (back.0 - nx, back.1 - ny);
    if style == "triangle" {
        let _ = write!(
            out,
            "<path d=\"M{:.1} {:.1}L{:.1} {:.1}L{:.1} {:.1}Z\" fill=\"currentColor\"/>",
            tip.0, tip.1, a.0, a.1, b.0, b.1
        );
    } else {
        let _ = write!(
            out,
            "<path d=\"M{:.1} {:.1}L{:.1} {:.1}L{:.1} {:.1}\" fill=\"none\"/>",
            a.0, a.1, tip.0, tip.1, b.0, b.1
        );
    }
}

fn font_family(id: i64) -> &'static str {
    match id {
        2 | 6 | 7 => "Segoe UI, Helvetica, Arial, sans-serif",
        3 | 8 => "Cascadia Code, Consolas, Menlo, monospace",
        // Virgil, Excalifont and the other hand-drawn fonts.
        _ => "Segoe Print, Comic Sans MS, Comic Neue, cursive",
    }
}

/// Draws a scene (Excalidraw JSON) as SVG.
pub fn render(json: &str) -> Result<Rendered, String> {
    let scene: Value = serde_json::from_str(json).map_err(|e| format!("not a drawing: {e}"))?;
    let elements: Vec<&Value> = scene
        .get("elements")
        .and_then(Value::as_array)
        .ok_or("the drawing has no elements")?
        .iter()
        .filter(|e| !e.get("isDeleted").and_then(Value::as_bool).unwrap_or(false))
        .collect();
    let background = scene
        .pointer("/appState/viewBackgroundColor")
        .and_then(Value::as_str)
        .unwrap_or("#ffffff");
    if elements.is_empty() {
        return Err("the drawing is empty".into());
    }
    let mut b = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for e in &elements {
        let (x0, y0, x1, y1) = extent(e);
        let pad = num(e, "strokeWidth").max(1.0) * 2.0;
        b = (
            b.0.min(x0 - pad),
            b.1.min(y0 - pad),
            b.2.max(x1 + pad),
            b.3.max(y1 + pad),
        );
    }
    let margin = 10.0;
    let (vx, vy) = (b.0 - margin, b.1 - margin);
    let (vw, vh) = (b.2 - b.0 + 2.0 * margin, b.3 - b.1 + 2.0 * margin);

    let mut out = String::new();
    let _ = write!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"{vx:.1} {vy:.1} {vw:.1} {vh:.1}\" width=\"{vw:.0}\" height=\"{vh:.0}\">"
    );
    let _ = write!(
        out,
        "<rect x=\"{vx:.1}\" y=\"{vy:.1}\" width=\"{vw:.1}\" height=\"{vh:.1}\" fill=\"{}\"/>",
        paint(Some(background))
    );
    for e in &elements {
        draw(&mut out, e);
    }
    out.push_str("</svg>");
    Ok(Rendered {
        svg: out,
        width: vw as f32,
        height: vh as f32,
    })
}

fn draw(out: &mut String, e: &Value) {
    let kind = text_of(e, "type").unwrap_or("");
    let (x, y, w, h) = (num(e, "x"), num(e, "y"), num(e, "width"), num(e, "height"));
    let stroke = paint(text_of(e, "strokeColor").or(Some("#1e1e1e")));
    let fill = paint(text_of(e, "backgroundColor"));
    let sw = e
        .get("strokeWidth")
        .and_then(Value::as_f64)
        .unwrap_or(1.0)
        .max(0.5);
    let opacity = e.get("opacity").and_then(Value::as_f64).unwrap_or(100.0) / 100.0;
    let angle = num(e, "angle").to_degrees();
    let dash = match text_of(e, "strokeStyle") {
        Some("dashed") => format!(" stroke-dasharray=\"{:.1} {:.1}\"", sw * 4.0, sw * 3.0),
        Some("dotted") => format!(" stroke-dasharray=\"{:.1} {:.1}\"", sw, sw * 2.5),
        _ => String::new(),
    };
    // Hachure and cross-hatch fills are drawn as a lighter solid fill.
    let fill_opacity = match text_of(e, "fillStyle") {
        Some("solid") | None => 1.0,
        _ => 0.5,
    };
    let _ = write!(
        out,
        "<g opacity=\"{opacity:.2}\" color=\"{stroke}\" stroke=\"{stroke}\" stroke-width=\"{sw:.1}\" stroke-linecap=\"round\" stroke-linejoin=\"round\" fill=\"none\"{dash}"
    );
    if angle != 0.0 {
        let _ = write!(
            out,
            " transform=\"rotate({angle:.2} {:.1} {:.1})\"",
            x + w / 2.0,
            y + h / 2.0
        );
    }
    out.push('>');
    let filled = format!(" fill=\"{fill}\" fill-opacity=\"{fill_opacity}\"");
    match kind {
        "rectangle" | "frame" | "magicframe" | "embeddable" | "iframe" => {
            let r = if e.get("roundness").is_some_and(|r| !r.is_null()) {
                (w.abs().min(h.abs()) * 0.25).min(32.0)
            } else {
                0.0
            };
            let _ = write!(
                out,
                "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" rx=\"{r:.1}\"{filled}/>"
            );
            if kind != "rectangle"
                && let Some(name) = text_of(e, "name")
            {
                let _ = write!(
                    out,
                    "<text x=\"{x:.1}\" y=\"{:.1}\" font-size=\"14\" font-family=\"{}\" fill=\"{stroke}\" stroke=\"none\">{}</text>",
                    y - 6.0,
                    font_family(2),
                    xml(name)
                );
            }
        }
        "diamond" => {
            let _ = write!(
                out,
                "<path d=\"M{:.1} {y:.1}L{:.1} {:.1}L{:.1} {:.1}L{x:.1} {:.1}Z\"{filled}/>",
                x + w / 2.0,
                x + w,
                y + h / 2.0,
                x + w / 2.0,
                y + h,
                y + h / 2.0
            );
        }
        "ellipse" => {
            let _ = write!(
                out,
                "<ellipse cx=\"{:.1}\" cy=\"{:.1}\" rx=\"{:.1}\" ry=\"{:.1}\"{filled}/>",
                x + w / 2.0,
                y + h / 2.0,
                w.abs() / 2.0,
                h.abs() / 2.0
            );
        }
        "line" | "arrow" | "freedraw" => {
            let ps: Vec<(f64, f64)> = points(e).iter().map(|(px, py)| (x + px, y + py)).collect();
            if ps.is_empty() {
                out.push_str("</g>");
                return;
            }
            let mut d = String::new();
            for (i, (px, py)) in ps.iter().enumerate() {
                let _ = write!(d, "{}{px:.1} {py:.1}", if i == 0 { "M" } else { "L" });
            }
            let closed = ps.len() > 2 && ps.first() == ps.last();
            let line_fill = if closed && kind != "arrow" {
                filled.clone()
            } else {
                String::new()
            };
            let _ = write!(out, "<path d=\"{d}\"{line_fill}/>");
            if kind == "arrow" && ps.len() >= 2 {
                let size = (sw * 4.0 + 10.0).min(30.0);
                let end = e.get("endArrowhead");
                // An arrow without the key gets the default head; `null` none.
                let end_style = match end {
                    None => Some("arrow"),
                    Some(v) => v.as_str(),
                };
                if let Some(s) = end_style {
                    arrowhead(out, ps[ps.len() - 1], ps[ps.len() - 2], size, s);
                }
                if let Some(s) = e.get("startArrowhead").and_then(Value::as_str) {
                    arrowhead(out, ps[0], ps[1], size, s);
                }
            }
        }
        "text" => {
            let text = text_of(e, "text")
                .or_else(|| text_of(e, "originalText"))
                .unwrap_or("");
            let size = e.get("fontSize").and_then(Value::as_f64).unwrap_or(20.0);
            let line_height = e.get("lineHeight").and_then(Value::as_f64).unwrap_or(1.25) * size;
            let family = font_family(e.get("fontFamily").and_then(Value::as_i64).unwrap_or(1));
            let (anchor, tx) = match text_of(e, "textAlign") {
                Some("center") => ("middle", x + w / 2.0),
                Some("right") => ("end", x + w),
                _ => ("start", x),
            };
            for (i, line) in text.lines().enumerate() {
                let ty = y + line_height * i as f64 + (line_height + size * 0.7) / 2.0;
                let _ = write!(
                    out,
                    "<text x=\"{tx:.1}\" y=\"{ty:.1}\" font-size=\"{size:.1}\" font-family=\"{family}\" text-anchor=\"{anchor}\" fill=\"{stroke}\" stroke=\"none\" xml:space=\"preserve\">{}</text>",
                    xml(line)
                );
            }
        }
        "image" => {
            let _ = write!(
                out,
                "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{w:.1}\" height=\"{h:.1}\" stroke-dasharray=\"6 4\" stroke=\"#868e96\" stroke-width=\"1\"/>"
            );
        }
        _ => {}
    }
    out.push_str("</g>");
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCENE: &str = r##"{"type":"excalidraw","version":2,"elements":[{"id":"r","type":"rectangle","x":0,"y":0,"width":200,"height":100,"strokeColor":"#1e1e1e","backgroundColor":"#ffec99","fillStyle":"solid","strokeWidth":2,"opacity":100,"angle":0,"isDeleted":false},{"id":"t","type":"text","x":20,"y":30,"width":120,"height":25,"text":"Héllo ✓ wörld","fontSize":20,"fontFamily":1,"textAlign":"left","verticalAlign":"top","strokeColor":"#1e1e1e","opacity":100,"angle":0,"isDeleted":false}],"appState":{"viewBackgroundColor":"#ffffff"}}"##;

    /// From the lz-string 1.5.0 package's `compressToBase64(SCENE)`.
    const PACKED: &str = "N4IgLgngDgpiBcIYA8DGBDANgSwCYCd0B3EAGhADcZ8BnbAewDsEAmcmTGAWxkbBoQBtUHgQh8ZcNDiJ8MVGHSMA5p0nIEABnIQt5InjAALVpu0gjMbMqNgEARjPkaYfPQDWMAML1M9CYgAxPYwISGSAEboqO7KbgCujLg+fgEggQBmGfIAnDmSGdiYmADKkGqINL6izq4eMADqhibwbCD0UNHYkA5OIEqqMubYNAAiHDBgMLgIGVg0MAC+pCIziHbkkLBiU8gbIBqt5rrwAMzmBrjGDizmlta2rACsmyh2iAASAJfF9AAEgGRyP5EABv+EwM3IGSYYBK2AAXjJblCYQAxdBcIoneyvPYAQRwymYiE4GX2VHwYGwGEwBOsxPAHUkLjcnhS/jEwVC3MkHS6PXgjnMAwqwzGEymazmmAWiwAuuR0FAoGV0FMEKAKNgYEQAELRWIJJLstKZLLmkCLRZAA==";

    #[test]
    fn decompresses_lz_string() {
        assert_eq!(decompress_from_base64(PACKED).unwrap(), SCENE);
        assert_eq!(
            decompress_from_base64("IY18ZUEZA===").unwrap(),
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaab"
        );
        // Line breaks inside the block are ignored.
        let wrapped = PACKED
            .as_bytes()
            .chunks(64)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(scene("compressed-json", &wrapped).unwrap(), SCENE);
        assert!(decompress_from_base64("!!!!").is_none_or(|s| s != SCENE));
    }

    #[test]
    fn draws_shapes_and_text() {
        let r = render(SCENE).unwrap();
        assert!(
            r.svg
                .contains("<rect x=\"0.0\" y=\"0.0\" width=\"200.0\" height=\"100.0\"")
        );
        assert!(r.svg.contains("fill=\"#ffec99\""));
        assert!(r.svg.contains(">Héllo ✓ wörld</text>"));
        assert!(r.width > 200.0 && r.height > 100.0);
        let arrow = r#"{"elements":[{"type":"arrow","x":0,"y":0,"points":[[0,0],[100,0]],"strokeStyle":"dashed"},{"type":"text","x":0,"y":0,"width":10,"height":10,"text":"a<b","isDeleted":true}]}"#;
        let r = render(arrow).unwrap();
        assert_eq!(r.svg.matches("<path").count(), 2, "{}", r.svg);
        assert!(r.svg.contains("stroke-dasharray"));
        assert!(!r.svg.contains("a&lt;b"));
        assert!(render("{\"elements\":[]}").is_err());
        assert!(render("nope").is_err());
    }
}
