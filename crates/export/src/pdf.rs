//! A note as a PDF: the Markdown becomes Typst markup (all note text as
//! string literals, so nothing in a note runs as Typst code), which Typst
//! lays out and writes.

use std::collections::HashMap;

use crate::prepare::{Mark, matching_end, plain_text, prepare};
use crate::world::Doc;
use crate::{
    INK, Note, Url, callout_color, drawing, extension, guard, media_label, shown_title, url,
};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Tag, TagEnd};

/// The page size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Paper {
    #[default]
    Letter,
    A4,
}

/// Text size in points; math is typeset to match.
const SIZE: f32 = 10.5;
/// CSS pixels to points.
const PT_PER_PX: f32 = 0.75;

/// The note as PDF bytes.
pub fn pdf(note: &Note, paper: Paper) -> Result<Vec<u8>, String> {
    let (main, files) = markup(note, paper);
    guard(|| compile(main, files)).unwrap_or_else(|_| Err("the PDF could not be laid out".into()))
}

fn compile(main: String, files: Vec<(String, Vec<u8>)>) -> Result<Vec<u8>, String> {
    let doc = Doc::new(main, files);
    let errors = |e: typst::ecow::EcoVec<typst::diag::SourceDiagnostic>| {
        e.iter()
            .map(|d| d.message.to_string())
            .collect::<Vec<_>>()
            .join("; ")
    };
    let paged = typst::compile::<typst_layout::PagedDocument>(&doc)
        .output
        .map_err(errors)?;
    let options = typst_pdf::PdfOptions {
        creator: typst::foundations::Smart::Custom(Some("RustNotes".into())),
        ..Default::default()
    };
    typst_pdf::pdf(&paged, &options).map_err(errors)
}

/// The Typst source and the files it uses.
pub(crate) fn markup(note: &Note, paper: Paper) -> (String, Vec<(String, Vec<u8>)>) {
    let p = prepare(note.markdown);
    let mut w = Writer {
        note,
        out: String::with_capacity(note.markdown.len() * 2),
        files: Vec::new(),
        footnotes: HashMap::new(),
        opens: vec![0],
        title: None,
    };
    // Footnote texts first: Typst puts them where they are referenced.
    let mut i = 0;
    while i < p.events.len() {
        if let Event::Start(Tag::FootnoteDefinition(label)) = &p.events[i] {
            let end = matching_end(&p.events, i).unwrap_or(i);
            let mut inner = Writer {
                note,
                out: String::new(),
                files: Vec::new(),
                footnotes: HashMap::new(),
                opens: vec![0],
                title: None,
            };
            inner.write(&p.events[i + 1..end], &p.marks[i + 1..end]);
            inner.close_all();
            w.files.append(&mut inner.files);
            w.footnotes
                .insert(label.to_string(), inner.out.trim().to_string());
            i = end;
        }
        i += 1;
    }
    let paper = match paper {
        Paper::Letter => "us-letter",
        Paper::A4 => "a4",
    };
    w.out.push_str(&format!(
        "#set document(title: {title})\n\
         #set page(paper: \"{paper}\", margin: (x: 2cm, y: 2.2cm), numbering: \"1\", number-align: center)\n\
         #set text(font: ({SANS}), size: {SIZE}pt, fill: rgb(\"#{INK:06x}\"))\n\
         #set par(leading: 0.7em, spacing: 1.1em)\n\
         #show heading: set block(above: 1.5em, below: 0.8em)\n\
         #show heading.where(level: 1): set text(size: 1.7em)\n\
         #show heading.where(level: 2): set text(size: 1.4em)\n\
         #show heading.where(level: 3): set text(size: 1.2em)\n\
         #show raw: set text(font: ({MONO}), size: 0.9em)\n\
         #show raw.where(block: true): it => block(width: 100%, fill: luma(246), inset: 9pt, radius: 4pt, it)\n\
         #show raw.where(block: false): it => box(fill: luma(240), inset: (x: 2.5pt), outset: (y: 2.5pt), radius: 2pt, it)\n\
         #show link: set text(fill: {ACCENT})\n\
         #set table(stroke: 0.5pt + luma(200), inset: 6pt)\n\
         #show table.cell.where(y: 0): set text(weight: \"bold\")\n\
         #let quoted(body) = block(width: 100%, stroke: (left: 2pt + luma(205)), inset: (left: 10pt, y: 3pt), text(fill: luma(70), body))\n\
         #let callout(color, body) = block(width: 100%, fill: color.lighten(91%), stroke: (left: 3pt + color), inset: 10pt, radius: 3pt, body)\n\
         #let internal(body) = text(fill: {ACCENT}, body)\n\
         #let tag(body) = box(fill: {ACCENT}.lighten(88%), inset: (x: 4pt), outset: (y: 2pt), radius: 6pt, text(fill: {ACCENT}, size: 0.92em, body))\n\
         #let task(done) = box(width: 0.8em, height: 0.8em, baseline: 0.05em, stroke: 0.6pt + luma(110), radius: 2pt, fill: if done {{ luma(110) }} else {{ none }}) + h(0.35em)\n\
         #let picture(path, width, alt) = layout(size => {{\n\
           let img = if width == none {{ image(path, alt: alt) }} else {{ image(path, width: width, alt: alt) }}\n\
           if measure(img).width > size.width {{ image(path, width: size.width, alt: alt) }} else {{ img }}\n\
         }})\n\
         #let media(body) = block(width: 100%, stroke: 0.5pt + luma(200), inset: 8pt, radius: 4pt, text(fill: luma(90), body))\n",
        title = string(note.title.unwrap_or("Note")),
    ));
    if let Some(title) = shown_title(note, &p.events) {
        w.out.push_str(&format!(
            "#text(size: 2em, weight: \"bold\", {})\n\n",
            string(title)
        ));
    }
    if !note.properties.is_empty() {
        w.out.push_str(
            "#block(below: 1.6em, text(size: 0.9em, grid(columns: 2, column-gutter: 14pt, row-gutter: 7pt,\n",
        );
        for (k, v) in note.properties {
            w.out.push_str(&format!(
                "  text(fill: luma(100), {}), {},\n",
                string(k),
                string(v)
            ));
        }
        w.out.push_str(")))\n\n");
    }
    w.write(&p.events, &p.marks);
    w.close_all();
    (w.out, w.files)
}

