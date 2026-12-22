//! What Dataview reads from each note beyond the Bases data: fields
//! (frontmatter, then inline `Key:: value`, `[key:: value]` and
//! `(key:: value)`; Help page "Adding Metadata"), list items and tasks
//! (page "Metadata on Tasks and Lists", with the date shorthands), aliases
//! and `file.day`.

use crate::value::{Link, Value, parse_date, parse_duration};
use bases::FileInput;
use bases::value::Date;
use rayon::prelude::*;
use std::sync::Arc;

#[derive(Debug, Clone, Default)]
pub struct Item {
    /// 0-based line of the item.
    pub line: u32,
    pub line_count: u32,
    /// The character in `[ ]` for tasks.
    pub status: Option<char>,
    pub text: String,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    /// The heading above the item.
    pub section: Option<String>,
    pub tags: Vec<String>,
    pub outlinks: Vec<Arc<Link>>,
    pub fields: Vec<(String, Value)>,
    pub block_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Page {
    pub is_note: bool,
    /// Frontmatter, then inline fields; a key written twice holds a list.
    pub fields: Vec<(String, Value)>,
    pub items: Vec<Item>,
    pub aliases: Vec<String>,
    pub day: Option<Date>,
    /// Links and embeds in the body and properties, as written.
    pub outlinks: Vec<Arc<Link>>,
}

pub struct Pages {
    pub pages: Vec<Page>,
}

/// Task date shorthands: (emoji, field).
const SHORTHANDS: &[(&str, &str)] = &[
    ("📅", "due"),
    ("🗓️", "due"),
    ("🗓", "due"),
    ("✅", "completion"),
    ("➕", "created"),
    ("🛫", "start"),
    ("⏳", "scheduled"),
];

impl Pages {
    /// Reads every note of `inputs` (the same list `data` was built from).
    pub fn build(data: &bases::Data, inputs: &[FileInput]) -> Pages {
        let pages = inputs
            .par_iter()
            .enumerate()
            .map(|(i, f)| read_page(data, i as u32, f))
            .collect();
        Pages { pages }
    }

