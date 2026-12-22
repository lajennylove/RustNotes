//! Obsidian-Flavored Markdown scanner.
//!
//! This is the fast, read-only pass the index uses: it finds frontmatter, links,
//! embeds, tags, headings, block ids, `%%comments%%` and `==highlights==`, with byte ranges into the source. It skips
//! code (fenced and inline), `%%comments%%` and `$$math$$` blocks, like Obsidian.
//! The editor will use an incremental tree-sitter parse later; both must agree on
//! these results, which the fixture tests pin down.

use std::ops::Range;

/// Bump whenever [`parse`] output changes for the same input, so caches of
/// parsed documents (the index's warm-start cache) are thrown away.
pub const VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// `[[target#sub|alias]]`
    Wiki,
    /// `[text](target#sub)`
    Markdown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub kind: LinkKind,
    /// `true` for `![[...]]` and `![...](...)`.
    pub embed: bool,
    /// The note or file path, without subpath. Empty for same-note links like `[[#Heading]]`.
    pub target: String,
    /// Text after the first `#`: a heading path (`H1#H2`) or block reference (`^id`).
    pub subpath: Option<String>,
    /// Display text: the wikilink alias or the Markdown link text.
    pub alias: Option<String>,
    /// Byte range of the whole link in the source.
    pub range: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    /// Tag name without `#`, as written (Obsidian compares tags case-insensitively).
    pub name: String,
    /// Byte range of `#name` in the source.
    pub range: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    pub level: u8,
    pub text: String,
    pub range: Range<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockId {
    pub id: String,
    /// Byte range of `^id`.
    pub range: Range<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frontmatter {
    /// Byte range of the whole block, both `---` lines included.
    pub range: Range<usize>,
    /// The YAML between the delimiters, untouched.
    pub raw: String,
    /// From `tags:` / `tag:`; leading `#` removed.
    pub tags: Vec<String>,
    /// From `aliases:` / `alias:`.
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Document {
    pub frontmatter: Option<Frontmatter>,
    pub links: Vec<Link>,
    /// Inline `#tags` in the body (frontmatter tags are in [`Frontmatter::tags`]).
    pub tags: Vec<Tag>,
    pub headings: Vec<Heading>,
    pub block_ids: Vec<BlockId>,
    /// `%%comments%%`, delimiters included (to the end of the note if unclosed).
    pub comments: Vec<Range<usize>>,
    /// `==highlights==`, delimiters included.
    pub highlights: Vec<Range<usize>>,
}

impl Document {
    /// Frontmatter tags followed by inline tags, as written.
    pub fn all_tags(&self) -> Vec<&str> {
        let front = self
            .frontmatter
            .iter()
            .flat_map(|f| f.tags.iter().map(String::as_str));
        front
            .chain(self.tags.iter().map(|t| t.name.as_str()))
            .collect()
    }
}

/// Scans a note.
pub fn parse(src: &str) -> Document {
    let mut doc = Document::default();
    let body_start = parse_frontmatter(src, &mut doc);

    let mut fence: Option<(u8, usize)> = None;
    // Start of an open `%%` comment.
    let mut comment: Option<usize> = None;
    let mut in_math = false;
    let mut offset = body_start;

    for raw_line in src[body_start..].split_inclusive('\n') {
        let base = offset;
        offset += raw_line.len();
        let line = raw_line.trim_end_matches(['\n', '\r']);

        if let Some((ch, len)) = fence {
            if is_fence_close(line, ch, len) {
                fence = None;
            }
            continue;
        }
        if in_math {
            if line.contains("$$") {
                in_math = false;
            }
            continue;
        }

        let indent = line.len() - line.trim_start_matches(' ').len();
        let mut start = 0;
        if comment.is_none() && indent <= 3 {
            let trimmed = &line[indent..];
            if let Some(f) = fence_open(trimmed) {
                fence = Some(f);
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("$$")
                && !rest.contains("$$")
            {
                in_math = true;
                continue;
            }
            if let Some((level, text_start)) = heading_prefix(trimmed) {
                let text = trimmed[text_start..]
                    .trim()
                    .trim_end_matches('#')
                    .trim_end();
                doc.headings.push(Heading {
                    level,
                    text: text.to_string(),
                    range: base..base + line.len(),
                });
                start = indent + text_start;
            }
        }

        let was_in_comment = comment.is_some();
        scan_inline(line, base, start, &mut comment, &mut doc);
        if !was_in_comment
            && comment.is_none()
            && let Some(block) = block_id(line, base)
        {
            doc.block_ids.push(block);
        }
    }
    if let Some(start) = comment {
        doc.comments.push(start..src.len());
    }
    doc
}

/// Only the front matter block, if the note has one: cheaper than
/// [`parse`], which reads the whole note.
pub fn frontmatter(src: &str) -> Option<Frontmatter> {
    let mut doc = Document::default();
    parse_frontmatter(src, &mut doc);
    doc.frontmatter
}

fn parse_frontmatter(src: &str, doc: &mut Document) -> usize {
    let bom = if src.starts_with('\u{feff}') { 3 } else { 0 };
    let Some(nl) = src[bom..].find('\n') else {
        return 0;
    };
    let first_end = bom + nl;
    if src[bom..first_end].trim_end_matches('\r') != "---" {
        return 0;
    }
    let rest = &src[first_end + 1..];
    let mut pos = first_end + 1;
    for line in rest.split_inclusive('\n') {
        if line.trim_end_matches(['\n', '\r']) == "---" {
            let raw = &src[first_end + 1..pos];
            let end = pos + line.len();
            doc.frontmatter = Some(Frontmatter {
                range: 0..end,
                raw: raw.to_string(),
                tags: list_property(raw, &["tags", "tag"])
                    .into_iter()
                    .map(|t| t.trim_start_matches('#').to_string())
                    .filter(|t| !t.is_empty())
                    .collect(),
                aliases: list_property(raw, &["aliases", "alias"]),
            });
            return end;
        }
        pos += line.len();
    }
    0
}

/// Reads a list-valued top-level YAML key in the forms Obsidian accepts:
/// block list (`- a`), flow list (`[a, b]`) or a comma-separated scalar.
/// A full lossless YAML layer comes later; this covers tags and aliases.
fn list_property(raw: &str, keys: &[&str]) -> Vec<String> {
    let lines: Vec<&str> = raw.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if line.starts_with([' ', '\t']) || !keys.contains(&key.trim()) {
            continue;
        }
        let value = value.trim();
        let items: Vec<String> = if value.is_empty() {
            lines[i + 1..]
                .iter()
                .take_while(|l| {
                    l.trim().is_empty()
                        || l.trim_start().starts_with('-')
                        || l.starts_with([' ', '\t'])
                })
                .filter_map(|l| l.trim_start().strip_prefix('-'))
                .map(|v| unquote(v.trim()).to_string())
                .collect()
        } else if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            inner
                .split(',')
                .map(|v| unquote(v.trim()).to_string())
                .collect()
        } else {
            value
                .split(',')
                .map(|v| unquote(v.trim()).to_string())
                .collect()
        };
        return items.into_iter().filter(|s| !s.is_empty()).collect();
    }
    Vec::new()
}

/// One top-level frontmatter property, read leniently for search and display.
/// (Saving never goes through this: the raw YAML is kept byte-for-byte.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub key: String,
    /// Scalar or list items, unquoted. Empty for `key: []` and `key: ""`
    /// gives one empty string.
    pub values: Vec<String>,
    /// `key:` with nothing after it (Obsidian's "null" property).
    pub null: bool,
}

