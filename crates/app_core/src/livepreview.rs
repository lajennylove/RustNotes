//! Live Preview (Obsidian's default editing mode): the source stays in the
//! editor, but on lines the cursor is not on, Markdown syntax is replaced by
//! what it means. This finds those replacements; the editor shows them as
//! inline tokens and drops them on the lines being edited, so the raw
//! markup comes back where the user types.
//!
//! Only markup characters are replaced: the words stay text, styled as
//! before (links, bold through the Markdown highlighter), so they wrap,
//! select and copy like the rest. Fenced code, front matter and `%%`
//! comments are left as they are.

use crate::styling::{self, Style};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Conceal {
    /// Markup shown as nothing: `[[`, `]]`, `**`, `# `, a link's URL.
    Hide,
    /// A list marker (`- `, `* `, `+ `) shown as a bullet.
    Bullet,
    /// A task box (`[ ]`, `[x]`) shown as a checkbox.
    Task { checked: bool },
    /// A quote marker (`> `) shown as a bar.
    Quote,
}

/// The replacements for `text`, sorted, not overlapping, never across a line
/// break.
pub fn conceals(text: &str) -> Vec<(Range<usize>, Conceal)> {
    let skip = skipped_blocks(text);
    let skipped = |r: &Range<usize>| skip.iter().any(|s| s.start < r.end && r.start < s.end);
    let (mut out, code_spans, _) = scan_lines(text, &skip);
    for (r, style) in styling::spans(text, &|_| true) {
        if style == Style::Markup && !skipped(&r) && !text[r.clone()].contains('\n') {
            out.push((r, Conceal::Hide));
        }
    }
    let in_code = |r: &Range<usize>| {
        code_spans
            .iter()
            .any(|c| c.start < r.end && r.start < c.end)
    };
    out.retain(|(r, c)| {
        r.start < r.end && (*c != Conceal::Hide || !in_code(r) || is_tick(text, r))
    });
    out.sort_by_key(|(r, _)| (r.start, r.end));
    let mut kept: Vec<(Range<usize>, Conceal)> = Vec::with_capacity(out.len());
    for (r, c) in out {
        if kept.last().is_some_and(|(last, _)| r.start < last.end) {
            continue;
        }
        kept.push((r, c));
    }
    kept
}

/// The text between paired `~~` markers, for a strikethrough; same rules as
/// [`conceals`] (not in code, front matter or comments).
pub fn struck(text: &str) -> Vec<Range<usize>> {
    scan_lines(text, &skipped_blocks(text)).2
}

/// Line by line, outside `skip`: block markers, code spans and emphasis.
/// Returns the replacements, the code spans and the struck ranges.
#[allow(clippy::type_complexity)]
fn scan_lines(
    text: &str,
    skip: &[Range<usize>],
) -> (
    Vec<(Range<usize>, Conceal)>,
    Vec<Range<usize>>,
    Vec<Range<usize>>,
) {
    let mut out = Vec::new();
    let mut code_spans = Vec::new();
    let mut struck = Vec::new();
    for (line_start, line) in lines(text) {
        let range = line_start..line_start + line.len();
        if skip
            .iter()
            .any(|s| s.start < range.end && range.start < s.end)
        {
            continue;
        }
        let body = block_markers(line, line_start, &mut out);
        let spans = inline_code(line, line_start, body, &mut out);
        for (open, close, c) in emphasis(line, line_start, body, &spans) {
            if c == b'~' {
                struck.push(open.end..close.start);
            }
            out.push((open, Conceal::Hide));
            out.push((close, Conceal::Hide));
        }
        code_spans.extend(spans);
    }
    (out, code_spans, struck)
}

fn is_tick(text: &str, r: &Range<usize>) -> bool {
    text[r.clone()].bytes().all(|b| b == b'`')
}

/// Lines with their start offsets, without line endings.
fn lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    text.split_inclusive('\n').map(move |l| {
        let start = at;
        at += l.len();
        (start, l.trim_end_matches(['\n', '\r']))
    })
}

