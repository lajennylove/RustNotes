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
    /// A callout's `> [!kind]` (with its `+`/`-` fold mark), shown as the
    /// kind's icon, and its name when the callout has no title. `kind` is
    /// the styled type ([`crate::reading::callout_kind`]).
    Callout { kind: &'static str, titled: bool },
    /// The `> ` of a callout's other lines, a bar in the kind's colour.
    CalloutBar { kind: &'static str },
}

/// The replacements for `text`, sorted, not overlapping, never across a line
/// break.
pub fn conceals(text: &str) -> Vec<(Range<usize>, Conceal)> {
    let skip = skipped_blocks(text);
    let skipped = |r: &Range<usize>| skip.iter().any(|s| s.start < r.end && r.start < s.end);
    let Scan {
        conceals: mut out,
        code: code_spans,
        ..
    } = scan_lines(text, &skip);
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

/// [`conceals`], each with the span of the element it belongs to: the
/// editor shows an element's markup as written while the cursor is in it or
/// next to it. Emphasis, code spans, links, highlights and comments are
/// elements; a heading's `#` belongs to its line; list, task, quote and
/// callout markers are their own elements.
pub fn elements(text: &str) -> Vec<(Range<usize>, Conceal, Range<usize>)> {
    let skip = skipped_blocks(text);
    let mut spans = scan_lines(text, &skip).elements;
    let doc = ofm::parse(text);
    spans.extend(doc.links.iter().map(|l| l.range.clone()));
    spans.extend(doc.highlights.iter().cloned());
    spans.extend(doc.comments.iter().cloned());
    spans.extend(doc.tags.iter().map(|t| t.range.clone()));
    // Smallest first, so each conceal takes the innermost element.
    spans.sort_by_key(|r| r.len());
    conceals(text)
        .into_iter()
        .map(|(r, c)| {
            let element = match c {
                Conceal::Hide => spans
                    .iter()
                    .find(|e| e.start <= r.start && r.end <= e.end)
                    .cloned()
                    .unwrap_or_else(|| line_around(text, r.start)),
                _ => r.clone(),
            };
            (r, c, element)
        })
        .collect()
}

/// The line holding `at`, without its line ending.
fn line_around(text: &str, at: usize) -> Range<usize> {
    let from = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let to = text[at..].find('\n').map_or(text.len(), |i| at + i);
    let to = if text[..to].ends_with('\r') {
        to - 1
    } else {
        to
    };
    from..to
}

/// The text between paired `~~` markers, for a strikethrough; same rules as
/// [`conceals`] (not in code, front matter or comments).
pub fn struck(text: &str) -> Vec<Range<usize>> {
    scan_lines(text, &skipped_blocks(text)).struck
}

/// What [`scan_lines`] finds.
#[derive(Default)]
struct Scan {
    conceals: Vec<(Range<usize>, Conceal)>,
    code: Vec<Range<usize>>,
    struck: Vec<Range<usize>>,
    /// Spans whose markup shows as a whole: emphasis pairs, code spans and
    /// heading lines.
    elements: Vec<Range<usize>>,
}

/// Line by line, outside `skip`: block markers, code spans and emphasis.
fn scan_lines(text: &str, skip: &[Range<usize>]) -> Scan {
    let mut scan = Scan::default();
    let Scan {
        conceals: out,
        code: code_spans,
        struck,
        elements,
    } = &mut scan;
    let mut callout = None;
    for (line_start, line) in lines(text) {
        let range = line_start..line_start + line.len();
        if skip
            .iter()
            .any(|s| s.start < range.end && range.start < s.end)
        {
            continue;
        }
        let before = out.len();
        let body = block_markers(line, line_start, &mut callout, out);
        if out[before..].iter().any(|(r, c)| {
            *c == Conceal::Hide && text[r.clone()].trim_end().bytes().all(|b| b == b'#')
        }) {
            elements.push(range.clone());
        }
        let spans = inline_code(line, line_start, body, out);
        for (open, close, c) in emphasis(line, line_start, body, &spans) {
            if c == b'~' {
                struck.push(open.end..close.start);
            }
            elements.push(open.start..close.end);
            out.push((open, Conceal::Hide));
            out.push((close, Conceal::Hide));
        }
        elements.extend(spans.iter().cloned());
        code_spans.extend(spans);
    }
    scan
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

/// A callout header after its `> `: the styled kind and where the title
/// starts (after `]`, the fold mark and spaces).
fn callout_header(rest: &str) -> Option<(&'static str, usize)> {
    let inner = rest.strip_prefix("[!")?;
    let close = inner.find(']')?;
    let name = &inner[..close];
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    let mut end = 2 + close + 1;
    if matches!(rest.as_bytes().get(end), Some(b'+' | b'-')) {
        end += 1;
    }
    end += rest[end..].bytes().take_while(|&b| b == b' ').count();
    Some((crate::reading::callout_kind(name), end))
}

/// Quote, heading and list markers at the start of a line. Returns where the
/// line's text starts after them. `callout` is the kind of the callout the
/// previous line belonged to, kept up to date.
fn block_markers(
    line: &str,
    at: usize,
    callout: &mut Option<&'static str>,
    out: &mut Vec<(Range<usize>, Conceal)>,
) -> usize {
    let bytes = line.as_bytes();
    let mut i = 0;
    // `> ` quote markers, possibly nested; callouts as their own kinds.
    loop {
        let spaces = bytes[i..].iter().take_while(|&&b| b == b' ').count();
        if spaces <= 3 && bytes.get(i + spaces) == Some(&b'>') {
            let mut end = i + spaces + 1;
            if bytes.get(end) == Some(&b' ') {
                end += 1;
            }
            let outer = i == 0;
            if let Some((kind, title)) = callout_header(&line[end..]) {
                if !outer {
                    // A nested callout header stays as written.
                    return line.len();
                }
                let titled = end + title < line.len();
                out.push((at..at + end + title, Conceal::Callout { kind, titled }));
                *callout = Some(kind);
                return end + title;
            }
            let conceal = match *callout {
                Some(kind) if outer => Conceal::CalloutBar { kind },
                _ => Conceal::Quote,
            };
            out.push((at + i..at + end, conceal));
            i = end;
        } else {
            break;
        }
    }
    if i == 0 {
        *callout = None;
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

/// What an embedded object shows in place of its source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Object {
    /// An image file in the vault (`![[pic.png|300]]`, `![](pic.png)`), with
    /// the width asked for, if any.
    Image { target: String, width: Option<u32> },
    /// A formula: `$...$` inline, `$$...$$` (one line or several) displayed.
    Math { tex: String, display: bool },
    /// A level 1–3 heading's text (markup left out), drawn larger.
    Heading { level: u8, text: String },
    /// A ```` ```mermaid ```` block's source.
    Diagram { source: String },
    /// An Excalidraw drawing written in this note (its `## Drawing` block):
    /// the block's kind (`json`, `compressed-json`), a line break, its data.
    Scene { source: String },
    /// An embedded Excalidraw drawing (`![[Drawing.excalidraw]]`), with the
    /// width asked for, if any.
    Drawing { target: String, width: Option<u32> },
    /// A PDF, audio or video embed alone on its line: `kind` is `pdf`,
    /// `audio` or `video` ([`crate::reading::media_kind`]); `subpath` is
    /// what follows `#` (`page=3`).
    Media {
        kind: &'static str,
        target: String,
        subpath: String,
    },
    /// A CSV/TSV file embedded alone on its line (`![[data.csv]]`), drawn
    /// as a table below its first row.
    Csv { target: String },
    /// A table: the header row first, then the body rows, with each column's
    /// alignment. Cells hold the text shown (markup hidden).
    Table {
        align: Vec<Align>,
        rows: Vec<Vec<String>>,
    },
}

/// A table column's alignment (`:--`, `:-:`, `--:`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Default,
    Left,
    Center,
    Right,
}

/// An object found in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    /// The source the object is drawn over (on one line).
    pub range: Range<usize>,
    pub object: Object,
    /// Other source hidden with it: the further lines of a `$$` block.
    pub hidden: Vec<Range<usize>>,
    /// The lines shown as source together when the cursor is on any of them.
    pub block: Range<usize>,
    /// Nothing else on its line: the object can take the line's place
    /// instead of sitting below it.
    pub alone: bool,
}

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "webp", "svg", "avif"];

/// An Excalidraw plugin file, as embeds name them.
fn is_drawing_path(target: &str) -> bool {
    let t = target.to_ascii_lowercase();
    t.ends_with(".excalidraw") || t.ends_with(".excalidraw.md")
}

fn is_image_path(target: &str) -> bool {
    target
        .rsplit_once('.')
        .is_some_and(|(_, e)| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Image embeds and formulas, outside code, front matter and comments.
pub fn objects(text: &str) -> Vec<Placed> {
    let skip = skipped_blocks(text);
    let code = scan_lines(text, &skip).code;
    let hidden_by = |r: &Range<usize>| {
        skip.iter()
            .chain(code.iter())
            .any(|s| s.start < r.end && r.start < s.end)
    };
    let line_of = |at: usize| -> Range<usize> {
        let from = text[..at].rfind('\n').map_or(0, |i| i + 1);
        let to = text[at..].find('\n').map_or(text.len(), |i| at + i);
        let to = if text[..to].ends_with('\r') {
            to - 1
        } else {
            to
        };
        from..to
    };
    let alone = |r: &Range<usize>| {
        let line = line_of(r.start);
        text[line.start..r.start].trim().is_empty() && text[r.end..line.end].trim().is_empty()
    };
    let mut out = Vec::new();
    for link in ofm::parse(text).links {
        if let Some(kind) = crate::reading::media_kind(&link.target)
            && link.embed
            && alone(&link.range)
            && !hidden_by(&link.range)
        {
            out.push(Placed {
                object: Object::Media {
                    kind,
                    target: link.target.clone(),
                    subpath: link.subpath.clone().unwrap_or_default(),
                },
                hidden: Vec::new(),
                block: line_of(link.range.start),
                alone: true,
                range: link.range.clone(),
            });
            continue;
        }
        if crate::csv::is_csv(&link.target)
            && link.embed
            && alone(&link.range)
            && !hidden_by(&link.range)
            && !text[link.range.clone()].contains('\n')
        {
            out.push(Placed {
                object: Object::Csv {
                    target: link.target.clone(),
                },
                hidden: Vec::new(),
                block: line_of(link.range.start),
                alone: true,
                range: link.range.clone(),
            });
            continue;
        }
        let drawing = is_drawing_path(&link.target);
        if !link.embed || !(drawing || is_image_path(&link.target)) || hidden_by(&link.range) {
            continue;
        }
        let r = link.range.clone();
        if text[r.clone()].contains('\n') {
            continue;
        }
        // `|300` or `|300x200` after the alias asks for a width.
        let width = link
            .alias
            .as_deref()
            .and_then(|a| a.rsplit('|').next())
            .and_then(|w| w.split('x').next())
            .and_then(|w| w.trim().parse().ok());
        let target = link.target.clone();
        out.push(Placed {
            object: if drawing {
                Object::Drawing { target, width }
            } else {
                Object::Image { target, width }
            },
            hidden: Vec::new(),
            block: line_of(r.start),
            alone: alone(&r),
            range: r,
        });
    }
    out.extend(skip.iter().filter_map(|s| mermaid_block(text, s.clone())));
    out.extend(scene_block(text, &skip));
    out.extend(tables(text, &skip));
    out.extend(headings(text, &skip));
    let mut block: Option<(usize, Vec<Range<usize>>)> = None;
    for (start, line) in lines(text) {
        let range = start..start + line.len();
        if let Some((open, rest)) = block.as_mut() {
            if line.trim_end().ends_with("$$") {
                if !line.is_empty() {
                    rest.push(range.clone());
                }
                let (open, rest) = (*open, std::mem::take(rest));
                let first = line_of(open);
                let body = &text[first.start..range.end];
                let tex = body.trim().trim_start_matches("$$").trim_end_matches("$$");
                out.push(Placed {
                    object: Object::Math {
                        tex: tex.trim().to_string(),
                        display: true,
                    },
                    range: first.clone(),
                    hidden: rest,
                    block: first.start..range.end,
                    alone: true,
                });
                block = None;
            } else if !line.is_empty() {
                rest.push(range);
            }
            continue;
        }
        if hidden_by(&range) {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.starts_with("$$") && !trimmed[2..].contains("$$") {
            block = Some((start + (line.len() - line.trim_start().len()), Vec::new()));
            continue;
        }
        for (r, tex, display) in line_math(line, start) {
            if hidden_by(&r) {
                continue;
            }
            out.push(Placed {
                object: Object::Math { tex, display },
                hidden: Vec::new(),
                block: range.clone(),
                alone: alone(&r),
                range: r,
            });
        }
    }
    out.sort_by_key(|p| p.range.start);
    out
}

/// A closed ```` ```mermaid ```` fence (not in a quote) as an object drawn
/// over its first line, its other lines hidden.
fn mermaid_block(text: &str, block: Range<usize>) -> Option<Placed> {
    let mut rows = lines(&text[block.clone()]).map(|(s, l)| (block.start + s, l));
    let (first_at, first) = rows.next()?;
    let open = first.trim_start_matches(' ');
    if first.len() - open.len() > 3 {
        return None;
    }
    let c = open.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let n = open.chars().take_while(|&x| x == c).count();
    if n < 3 || !open[n..].trim().eq_ignore_ascii_case("mermaid") {
        return None;
    }
    let rest: Vec<(usize, &str)> = rows.collect();
    let (_, last) = rest.last()?;
    let close = last.trim();
    if close.chars().take_while(|&x| x == c).count() < n || !close.trim_matches(c).is_empty() {
        return None;
    }
    let source = rest[..rest.len() - 1]
        .iter()
        .map(|(_, l)| *l)
        .collect::<Vec<_>>()
        .join("\n");
    Some(Placed {
        range: first_at..first_at + first.len(),
        object: Object::Diagram { source },
        hidden: rest
            .iter()
            .filter(|(_, l)| !l.is_empty())
            .map(|(s, l)| *s..*s + l.len())
            .collect(),
        block,
        alone: true,
    })
}

/// The lines of a fenced block after the first, as hidden ranges.
fn rest_lines(text: &str, block: &Range<usize>) -> Vec<Range<usize>> {
    lines(&text[block.clone()])
        .skip(1)
        .filter(|(_, l)| !l.is_empty())
        .map(|(s, l)| block.start + s..block.start + s + l.len())
        .collect()
}

/// In an Excalidraw note, its `## Drawing` block, drawn over the block.
fn scene_block(text: &str, skip: &[Range<usize>]) -> Option<Placed> {
    let (kind, data) = crate::reading::excalidraw_drawing(text)?;
    let heading = text.find("## Drawing")?;
    let block = skip.iter().find(|s| {
        s.start > heading
            && text[(*s).clone()]
                .trim_start()
                .starts_with(&format!("```{kind}"))
    })?;
    let first = lines(&text[block.clone()]).next()?.1.len();
    Some(Placed {
        range: block.start..block.start + first,
        object: Object::Scene {
            source: format!("{kind}\n{data}"),
        },
        hidden: rest_lines(text, block),
        block: block.clone(),
        alone: true,
    })
}

/// Level 1–3 headings (ATX, not in quotes or code) as objects over their line.
fn headings(text: &str, skip: &[Range<usize>]) -> Vec<Placed> {
    let mut out = Vec::new();
    for (start, line) in lines(text) {
        let range = start..start + line.len();
        let hashes = line.bytes().take_while(|&b| b == b'#').count();
        if !(1..=3).contains(&hashes)
            || line.as_bytes().get(hashes) != Some(&b' ')
            || skip
                .iter()
                .any(|s| s.start < range.end && range.start < s.end)
        {
            continue;
        }
        // A closing run of `#` (after a space) is not part of the text.
        let mut body = line[hashes + 1..].trim();
        let trailing = body.trim_end_matches('#');
        if trailing.len() < body.len() && (trailing.is_empty() || trailing.ends_with(' ')) {
            body = trailing.trim_end();
        }
        out.push(Placed {
            object: Object::Heading {
                level: hashes as u8,
                text: cell_text(body),
            },
            hidden: Vec::new(),
            block: range.clone(),
            alone: true,
            range,
        });
    }
    out
}

/// A table row's cells, split on `|` outside code spans, wikilinks and `\|`.
fn cells(line: &str) -> Vec<&str> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = if t.ends_with('|') && !t.ends_with("\\|") {
        &t[..t.len() - 1]
    } else {
        t
    };
    let b = t.as_bytes();
    let (mut out, mut from, mut code, mut link) = (Vec::new(), 0, false, 0usize);
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            b'`' => code = !code,
            b'[' if !code && b.get(i + 1) == Some(&b'[') => {
                link += 1;
                i += 1;
            }
            b']' if !code && link > 0 && b.get(i + 1) == Some(&b']') => {
                link -= 1;
                i += 1;
            }
            b'|' if !code && link == 0 => {
                out.push(t[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(t[from..].trim());
    out
}

/// A delimiter row's alignments, or `None` if `line` is not one.
fn delimiter_row(line: &str) -> Option<Vec<Align>> {
    if !line.contains('-') {
        return None;
    }
    cells(line)
        .into_iter()
        .map(|c| {
            let dashes = c.trim_start_matches(':').trim_end_matches(':');
            if dashes.is_empty() || !dashes.bytes().all(|b| b == b'-') {
                return None;
            }
            Some(match (c.starts_with(':'), c.ends_with(':')) {
                (true, true) => Align::Center,
                (true, false) => Align::Left,
                (false, true) => Align::Right,
                (false, false) => Align::Default,
            })
        })
        .collect()
}

/// What a cell shows: its text with Live Preview's hidden markup left out.
fn cell_text(cell: &str) -> String {
    let cell = cell.replace("\\|", "|");
    let mut out = String::with_capacity(cell.len());
    let mut at = 0;
    for (r, c) in conceals(&cell) {
        if c == Conceal::Hide && r.start >= at {
            out.push_str(&cell[at..r.start]);
            at = r.end;
        }
    }
    out.push_str(&cell[at..]);
    out
}

/// Tables (a header row, a delimiter row with as many cells, body rows),
/// outside code, front matter, comments and quotes.
fn tables(text: &str, skip: &[Range<usize>]) -> Vec<Placed> {
    let all: Vec<(usize, &str)> = lines(text).collect();
    let free = |(s, l): (usize, &str)| {
        !skip.iter().any(|k| k.start < s + l.len() + 1 && s < k.end)
            && !l.trim_start().starts_with('>')
            && l.contains('|')
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < all.len() {
        let (start, head) = all[i];
        let header = cells(head);
        let align = delimiter_row(all[i + 1].1);
        let fits = align.as_ref().is_some_and(|a| a.len() == header.len());
        if !free(all[i]) || !free(all[i + 1]) || !fits {
            i += 1;
            continue;
        }
        let align = align.unwrap_or_default();
        let mut end = i + 2;
        while end < all.len() && free(all[end]) && !all[end].1.trim().is_empty() {
            end += 1;
        }
        let rows = std::iter::once(i)
            .chain(i + 2..end)
            .map(|r| {
                let mut row: Vec<String> = cells(all[r].1).into_iter().map(cell_text).collect();
                row.resize(align.len(), String::new());
                row
            })
            .collect();
        let (last, last_line) = all[end - 1];
        let block = start..last + last_line.len();
        out.push(Placed {
            range: start..start + head.len(),
            object: Object::Table { align, rows },
            hidden: all[i + 1..end]
                .iter()
                .filter(|(_, l)| !l.is_empty())
                .map(|&(s, l)| s..s + l.len())
                .collect(),
            block,
            alone: true,
        });
        i = end;
    }
    out
}

/// `$...$` and `$$...$$` within one line. Like Obsidian, single-dollar math
/// has no space just inside its dollars and no digit right after, so
/// "costs $5 and $10" stays text; `\$` is a dollar sign.
fn line_math(line: &str, at: usize) -> Vec<(Range<usize>, String, bool)> {
    let b = line.as_bytes();
    let dollar = |i: usize| b.get(i) == Some(&b'$') && (i == 0 || b[i - 1] != b'\\');
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if !dollar(i) {
            i += 1;
            continue;
        }
        if dollar(i + 1) {
            let close = (i + 2..b.len().saturating_sub(1)).find(|&j| dollar(j) && dollar(j + 1));
            match close {
                Some(j) if j > i + 2 => {
                    out.push((at + i..at + j + 2, line[i + 2..j].trim().to_string(), true));
                    i = j + 2;
                }
                _ => i += 2,
            }
            continue;
        }
        let close = (i + 1..b.len()).find(|&j| dollar(j));
        let Some(j) = close else { break };
        let inner = &line[i + 1..j];
        let spaced = inner.starts_with(char::is_whitespace) || inner.ends_with(char::is_whitespace);
        let digit_after = b.get(j + 1).is_some_and(u8::is_ascii_digit);
        if !inner.is_empty() && !spaced && !digit_after && !dollar(j + 1) {
            out.push((at + i..at + j + 1, inner.to_string(), false));
            i = j + 1;
        } else {
            i = j;
        }
    }
    out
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
        let text = "---\ntags: [a]\n---\n```\n# not **a** heading\n```\nsnake_case_name 2 * 3 * 4 **open\n`= this.x`\n";
        assert!(show(text).is_empty(), "{:?}", show(text));
    }

    #[test]
    fn struck_text_between_tildes() {
        let t = "a ~~gone~~ b ~~x~ `~~c~~`\n```\n~~no~~\n```\n";
        let got: Vec<&str> = struck(t).into_iter().map(|r| &t[r]).collect();
        assert_eq!(got, ["gone"]);
    }

    #[test]
    fn callouts_show_their_kind_and_bars() {
        let t = "> [!TIP]+ Title\n> body\n\n> [!faq]\n> > inner\nafter\n> quote\n";
        let got: Vec<(&str, Conceal)> = conceals(t).into_iter().map(|(r, c)| (&t[r], c)).collect();
        assert_eq!(
            got,
            [
                (
                    "> [!TIP]+ ",
                    Conceal::Callout {
                        kind: "tip",
                        titled: true
                    }
                ),
                ("> ", Conceal::CalloutBar { kind: "tip" }),
                (
                    "> [!faq]",
                    Conceal::Callout {
                        kind: "question",
                        titled: false
                    }
                ),
                ("> ", Conceal::CalloutBar { kind: "question" }),
                ("> ", Conceal::Quote),
                ("> ", Conceal::Quote),
            ]
        );
    }

    #[test]
    fn tables_and_drawings_are_objects() {
        let t = "| A | **B** | [[x\\|y]] |\n|:--|:-:|--:|\n| 1 | `a|b` | c |\n|2|\nnot a row\n\n| no | delimiter |\n![[Plan.excalidraw|200]]\n";
        let got = objects(t);
        assert_eq!(got.len(), 2);
        assert_eq!(
            &t[got[0].block.clone()],
            "| A | **B** | [[x\\|y]] |\n|:--|:-:|--:|\n| 1 | `a|b` | c |\n|2|"
        );
        assert_eq!(
            got[0].object,
            Object::Table {
                align: vec![Align::Left, Align::Center, Align::Right],
                rows: vec![
                    vec!["A".into(), "B".into(), "y".into()],
                    vec!["1".into(), "a|b".into(), "c".into()],
                    vec!["2".into(), String::new(), String::new()],
                ],
            }
        );
        assert_eq!(got[0].hidden.len(), 3);
        assert_eq!(
            got[1].object,
            Object::Drawing {
                target: "Plan.excalidraw".into(),
                width: Some(200)
            }
        );
        let note = "---\nexcalidraw-plugin: parsed\n---\n# Excalidraw Data\n## Drawing\n```json\n{\"elements\":[]}\n```\n";
        let got: Vec<Placed> = objects(note)
            .into_iter()
            .filter(|p| !matches!(p.object, Object::Heading { .. }))
            .collect();
        assert_eq!(got.len(), 1);
        assert_eq!(&note[got[0].range.clone()], "```json");
        assert_eq!(
            got[0].object,
            Object::Scene {
                source: "json\n{\"elements\":[]}".into()
            }
        );
    }

    #[test]
    fn markup_belongs_to_its_element() {
        let t = "# Head **b**\n- [[Link|shown]] and `code` ==hi==\n";
        let got: Vec<(&str, &str)> = elements(t)
            .into_iter()
            .map(|(r, _, e)| (&t[r], &t[e]))
            .collect();
        assert_eq!(
            got,
            [
                ("# ", "# Head **b**"),
                ("**", "**b**"),
                ("**", "**b**"),
                ("- ", "- "),
                ("[[", "[[Link|shown]]"),
                ("Link|", "[[Link|shown]]"),
                ("]]", "[[Link|shown]]"),
                ("`", "`code`"),
                ("`", "`code`"),
                ("==", "==hi=="),
                ("==", "==hi=="),
            ]
        );
    }

    #[test]
    fn media_embeds_alone_are_objects() {
        let t = "![[a.pdf#page=2]]\n![[b.mp3]]\nsee ![[c.mp4]]\n";
        let got: Vec<Object> = objects(t).into_iter().map(|p| p.object).collect();
        assert_eq!(
            got,
            [
                Object::Media {
                    kind: "pdf",
                    target: "a.pdf".into(),
                    subpath: "page=2".into()
                },
                Object::Media {
                    kind: "audio",
                    target: "b.mp3".into(),
                    subpath: String::new()
                },
            ]
        );
    }

    #[test]
    fn csv_embeds_alone_are_objects() {
        let t = "![[People.csv]]\nsee ![[b.tsv]]\n[[c.csv]]\n";
        let got: Vec<Object> = objects(t).into_iter().map(|p| p.object).collect();
        assert_eq!(
            got,
            [Object::Csv {
                target: "People.csv".into()
            }]
        );
    }

    #[test]
    fn headings_are_objects() {
        let t = "# One ##\n## **Two**\n#### Four\n#nottag\n```\n# code\n```\n";
        let got: Vec<Object> = objects(t).into_iter().map(|p| p.object).collect();
        assert_eq!(
            got,
            [
                Object::Heading {
                    level: 1,
                    text: "One".into()
                },
                Object::Heading {
                    level: 2,
                    text: "Two".into()
                },
            ]
        );
    }

    #[test]
    fn mermaid_blocks_are_objects() {
        let t = "a\n```mermaid\ngraph TD\n\nA-->B\n```\n```\nplain\n```\n```mermaid\nopen\n";
        let got = objects(t);
        assert_eq!(got.len(), 1);
        let p = &got[0];
        assert_eq!(&t[p.range.clone()], "```mermaid");
        assert_eq!(
            p.object,
            Object::Diagram {
                source: "graph TD\n\nA-->B".into()
            }
        );
        let hidden: Vec<&str> = p.hidden.iter().map(|r| &t[r.clone()]).collect();
        assert_eq!(hidden, ["graph TD", "A-->B", "```"]);
        assert_eq!(&t[p.block.clone()], "```mermaid\ngraph TD\n\nA-->B\n```");
    }

    #[test]
    fn finds_images_and_formulas() {
        let t = "![[a.png|300]]\nSee ![x](b/c.jpg) and $x^2$, costs $5 and $10.\n$$E=mc^2$$\n$$\na\n\nb\n$$\n`$no$` ![[note]]\n";
        let got: Vec<(&str, Object, bool, usize)> = objects(t)
            .into_iter()
            .map(|p| (&t[p.range], p.object, p.alone, p.hidden.len()))
            .collect();
        let math = |tex: &str, display| Object::Math {
            tex: tex.into(),
            display,
        };
        assert_eq!(
            got,
            [
                (
                    "![[a.png|300]]",
                    Object::Image {
                        target: "a.png".into(),
                        width: Some(300)
                    },
                    true,
                    0
                ),
                (
                    "![x](b/c.jpg)",
                    Object::Image {
                        target: "b/c.jpg".into(),
                        width: None
                    },
                    false,
                    0
                ),
                ("$x^2$", math("x^2", false), false, 0),
                ("$$E=mc^2$$", math("E=mc^2", true), true, 0),
                ("$$", math("a\n\nb", true), true, 3),
            ]
        );
    }

    #[test]
    fn touched_lines_cover_the_selection() {
        let t = "ab\ncd\nef";
        assert_eq!(&t[touched_lines(t, 4..4)], "cd");
        assert_eq!(&t[touched_lines(t, 1..7)], "ab\ncd\nef");
        assert_eq!(touched_lines(t, 3..3), 3..5);
    }
}
