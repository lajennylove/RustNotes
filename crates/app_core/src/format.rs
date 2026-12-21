//! Markdown formatting for the editor toolbar: each action turns the text
//! and a selection into one replacement ([`Edit`]) and the selection to show
//! afterwards. Actions toggle: applying one to text that already has it
//! removes it. Only the touched bytes change, in the note's line endings.

use std::ops::Range;

/// Replace `range` with `text`, then select `select` (offsets in the new text).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub range: Range<usize>,
    pub text: String,
    pub select: Range<usize>,
}

/// Formats inside a line, wrapped around the selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inline {
    Bold,
    Italic,
    Strike,
    Highlight,
    Code,
}

impl Inline {
    fn marker(self) -> &'static str {
        match self {
            Inline::Bold => "**",
            Inline::Italic => "*",
            Inline::Strike => "~~",
            Inline::Highlight => "==",
            Inline::Code => "`",
        }
    }
}

/// Formats of whole lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    /// `#` to `######`.
    Heading(u8),
    Bullet,
    Numbered,
    Task,
    Quote,
}

/// Wraps the selection in `kind`'s markers, or removes them when they are
/// already there (just outside or just inside the selection). Spaces at the
/// selection's ends stay outside the markers, as Markdown needs.
pub fn toggle_inline(text: &str, sel: Range<usize>, kind: Inline) -> Edit {
    let m = kind.marker();
    let (mut start, mut end) = trim(text, sel.clone());
    // No selection inside a word: format the word (unless the caret sits in
    // an empty pair, which the check below removes).
    if start == end && !wrapped(text, start, end, kind) {
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let before = text[..start].chars().next_back().is_some_and(word);
        let after = text[start..].chars().next().is_some_and(word);
        if before && after {
            start = text[..start].rfind(|c| !word(c)).map_or(0, |i| {
                i + text[i..].chars().next().map_or(1, char::len_utf8)
            });
            end = text[end..]
                .find(|c| !word(c))
                .map_or(text.len(), |i| end + i);
            // The caret goes back where it was, inside the new markers.
            let caret = sel.start + m.len();
            return Edit {
                range: start..end,
                text: format!("{m}{}{m}", &text[start..end]),
                select: caret..caret,
            };
        }
    }
    // Markers just outside the selection.
    if wrapped(text, start, end, kind) {
        let (a, b) = (start - m.len(), end + m.len());
        return Edit {
            range: a..b,
            text: text[start..end].to_string(),
            select: a..a + (end - start),
        };
    }
    // Markers just inside it.
    let inner = &text[start..end];
    if inner.len() >= 2 * m.len() && wrapped(inner, m.len(), inner.len() - m.len(), kind) {
        let core = &inner[m.len()..inner.len() - m.len()];
        return Edit {
            range: start..end,
            text: core.to_string(),
            select: start..start + core.len(),
        };
    }
    Edit {
        range: start..end,
        text: format!("{m}{inner}{m}"),
        select: start + m.len()..end + m.len(),
    }
}

/// Whether `text[start..end]` sits between `kind`'s markers. `*` runs are
/// counted so that bold (`**`) is not mistaken for italic and back.
fn wrapped(text: &str, start: usize, end: usize, kind: Inline) -> bool {
    let m = kind.marker();
    if !(text[..start].ends_with(m) && text[end..].starts_with(m)) {
        return false;
    }
    if !matches!(kind, Inline::Bold | Inline::Italic) {
        return true;
    }
    let before = text[..start]
        .bytes()
        .rev()
        .take_while(|&b| b == b'*')
        .count();
    let after = text[end..].bytes().take_while(|&b| b == b'*').count();
    let run = before.min(after);
    match kind {
        Inline::Italic => run == 1 || run >= 3,
        _ => run >= 2,
    }
}

/// The selection without spaces at its ends (an empty one stays put).
fn trim(text: &str, sel: Range<usize>) -> (usize, usize) {
    let s = &text[sel.clone()];
    if s.trim().is_empty() {
        return (sel.start, sel.end);
    }
    let start = sel.start + (s.len() - s.trim_start().len());
    let end = sel.end - (s.len() - s.trim_end().len());
    (start, end)
}