/// Top-level properties of a frontmatter block (`Frontmatter::raw`), in order.
/// Handles `key: value`, quoted keys and values, inline `[a, b]` lists, `- item`
/// lists and `|`/`>` block scalars; nested mappings become their raw lines.
pub fn properties(raw: &str) -> Vec<Property> {
    let lines: Vec<&str> = raw.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        i += 1;
        let top = !line.starts_with([' ', '\t']) && !line.trim_start().starts_with(['#', '-']);
        let Some((key, value)) = line.split_once(':').filter(|_| top) else {
            continue;
        };
        let key = unquote(key.trim()).to_string();
        if key.is_empty() {
            continue;
        }
        // Following lines that belong to this key: indented, list items, blanks.
        let start = i;
        while i < lines.len()
            && (lines[i].trim().is_empty()
                || lines[i].starts_with([' ', '\t'])
                || lines[i].trim_start().starts_with('-'))
        {
            i += 1;
        }
        let body: Vec<&str> = lines[start..i]
            .iter()
            .copied()
            .filter(|l| !l.trim().is_empty())
            .collect();
        let value = value.trim();
        let (values, null) = if value.is_empty() {
            let items: Vec<String> = body
                .iter()
                .map(|l| match l.trim_start().strip_prefix('-') {
                    Some(item) => unquote(item.trim()).to_string(),
                    None => l.trim().to_string(),
                })
                .collect();
            let null = items.is_empty();
            (items, null)
        } else if value.starts_with(['|', '>']) {
            let sep = if value.starts_with('|') { "\n" } else { " " };
            let text: Vec<&str> = body.iter().map(|l| l.trim()).collect();
            (vec![text.join(sep)], false)
        } else if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
            let items = inner
                .split(',')
                .map(|v| unquote(v.trim()).to_string())
                .filter(|v| !v.is_empty())
                .collect();
            (items, false)
        } else {
            (vec![scalar(value)], false)
        };
        out.push(Property { key, values, null });
    }
    out
}