const SANS: &str = "\"Segoe UI\", \"Helvetica Neue\", \"Helvetica\", \"Arial\", \"Noto Sans\", \"DejaVu Sans\", \"Liberation Sans\", \"Libertinus Serif\", \"Segoe UI Emoji\", \"Segoe UI Symbol\", \"Apple Color Emoji\", \"Noto Color Emoji\"";
const MONO: &str = "\"Cascadia Mono\", \"Consolas\", \"SF Mono\", \"Menlo\", \"DejaVu Sans Mono\", \"Liberation Mono\", \"Noto Sans Mono\"";
const ACCENT: &str = "rgb(\"#7048e8\")";

struct Writer<'a> {
    note: &'a Note<'a>,
    out: String,
    files: Vec<(String, Vec<u8>)>,
    footnotes: HashMap<String, String>,
    /// For each open element: the `<mark>`s opened inside it and not closed.
    opens: Vec<u32>,
    /// A callout's colour until its title (the first bold text) is written.
    title: Option<String>,
}

impl Writer<'_> {
    fn write(&mut self, events: &[Event], marks: &[Mark]) {
        let mut i = 0;
        while i < events.len() {
            let event = &events[i];
            match (&marks[i], event) {
                (Mark::Skip, _) => {}
                (Mark::CalloutStart(kind), _) => {
                    self.opens.push(0);
                    let color = format!("rgb(\"#{:06x}\")", callout_color(kind));
                    self.out.push_str(&format!("#callout({color})["));
                    self.title = Some(color);
                }
                (Mark::CalloutEnd, _) => {
                    self.close_marks();
                    self.out.push_str("]\n");
                }
                (_, Event::Start(Tag::FootnoteDefinition(_))) => {
                    i = matching_end(events, i).unwrap_or(i);
                }
                (_, Event::Start(Tag::Image { dest_url, .. })) => {
                    let end = matching_end(events, i).unwrap_or(i);
                    let alt = plain_text(&events[i + 1..end]);
                    self.image(dest_url, &alt);
                    i = end;
                }
                (_, Event::Start(Tag::CodeBlock(kind))) => {
                    let end = matching_end(events, i).unwrap_or(i);
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => {
                            info.split_whitespace().next().unwrap_or("").to_string()
                        }
                        CodeBlockKind::Indented => String::new(),
                    };
                    let code = plain_text(&events[i + 1..end]);
                    self.code_block(&lang, &code);
                    i = end;
                }
                (_, Event::Start(Tag::Strong)) if self.title.is_some() => {
                    self.opens.push(0);
                    let color = self.title.take().unwrap_or_default();
                    self.out
                        .push_str(&format!("#text(fill: {color}, weight: \"bold\")["));
                }
                (_, Event::Start(tag)) => {
                    self.opens.push(0);
                    self.start(tag);
                }
                (_, Event::End(tag)) => {
                    if *tag == TagEnd::Paragraph {
                        self.title = None;
                    }
                    self.close_marks();
                    self.end(*tag);
                }
                (_, Event::Text(t)) => self.out.push_str(&format!("#{}", string(t))),
                (_, Event::Code(t)) => self.out.push_str(&format!("#raw({})", string(t))),
                (_, Event::InlineMath(tex)) => self.math(tex, false),
                (_, Event::DisplayMath(tex)) => self.math(tex, true),
                (_, Event::Html(h) | Event::InlineHtml(h)) => self.html(h),
                (_, Event::FootnoteReference(label)) => {
                    let body = self
                        .footnotes
                        .get(label.as_ref())
                        .cloned()
                        .unwrap_or_default();
                    self.out.push_str(&format!("#footnote[{body}]"));
                }
                (_, Event::SoftBreak) => self.out.push(' '),
                (_, Event::HardBreak) => self.out.push_str("#linebreak()"),
                (_, Event::Rule) => self
                    .out
                    .push_str("#line(length: 100%, stroke: 0.5pt + luma(200))\n"),
                (_, Event::TaskListMarker(done)) => {
                    self.out.push_str(&format!("#task({done})"));
                }
            }
            i += 1;
        }
    }

    fn start(&mut self, tag: &Tag) {
        let s = match tag {
            Tag::Paragraph => String::new(),
            Tag::Heading { level, .. } => {
                let n = match level {
                    HeadingLevel::H1 => 1,
                    HeadingLevel::H2 => 2,
                    HeadingLevel::H3 => 3,
                    HeadingLevel::H4 => 4,
                    HeadingLevel::H5 => 5,
                    HeadingLevel::H6 => 6,
                };
                format!("#heading(level: {n})[")
            }
            Tag::BlockQuote(_) => "#quoted[".into(),
            Tag::List(Some(start)) => format!("#enum(start: {start}, "),
            Tag::List(None) => "#list(".into(),
            Tag::Item => "[".into(),
            Tag::Table(aligns) => {
                let a: Vec<&str> = aligns
                    .iter()
                    .map(|a| match a {
                        Alignment::Center => "center",
                        Alignment::Right => "right",
                        _ => "left",
                    })
                    .collect();
                format!(
                    "#table(columns: {}, align: ({},), ",
                    aligns.len().max(1),
                    a.join(", ")
                )
            }
            Tag::TableHead => "table.header(".into(),
            Tag::TableCell => "[".into(),
            Tag::Emphasis => "#emph[".into(),
            Tag::Strong => "#strong[".into(),
            Tag::Strikethrough => "#strike[".into(),
            Tag::Superscript => "#super[".into(),
            Tag::Subscript => "#sub[".into(),
            Tag::Link { dest_url, .. } => match url(dest_url) {
                Url::External(u) => format!("#link({})[", string(u)),
                Url::Copy => "#[".into(),
                Url::Tag => "#tag[".into(),
                Url::File(_) | Url::Missing => "#internal[".into(),
            },
            // Raw HTML blocks: their text is kept (see `html`).
            _ => String::new(),
        };
        self.out.push_str(&s);
    }

    fn end(&mut self, tag: TagEnd) {
        let s = match tag {
            TagEnd::Paragraph => "\n\n",
            TagEnd::Heading(_) => "]\n",
            TagEnd::BlockQuote(_) => "]\n",
            TagEnd::List(_) => ")\n",
            TagEnd::Item => "],\n",
            TagEnd::Table => ")\n",
            TagEnd::TableHead => "),\n",
            TagEnd::TableCell => "], ",
            TagEnd::TableRow => "\n",
            TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Superscript
            | TagEnd::Subscript
            | TagEnd::Link => "]",
            _ => "",
        };
        self.out.push_str(s);
    }

    /// Closes `<mark>`s left open in the element being closed.
    fn close_marks(&mut self) {
        let n = self.opens.pop().unwrap_or(0);
        for _ in 0..n {
            self.out.push(']');
        }
        if self.opens.is_empty() {
            self.opens.push(0);
        }
    }

    fn close_all(&mut self) {
        while self.opens.len() > 1 {
            self.close_marks();
        }
        self.close_marks();
    }

    /// `<mark>` and `<br>` mean something in a PDF; other tags are left out
    /// and the text between them kept.
    fn html(&mut self, h: &str) {
        let mut rest = h;
        while !rest.is_empty() {
            match rest.find('<') {
                Some(0) => {
                    let end = rest.find('>').map_or(rest.len(), |e| e + 1);
                    let tag = rest[1..end.saturating_sub(1)].trim().to_ascii_lowercase();
                    let name: String = tag
                        .trim_start_matches('/')
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric())
                        .collect();
                    match (tag.starts_with('/'), name.as_str()) {
                        (false, "mark") => {
                            *self.opens.last_mut().expect("never empty") += 1;
                            self.out.push_str("#highlight(fill: rgb(\"#fff3a3\"))[");
                        }
                        (true, "mark") => {
                            let open = self.opens.last_mut().expect("never empty");
                            if *open > 0 {
                                *open -= 1;
                                self.out.push(']');
                            }
                        }
                        (false, "br") => self.out.push_str("#linebreak()"),
                        _ => {}
                    }
                    rest = &rest[end..];
                }
                found => {
                    let end = found.unwrap_or(rest.len());
                    let text = &rest[..end];
                    if !text.trim().is_empty() {
                        self.out.push_str(&format!("#{}", string(text)));
                    }
                    rest = &rest[end..];
                }
            }
        }
    }

    /// Adds a file for Typst and returns its path.
    fn add_file(&mut self, ext: &str, bytes: Vec<u8>) -> String {
        let path = format!("/f/{}.{ext}", self.files.len());
        self.files.push((path.clone(), bytes));
        path
    }

    fn image(&mut self, dest: &str, alt: &str) {
        let Url::File(path) = url(dest) else {
            match url(dest) {
                Url::External(u) => {
                    self.out
                        .push_str(&format!("#link({})[#{}]", string(u), string(alt)))
                }
                _ => self.out.push_str(&format!("#{}", string(alt))),
            }
            return;
        };
        let Some((ext, bytes, width)) = (self.note.load)(&path).and_then(|b| picture(&path, b))
        else {
            self.out.push_str(&format!("#internal({})", string(alt)));
            return;
        };
        let file = self.add_file(ext, bytes);
        // Images keep their CSS size, narrowed to the column.
        let width = match width {
            Some(px) => format!("{:.1}pt", px * PT_PER_PX),
            None => "none".into(),
        };
        self.out.push_str(&format!(
            "#box(picture({}, {width}, {}))",
            string(&file),
            string(alt)
        ));
    }

    fn code_block(&mut self, lang: &str, code: &str) {
        if lang == "rn-media" {
            self.out
                .push_str(&format!("#media({})\n", string(&media_label(code))));
            return;
        }
        if let Some(Ok((svg, w, _))) = drawing(lang, code) {
            let file = self.add_file("svg", svg.into_bytes());
            self.out.push_str(&format!(
                "#align(center, picture({}, {:.1}pt, {}))\n",
                string(&file),
                w * PT_PER_PX,
                string(lang)
            ));
            return;
        }
        let code = code.strip_suffix('\n').unwrap_or(code);
        let lang = if lang.is_empty() {
            "none".to_string()
        } else {
            string(lang)
        };
        self.out.push_str(&format!(
            "#raw(block: true, lang: {lang}, {})\n",
            string(code)
        ));
    }

    fn math(&mut self, tex: &str, display: bool) {
        let Ok(r) = math::render(tex, display, SIZE, INK) else {
            let d = if display { "$$" } else { "$" };
            self.out
                .push_str(&format!("#raw({})", string(&format!("{d}{tex}{d}"))));
            return;
        };
        let file = self.add_file("svg", r.svg.into_bytes());
        // `math::render` measures in points when given a size in points.
        if display {
            self.out.push_str(&format!(
                "#block(width: 100%, align(center, image({}, height: {:.2}pt)))",
                string(&file),
                r.height
            ));
        } else {
            self.out.push_str(&format!(
                "#box(baseline: {:.2}pt, image({}, height: {:.2}pt))",
                r.height - r.baseline,
                string(&file),
                r.height
            ));
        }
    }
}