/// Front matter, fenced code blocks and `%%` comment blocks.
fn skipped_blocks(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut fence: Option<(usize, char, usize)> = None;
    let mut front: Option<usize> = None;
    for (i, (start, line)) in lines(text).enumerate() {
        let end = start + line.len();
        if i == 0 && line == "---" {
            front = Some(start);
            continue;
        }
        if let Some(s) = front {
            if line == "---" || line == "..." {
                out.push(s..end);
                front = None;
            }
            continue;
        }
        let trimmed = line.trim_start_matches([' ', '>']);
        let indent = line.len() - trimmed.len();
        let ticks = |c: char| trimmed.chars().take_while(|&x| x == c).count();
        match fence {
            None => {
                for c in ['`', '~'] {
                    let n = ticks(c);
                    if n >= 3 && indent <= 3 + line[..indent].matches('>').count() * 2 {
                        fence = Some((start, c, n));
                        break;
                    }
                }
            }
            Some((s, c, n)) => {
                if ticks(c) >= n && trimmed[ticks(c)..].trim().is_empty() {
                    out.push(s..end);
                    fence = None;
                }
            }
        }
    }
    if let Some((s, ..)) = fence {
        out.push(s..text.len());
    }
    // Unclosed front matter is just text.
    // `%%` comments may span lines.
    out.extend(
        ofm::parse(text)
            .comments
            .into_iter()
            .filter(|c| text[c.clone()].contains('\n')),
    );
    out
}

/// Quote, heading and list markers at the start of a line. Returns where the
/// line's text starts after them.
fn block_markers(line: &str, at: usize, out: &mut Vec<(Range<usize>, Conceal)>) -> usize {
    let bytes = line.as_bytes();
    let mut i = 0;
    // `> ` quote markers, possibly nested. Callout headers stay as written.
    loop {
        let spaces = bytes[i..].iter().take_while(|&&b| b == b' ').count();
        if spaces <= 3 && bytes.get(i + spaces) == Some(&b'>') {
            let mut end = i + spaces + 1;
            if bytes.get(end) == Some(&b' ') {
                end += 1;
            }
            if line[end..].trim_start().starts_with("[!") {
                return line.len();
            }
            out.push((at + i..at + end, Conceal::Quote));
            i = end;
        } else {
            break;
        }
    }
    let rest = &line[i..];
    // ATX headings: `# ` .. `###### `.
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) && rest.as_bytes().get(hashes) == Some(&b' ') {
        out.push((at + i..at + i + hashes + 1, Conceal::Hide));
        return i + hashes + 1;
    }
    // Bullets and tasks.
    let indent = rest
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let marker = rest.as_bytes().get(indent).copied();
    if matches!(marker, Some(b'-' | b'*' | b'+')) && rest.as_bytes().get(indent + 1) == Some(&b' ')
    {
        let m = at + i + indent;
        let after = &rest[indent + 2..];
        let task = after.as_bytes();
        if task.len() >= 3
            && task[0] == b'['
            && task[2] == b']'
            && task.get(3).is_none_or(|&b| b == b' ')
        {
            let checked = task[1] != b' ';
            if task[1].is_ascii() {
                out.push((m..m + 2, Conceal::Hide));
                out.push((m + 2..m + 5, Conceal::Task { checked }));
                return i + indent + 5;
            }
        }
        out.push((m..m + 2, Conceal::Bullet));
        return i + indent + 2;
    }
    i
}

/// Backtick code spans from `from` on: the backticks are hidden. Returns the
/// spans (whole, with backticks) so nothing inside them is touched.
fn inline_code(
    line: &str,
    at: usize,
    from: usize,
    out: &mut Vec<(Range<usize>, Conceal)>,
) -> Vec<Range<usize>> {
    let b = line.as_bytes();
    let mut spans = Vec::new();
    let mut i = from;
    while i < b.len() {
        if b[i] != b'`' {
            i += 1;
            continue;
        }
        let n = b[i..].iter().take_while(|&&c| c == b'`').count();
        let close = (i + n..b.len()).find(|&j| {
            b[j] == b'`'
                && b[j..].iter().take_while(|&&c| c == b'`').count() == n
                && (j == 0 || b[j - 1] != b'`')
        });
        match close {
            // An inline query (`= expr`) stays visible: it is not code.
            Some(j) if j > i + n && !line[i + n..j].starts_with('=') => {
                out.push((at + i..at + i + n, Conceal::Hide));
                out.push((at + j..at + j + n, Conceal::Hide));
                spans.push(at + i..at + j + n);
                i = j + n;
            }
            _ => i += n,
        }
    }
    spans
}