/// `[selection](url)` with `url` selected; a selected URL becomes the
/// target with the label to type. `wiki` makes `[[selection]]` instead
/// (removed again when the selection is already a wikilink).
pub fn link(text: &str, sel: Range<usize>, wiki: bool) -> Edit {
    let (start, end) = trim(text, sel);
    let inner = &text[start..end];
    if wiki {
        if text[..start].ends_with("[[") && text[end..].starts_with("]]") {
            return Edit {
                range: start - 2..end + 2,
                text: inner.to_string(),
                select: start - 2..end - 2,
            };
        }
        return Edit {
            range: start..end,
            text: format!("[[{inner}]]"),
            select: start + 2..end + 2,
        };
    }
    if inner.starts_with("http://") || inner.starts_with("https://") {
        return Edit {
            range: start..end,
            text: format!("[]({inner})"),
            select: start + 1..start + 1,
        };
    }
    let label = inner.len();
    Edit {
        range: start..end,
        text: format!("[{inner}](url)"),
        select: start + label + 3..start + label + 6,
    }
}

/// An external image, `![alt](address)`: a selected URL becomes the address
/// with the alt text to type; other selected text becomes the alt text and
/// the address placeholder is selected, ready to paste over.
pub fn image(text: &str, sel: Range<usize>) -> Edit {
    let (start, end) = trim(text, sel);
    let inner = &text[start..end];
    if inner.starts_with("http://") || inner.starts_with("https://") {
        return Edit {
            range: start..end,
            text: format!("![]({inner})"),
            select: start + 2..start + 2,
        };
    }
    let at = start + 2 + inner.len() + 2;
    Edit {
        range: start..end,
        text: format!("![{inner}](https://)"),
        select: at..at + "https://".len(),
    }
}

/// The byte range of the whole lines the selection touches (a selection
/// that ends at the start of a line does not take that line).
fn line_span(text: &str, sel: &Range<usize>) -> Range<usize> {
    let start = text[..sel.start].rfind('\n').map_or(0, |i| i + 1);
    let mut end_at = sel.end;
    if sel.end > sel.start && sel.end > start && text[..sel.end].ends_with('\n') {
        end_at -= 1;
    }
    let end = text[end_at..].find('\n').map_or(text.len(), |i| end_at + i);
    // Keep a `\r` of CRLF out of the lines.
    let end = if end > start && text[..end].ends_with('\r') {
        end - 1
    } else {
        end
    };
    start..end.max(start)
}

