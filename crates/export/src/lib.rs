//! Exports a note as a self-contained HTML file or as a PDF.
//!
//! The input is the reading view's Markdown (`app_core::reading` output:
//! links as `rn:` URLs, callouts as `[!kind]` quotes, `<mark>` highlights),
//! so embeds, queries and callouts come out as the reading view shows them.
//! Images are read through [`Note::load`] and built into the file; math and
//! Mermaid/Excalidraw drawings are typeset by the `math` and `diagram`
//! crates. PDFs are laid out by Typst with the system's fonts (Libertinus,
//! bundled, as the fallback). Nothing here writes files: callers save the
//! bytes where the user chose.

mod html;
mod pdf;
mod prepare;
mod world;

pub use html::html;
pub use pdf::{Paper, pdf};

/// A note to export.
pub struct Note<'a> {
    /// Shown as the title at the top (Obsidian puts the file name there).
    pub title: Option<&'a str>,
    /// Properties shown in a table under the title: (name, value).
    pub properties: &'a [(String, String)],
    /// The note as plain Markdown (`app_core::reading::render` output).
    pub markdown: &'a str,
    /// The bytes of a vault file, by vault path (embedded images).
    pub load: &'a (dyn Fn(&str) -> Option<Vec<u8>> + Sync),
}

thread_local! {
    static CATCHING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Whether this thread is inside the PDF writer's panic guard: a panic
/// there becomes an error, so a crash reporter should not report it.
pub fn catching() -> bool {
    CATCHING.with(|c| c.get() > 0)
}

fn guard<R>(f: impl FnOnce() -> R) -> std::thread::Result<R> {
    CATCHING.with(|c| c.set(c.get() + 1));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    CATCHING.with(|c| c.set(c.get() - 1));
    result
}

/// What a URL in the reading view's Markdown points at.
#[derive(Debug, PartialEq)]
enum Url<'a> {
    /// A vault file (`rn:file/…`); the path is decoded.
    File(String),
    /// A link to a note that does not exist (`rn:new/…`).
    Missing,
    /// A `#tag` (`rn:tag/…`).
    Tag,
    /// Inline code made clickable (`rn:copy/…`): shown as plain code.
    Copy,
    /// Anything else.
    External(&'a str),
}

fn url(u: &str) -> Url<'_> {
    if let Some(rest) = u.strip_prefix("rn:file/") {
        let path = rest.split_once('#').map_or(rest, |(p, _)| p);
        Url::File(percent_decode(path))
    } else if u.starts_with("rn:new/") {
        Url::Missing
    } else if u.starts_with("rn:tag/") {
        Url::Tag
    } else if u.starts_with("rn:copy/") {
        Url::Copy
    } else {
        Url::External(u)
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s
                .get(i + 1..i + 3)
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The title to print: none when the note already starts with it as a
/// level 1 heading.
fn shown_title<'a>(note: &Note<'a>, events: &[pulldown_cmark::Event]) -> Option<&'a str> {
    use pulldown_cmark::{Event, HeadingLevel, Tag};
    let title = note.title?;
    if let Some(Event::Start(Tag::Heading {
        level: HeadingLevel::H1,
        ..
    })) = events.first()
        && let Some(end) = prepare::matching_end(events, 0)
        && prepare::plain_text(&events[1..end])
            .trim()
            .eq_ignore_ascii_case(title.trim())
    {
        return None;
    }
    Some(title)
}

/// The lower-case extension of a path.
fn extension(path: &str) -> String {
    path.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// A drawing made from a ```` ```mermaid ```` or ```` ```excalidraw ````
/// block, as SVG with its size in CSS pixels.
fn drawing(lang: &str, code: &str) -> Option<Result<(String, f32, f32), String>> {
    match lang {
        "mermaid" => Some(
            diagram::render(code, &diagram::Look::Preset { dark: false })
                .map(|r| (r.svg.clone(), r.width, r.height)),
        ),
        "excalidraw" => {
            let (kind, data) = code.split_once('\n').unwrap_or((code, ""));
            Some(
                diagram::excalidraw::scene(kind.trim(), data)
                    .and_then(|json| diagram::excalidraw::render(&json))
                    .map(|r| (r.svg, r.width, r.height)),
            )
        }
        _ => None,
    }
}

/// An `rn-media` block (kind, vault path) as a line of text.
fn media_label(code: &str) -> String {
    let mut lines = code.lines();
    let kind = lines.next().unwrap_or("").trim();
    let path = lines.next().unwrap_or("").trim();
    let name = path.rsplit('/').next().unwrap_or(path);
    let kind = match kind {
        "pdf" => "PDF",
        "audio" => "Audio",
        "video" => "Video",
        _ => "File",
    };
    format!("{kind}: {name}")
}

/// Text colour for math, drawings' surroundings and the like.
const INK: u32 = 0x1f2328;

/// The colour of a callout kind (`app_core::reading::callout_kind` names).
fn callout_color(kind: &str) -> u32 {
    match kind {
        "abstract" | "tip" => 0x00b8d4,
        "success" => 0x08b94e,
        "question" | "warning" => 0xec7500,
        "failure" | "danger" | "bug" => 0xe93147,
        "example" => 0x7852ee,
        "quote" => 0x9e9e9e,
        _ => 0x086ddd, // note, info, todo
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_read_back() {
        assert_eq!(url("rn:file/A%20b/C.md#Head"), Url::File("A b/C.md".into()));
        assert_eq!(url("rn:new/X"), Url::Missing);
        assert_eq!(url("rn:tag/x"), Url::Tag);
        assert_eq!(url("rn:copy/x"), Url::Copy);
        assert_eq!(url("https://a.b"), Url::External("https://a.b"));
        assert_eq!(media_label("pdf\nDocs/a b.pdf\npage=2"), "PDF: a b.pdf");
    }
}
