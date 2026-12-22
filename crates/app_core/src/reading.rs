//! Reading view: turns a note's Obsidian-Flavored Markdown into plain
//! CommonMark (+ GFM) that a Markdown renderer can show, as Obsidian's reading
//! view does. UI-agnostic: links become `rn:` URLs that [`parse_url`] reads
//! back, and embedded notes are inlined through a loader.
//!
//! Every byte copied from the note is mapped back to its source offset
//! ([`Reading::source_offset`]), so a click on a task checkbox can edit the
//! right bytes. Text that comes from elsewhere (embeds, rewritten links) has
//! no source offset.

use crate::links;
use resolve::{LinkTable, encode_uri_component};
use std::ops::Range;

/// How deep note embeds nest (Obsidian stops at a similar depth).
const MAX_EMBED_DEPTH: usize = 3;

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "svg", "webp", "avif"];

/// What the reading view needs to resolve links and embeds.
/// (YAML, view name, showing note) to Markdown; see [`Context::base`].
pub type BaseRenderer<'a> = dyn Fn(&str, Option<&str>, &str) -> String + 'a;
/// (query, is an inline `= …` query, showing note) to Markdown, with the
/// origin (vault path, 0-based line) of each task line in it, in order; see
/// [`Context::dataview`].
pub type DataviewRenderer<'a> = dyn Fn(&str, bool, &str) -> (String, Vec<(String, u32)>) + 'a;

pub struct Context<'a> {
    pub table: &'a LinkTable,
    /// The text of a vault file, for note embeds.
    pub load: &'a dyn Fn(&str) -> Option<String>,
    /// Background of `==highlights==` as a CSS colour (`#rrggbbaa`), or the
    /// viewer's default.
    pub mark: Option<&'a str>,
    /// Renders a base as Markdown: (the base's YAML, the view name from
    /// `![[File.base#View]]`, the note showing it). Without it, base blocks
    /// stay code and base embeds stay links.
    pub base: Option<&'a BaseRenderer<'a>>,
    /// Runs Dataview queries: ```` ```dataview ```` blocks and inline
    /// `` `= expression` `` spans. Without it they stay code.
    pub dataview: Option<&'a DataviewRenderer<'a>>,
    /// Runs Tasks plugin queries (```` ```tasks ```` blocks; the flag is
    /// always false). Without it they stay code.
    pub tasks: Option<&'a DataviewRenderer<'a>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// Frontmatter properties, shown above the text.
    pub properties: Vec<ofm::Property>,
    pub markdown: String,
    /// Copied runs: (output start, source start, length), in order.
    map: Vec<(usize, usize, usize)>,
    /// Checkboxes of query results: (output offset of `[`, the task's vault
    /// path, its 0-based line), in order.
    tasks: Vec<(usize, String, u32)>,
}

impl Reading {
    /// The task a query-result checkbox at output offset `out` (its `[`)
    /// shows: its vault path and 0-based line.
    pub fn task_origin(&self, out: usize) -> Option<(&str, u32)> {
        let i = self.tasks.binary_search_by_key(&out, |t| t.0).ok()?;
        let (_, path, line) = &self.tasks[i];
        Some((path, *line))
    }

    /// The note offset that produced output offset `out`, if it was copied.
    pub fn source_offset(&self, out: usize) -> Option<usize> {
        let i = self
            .map
            .partition_point(|&(o, _, _)| o <= out)
            .checked_sub(1)?;
        let (o, s, len) = self.map[i];
        (out < o + len).then_some(s + out - o)
    }

    /// Where note offset `src` ended up in the output: its copy, or, when
    /// it was replaced (a link, a callout line), the next copied text.
    pub fn output_offset(&self, src: usize) -> Option<usize> {
        let mut next: Option<(usize, usize)> = None;
        for &(o, s, len) in &self.map {
            if s <= src && src < s + len {
                return Some(o + src - s);
            }
            if s >= src && next.is_none_or(|(ns, _)| s < ns) {
                next = Some((s, o));
            }
        }
        next.map(|(_, o)| o)
    }
}

/// Where a link in the reading view goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A note (or other vault file) and an optional `#heading` / `#^block`.
    File {
        path: String,
        subpath: Option<String>,
    },
    /// An unresolved link: following it creates the note, as in Obsidian.
    Missing { target: String },
    /// A `#tag`: opens a tag search.
    Tag(String),
    /// Inline code: copies the code to the clipboard.
    Copy(String),
    /// Anything else (web links): open outside the app.
    External(String),
}

/// Reads back a URL written by [`render`].
pub fn parse_url(url: &str) -> Target {
    let decode = percent_decode;
    if let Some(rest) = url.strip_prefix("rn:file/") {
        let (path, sub) = match rest.split_once('#') {
            Some((p, s)) => (p, Some(decode(s))),
            None => (rest, None),
        };
        Target::File {
            path: decode(path),
            subpath: sub,
        }
    } else if let Some(rest) = url.strip_prefix("rn:new/") {
        Target::Missing {
            target: decode(rest),
        }
    } else if let Some(rest) = url.strip_prefix("rn:tag/") {
        Target::Tag(decode(rest))
    } else if let Some(rest) = url.strip_prefix("rn:copy/") {
        Target::Copy(decode(rest))
    } else {
        Target::External(url.to_string())
    }
}

/// The URL of a note that does not exist yet (see [`parse_url`]).
pub fn new_url(target: &str) -> String {
    format!("rn:new/{}", encode_uri_component(target))
}