    pub fn get(&self, i: u32) -> Option<&Page> {
        self.pages.get(i as usize)
    }
}

fn to_link(
    data: &bases::Data,
    from: u32,
    target: &str,
    display: Option<String>,
    embed: bool,
) -> Link {
    let (path_part, sub) = match target.split_once('#') {
        Some((p, s)) => (p, Some(s.to_string()).filter(|s| !s.is_empty())),
        None => (target, None),
    };
    let file = if path_part.trim().is_empty() {
        Some(from)
    } else {
        data.find(path_part, from)
    };
    Link {
        path: file.map_or_else(
            || path_part.trim().to_string(),
            |f| data.files[f as usize].path.clone(),
        ),
        subpath: sub,
        display,
        embed,
        file,
    }
}

/// A Bases value (frontmatter) as a Dataview value: text that reads as a
/// duration becomes one.
fn convert(data: &bases::Data, from: u32, v: &bases::Value) -> Value {
    use bases::Value as B;
    match v {
        B::Null => Value::Null,
        B::Bool(b) => Value::Bool(*b),
        B::Number(n) => Value::Number(*n),
        B::String(s) => match parse_duration(s) {
            Some(d) if s.chars().any(|c| c.is_alphabetic()) => Value::Duration(d),
            _ => Value::String(s.clone()),
        },
        B::Date(d) => Value::Date(*d),
        B::Duration(d) => Value::Duration(*d),
        B::List(l) => Value::list(l.iter().map(|x| convert(data, from, x)).collect()),
        B::Object(o) => Value::object(
            o.iter()
                .map(|(k, x)| (k.clone(), convert(data, from, x)))
                .collect(),
        ),
        B::Link(l) => Value::Link(Arc::new(to_link(
            data,
            from,
            &l.target,
            l.display.clone(),
            false,
        ))),
        B::File(f) => Value::Page(*f),
        B::Regex(r) => Value::str(r.source.clone()),
        B::Html(s) | B::Image(s) | B::Icon(s) => Value::String(s.clone()),
    }
}

/// An inline field's value (page "Types of Metadata"): a link, a date, a
/// duration, a number, a boolean, a list of quoted values, else text.
pub fn inline_value(data: &bases::Data, from: u32, text: &str) -> Value {
    let t = text.trim();
    if t.is_empty() {
        return Value::Null;
    }
    if t.starts_with('"') {
        let parts = split_top(t);
        if parts.len() > 1 || (parts.len() == 1 && parts[0].ends_with('"') && parts[0].len() >= 2) {
            let items: Vec<Value> = parts
                .iter()
                .map(|p| {
                    let p = p.trim();
                    match p.strip_prefix('"').and_then(|p| p.strip_suffix('"')) {
                        Some(inner) => Value::str(inner),
                        None => inline_value(data, from, p),
                    }
                })
                .collect();
            return if items.len() == 1 {
                items.into_iter().next().unwrap_or(Value::Null)
            } else {
                Value::list(items)
            };
        }
    }
    if let Some(inner) = t.strip_prefix("[[").and_then(|r| r.strip_suffix("]]"))
        && !inner.contains("]]")
    {
        let (target, display) = match inner.split_once('|') {
            Some((a, b)) => (a, Some(b.to_string())),
            None => (inner, None),
        };
        return Value::Link(Arc::new(to_link(data, from, target, display, false)));
    }
    if let Some(d) = parse_date(t) {
        return Value::Date(d);
    }
    if let Ok(n) = t.parse::<f64>()
        && t.bytes()
            .all(|c| c.is_ascii_digit() || c == b'.' || c == b'-')
    {
        return Value::Number(n);
    }
    match t {
        "true" => return Value::Bool(true),
        "false" => return Value::Bool(false),
        _ => {}
    }
    if let Some(d) = parse_duration(t) {
        return Value::Duration(d);
    }
    Value::str(t)
}

/// Splits on commas outside quotes and links.
fn split_top(t: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut quoted, mut depth, mut start) = (false, 0i32, 0);
    let b = t.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => quoted = !quoted,
            b'[' if !quoted => depth += 1,
            b']' if !quoted => depth -= 1,
            b',' if !quoted && depth <= 0 => {
                out.push(&t[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&t[start..]);
    out
}

/// Inline fields in one line: (key, value text, byte range in the line).
pub fn inline_fields(line: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let b = line.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let open = b[i];
        if (open == b'[' && !line[i..].starts_with("[[") && !(i > 0 && b[i - 1] == b'['))
            || open == b'('
        {
            let close = if open == b'[' { b']' } else { b')' };
            // The matching close, skipping nested brackets.
            let mut depth = 0;
            let mut j = i;
            let mut end = None;
            while j < b.len() {
                if b[j] == open {
                    depth += 1;
                } else if b[j] == close {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(j);
                        break;
                    }
                }
                j += 1;
            }
            if let Some(end) = end {
                let inner = &line[i + 1..end];
                if let Some(sep) = inner.find("::") {
                    let key = inner[..sep].trim();
                    if valid_key(key) {
                        out.push((clean_key(key), inner[sep + 2..].trim().to_string()));
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    if !out.is_empty() {
        return out;
    }
    // `Key:: value` taking the whole line (after a list marker or a task box).
    let body = strip_marker(line).1;
    let body = strip_box(body).1;
    if let Some(sep) = body.find("::") {
        let key = body[..sep].trim();
        if valid_key(key) && !key.contains(['[', ']', '(', ')']) {
            out.push((clean_key(key), body[sep + 2..].trim().to_string()));
        }
    }
    out
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 150 && !key.contains('`') && !key.contains("::")
}

/// The key as written, without `**`/`_`/`~~` formatting.
fn clean_key(key: &str) -> String {
    key.trim_matches(['*', '_', '~']).trim().to_string()
}

/// (indent columns, rest) after a list marker, or (0, line) without one.
fn strip_marker(line: &str) -> (Option<usize>, &str) {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let lead = &line[..line.len() - trimmed.len()];
    let indent: usize = lead.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
    let b = trimmed.as_bytes();
    let after = if matches!(b.first(), Some(b'-' | b'*' | b'+')) {
        1
    } else {
        let n = b.iter().take_while(|c| c.is_ascii_digit()).count();
        if n > 0 && n <= 9 && matches!(b.get(n), Some(b'.' | b')')) {
            n + 1
        } else {
            return (None, line);
        }
    };
    match b.get(after) {
        None => (Some(indent), ""),
        Some(b' ' | b'\t') => (
            Some(indent),
            trimmed[after + 1..].trim_start_matches([' ', '\t']),
        ),
        _ => (None, line),
    }
}

/// (status, rest) for `[x] rest`.
fn strip_box(text: &str) -> (Option<char>, &str) {
    let mut chars = text.char_indices();
    if let (Some((_, '[')), Some((_, c)), Some((k, ']'))) =
        (chars.next(), chars.next(), chars.next())
    {
        let rest = &text[k + 1..];
        if rest.is_empty() || rest.starts_with([' ', '\t']) {
            return (Some(c), rest.trim_start_matches([' ', '\t']));
        }
    }
    (None, text)
}

fn push_field(fields: &mut Vec<(String, Value)>, key: String, value: Value) {
    if let Some((_, existing)) = fields.iter_mut().find(|(k, _)| *k == key) {
        let mut items = match std::mem::replace(existing, Value::Null) {
            Value::List(l) => (*l).clone(),
            v => vec![v],
        };
        match value {
            Value::List(l) => items.extend(l.iter().cloned()),
            v => items.push(v),
        }
        *existing = Value::list(items);
    } else {
        fields.push((key, value));
    }
}

/// `yyyy-mm-dd` or `yyyymmdd` in a file name.
fn day_in_name(name: &str) -> Option<Date> {
    let b = name.as_bytes();
    for i in 0..b.len() {
        // `get`: `i` may fall inside a multi-byte character (é, —).
        if let Some(part) = name.get(i..i + 10)
            && let Some(d) = parse_date(part)
            && !d.time
            && b[i + 7] == b'-'
        {
            return Some(d);
        }
        if i + 8 <= b.len() && b[i..i + 8].iter().all(u8::is_ascii_digit) {
            let s = &name[i..i + 8];
            if let Some(d) = parse_date(&format!("{}-{}-{}", &s[..4], &s[4..6], &s[6..])) {
                return Some(d);
            }
        }
    }
    None
}

fn read_page(data: &bases::Data, idx: u32, f: &FileInput) -> Page {
    let file = &data.files[idx as usize];
    let mut page = Page {
        is_note: file.ext.eq_ignore_ascii_case("md"),
        ..Page::default()
    };
    for (k, v) in &file.props {
        push_field(&mut page.fields, k.clone(), convert(data, idx, v));
    }
    let Some(text) = f.text else {
        page.day = day_in_name(&file.basename);
        return page;
    };
    let parsed;
    let doc = match f.doc {
        Some(d) => d,
        None => {
            parsed = ofm::parse(text);
            &parsed
        }
    };
    if let Some(fm) = &doc.frontmatter {
        page.aliases = fm.aliases.clone();
    }
    for l in &doc.links {
        if l.target.contains("://") {
            continue;
        }
        let target = match &l.subpath {
            Some(s) => format!("{}#{s}", l.target),
            None => l.target.clone(),
        };
        page.outlinks.push(Arc::new(to_link(
            data,
            idx,
            &target,
            l.alias.clone(),
            l.embed,
        )));
    }
    for v in file.props.iter().map(|(_, v)| v) {
        props_links(data, idx, v, &mut page.outlinks);
    }

    let body = doc.frontmatter.as_ref().map_or(0, |fm| fm.range.end);
    let mut fence: Option<String> = None;
    let mut offset = 0;
    let mut section: Option<String> = None;
    // Open list items: (indent, index).
    let mut stack: Vec<(usize, u32)> = Vec::new();
    for (line_no, raw) in text.split_inclusive('\n').enumerate() {
        let start = offset;
        offset += raw.len();
        if start < body {
            continue;
        }
        let line = raw.trim_end_matches(['\n', '\r']);
        let trimmed = line.trim_start();
        if let Some(f) = &fence {
            if trimmed.starts_with(f.as_str()) {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = Some(trimmed[..3].to_string());
            stack.clear();
            continue;
        }
        if let Some(h) = doc.headings.iter().find(|h| h.range.start == start) {
            section = Some(h.text.clone());
            stack.clear();
            continue;
        }
        let fields = inline_fields(line);
        for (k, v) in &fields {
            let value = inline_value(data, idx, v);
            push_field(&mut page.fields, k.clone(), value);
        }
        let (indent, rest) = strip_marker(line);
        let Some(indent) = indent else {
            if trimmed.is_empty() {
                continue;
            }
            if line.starts_with([' ', '\t'])
                && let Some(&(_, last)) = stack.last()
            {
                page.items[last as usize].line_count += 1;
                continue;
            }
            stack.clear();
            continue;
        };
        let (status, text_part) = strip_box(rest);
        while stack.last().is_some_and(|&(ind, _)| ind >= indent) {
            stack.pop();
        }
        let parent = stack.last().map(|&(_, p)| p);
        let index = page.items.len() as u32;
        let range = start..start + line.len();
        let mut item = Item {
            line: line_no as u32,
            line_count: 1,
            status,
            parent,
            section: section.clone(),
            ..Item::default()
        };
        let mut shown = text_part.to_string();
        if let Some(b) = doc
            .block_ids
            .iter()
            .find(|b| b.range.start >= range.start && b.range.end <= range.end)
        {
            item.block_id = Some(b.id.clone());
            if let Some(p) = shown.rfind(&format!("^{}", b.id)) {
                shown.truncate(p);
                shown = shown.trim_end().to_string();
            }
        }
        item.text = shown;
        for t in doc
            .tags
            .iter()
            .filter(|t| t.range.start >= range.start && t.range.end <= range.end)
        {
            item.tags.push(format!("#{}", t.name));
        }
        for l in doc
            .links
            .iter()
            .filter(|l| l.range.start >= range.start && l.range.end <= range.end)
        {
            if l.target.contains("://") {
                continue;
            }
            let target = match &l.subpath {
                Some(s) => format!("{}#{s}", l.target),
                None => l.target.clone(),
            };
            item.outlinks.push(Arc::new(to_link(
                data,
                idx,
                &target,
                l.alias.clone(),
                l.embed,
            )));
        }
        for (k, v) in fields {
            let value = inline_value(data, idx, &v);
            push_field(&mut item.fields, k, value);
        }
        for (emoji, field) in SHORTHANDS {
            if let Some(p) = text_part.find(emoji) {
                let after = text_part[p + emoji.len()..].trim_start_matches(['\u{fe0f}', ' ']);
                if let Some(d) = after.get(..10).and_then(parse_date) {
                    push_field(&mut item.fields, field.to_string(), Value::Date(d));
                }
            }
        }
        if let Some(p) = parent {
            page.items[p as usize].children.push(index);
        }
        page.items.push(item);
        stack.push((indent, index));
    }
    page.day = day_in_name(&file.basename).or_else(|| {
        page.fields.iter().find_map(|(k, v)| match v {
            Value::Date(d) if k.eq_ignore_ascii_case("date") => Some(*d),
            _ => None,
        })
    });
    page
}

fn props_links(data: &bases::Data, idx: u32, v: &bases::Value, out: &mut Vec<Arc<Link>>) {
    match v {
        bases::Value::Link(l) => out.push(Arc::new(to_link(
            data,
            idx,
            &l.target,
            l.display.clone(),
            false,
        ))),
        bases::Value::List(items) => items.iter().for_each(|i| props_links(data, idx, i, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_inline_fields() {
        let f = inline_fields("Basic Field:: Some random Value");
        assert_eq!(f, vec![("Basic Field".into(), "Some random Value".into())]);
        let f = inline_fields("I'd rate it [rating:: 9] and (mood:: happy) [[not a field]]");
        assert_eq!(f.len(), 2);
        assert_eq!(f[1], ("mood".into(), "happy".into()));
        let f = inline_fields("- [ ] task [due:: [[2024-01-01]]]");
        assert_eq!(f, vec![("due".into(), "[[2024-01-01]]".into())]);
        assert_eq!(inline_fields("**Bold Field**:: x")[0].0, "Bold Field");
        assert!(inline_fields("a: b").is_empty());
        assert!(inline_fields("see https://x.y").is_empty());
    }

    #[test]
    fn markers_and_boxes() {
        assert_eq!(strip_marker("  - item").0, Some(2));
        assert_eq!(strip_marker("\t1. item").1, "item");
        assert_eq!(strip_marker("-item").0, None);
        assert_eq!(strip_box("[x] done"), (Some('x'), "done"));
        assert_eq!(strip_box("[link](x)").0, None);
        assert!(day_in_name("2021-04-16").is_some());
        assert!(day_in_name("Journal 20210416").is_some());
        assert!(day_in_name("Note").is_none());
        // Multi-byte characters before, inside and after the date.
        assert!(day_in_name("Café — notas de la reunión").is_none());
        assert!(day_in_name("Reunión — 2021-04-16").is_some());
        assert!(day_in_name("Diário 2021-04-16 — São Paulo").is_some());
        assert!(day_in_name("ñ2021-04-1ñ").is_none());
    }
}