/// The line ending the note uses.
fn newline(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// A line's list marker: (indent, marker length) for `- `, `* `, `+ `,
/// `1. `, `- [ ] ` and `- [x] `.
fn list_marker(line: &str) -> Option<(usize, usize, Block)> {
    let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
    let rest = &line[indent..];
    for bullet in ["- ", "* ", "+ "] {
        if let Some(after) = rest.strip_prefix(bullet) {
            for task in ["[ ] ", "[x] ", "[X] "] {
                if after.starts_with(task) {
                    return Some((indent, bullet.len() + task.len(), Block::Task));
                }
            }
            return Some((indent, bullet.len(), Block::Bullet));
        }
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits > 0 && rest[digits..].starts_with(". ") {
        return Some((indent, digits + 2, Block::Numbered));
    }
    None
}

fn heading_level(line: &str) -> usize {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && line[hashes..].starts_with(' ') {
        hashes
    } else {
        0
    }
}

/// Applies `kind` to every line the selection touches, or takes it off when
/// all of them already have it. Headings and list kinds replace each other.
pub fn toggle_block(text: &str, sel: Range<usize>, kind: Block) -> Edit {
    let span = line_span(text, &sel);
    let nl = newline(text);
    let lines: Vec<&str> = text[span.clone()]
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let content = |l: &str| !l.trim().is_empty();
    let has = |l: &str| match kind {
        Block::Heading(n) => heading_level(l) == n as usize,
        Block::Quote => l.starts_with('>'),
        list => list_marker(l).is_some_and(|(_, _, k)| k == list),
    };
    let remove = lines.iter().all(|l| !content(l) || has(l)) && lines.iter().any(|l| content(l));
    let mut number = 0;
    let out: Vec<String> = lines
        .iter()
        .map(|&line| {
            if !content(line) {
                return match kind {
                    Block::Quote if !remove && lines.len() > 1 => ">".to_string(),
                    Block::Quote if remove && line.starts_with('>') => String::new(),
                    _ => line.to_string(),
                };
            }
            match kind {
                Block::Heading(n) => {
                    let level = heading_level(line);
                    let body = if level > 0 { &line[level + 1..] } else { line };
                    if remove {
                        body.to_string()
                    } else {
                        format!("{} {body}", "#".repeat(n.clamp(1, 6) as usize))
                    }
                }
                Block::Quote => {
                    if remove {
                        let body = &line[1..];
                        body.strip_prefix(' ').unwrap_or(body).to_string()
                    } else {
                        format!("> {line}")
                    }
                }
                list => {
                    let (indent, body) = match list_marker(line) {
                        Some((i, len, _)) => (&line[..i], &line[i + len..]),
                        None => {
                            let i = line.len() - line.trim_start_matches([' ', '\t']).len();
                            (&line[..i], &line[i..])
                        }
                    };
                    if remove {
                        return format!("{indent}{body}");
                    }
                    number += 1;
                    let marker = match list {
                        Block::Numbered => format!("{number}. "),
                        Block::Task => "- [ ] ".to_string(),
                        _ => "- ".to_string(),
                    };
                    format!("{indent}{marker}{body}")
                }
            }
        })
        .collect();
    let new = out.join(nl);
    let select = if sel.is_empty() && lines.len() == 1 {
        // Keep the caret at the end of the line it was on.
        let caret = span.start + new.len();
        caret..caret
    } else {
        span.start..span.start + new.len()
    };
    Edit {
        range: span,
        text: new,
        select,
    }
}

/// Puts the selected lines between ```` ``` ```` fences, or removes the
/// fences when the selection's first and last lines are fences.
pub fn toggle_code_block(text: &str, sel: Range<usize>) -> Edit {
    let span = line_span(text, &sel);
    let nl = newline(text);
    let body = &text[span.clone()];
    let lines: Vec<&str> = body.split(nl).collect();
    let fence = |l: &str| l.trim_start().starts_with("```");
    if lines.len() >= 2 && fence(lines[0]) && fence(lines[lines.len() - 1]) {
        let inner = lines[1..lines.len() - 1].join(nl);
        return Edit {
            range: span.clone(),
            select: span.start..span.start + inner.len(),
            text: inner,
        };
    }
    let new = format!("```{nl}{body}{nl}```");
    let first = span.start + 3 + nl.len();
    Edit {
        range: span,
        select: first..first + body.len(),
        text: new,
    }
}

/// Applies an edit to a string (for tests and previews).
pub fn apply(text: &str, edit: &Edit) -> String {
    let mut out = String::with_capacity(text.len() + edit.text.len());
    out.push_str(&text[..edit.range.start]);
    out.push_str(&edit.text);
    out.push_str(&text[edit.range.end..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `f` on `text` where `[` and `]` mark the selection, and returns
    /// the result with the new selection marked the same way.
    fn run(text: &str, f: impl Fn(&str, Range<usize>) -> Edit) -> String {
        let start = text.find('[').unwrap();
        let end = text.find(']').unwrap() - 1;
        let plain = text.replacen('[', "", 1).replacen(']', "", 1);
        let edit = f(&plain, start..end);
        let mut out = apply(&plain, &edit);
        out.insert(edit.select.end, ']');
        out.insert(edit.select.start, '[');
        out
    }

    #[test]
    fn inline_formats_wrap_and_unwrap() {
        let bold = |t: &str, s| toggle_inline(t, s, Inline::Bold);
        assert_eq!(run("a [word] b", bold), "a **[word]** b");
        assert_eq!(run("a **[word]** b", bold), "a [word] b");
        assert_eq!(run("a [**word**] b", bold), "a [word] b");
        // Spaces stay outside the markers.
        assert_eq!(run("a[ word ]b", bold), "a **[word]** b");
        // Nothing selected: a pair to type into, or the word under the caret.
        assert_eq!(run("a []b", bold), "a **[]**b");
        assert_eq!(run("a w[]ord b", bold), "a **w[]ord** b");
        assert_eq!(run("a **[]** b", bold), "a [] b");
        assert_eq!(run("é w[]ö", bold), "é **w[]ö**");
        let italic = |t: &str, s| toggle_inline(t, s, Inline::Italic);
        // Italic inside bold is added, not mistaken for removal.
        assert_eq!(run("**[word]**", italic), "***[word]***");
        assert_eq!(run("***[word]***", italic), "**[word]**");
        assert_eq!(run("***[word]***", bold), "*[word]*");
        assert_eq!(run("*[word]*", bold), "***[word]***");
        let mark = |t: &str, s| toggle_inline(t, s, Inline::Highlight);
        assert_eq!(run("[hi]", mark), "==[hi]==");
        let code = |t: &str, s| toggle_inline(t, s, Inline::Code);
        assert_eq!(run("`[x]`", code), "[x]");
    }

    #[test]
    fn links() {
        assert_eq!(
            run("see [docs] now", |t, s| link(t, s, false)),
            "see [docs]([url]) now"
        );
        assert_eq!(
            run("[https://x.io]", |t, s| link(t, s, false)),
            "[[]](https://x.io)"
        );
        let wiki = |t: &str, s| link(t, s, true);
        let once = run("see [Home] now", wiki);
        assert_eq!(once, "see [[[Home]]] now");
    }

    #[test]
    fn images() {
        assert_eq!(run("[logo]", image), "![logo]([https://])");
        assert_eq!(run("a []b", image), "a ![]([https://])b");
        assert_eq!(
            run("[https://x.io/a.png]", image),
            "![[]](https://x.io/a.png)"
        );
    }

    #[test]
    fn wikilinks_toggle_off() {
        let text = "see [[Home]] now";
        let edit = link(text, 6..10, true);
        assert_eq!(apply(text, &edit), "see Home now");
        assert_eq!(edit.select, 4..8);
    }

    #[test]
    fn headings_replace_each_other_and_toggle() {
        let h2 = |t: &str, s| toggle_block(t, s, Block::Heading(2));
        assert_eq!(run("x\nTi[t]le\ny", h2), "x\n[## Title]\ny");
        assert_eq!(run("# Ti[t]le", h2), "[## Title]");
        assert_eq!(run("## Ti[t]le", h2), "[Title]");
    }

    #[test]
    fn lists_cover_every_selected_line() {
        let text = "[one\ntwo\n\nthree]";
        assert_eq!(
            run(text, |t, s| toggle_block(t, s, Block::Bullet)),
            "[- one\n- two\n\n- three]"
        );
        assert_eq!(
            run("[- one\n- two]", |t, s| toggle_block(t, s, Block::Bullet)),
            "[one\ntwo]"
        );
        assert_eq!(
            run("[- one\n  - two]", |t, s| toggle_block(
                t,
                s,
                Block::Numbered
            )),
            "[1. one\n  2. two]"
        );
        let text = "- [x] done\nnew";
        let edit = toggle_block(text, 0..text.len(), Block::Task);
        assert_eq!(apply(text, &edit), "- [ ] done\n- [ ] new");
        let text = "- [ ] a\n- [x] b";
        let edit = toggle_block(text, 0..text.len(), Block::Task);
        assert_eq!(apply(text, &edit), "a\nb");
    }

    #[test]
    fn quotes_and_line_endings() {
        let quote = |t: &str, s| toggle_block(t, s, Block::Quote);
        assert_eq!(run("[a\r\n\r\nb]\r\nc", quote), "[> a\r\n>\r\n> b]\r\nc");
        assert_eq!(run("[> a\r\n>\r\n> b]", quote), "[a\r\n\r\nb]");
        // A selection ending at the start of a line leaves that line alone.
        let text = "one\ntwo\n";
        let edit = toggle_block(text, 0..4, Block::Quote);
        assert_eq!(apply(text, &edit), "> one\ntwo\n");
    }

    #[test]
    fn code_blocks() {
        let code = |t: &str, s| toggle_code_block(t, s);
        assert_eq!(run("x\n[let a]\ny", code), "x\n```\n[let a]\n```\ny");
        assert_eq!(run("[```\nlet a\n```]", code), "[let a]");
        assert_eq!(run("[a]\r\nb", code), "```\r\n[a]\r\n```\r\nb");
    }
}