/// The URL of a vault file (see [`parse_url`]).
pub fn file_url(path: &str, subpath: Option<&str>) -> String {
    let mut url = format!(
        "rn:file/{}",
        path.split('/')
            .map(encode_uri_component)
            .collect::<Vec<_>>()
            .join("/")
    );
    if let Some(s) = subpath {
        url.push('#');
        url.push_str(&encode_uri_component(s));
    }
    url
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

/// Escapes text for use inside a Markdown link label or emphasis.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\`*_[]<>#|~=$".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn is_image(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| IMAGE_EXTENSIONS.contains(&ext.to_lowercase().as_str()))
}

/// Renders the note at `path` with text `text`.
pub fn render(text: &str, path: &str, cx: &Context) -> Reading {
    let mut stack = vec![path.to_string()];
    render_inner(text, path, cx, &mut stack)
}

/// Properties as a Markdown table (for previews, which have no panel).
pub fn properties_table(props: &[ofm::Property]) -> String {
    if props.is_empty() {
        return String::new();
    }
    let mut table = String::from("| Property | Value |\n| --- | --- |\n");
    for p in props {
        let value = p.values.join(", ");
        table.push_str(&format!(
            "| {} | {} |\n",
            escape(&p.key),
            escape(&value).replace('\n', " ")
        ));
    }
    table.push('\n');
    table
}

/// An Excalidraw plugin drawing (`excalidraw-plugin` in the
/// frontmatter): its `## Drawing` block's language and contents.
pub fn excalidraw_drawing(text: &str) -> Option<(String, String)> {
    let doc = ofm::parse(text);
    let fm = doc.frontmatter.as_ref()?;
    if !ofm::properties(&fm.raw)
        .iter()
        .any(|p| p.key == "excalidraw-plugin")
    {
        return None;
    }
    let start = text.find("## Drawing")?;
    let rest = &text[start..];
    for kind in ["compressed-json", "json"] {
        let open = format!("```{kind}");
        if let Some(i) = rest.find(&open) {
            let body = &rest[i + open.len()..];
            let body = body.trim_start_matches([' ', '\t']);
            let body = body
                .strip_prefix("\r\n")
                .or_else(|| body.strip_prefix('\n'))?;
            let end = body.find("```")?;
            return Some((kind.to_string(), body[..end].trim_end().to_string()));
        }
    }
    None
}

fn render_inner(text: &str, path: &str, cx: &Context, stack: &mut Vec<String>) -> Reading {
    if let Some((kind, data)) = excalidraw_drawing(text) {
        // The drawing replaces the note, as in the plugin's view; the app
        // draws ```` ```excalidraw ```` blocks (first line: the block kind).
        return Reading {
            properties: Vec::new(),
            markdown: format!("````excalidraw\n{kind}\n{data}\n````\n"),
            map: Vec::new(),
            tasks: Vec::new(),
        };
    }
    let doc = ofm::parse(text);
    let properties = doc
        .frontmatter
        .as_ref()
        .map(|f| ofm::properties(&f.raw))
        .unwrap_or_default();

    // Edits as (range in the note, replacement), applied in order.
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    if let Some(f) = &doc.frontmatter {
        // Drop the line break after the closing `---` too.
        let after = &text[f.range.end..];
        let end = f.range.end
            + if after.starts_with("\r\n") {
                2
            } else {
                usize::from(after.starts_with('\n'))
            };
        edits.push((f.range.start..end, String::new()));
    }
    for r in &doc.comments {
        edits.push((r.clone(), String::new()));
    }
    for b in &doc.block_ids {
        // The space before `^id` goes too.
        let start = text[..b.range.start].trim_end_matches([' ', '\t']).len();
        edits.push((start..b.range.end, String::new()));
    }
    for h in &doc.highlights {
        let open = match cx.mark {
            Some(c) => format!("<mark style=\"background-color: {c}\">"),
            None => "<mark>".into(),
        };
        edits.push((h.start..h.start + 2, open));
        edits.push((h.end - 2..h.end, "</mark>".into()));
    }
    for t in &doc.tags {
        edits.push((
            t.range.clone(),
            format!(
                "[\\#{}](rn:tag/{})",
                escape(&t.name),
                encode_uri_component(&t.name)
            ),
        ));
    }
    for link in &doc.links {
        let replacement = link_markdown(text, link, path, cx, stack);
        edits.push((link.range.clone(), replacement));
    }
    edits.extend(callouts(text, &doc));
    if let Some(base) = cx.base {
        for (range, yaml) in base_blocks(text) {
            edits.push((range, format!("{}\n", base(&yaml, None, path).trim_end())));
        }
    }
    // Query results' task origins, by the start of the block they replace.
    let mut origins: Vec<(usize, Vec<(String, u32)>)> = Vec::new();
    if let Some(dataview) = cx.dataview {
        for (range, query) in fenced_blocks(text, "dataview") {
            let (md, found) = dataview(&query, false, path);
            origins.push((range.start, found));
            edits.push((range, format!("{}\n", md.trim_end())));
        }
        for (range, expr) in inline_queries(text) {
            edits.push((range, dataview(&expr, true, path).0));
        }
    }
    if let Some(tasks) = cx.tasks {
        for (range, query) in fenced_blocks(text, "tasks") {
            let (md, found) = tasks(&query, false, path);
            origins.push((range.start, found));
            edits.push((range, format!("{}\n", md.trim_end())));
        }
    }
    // Inline code becomes a link that copies it (Target::Copy). Spans
    // inside or next to other rewrites (links, queries) and already-linked
    // code are left alone.
    for (range, inner) in code_spans(text, None) {
        let taken = edits
            .iter()
            .any(|(r, _)| r.start <= range.end && range.start <= r.end && !r.is_empty());
        let linked = text[..range.start].ends_with('[') && text[range.end..].starts_with("](");
        if taken || linked || inner.trim().is_empty() {
            continue;
        }
        // CommonMark drops one space on each side when both are there.
        let code = match inner.strip_prefix(' ').and_then(|s| s.strip_suffix(' ')) {
            Some(s) if !s.trim().is_empty() => s,
            _ => inner.as_str(),
        };
        edits.push((
            range.clone(),
            format!("[{}](rn:copy/{})", &text[range], encode_uri_component(code)),
        ));
    }
    edits.sort_by_key(|(r, _)| (r.start, r.end));

    let mut out = String::with_capacity(text.len() + text.len() / 8);
    let mut map = Vec::new();
    let mut at = 0;
    let copy = |out: &mut String, map: &mut Vec<(usize, usize, usize)>, range: Range<usize>| {
        if !range.is_empty() {
            map.push((out.len(), range.start, range.len()));
            out.push_str(&text[range]);
        }
    };
    let mut tasks = Vec::new();
    for (range, replacement) in edits {
        if range.start < at {
            continue; // overlaps an earlier edit (for example a tag in a comment)
        }
        copy(&mut out, &mut map, at..range.start);
        if let Some((_, found)) = origins.iter().find(|(s, _)| *s == range.start) {
            let boxes = checkbox_offsets(&replacement);
            for (b, (p, l)) in boxes.into_iter().zip(found) {
                tasks.push((out.len() + b, p.clone(), *l));
            }
        }
        out.push_str(&replacement);
        at = range.end;
    }
    copy(&mut out, &mut map, at..text.len());
    Reading {
        properties,
        markdown: out,
        map,
        tasks,
    }
}