/// `**bold**`, `*italic*`, `__bold__`, `_italic_`, `~~strike~~`: marker
/// pairs on the line, as (opening, closing, marker character).
fn emphasis(
    line: &str,
    at: usize,
    from: usize,
    code: &[Range<usize>],
) -> Vec<(Range<usize>, Range<usize>, u8)> {
    let mut pairs = Vec::new();
    let b = line.as_bytes();
    let in_code = |i: usize| code.iter().any(|c| c.start <= at + i && at + i < c.end);
    // Delimiter runs: (start, char, length).
    let mut runs: Vec<(usize, u8, usize)> = Vec::new();
    let mut i = from;
    while i < b.len() {
        let c = b[i];
        if matches!(c, b'*' | b'_' | b'~') && !in_code(i) && (i == 0 || b[i - 1] != b'\\') {
            let n = b[i..].iter().take_while(|&&x| x == c).count();
            runs.push((i, c, n));
            i += n;
        } else {
            i += 1;
        }
    }
    let ws = |j: Option<&u8>| j.is_none_or(|c| c.is_ascii_whitespace());
    let word = |j: Option<&u8>| j.is_some_and(|c| c.is_ascii_alphanumeric());
    let mut used = vec![false; runs.len()];
    for a in 0..runs.len() {
        let (s, c, n) = runs[a];
        if used[a] || (c == b'~' && n != 2) || n > 3 {
            continue;
        }
        // An opener is followed by text; `_` not inside a word.
        if ws(b.get(s + n)) || (c == b'_' && s > 0 && word(b.get(s - 1))) {
            continue;
        }
        let close = (a + 1..runs.len()).find(|&z| {
            let (e, c2, n2) = runs[z];
            !used[z]
                && c2 == c
                && n2 == n
                && !ws(e.checked_sub(1).and_then(|p| b.get(p)))
                && !(c == b'_' && word(b.get(e + n2)))
        });
        if let Some(z) = close {
            let e = runs[z].0;
            pairs.push((at + s..at + s + n, at + e..at + e + n, c));
            used[a] = true;
            used[z] = true;
            for u in used.iter_mut().take(z).skip(a + 1) {
                *u = true;
            }
        }
    }
    pairs
}

/// The byte range of the lines that `selection` touches, from the start of
/// its first line to the end of its last (line break excluded).
pub fn touched_lines(text: &str, selection: Range<usize>) -> Range<usize> {
    let start = selection.start.min(text.len());
    let end = selection.end.min(text.len()).max(start);
    let from = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let to = text[end..].find('\n').map_or(text.len(), |i| end + i);
    from..to
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(text: &str) -> Vec<(&str, Conceal)> {
        conceals(text)
            .into_iter()
            .map(|(r, c)| (&text[r], c))
            .collect()
    }

    #[test]
    fn hides_markup_and_draws_lists() {
        use Conceal::*;
        assert_eq!(
            show("# Title\nSee [[Note|this]] and **bold** _it_ ~~x~~ `a*b*`.\n"),
            [
                ("# ", Hide),
                ("[[", Hide),
                ("Note|", Hide),
                ("]]", Hide),
                ("**", Hide),
                ("**", Hide),
                ("_", Hide),
                ("_", Hide),
                ("~~", Hide),
                ("~~", Hide),
                ("`", Hide),
                ("`", Hide),
            ]
        );
        assert_eq!(
            show("- one\n  * [ ] todo\n- [x] done\n> quote ==hi==\n"),
            [
                ("- ", Bullet),
                ("* ", Hide),
                ("[ ]", Task { checked: false }),
                ("- ", Hide),
                ("[x]", Task { checked: true }),
                ("> ", Quote),
                ("==", Hide),
                ("==", Hide),
            ]
        );
    }

    #[test]
    fn leaves_code_front_matter_and_odd_markers_alone() {
        let text = "---\ntags: [a]\n---\n```\n# not **a** heading\n```\nsnake_case_name 2 * 3 * 4 **open\n> [!note] Title\n`= this.x`\n";
        assert!(show(text).is_empty(), "{:?}", show(text));
    }

    #[test]
    fn struck_text_between_tildes() {
        let t = "a ~~gone~~ b ~~x~ `~~c~~`\n```\n~~no~~\n```\n";
        let got: Vec<&str> = struck(t).into_iter().map(|r| &t[r]).collect();
        assert_eq!(got, ["gone"]);
    }

    #[test]
    fn touched_lines_cover_the_selection() {
        let t = "ab\ncd\nef";
        assert_eq!(&t[touched_lines(t, 4..4)], "cd");
        assert_eq!(&t[touched_lines(t, 1..7)], "ab\ncd\nef");
        assert_eq!(touched_lines(t, 3..3), 3..5);
    }
}