/// A YAML scalar on one line: a quoted string up to its closing quote, or
/// plain text before a ` #` comment.
fn scalar(value: &str) -> String {
    let value = value.trim();
    if let Some(rest) = value.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => return out,
                '\\' => match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some(c) => out.push(c),
                    None => {}
                },
                c => out.push(c),
            }
        }
        return value.to_string();
    }
    if let Some(rest) = value.strip_prefix('\'') {
        let mut out = String::new();
        let mut chars = rest.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                    out.push('\'');
                } else {
                    return out;
                }
            } else {
                out.push(c);
            }
        }
        return value.to_string();
    }
    match value.find(" #") {
        Some(i) => value[..i].trim_end().to_string(),
        None => value.to_string(),
    }
}

fn unquote(s: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = s.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            return inner;
        }
    }
    s
}

fn fence_open(trimmed: &str) -> Option<(u8, usize)> {
    let b = trimmed.as_bytes();
    let ch = *b.first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = run_len(b, 0, ch);
    if len < 3 || (ch == b'`' && trimmed[len..].contains('`')) {
        return None;
    }
    Some((ch, len))
}

fn is_fence_close(line: &str, ch: u8, len: usize) -> bool {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return false;
    }
    let t = &line[indent..];
    let n = run_len(t.as_bytes(), 0, ch);
    n >= len && t[n..].trim().is_empty()
}

/// `# Heading` → (level, offset of the text). `#tag` is not a heading.
fn heading_prefix(trimmed: &str) -> Option<(u8, usize)> {
    let n = run_len(trimmed.as_bytes(), 0, b'#');
    if !(1..=6).contains(&n) {
        return None;
    }
    match trimmed.as_bytes().get(n) {
        None => Some((n as u8, n)),
        Some(b' ' | b'\t') => Some((n as u8, n + 1)),
        _ => None,
    }
}

fn run_len(b: &[u8], from: usize, ch: u8) -> usize {
    b[from..].iter().take_while(|&&c| c == ch).count()
}