/// The offsets of the `[` of each task line (`- [ ] `, indented or not) in
/// rendered Markdown, in order.
fn checkbox_offsets(md: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut at = 0;
    for line in md.split_inclusive('\n') {
        let body = line.trim_start_matches(' ');
        let b = body.as_bytes();
        if b.len() >= 5 && b[0] == b'-' && b[1] == b' ' && b[2] == b'[' && b[4] == b']' {
            out.push(at + (line.len() - body.len()) + 2);
        }
        at += line.len();
    }
    out
}

/// Ticks (`checked`) or unticks the task box on 0-based line `line` of
/// `text`, keeping everything else byte for byte; `None` if that line holds
/// no task (the note changed since).
pub fn set_task_line(text: &str, line: u32, checked: bool) -> Option<String> {
    let start = if line == 0 {
        0
    } else {
        text.match_indices('\n').nth(line as usize - 1)?.0 + 1
    };
    let end = text[start..].find('\n').map_or(text.len(), |i| start + i);
    let l = &text[start..end];
    // Indentation and quote markers, then a list marker and a space.
    let body = l.trim_start_matches([' ', '\t', '>']);
    let mut i = l.len() - body.len();
    let b = l.as_bytes();
    if matches!(b.get(i), Some(b'-' | b'*' | b'+')) {
        i += 1;
    } else {
        let digits = body.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || !matches!(b.get(i + digits), Some(b'.' | b')')) {
            return None;
        }
        i += digits + 1;
    }
    if b.get(i) != Some(&b' ') || b.get(i + 1) != Some(&b'[') || b.get(i + 3) != Some(&b']') {
        return None;
    }
    let inner = start + i + 2;
    if !text.is_char_boundary(inner + 1) {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..inner]);
    out.push(if checked { 'x' } else { ' ' });
    out.push_str(&text[inner + 1..]);
    Some(out)
}

/// The text shown for a wikilink without an alias, like Obsidian.
fn link_label(link: &ofm::Link) -> String {
    match (&link.alias, link.target.is_empty(), &link.subpath) {
        (Some(a), _, _) => a.clone(),
        (None, true, Some(s)) => s.trim_start_matches('^').to_string(),
        (None, false, Some(s)) => format!("{} > {s}", link.target),
        (None, _, None) => link.target.clone(),
    }
}

