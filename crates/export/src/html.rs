//! A note as one self-contained HTML file: images are data URIs, math and
//! drawings SVG images, styles in the page.

use crate::prepare::{Mark, matching_end, plain_text, prepare};
use crate::{INK, Note, Url, callout_color, drawing, extension, media_label, shown_title, url};
use base64::Engine;
use pulldown_cmark::{CodeBlockKind, CowStr, Event, Tag, TagEnd};
use pulldown_cmark_escape::{escape_href, escape_html};

/// The note as an HTML document.
pub fn html(note: &Note) -> String {
    let p = prepare(note.markdown);
    let events = &p.events;
    let mut out: Vec<Event> = Vec::with_capacity(events.len());
    // For each open link: the HTML that closes it, or `None` to keep its end.
    let mut links: Vec<Option<&'static str>> = Vec::new();
    let mut i = 0;
    while i < events.len() {
        let event = &events[i];
        match (&p.marks[i], event) {
            (Mark::Skip, _) => {}
            (Mark::CalloutStart(kind), _) => out.push(Event::Html(
                format!(
                    "<div class=\"callout\" style=\"--callout: #{:06x}\">\n",
                    callout_color(kind)
                )
                .into(),
            )),
            (Mark::CalloutEnd, _) => out.push(Event::Html("</div>\n".into())),
            (_, Event::Start(Tag::Link { dest_url, .. })) => match url(dest_url) {
                Url::External(_) => {
                    links.push(None);
                    out.push(event.clone());
                }
                Url::Copy => links.push(Some("")),
                Url::Tag => {
                    links.push(Some("</span>"));
                    out.push(Event::InlineHtml("<span class=\"tag\">".into()));
                }
                Url::Missing => {
                    links.push(Some("</span>"));
                    out.push(Event::InlineHtml("<span class=\"link missing\">".into()));
                }
                Url::File(_) => {
                    links.push(Some("</span>"));
                    out.push(Event::InlineHtml("<span class=\"link\">".into()));
                }
            },
            (_, Event::End(TagEnd::Link)) => match links.pop().flatten() {
                None => out.push(event.clone()),
                Some(close) if !close.is_empty() => out.push(Event::InlineHtml(close.into())),
                Some(_) => {}
            },
            (_, Event::Start(Tag::Image { dest_url, .. })) => {
                let end = matching_end(events, i).unwrap_or(i);
                let alt = plain_text(&events[i + 1..end]);
                out.push(Event::InlineHtml(image(note, dest_url, &alt).into()));
                i = end;
            }
            (_, Event::Start(Tag::CodeBlock(kind))) => {
                let end = matching_end(events, i).unwrap_or(i);
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or(""),
                    CodeBlockKind::Indented => "",
                };
                let code = plain_text(&events[i + 1..end]);
                if lang == "rn-media" {
                    out.push(Event::Html(
                        format!("<p class=\"media\">{}</p>\n", text(&media_label(&code))).into(),
                    ));
                } else if let Some(Ok((svg, w, _))) = drawing(lang, &code) {
                    out.push(Event::Html(
                        format!(
                            "<p class=\"drawing\"><img alt=\"{lang}\" style=\"width: {w:.0}px\" src=\"{}\"></p>\n",
                            data_uri("svg", svg.as_bytes())
                        )
                        .into(),
                    ));
                } else {
                    out.extend(events[i..=end].iter().cloned());
                }
                i = end;
            }
            (_, Event::InlineMath(tex)) => out.push(Event::InlineHtml(math(tex, false).into())),
            (_, Event::DisplayMath(tex)) => out.push(Event::InlineHtml(math(tex, true).into())),
            _ => out.push(event.clone()),
        }
        i += 1;
    }

    let mut body = String::with_capacity(note.markdown.len() * 2);
    if let Some(title) = shown_title(note, &p.events) {
        body.push_str(&format!("<h1 class=\"title\">{}</h1>\n", text(title)));
    }
    if !note.properties.is_empty() {
        body.push_str("<table class=\"properties\">\n");
        for (k, v) in note.properties {
            body.push_str(&format!(
                "<tr><th>{}</th><td>{}</td></tr>\n",
                text(k),
                text(v)
            ));
        }
        body.push_str("</table>\n");
    }
    pulldown_cmark::html::push_html(&mut body, out.into_iter());
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <meta name=\"generator\" content=\"RustNotes\">\n\
         <title>{}</title>\n<style>\n{STYLE}</style>\n</head>\n<body>\n<main>\n{body}</main>\n</body>\n</html>\n",
        text(note.title.unwrap_or("Note")),
    )
}