/// Finds the end of an inline code span: the next backtick run of exactly `n`.
fn code_span_end(b: &[u8], from: usize, n: usize) -> Option<usize> {
    let mut j = from;
    while j < b.len() {
        if b[j] == b'`' {
            let m = run_len(b, j, b'`');
            if m == n {
                return Some(j + m);
            }
            j += m;
        } else {
            j += 1;
        }
    }
    None
}

fn scan_inline(
    line: &str,
    base: usize,
    from: usize,
    comment: &mut Option<usize>,
    doc: &mut Document,
) {
    let b = line.as_bytes();
    let mut i = from;
    if let Some(start) = *comment {
        match line[i..].find("%%") {
            Some(p) => {
                i += p + 2;
                doc.comments.push(start..base + i);
                *comment = None;
            }
            None => return,
        }
    }
    // Where the closing `==` of an open highlight is.
    let mut highlight_close: Option<usize> = None;
    while i < b.len() {
        match b[i] {
            b'=' if highlight_close == Some(i) => {
                highlight_close = None;
                i += 2;
            }
            b'=' if b.get(i + 1) == Some(&b'=') && highlight_close.is_none() => {
                // Obsidian: `==text==` on one line, text not empty.
                match line[i + 2..].find("==") {
                    Some(p) if p > 0 => {
                        doc.highlights.push(base + i..base + i + 2 + p + 2);
                        highlight_close = Some(i + 2 + p);
                        i += 2;
                    }
                    _ => i += 2,
                }
            }
            b'\\' => i += 2,
            b'`' => {
                let n = run_len(b, i, b'`');
                i = code_span_end(b, i + n, n).unwrap_or(i + n);
            }
            b'%' if b.get(i + 1) == Some(&b'%') => match line[i + 2..].find("%%") {
                Some(p) => {
                    doc.comments.push(base + i..base + i + 2 + p + 2);
                    i += 2 + p + 2;
                }
                None => {
                    *comment = Some(base + i);
                    return;
                }
            },
            b'!' if b[i + 1..].starts_with(b"[[") => i = wikilink(line, base, i, true, doc),
            b'[' if b[i..].starts_with(b"[[") => i = wikilink(line, base, i, false, doc),
            b'!' if b.get(i + 1) == Some(&b'[') => i = md_link(line, base, i, true, doc),
            b'[' => i = md_link(line, base, i, false, doc),
            b'#' => i = tag(line, base, i, doc),
            _ => i += 1,
        }
    }
}

/// Parses `[[...]]` / `![[...]]` at `at`; returns where scanning continues.
fn wikilink(line: &str, base: usize, at: usize, embed: bool, doc: &mut Document) -> usize {
    let open = at + if embed { 3 } else { 2 };
    let Some(len) = line[open..].find("]]") else {
        return at + 1;
    };
    let inner = &line[open..open + len];
    let end = open + len + 2;
    if inner.trim().is_empty() || inner.contains("[[") {
        return at + 1;
    }
    let (path_part, alias) = match inner.split_once('|') {
        // Inside tables the pipe is written `\|`.
        Some((p, a)) => (p.strip_suffix('\\').unwrap_or(p), Some(a.to_string())),
        None => (inner, None),
    };
    let (target, subpath) = split_subpath(path_part);
    doc.links.push(Link {
        kind: LinkKind::Wiki,
        embed,
        target,
        subpath,
        alias,
        range: base + at..base + end,
    });
    end
}