fn link_markdown(
    text: &str,
    link: &ofm::Link,
    source: &str,
    cx: &Context,
    stack: &mut Vec<String>,
) -> String {
    let resolved = if link.target.is_empty() {
        Some(source.to_string())
    } else {
        links::resolve_target(cx.table, &link.target, source)
    };
    let sub = link.subpath.as_deref();
    let label = escape(&link_label(link));
    let Some(path) = resolved else {
        // Unresolved: shown as a link that creates the note.
        let url = format!("rn:new/{}", encode_uri_component(&link.target));
        let shown = if link.embed {
            link.target.clone()
        } else {
            link_label(link)
        };
        return format!("[{}](<{url}>)", escape(&shown));
    };
    if !link.embed {
        return format!("[{label}](<{}>)", file_url(&path, sub));
    }
    if is_image(&path) {
        let alt = escape(resolve::basename(&path));
        return format!("![{alt}](<{}>)", file_url(&path, None));
    }
    let lower = path.to_lowercase();
    if lower.ends_with(".base")
        && let Some(base) = cx.base
        && alone_on_line(text, link)
        && let Some(yaml) = (cx.load)(&path)
    {
        let name = escape(resolve::basename(&path));
        let title = format!("**[{name}](<{}>)**", file_url(&path, None));
        return format!("{title}\n\n{}", base(&yaml, sub, source).trim_end());
    }
    if crate::csv::is_csv(&lower)
        && alone_on_line(text, link)
        && let Some(data) = (cx.load)(&path)
    {
        let name = escape(resolve::basename(&path));
        let title = format!("**[{name}](<{}>)**", file_url(&path, None));
        let table = crate::csv::markdown(&path, &data, escape);
        return format!("{title}\n\n{table}");
    }
    if !lower.ends_with(".md") {
        // A PDF, audio or video file alone on its line: the app draws it
        // (pages, a player, a card) from a `rn-media` block.
        if let Some(kind) = media_kind(&path)
            && alone_on_line(text, link)
        {
            return format!("````rn-media\n{kind}\n{path}\n{}\n````", sub.unwrap_or(""));
        }
        let name = escape(resolve::basename(&path));
        let link = format!("[{name}](<{}>)", file_url(&path, None));
        return match attachment_kind(&path) {
            Some(kind) => format!("**{kind}** {link}"),
            None => link,
        };
    }
    // A note embed: inlined as a quote when it stands on its own line.
    let alone = alone_on_line(text, link);
    let title = escape(&link_label(link));
    let open = format!("[{title}](<{}>)", file_url(&path, sub));
    if !alone || stack.len() >= MAX_EMBED_DEPTH || stack.contains(&path) {
        return open;
    }
    let Some(body) = (cx.load)(&path) else {
        return open;
    };
    let part = match sub {
        Some(s) => match section(&body, s) {
            Some(r) => body[r].to_string(),
            None => return open,
        },
        None => body,
    };
    stack.push(path.clone());
    let inner = render_inner(&part, &path, cx, stack);
    stack.pop();
    let mut quoted = format!("> **{open}**\n>\n");
    for line in inner.markdown.trim_end().lines() {
        if line.is_empty() {
            quoted.push_str(">\n");
        } else {
            quoted.push_str("> ");
            quoted.push_str(line);
            quoted.push('\n');
        }
    }
    quoted.trim_end().to_string()
}

fn alone_on_line(text: &str, link: &ofm::Link) -> bool {
    let line_start = text[..link.range.start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = text[link.range.end..]
        .find('\n')
        .map_or(text.len(), |i| link.range.end + i);
    text[line_start..link.range.start].trim().is_empty()
        && text[link.range.end..line_end].trim().is_empty()
}

/// ```` ```base ```` code blocks: (the whole block's range, its YAML).
pub fn base_blocks(text: &str) -> Vec<(Range<usize>, String)> {
    fenced_blocks(text, "base")
}

/// Inline Dataview queries, `` `= expression` `` (outside code blocks and
/// frontmatter): (the span's range, the expression).
pub fn inline_queries(text: &str) -> Vec<(Range<usize>, String)> {
    code_spans(text, Some("="))
        .into_iter()
        .filter_map(|(range, inner)| {
            let expr = inner.trim().strip_prefix('=')?.trim();
            (!expr.is_empty()).then(|| (range, expr.to_string()))
        })
        .collect()
}

/// Inline code spans outside front matter and fenced blocks, one line each:
/// (the span with its backticks, the code inside as written). With `needle`,
/// only lines holding a backtick followed by it (optionally after a space)
/// are scanned.
fn code_spans(text: &str, needle: Option<&str>) -> Vec<(Range<usize>, String)> {
    let mut out = Vec::new();
    let body = ofm::parse(text).frontmatter.map_or(0, |f| f.range.end);
    let mut fence: Option<&str> = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        if start < body {
            continue;
        }
        let t = line.trim_start();
        if let Some(f) = fence {
            if t.starts_with(f) {
                fence = None;
            }
            continue;
        }
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = Some(&t[..3]);
            continue;
        }
        let wanted = match needle {
            Some(n) => line.contains(&format!("`{n}")) || line.contains(&format!("` {n}")),
            None => line.contains('`'),
        };
        if !wanted {
            continue;
        }
        let b = line.as_bytes();
        let mut i = 0;
        while i < b.len() {
            if b[i] != b'`' {
                i += 1;
                continue;
            }
            let run = b[i..].iter().take_while(|&&c| c == b'`').count();
            let open_end = i + run;
            // The closing run of the same length.
            let mut j = open_end;
            let mut close = None;
            while j < b.len() {
                if b[j] == b'`' {
                    let n = b[j..].iter().take_while(|&&c| c == b'`').count();
                    if n == run {
                        close = Some(j);
                        break;
                    }
                    j += n;
                } else {
                    j += 1;
                }
            }
            let Some(close) = close else {
                break;
            };
            out.push((
                start + i..start + close + run,
                line[open_end..close].to_string(),
            ));
            i = close + run;
        }
    }
    out
}