/// An image file Typst can read: (extension, bytes, width in CSS pixels).
/// Formats Typst does not read become PNG.
fn picture(path: &str, bytes: Vec<u8>) -> Option<(&'static str, Vec<u8>, Option<f32>)> {
    let ext = extension(path);
    let size = || {
        image::ImageReader::new(std::io::Cursor::new(&bytes))
            .with_guessed_format()
            .ok()
            .and_then(|r| r.into_dimensions().ok())
            .map(|(w, _)| w as f32)
    };
    match ext.as_str() {
        "svg" => Some(("svg", bytes, None)),
        "png" | "jpg" | "jpeg" | "gif" | "webp" => {
            let w = size();
            let ext = match ext.as_str() {
                "png" => "png",
                "gif" => "gif",
                "webp" => "webp",
                _ => "jpg",
            };
            Some((ext, bytes, w))
        }
        _ => {
            let img = image::ImageReader::new(std::io::Cursor::new(&bytes))
                .with_guessed_format()
                .ok()?
                .decode()
                .ok()?;
            let mut png = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .ok()?;
            Some(("png", png, Some(img.width() as f32)))
        }
    }
}

/// `s` as a Typst string literal.
fn string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note<'a>(md: &'a str, load: &'a (dyn Fn(&str) -> Option<Vec<u8>> + Sync)) -> Note<'a> {
        Note {
            title: Some("Title"),
            properties: &[],
            markdown: md,
            load,
        }
    }

    #[test]
    fn markdown_becomes_a_pdf() {
        let mut png = Vec::new();
        image::RgbImage::from_pixel(1200, 40, image::Rgb([200, 80, 40]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let load = move |p: &str| (p == "a.png").then(|| png.clone());
        let md = "# Head\n\nSome *em* **strong** ~~gone~~ `code` [web](https://a.b) \
                  [Other](<rn:file/Other.md>) [\\#tag](rn:tag/tag) <mark>lit\n\n\
                  - one\n- [x] two\n  1. nested\n\n> quote\n\n> [!warning]\n> **Careful**\n>\n> body\n\n\
                  | a | b |\n|:-:|--:|\n| 1 | 2 |\n\n$x^2$ and $$\\frac{a}{b}$$\n\n\
                  ```rust\nfn main() {}\n```\n\n```mermaid\ngraph TD\nA-->B\n```\n\n\
                  ![a.png](<rn:file/a.png>) ![gone](<rn:file/b.png>)\n\nFoot[^1]\n\n[^1]: The note.\n\n---\n\n\
                  <div>raw <b>html</b></div>\n";
        let bytes = pdf(&note(md, &load), Paper::A4).unwrap();
        assert!(bytes.starts_with(b"%PDF"), "not a PDF");
        assert!(bytes.len() > 2000);
    }

    #[test]
    fn note_text_cannot_run_typst_code() {
        let load = |_: &str| None;
        for md in [
            "#panic(\"x\")",
            "\"); #panic(\"x",
            "]] ) #panic() [[",
            "`#panic()`",
            "```\n\"\\\n```",
            "[x](<https://a\"#panic()>)",
            "<mark>open\n\n</mark></mark>",
        ] {
            pdf(&note(md, &load), Paper::Letter).unwrap_or_else(|e| panic!("{md}: {e}"));
        }
    }
}