/// Parses `[text](dest)` / `![alt](dest)` at `at`. External URLs are not recorded.
fn md_link(line: &str, base: usize, at: usize, embed: bool, doc: &mut Document) -> usize {
    let text_start = at + if embed { 2 } else { 1 };
    let Some(close) = line[text_start..].find(']') else {
        return at + 1;
    };
    let text_end = text_start + close;
    let b = line.as_bytes();
    if b.get(text_end + 1) != Some(&b'(') {
        return at + 1;
    }
    let dest_start = text_end + 2;
    let (dest, end) = if b.get(dest_start) == Some(&b'<') {
        let Some(gt) = line[dest_start..].find('>') else {
            return at + 1;
        };
        let dest = &line[dest_start + 1..dest_start + gt];
        let Some(paren) = line[dest_start + gt..].find(')') else {
            return at + 1;
        };
        (dest, dest_start + gt + paren + 1)
    } else {
        let mut depth = 0usize;
        let mut j = dest_start;
        loop {
            match b.get(j) {
                None => return at + 1,
                Some(b'(') => depth += 1,
                Some(b')') if depth == 0 => break,
                Some(b')') => depth -= 1,
                _ => {}
            }
            j += 1;
        }
        let raw = line[dest_start..j].trim();
        // Drop an optional title: [x](dest "title")
        (
            raw.split_once(char::is_whitespace).map_or(raw, |(d, _)| d),
            j + 1,
        )
    };
    let is_external =
        dest.contains("://") || dest.starts_with("mailto:") || dest.starts_with("obsidian:");
    if dest.is_empty() || is_external {
        return end;
    }
    let (target, subpath) = split_subpath(&percent_decode(dest));
    let text = &line[text_start..text_end];
    doc.links.push(Link {
        kind: LinkKind::Markdown,
        embed,
        target,
        subpath,
        alias: (!text.is_empty()).then(|| text.to_string()),
        range: base + at..base + end,
    });
    end
}

fn split_subpath(s: &str) -> (String, Option<String>) {
    match s.split_once('#') {
        Some((t, sub)) => (t.trim().to_string(), Some(sub.trim().to_string())),
        None => (s.trim().to_string(), None),
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| (c as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((hi * 16 + lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// Characters allowed in a tag name: letters, digits, `_`, `-`, `/`, and non-ASCII
/// characters other than whitespace and punctuation (combining marks, emoji, CJK).
pub fn is_tag_char(c: char) -> bool {
    if c.is_ascii() {
        return c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/');
    }
    c.is_alphanumeric()
        || !(c.is_whitespace()
            || matches!(c as u32,
                0x00A0..=0x00BF        // Latin-1 punctuation and symbols
                | 0x00D7 | 0x00F7      // × ÷
                | 0x2000..=0x206F      // General Punctuation
                | 0x3000..=0x303F      // CJK punctuation
                | 0xFF01..=0xFF0F
                | 0xFF1A..=0xFF20
                | 0xFF3B..=0xFF40
                | 0xFF5B..=0xFF65))
}

/// `#tag` must follow whitespace or the line start, and needs one non-digit character.
fn tag(line: &str, base: usize, at: usize, doc: &mut Document) -> usize {
    let prev_ok = line[..at]
        .chars()
        .next_back()
        .is_none_or(char::is_whitespace);
    if !prev_ok {
        return at + 1;
    }
    let name_len: usize = line[at + 1..]
        .chars()
        .take_while(|&c| is_tag_char(c))
        .map(char::len_utf8)
        .sum();
    let name = &line[at + 1..at + 1 + name_len];
    if name.is_empty() || name.chars().all(|c| c.is_ascii_digit()) {
        return at + 1;
    }
    doc.tags.push(Tag {
        name: name.to_string(),
        range: base + at..base + at + 1 + name_len,
    });
    at + 1 + name_len
}

/// A block id is `^id` at the end of a line, after whitespace or alone on the line.
fn block_id(line: &str, base: usize) -> Option<BlockId> {
    let t = line.trim_end();
    let caret = t.rfind('^')?;
    let id = &t[caret + 1..];
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    if caret > 0 && !t[..caret].ends_with([' ', '\t']) {
        return None;
    }
    Some(BlockId {
        id: id.to_string(),
        range: base + caret..base + t.len(),
    })
}