/// Fenced code blocks of language `lang`: (the whole block's range, its
/// body).
pub fn fenced_blocks(text: &str, lang: &str) -> Vec<(Range<usize>, String)> {
    let mut out = Vec::new();
    let mut at = 0;
    // (fence, start of the block, start of its body, is a base block)
    let mut open: Option<(String, usize, usize, bool)> = None;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let trimmed = line.trim_end_matches(['\n', '\r']);
        let indent = trimmed.len() - trimmed.trim_start_matches(' ').len();
        let t = trimmed.trim_start_matches(' ');
        match &open {
            Some((fence, block, body, is_base)) => {
                if indent <= 3
                    && t.starts_with(fence.as_str())
                    && t.trim_start_matches(fence.chars().next().unwrap_or('`'))
                        .trim()
                        .is_empty()
                {
                    if *is_base {
                        out.push((*block..at, text[*body..start].to_string()));
                    }
                    open = None;
                }
            }
            None if indent <= 3 && (t.starts_with("```") || t.starts_with("~~~")) => {
                let c = t.chars().next().unwrap_or('`');
                let n = t.len() - t.trim_start_matches(c).len();
                let info = t[n..].trim();
                open = Some((
                    c.to_string().repeat(n),
                    start,
                    at,
                    info.split_whitespace()
                        .next()
                        .is_some_and(|l| l.eq_ignore_ascii_case(lang)),
                ));
            }
            None => {}
        }
    }
    out
}

/// What an embedded file is, for the label in front of its link: the reading
/// view cannot play or page through it, so a click opens it in the system app.
/// `pdf`, `audio` or `video` for files the app shows in place.
pub fn media_kind(path: &str) -> Option<&'static str> {
    Some(match attachment_kind(path)? {
        "PDF" => "pdf",
        "Audio" => "audio",
        _ => "video",
    })
}

/// A `rn-media` block's lines: kind, vault path, subpath (`page=3`), if
/// `block` is one.
pub fn media_block(block: &str) -> Option<(&str, &str, &str)> {
    let mut lines = block.lines();
    let kind = lines.next()?;
    let path = lines.next()?;
    Some((kind, path, lines.next().unwrap_or("")))
}

/// The first page a PDF embed shows (`#page=3`), 0-based.
pub fn pdf_start_page(subpath: &str) -> usize {
    subpath
        .split('&')
        .find_map(|p| p.strip_prefix("page="))
        .and_then(|n| n.trim().parse::<usize>().ok())
        .map_or(0, |n| n.saturating_sub(1))
}

fn attachment_kind(path: &str) -> Option<&'static str> {
    let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "pdf" => "PDF",
        "mp3" | "wav" | "m4a" | "ogg" | "3gp" | "flac" | "opus" => "Audio",
        "mp4" | "webm" | "ogv" | "mov" | "mkv" => "Video",
        _ => return None,
    })
}

/// The part of a note a `#heading` or `#^block` subpath points at: a heading
/// with everything up to the next heading of the same or higher level, or the
/// paragraph that carries the block id.
pub fn section(text: &str, subpath: &str) -> Option<Range<usize>> {
    let doc = ofm::parse(text);
    if let Some(id) = subpath.strip_prefix('^') {
        let b = doc.block_ids.iter().find(|b| b.id == id)?;
        // Back to the start of the paragraph: a blank line or a heading ends it.
        let floor = doc.frontmatter.as_ref().map_or(0, |f| f.range.end);
        let mut start = text[..b.range.start].rfind('\n').map_or(0, |i| i + 1);
        while start > floor {
            let prev_start = text[..start - 1].rfind('\n').map_or(0, |i| i + 1);
            let prev = text[prev_start..start].trim();
            if prev.is_empty() || doc.headings.iter().any(|h| h.range.start == prev_start) {
                break;
            }
            start = prev_start;
        }
        let start = start.max(floor);
        let end = text[b.range.end..]
            .find('\n')
            .map_or(text.len(), |i| b.range.end + i);
        return Some(start..end);
    }
    let start = links::locate(text, subpath)?;
    let level = doc.headings.iter().find(|h| h.range.start == start)?.level;
    let end = doc
        .headings
        .iter()
        .find(|h| h.range.start > start && h.level <= level)
        .map_or(text.len(), |h| h.range.start);
    Some(start..end)
}

/// `> [!type]± Title` lines become `> **Title**`, as Obsidian shows a callout
/// (code blocks are left alone).
/// Obsidian's callout types (Help: "Callouts"), each with its aliases;
/// the first name is the one the reading view styles.
pub const CALLOUT_KINDS: &[&[&str]] = &[
    &["note"],
    &["abstract", "summary", "tldr"],
    &["info"],
    &["todo"],
    &["tip", "hint", "important"],
    &["success", "check", "done"],
    &["question", "help", "faq"],
    &["warning", "caution", "attention"],
    &["failure", "fail", "missing"],
    &["danger", "error"],
    &["bug"],
    &["example"],
    &["quote", "cite"],
];

/// The styled type of a callout; unknown types look like notes, as in
/// Obsidian.
pub fn callout_kind(kind: &str) -> &'static str {
    CALLOUT_KINDS
        .iter()
        .find(|names| names.iter().any(|n| n.eq_ignore_ascii_case(kind)))
        .map_or("note", |names| names[0])
}