/// HTML-escaped text.
fn text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let _ = escape_html(&mut out, s);
    out
}

fn attr(s: &str) -> String {
    text(s).replace('"', "&quot;")
}

fn mime(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "avif" => "image/avif",
        _ => "application/octet-stream",
    }
}

fn data_uri(ext: &str, bytes: &[u8]) -> String {
    format!(
        "data:{};base64,{}",
        mime(ext),
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

fn image(note: &Note, dest: &CowStr, alt: &str) -> String {
    match url(dest) {
        Url::File(path) => match (note.load)(&path) {
            Some(bytes) => format!(
                "<img alt=\"{}\" src=\"{}\">",
                attr(alt),
                data_uri(&extension(&path), &bytes)
            ),
            None => format!("<span class=\"link missing\">{}</span>", text(alt)),
        },
        Url::External(u) => {
            let mut href = String::new();
            let _ = escape_href(&mut href, u);
            format!("<img alt=\"{}\" src=\"{href}\">", attr(alt))
        }
        _ => text(alt),
    }
}

/// A formula as an SVG image lined up with the text, or its source.
fn math(tex: &str, display: bool) -> String {
    match math::render(tex, display, 16.0, INK) {
        Ok(r) => {
            let img = format!(
                "<img class=\"math\" alt=\"{}\" style=\"width: {:.2}px; height: {:.2}px; vertical-align: -{:.2}px\" src=\"{}\">",
                attr(tex),
                r.width,
                r.height,
                r.height - r.baseline,
                data_uri("svg", r.svg.as_bytes())
            );
            if display {
                format!("<span class=\"math-block\">{img}</span>")
            } else {
                img
            }
        }
        Err(_) => {
            let d = if display { "$$" } else { "$" };
            format!("<code>{}</code>", text(&format!("{d}{tex}{d}")))
        }
    }
}

const STYLE: &str = r#"
:root { color-scheme: light; --accent: #8a5cf5; }
body { margin: 0; background: #fff; color: #1f2328;
  font: 16px/1.6 -apple-system, BlinkMacSystemFont, "Segoe UI", "Helvetica Neue", Arial, "Noto Sans", sans-serif,
    "Apple Color Emoji", "Segoe UI Emoji"; }
main { max-width: 760px; margin: 0 auto; padding: 40px 24px 80px; }
h1, h2, h3, h4, h5, h6 { line-height: 1.25; margin: 1.4em 0 0.6em; }
h1.title { margin-top: 0; }
a { color: var(--accent); }
.link { color: var(--accent); }
.link.missing { opacity: 0.7; }
.tag { color: var(--accent); background: color-mix(in srgb, var(--accent) 12%, transparent);
  border-radius: 1em; padding: 0 0.5em; font-size: 0.9em; }
code, pre { font-family: ui-monospace, "Cascadia Mono", Consolas, Menlo, monospace; font-size: 0.88em; }
code { background: #f2f3f5; border-radius: 4px; padding: 0.1em 0.3em; }
pre { background: #f6f8fa; border-radius: 6px; padding: 12px 14px; overflow-x: auto; }
pre code { background: none; padding: 0; }
blockquote { margin: 1em 0; padding: 0 1em; border-left: 3px solid #d0d7de; color: #424a53; }
.callout { margin: 1em 0; padding: 10px 14px; border-left: 4px solid var(--callout);
  background: color-mix(in srgb, var(--callout) 9%, transparent); border-radius: 4px; }
.callout > p:first-child strong { color: var(--callout); }
.callout > :first-child { margin-top: 0; }
.callout > :last-child { margin-bottom: 0; }
mark { background: #fff3a3; color: inherit; padding: 0 0.1em; }
table { border-collapse: collapse; margin: 1em 0; }
th, td { border: 1px solid #d0d7de; padding: 6px 12px; }
th { background: #f6f8fa; }
table.properties { font-size: 0.9em; }
table.properties th { text-align: left; font-weight: 600; color: #57606a; }
img { max-width: 100%; }
img.math { max-width: none; }
.math-block { display: block; text-align: center; margin: 0.8em 0; overflow-x: auto; }
.drawing { text-align: center; }
.media { padding: 8px 12px; border: 1px solid #d0d7de; border-radius: 6px; color: #57606a; }
li:has(> input[type=checkbox]) { list-style: none; margin-left: -1.3em; }
hr { border: none; border-top: 1px solid #d0d7de; margin: 2em 0; }
@media print { main { max-width: none; padding: 0; } pre { white-space: pre-wrap; } }
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_becomes_one_html_file() {
        let load = |p: &str| (p == "img/a.png").then(|| vec![1u8, 2, 3]);
        let md = "Hi [Other](<rn:file/Other.md>) [\\#todo](rn:tag/todo) [`x`](rn:copy/x) \
                  [web](https://a.b) <mark>lit</mark>\n\n![a.png](<rn:file/img/a.png>)\n\n\
                  > [!tip]\n> **Tip**\n>\n> body\n\n$x^2$\n\n- [x] done\n\n| a | b |\n|---|---|\n| 1 | 2 |\n";
        let props = [("tags".to_string(), "a, b".to_string())];
        let out = html(&Note {
            title: Some("My <Note>"),
            properties: &props,
            markdown: md,
            load: &load,
        });
        assert!(out.contains("<title>My &lt;Note&gt;</title>"), "{out}");
        assert!(out.contains("<span class=\"link\">Other</span>"), "{out}");
        assert!(out.contains("<span class=\"tag\">#todo</span>"), "{out}");
        assert!(
            out.contains("<code>x</code>") && !out.contains("rn:"),
            "{out}"
        );
        assert!(out.contains("<a href=\"https://a.b\">web</a>"), "{out}");
        assert!(out.contains("<mark>lit</mark>"), "{out}");
        assert!(out.contains("src=\"data:image/png;base64,AQID\""), "{out}");
        assert!(
            out.contains("class=\"callout\" style=\"--callout: #00b8d4\""),
            "{out}"
        );
        assert!(!out.contains("[!tip]"), "{out}");
        assert!(out.contains("class=\"math\""), "{out}");
        assert!(out.contains("checkbox"), "{out}");
        assert!(out.contains("<th>a</th>"), "{out}");
        assert!(out.contains("<th>tags</th><td>a, b</td>"), "{out}");
    }

    #[test]
    fn a_heading_that_repeats_the_title_is_the_title() {
        let load = |_: &str| None;
        let page = |md| {
            html(&Note {
                title: Some("Plan"),
                properties: &[],
                markdown: md,
                load: &load,
            })
        };
        assert_eq!(page("# Plan\n\nx\n").matches("Plan</h1>").count(), 1);
        assert_eq!(page("# Other\n\nx\n").matches("</h1>").count(), 2);
    }

    #[test]
    fn drawings_and_media_are_built_in() {
        let load = |_: &str| None;
        let md = "```mermaid\ngraph TD\nA-->B\n```\n\n````rn-media\npdf\ndocs/x.pdf\n\n````\n\n```rust\nfn main() {}\n```\n";
        let out = html(&Note {
            title: None,
            properties: &[],
            markdown: md,
            load: &load,
        });
        assert!(out.contains("<img alt=\"mermaid\""), "{out}");
        assert!(out.contains("PDF: x.pdf"), "{out}");
        assert!(out.contains("language-rust"), "{out}");
    }
}
