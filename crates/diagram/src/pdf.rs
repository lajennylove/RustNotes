//! PDF pages to images for PDF embeds, through hayro (pure Rust, no
//! native PDF library). Read only: page sizes, and one page rendered to PNG
//! at a given width. Panics inside the renderer become errors.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::Pdf;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::{PixmapSettings, RenderCache, RenderSettings};

/// A rendered page: PNG bytes and their size in pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

fn guarded<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| Err("the PDF could not be read".into()))
}

fn open(data: Arc<Vec<u8>>) -> Result<Pdf, String> {
    Pdf::new(data).map_err(|e| format!("not a readable PDF ({e:?})"))
}

/// Each page's size in points (1/72 inch), as shown (rotation applied).
pub fn page_sizes(data: Arc<Vec<u8>>) -> Result<Vec<(f32, f32)>, String> {
    guarded(|| {
        let pdf = open(data)?;
        Ok(pdf.pages().iter().map(|p| p.render_dimensions()).collect())
    })
}

/// Page `index` (0-based) as PNG, `width` pixels wide, on white.
pub fn render_page(data: Arc<Vec<u8>>, index: usize, width: u32) -> Result<Page, String> {
    guarded(|| {
        let pdf = open(data)?;
        let page = pdf
            .pages()
            .get(index)
            .ok_or_else(|| format!("the PDF has no page {}", index + 1))?;
        let (w, h) = page.render_dimensions();
        if w <= 0.0 || h <= 0.0 {
            return Err("the page is empty".into());
        }
        // Pixmaps are at most 65535 pixels a side.
        let scale = (width as f32 / w).min(16_000.0 / h.max(w));
        let pixmap = hayro::render(
            page,
            &RenderCache::new(),
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            &PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: WHITE,
            },
        );
        let (width, height) = (u32::from(pixmap.width()), u32::from(pixmap.height()));
        let png = pixmap.into_png().map_err(|e| e.to_string())?;
        Ok(Page { png, width, height })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-page PDF, 200 × 100 points, with a blue square.
    pub(crate) fn sample() -> Vec<u8> {
        let content = "0 0 1 rg 10 10 50 50 re f";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>".to_string(),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
        ];
        let mut out = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (i, o) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
        }
        let xref = out.len();
        out.push_str(&format!(
            "xref\n0 {}\n0000000000 65535 f \n",
            objects.len() + 1
        ));
        for o in offsets {
            out.push_str(&format!("{o:010} 00000 n \n"));
        }
        out.push_str(&format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        ));
        out.into_bytes()
    }

    #[test]
    fn sizes_and_pages() {
        let data = Arc::new(sample());
        assert_eq!(page_sizes(data.clone()).unwrap(), [(200.0, 100.0)]);
        let page = render_page(data.clone(), 0, 400).unwrap();
        assert_eq!((page.width, page.height), (400, 200));
        assert!(page.png.starts_with(b"\x89PNG"));
        assert!(render_page(data, 1, 400).is_err());
        assert!(page_sizes(Arc::new(b"not a pdf".to_vec())).is_err());
    }
}