fn callouts(text: &str, doc: &ofm::Document) -> Vec<(Range<usize>, String)> {
    let mut out = Vec::new();
    let mut fence: Option<&str> = None;
    let mut offset = 0;
    let body = doc.frontmatter.as_ref().map_or(0, |f| f.range.end);
    for raw in text.split_inclusive('\n') {
        let base = offset;
        offset += raw.len();
        if base < body {
            continue;
        }
        let line = raw.trim_end_matches(['\n', '\r']);
        let trimmed = line.trim_start();
        if let Some(f) = fence {
            if trimmed.starts_with(f) {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") {
            fence = Some("```");
            continue;
        }
        if trimmed.starts_with("~~~") {
            fence = Some("~~~");
            continue;
        }
        // Skip the quote markers.
        let mut i = 0;
        let b = line.as_bytes();
        let mut quoted = false;
        loop {
            while i < b.len() && b[i] == b' ' {
                i += 1;
            }
            if i < b.len() && b[i] == b'>' {
                quoted = true;
                i += 1;
            } else {
                break;
            }
        }
        if !quoted || !line[i..].starts_with("[!") {
            continue;
        }
        let Some(close) = line[i..].find(']') else {
            continue;
        };
        let kind = &line[i + 2..i + close];
        if kind.is_empty()
            || !kind
                .chars()
                .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
        {
            continue;
        }
        let mut rest = &line[i + close + 1..];
        rest = rest.strip_prefix(['+', '-']).unwrap_or(rest);
        let title = rest.trim();
        let title = if title.is_empty() {
            let mut c = kind.chars();
            c.next()
                .map(|f| {
                    f.to_uppercase()
                        .chain(c.flat_map(char::to_lowercase))
                        .collect()
                })
                .unwrap_or_default()
        } else {
            title.to_string()
        };
        // The title is its own paragraph, so the body starts below it.
        let markers = line[..i].trim_end();
        // A top-level callout becomes a styled block (`[!kind]` alone on
        // its line); nested ones stay quotes with a bold title.
        let top = markers == ">";
        let text = if top {
            format!("[!{}]\n> **{}**\n>", callout_kind(kind), escape(&title))
        } else {
            format!("**{}**\n{markers}", escape(&title))
        };
        out.push((base + i..base + line.len(), text));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx_with<'a>(table: &'a LinkTable, load: &'a dyn Fn(&str) -> Option<String>) -> Context<'a> {
        Context {
            table,
            load,
            mark: None,
            base: None,
            dataview: None,
            tasks: None,
        }
    }

    #[test]
    fn inline_code_copies_itself() {
        let table = LinkTable::new(["Note.md".to_string()]);
        let load = |_: &str| None;
        let cx = cx_with(&table, &load);
        let text = "Run `cargo test` or `` a`b ``, see [`x`](https://x.y).\n```\n`not this`\n```\n";
        let out = render(text, "Note.md", &cx).markdown;
        assert!(
            out.contains("Run [`cargo test`](rn:copy/cargo%20test) or [`` a`b ``](rn:copy/a%60b)"),
            "{out}"
        );
        assert!(
            out.contains("[`x`](https://x.y)") && out.contains("\n`not this`\n"),
            "{out}"
        );
        assert_eq!(parse_url("rn:copy/a%60b"), Target::Copy("a`b".into()));
    }

    #[test]
    fn base_blocks_and_embeds_go_through_the_renderer() {
        let text = "Intro\n```base\nviews:\n  - type: table\n```\n~~~js\n```base\n~~~\n![[Books.base#Shelf]]\n";
        let blocks = base_blocks(text);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].1, "views:\n  - type: table\n");
        assert_eq!(
            &text[blocks[0].0.clone()],
            "```base\nviews:\n  - type: table\n```\n"
        );
        let table = LinkTable::new(["Note.md".to_string(), "Books.base".to_string()]);
        let load = |p: &str| (p == "Books.base").then(|| "views: []".to_string());
        let base = |yaml: &str, view: Option<&str>, source: &str| {
            format!("BASE[{}|{}|{source}]", yaml.trim(), view.unwrap_or("-"))
        };
        let cx = Context {
            table: &table,
            load: &load,
            mark: None,
            base: Some(&base),
            dataview: None,
            tasks: None,
        };
        let out = render(text, "Note.md", &cx).markdown;
        assert!(
            out.contains("Intro\nBASE[views:\n  - type: table|-|Note.md]\n~~~js"),
            "{out}"
        );
        assert!(
            out.contains("](<rn:file/Books.base>)**\n\nBASE[views: []|Shelf|Note.md]"),
            "{out}"
        );
    }

    #[test]
    fn csv_embeds_become_tables() {
        let table = LinkTable::new(["Note.md".to_string(), "data/People.csv".to_string()]);
        let load = |p: &str| (p == "data/People.csv").then(|| "Name,Role\nAna|B,*x*\n".to_string());
        let cx = Context {
            table: &table,
            load: &load,
            mark: None,
            base: None,
            dataview: None,
            tasks: None,
        };
        let out = render(
            "Before\n![[People.csv]]\nIn text ![[People.csv]]\n",
            "Note.md",
            &cx,
        )
        .markdown;
        assert!(
            out.contains("**[People.csv](<rn:file/data/People.csv>)**\n\n| Name | Role |\n| --- | --- |\n| Ana\\|B | \\*x\\* |"),
            "{out}"
        );
        assert!(out.contains("In text [People.csv]"), "{out}");
    }

    #[test]
    fn dataview_blocks_and_inline_queries_go_through_the_renderer() {
        let text = "---\nx: `= no`\n---\nRating `= this.rating`, code `x = 1`, `$= js`\n```dataview\nLIST [[Ideas]]\n```\n```\n`= not here`\n```\n";
        let inline = inline_queries(text);
        assert_eq!(inline.len(), 1);
        assert_eq!(inline[0].1, "this.rating");
        assert_eq!(&text[inline[0].0.clone()], "`= this.rating`");
        let table = LinkTable::new(["Note.md".to_string(), "Ideas.md".to_string()]);
        let load = |_: &str| None;
        let dv = |q: &str, inline: bool, source: &str| {
            (format!("DV[{}|{inline}|{source}]", q.trim()), Vec::new())
        };
        let cx = Context {
            table: &table,
            load: &load,
            mark: None,
            base: None,
            dataview: Some(&dv),
            tasks: None,
        };
        let out = render(text, "Note.md", &cx).markdown;
        assert!(
            out.starts_with("Rating DV[this.rating|true|Note.md], code [`x = 1`](rn:copy/x%20%3D%201), [`$= js`](rn:copy/%24%3D%20js)\nDV[LIST [[Ideas]]|false|Note.md]\n```\n`= not here`"),
            "{out}"
        );
    }

    #[test]
    fn query_result_checkboxes_know_their_task() {
        let text = "Intro\n```tasks\nnot done\n```\nAfter [ ] text\n";
        let table = LinkTable::new(["Note.md".to_string()]);
        let load = |_: &str| None;
        let tasks = |_: &str, _: bool, _: &str| {
            (
                "- [ ] one\n    - [x] two\n\n*2 tasks*".to_string(),
                vec![("A.md".to_string(), 3), ("B/C.md".to_string(), 0)],
            )
        };
        let cx = Context {
            table: &table,
            load: &load,
            mark: None,
            base: None,
            dataview: None,
            tasks: Some(&tasks),
        };
        let r = render(text, "Note.md", &cx);
        let first = r.markdown.find("[ ] one").unwrap();
        let second = r.markdown.find("[x] two").unwrap();
        assert_eq!(r.task_origin(first), Some(("A.md", 3)));
        assert_eq!(r.task_origin(second), Some(("B/C.md", 0)));
        assert_eq!(r.task_origin(r.markdown.find("[ ] text").unwrap()), None);
    }

    #[test]
    fn task_lines_tick_in_place() {
        let t = "# T\r\n- [ ] a\r\n\t* [x] b\n> 1. [ ] c\nplain [ ]\n";
        assert_eq!(
            set_task_line(t, 1, true).unwrap(),
            "# T\r\n- [x] a\r\n\t* [x] b\n> 1. [ ] c\nplain [ ]\n"
        );
        assert_eq!(
            set_task_line(t, 2, false).unwrap(),
            "# T\r\n- [ ] a\r\n\t* [ ] b\n> 1. [ ] c\nplain [ ]\n"
        );
        assert_eq!(
            set_task_line(t, 3, true).unwrap(),
            "# T\r\n- [ ] a\r\n\t* [x] b\n> 1. [x] c\nplain [ ]\n"
        );
        assert_eq!(set_task_line(t, 4, true), None);
        assert_eq!(set_task_line(t, 0, true), None);
        assert_eq!(set_task_line(t, 9, true), None);
    }

    #[test]
    fn obsidian_syntax_becomes_plain_markdown() {
        let table = LinkTable::new(["Home.md", "Ideas.md", "img/pic.png", "doc.pdf"]);
        let load = |_: &str| None;
        let cx = cx_with(&table, &load);
        let src = "---\ntags: [a]\n---\n# Title\nSee [[Ideas#Later|later]], [[Ideas]] and [[Nope]].\n\
                   Tagged #todo ==bright== %%hidden%% end ^blk\n![[pic.png]] ![[doc.pdf]]\n\
                   ```\n[[Ideas]] #notatag\n```\n";
        let r = render(src, "Home.md", &cx);
        assert_eq!(r.properties[0].key, "tags");
        assert_eq!(
            r.markdown,
            "# Title\nSee [later](<rn:file/Ideas.md#Later>), [Ideas](<rn:file/Ideas.md>) and \
             [Nope](<rn:new/Nope>).\nTagged [\\#todo](rn:tag/todo) <mark>bright</mark>  end\n\
             ![pic.png](<rn:file/img/pic.png>) **PDF** [doc.pdf](<rn:file/doc.pdf>)\n```\n[[Ideas]] #notatag\n```\n"
        );
        assert_eq!(
            parse_url("rn:file/img/pic.png"),
            Target::File {
                path: "img/pic.png".into(),
                subpath: None
            }
        );
        assert_eq!(
            parse_url("rn:file/Ideas.md#Later%20on"),
            Target::File {
                path: "Ideas.md".into(),
                subpath: Some("Later on".into())
            }
        );
        assert_eq!(
            parse_url("rn:new/My%20Note"),
            Target::Missing {
                target: "My Note".into()
            }
        );
        assert_eq!(parse_url("rn:tag/a%2Fb"), Target::Tag("a/b".into()));
        assert_eq!(
            parse_url("https://x.y"),
            Target::External("https://x.y".into())
        );
    }

    #[test]
    fn copied_text_maps_back_to_the_note() {
        let table = LinkTable::new(["A.md"]);
        let load = |_: &str| None;
        let cx = cx_with(&table, &load);
        let src = "---\nx: 1\n---\n- [ ] one [[A]]\n- [x] two\n";
        let r = render(src, "A.md", &cx);
        let task = r.markdown.find("[x]").unwrap();
        assert_eq!(r.source_offset(task), Some(src.find("[x]").unwrap()));
        let link = r.markdown.find("rn:file").unwrap();
        assert_eq!(r.source_offset(link), None);
    }

    #[test]
    fn note_embeds_are_quoted_and_sections_cut() {
        let table = LinkTable::new(["A.md", "B.md"]);
        let b = "intro\n## Part\nin part ^p1\n\nnext para\n## Other\nlater\n";
        let load = move |p: &str| (p == "B.md").then(|| b.to_string());
        let cx = cx_with(&table, &load);
        let r = render("x\n![[B#Part]]\ny\n", "A.md", &cx);
        assert_eq!(
            r.markdown,
            "x\n> **[B \\> Part](<rn:file/B.md#Part>)**\n>\n> ## Part\n> in part\n>\n> next para\ny\n"
        );
        let r = render("![[B#^p1]]", "A.md", &cx);
        assert_eq!(
            r.markdown,
            "> **[B \\> ^p1](<rn:file/B.md#%5Ep1>)**\n>\n> in part"
        );
        // Self-embeds do not recurse forever.
        let load_self = |_: &str| Some("![[A]]".to_string());
        let cx = cx_with(&table, &load_self);
        let r = render("![[A]]", "A.md", &cx);
        assert_eq!(r.markdown, "[A](<rn:file/A.md>)");
    }

    #[test]
    fn file_embeds_are_labelled_links() {
        let table = LinkTable::new(["A.md", "doc.pdf", "talk.mp3", "data.csv"]);
        let load = |_: &str| None;
        let cx = cx_with(&table, &load);
        let r = render("![[doc.pdf]] ![[talk.mp3]] ![[data.csv]]", "A.md", &cx);
        assert_eq!(
            r.markdown,
            "**PDF** [doc.pdf](<rn:file/doc.pdf>) **Audio** [talk.mp3](<rn:file/talk.mp3>) \
             [data.csv](<rn:file/data.csv>)"
        );
    }

    #[test]
    fn media_alone_on_a_line_becomes_a_block() {
        let table = LinkTable::new(["A.md", "doc.pdf", "talk.mp3", "clip.mp4"]);
        let load = |_: &str| None;
        let cx = cx_with(&table, &load);
        let r = render(
            "![[doc.pdf#page=3]]\n![[talk.mp3]]\n![[clip.mp4]]\n",
            "A.md",
            &cx,
        );
        assert_eq!(
            r.markdown,
            "````rn-media\npdf\ndoc.pdf\npage=3\n````\n````rn-media\naudio\ntalk.mp3\n\n````\n````rn-media\nvideo\nclip.mp4\n\n````\n"
        );
        assert_eq!(
            media_block("pdf\ndoc.pdf\npage=3"),
            Some(("pdf", "doc.pdf", "page=3"))
        );
        assert_eq!(pdf_start_page("page=3"), 2);
        assert_eq!(pdf_start_page(""), 0);
    }

    #[test]
    fn output_offsets_follow_the_note() {
        let table = LinkTable::new(["A.md", "B.md"]);
        let load = |_: &str| None;
        let cx = cx_with(&table, &load);
        let text = "---\ntags: [a]\n---\nSee [[B]] now.\n## Later\nx\n";
        let r = render(text, "A.md", &cx);
        let at = text.find("## Later").unwrap();
        let out = r.output_offset(at).unwrap();
        assert!(r.markdown[out..].starts_with("## Later"));
        // Inside a replaced link: the text after it.
        let link = text.find("[[B]]").unwrap() + 2;
        assert!(r.markdown[r.output_offset(link).unwrap()..].starts_with(" now."));
    }

    #[test]
    fn excalidraw_notes_become_one_drawing_block() {
        let note = "---\nexcalidraw-plugin: parsed\ntags: [excalidraw]\n---\n==⚠  Switch to EXCALIDRAW VIEW ⚠==\n\n# Excalidraw Data\n## Text Elements\nHi ^abc\n\n%%\n## Drawing\n```compressed-json\nN4Ig\nLgng\n```\n%%\n";
        assert_eq!(
            excalidraw_drawing(note),
            Some(("compressed-json".into(), "N4Ig\nLgng".into()))
        );
        let table = LinkTable::new(Vec::<String>::new());
        let load = |_: &str| None;
        let r = render(note, "D.excalidraw.md", &cx_with(&table, &load));
        assert_eq!(
            r.markdown,
            "````excalidraw\ncompressed-json\nN4Ig\nLgng\n````\n"
        );
        assert!(r.properties.is_empty());
        // A plain note that mentions a drawing is left alone.
        assert_eq!(
            excalidraw_drawing("---\ntags: x\n---\n## Drawing\n```json\n{}\n```\n"),
            None
        );
    }

    #[test]
    fn callouts_get_a_title() {
        let table = LinkTable::new(["A.md"]);
        let load = |_: &str| None;
        let cx = cx_with(&table, &load);
        let r = render(
            "> [!caution]- Careful\n> body\n\n> [!custom]\n> x\n\n> > [!tip]\n> > y\n",
            "A.md",
            &cx,
        );
        assert_eq!(
            r.markdown,
            "> [!warning]\n> **Careful**\n>\n> body\n\n> [!note]\n> **Custom**\n>\n> x\n\n> > **Tip**\n> >\n> > y\n"
        );
    }
}
