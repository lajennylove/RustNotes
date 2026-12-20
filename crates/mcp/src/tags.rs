//! Tag validation and tag edits in frontmatter and note bodies.
//!
//! Same rules and results as obsidian-mcp, with one deliberate difference:
//! obsidian-mcp re-serialises the whole frontmatter when it changes tags
//! (`aliases: [Start]` becomes `aliases: [ Start ]`). Here only the `tags:` block
//! is rewritten and every other frontmatter byte is kept.

use crate::error::ToolFailure;
use std::ops::Range;

pub const MAX_TAGS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Location {
    Frontmatter,
    Content,
    Both,
}

impl Location {
    fn frontmatter(self) -> bool {
        matches!(self, Location::Frontmatter | Location::Both)
    }
    fn content(self) -> bool {
        matches!(self, Location::Content | Location::Both)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Normalization {
    Preserve,
    Lowercase,
    Kebab,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Add,
    Remove,
}

fn invalid_tag(input: &str) -> ToolFailure {
    ToolFailure::new(
        "INVALID_ARGUMENT",
        format!(
            "Invalid tag '{input}'. Tags cannot contain spaces and must contain a non-numeric character."
        ),
    )
}

/// Checks a tag and returns it without a leading `#`.
pub fn validate_tag(input: &str) -> Result<String, ToolFailure> {
    let tag = input.strip_prefix('#').unwrap_or(input);
    let ok = !tag.is_empty()
        && tag.encode_utf16().count() <= 200
        && tag.chars().all(ofm::is_tag_char)
        && tag.chars().any(|c| c != '/' && !c.is_numeric())
        && !tag.starts_with('/')
        && !tag.ends_with('/')
        && !tag.contains("//");
    if ok {
        Ok(tag.to_string())
    } else {
        Err(invalid_tag(input))
    }
}

pub fn normalize_tag(tag: &str, mode: Normalization) -> Result<String, ToolFailure> {
    let tag = validate_tag(tag)?;
    Ok(match mode {
        Normalization::Preserve => tag,
        Normalization::Lowercase => tag.to_lowercase(),
        Normalization::Kebab => tag
            .split('/')
            .map(|part| {
                let mut out = String::new();
                let mut prev: Option<char> = None;
                for c in part.chars() {
                    if c.is_uppercase()
                        && prev.is_some_and(|p| p.is_lowercase() || p.is_ascii_digit())
                    {
                        out.push('-');
                    }
                    out.push(c);
                    prev = Some(c);
                }
                // Each run of underscores becomes one hyphen.
                let mut collapsed = String::new();
                let mut in_run = false;
                for c in out.chars() {
                    if c == '_' {
                        if !in_run {
                            collapsed.push('-');
                        }
                        in_run = true;
                    } else {
                        collapsed.push(c);
                        in_run = false;
                    }
                }
                collapsed.to_lowercase()
            })
            .collect::<Vec<_>>()
            .join("/"),
    })
}

pub fn validate_pattern(p: &str) -> Result<(), ToolFailure> {
    if p.is_empty()
        || p.chars().count() > 200
        || p.chars().any(char::is_whitespace)
        || p.contains("**")
    {
        return Err(ToolFailure::new(
            "INVALID_ARGUMENT",
            "Tag patterns must be 1-200 characters with single '*' wildcards.",
        ));
    }
    Ok(())
}

/// Case-insensitive glob match where `*` matches any run of characters.
pub fn wildcard_match(pattern: &str, value: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let v: Vec<char> = value.to_lowercase().chars().collect();
    let (mut pi, mut vi) = (0, 0);
    let (mut star, mut checkpoint) = (None, 0);
    while vi < v.len() {
        if pi < p.len() && p[pi] == v[vi] {
            pi += 1;
            vi += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            checkpoint = vi;
        } else if let Some(s) = star {
            pi = s + 1;
            checkpoint += 1;
            vi = checkpoint;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn matches_selection(
    candidate: &str,
    tags: &[String],
    patterns: &[String],
    children: bool,
) -> bool {
    let lower = candidate.to_lowercase();
    tags.iter().any(|t| {
        let t = t.to_lowercase();
        lower == t || (children && lower.starts_with(&format!("{t}/")))
    }) || patterns.iter().any(|p| wildcard_match(p, candidate))
}

fn unique_ci(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    values
        .into_iter()
        .filter(|v| seen.insert(v.to_lowercase()))
        .collect()
}

fn contains_ci(values: &[String], candidate: &str) -> bool {
    let c = candidate.to_lowercase();
    values.iter().any(|v| v.to_lowercase() == c)
}

fn newline_of(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// Byte offsets of a frontmatter block.
#[derive(Debug, Clone, Copy)]
struct Bounds {
    /// Where the line after the opening `---` starts.
    yaml_start: usize,
    /// Where the closing `---` line starts.
    yaml_end: usize,
    /// Just after the closing line.
    block_end: usize,
}

fn frontmatter_bounds(text: &str) -> Option<Bounds> {
    let bom = if text.starts_with('\u{feff}') { 3 } else { 0 };
    let first_nl = text[bom..].find('\n')? + bom;
    if text[bom..first_nl].trim_end_matches('\r') != "---" {
        return None;
    }
    let mut pos = first_nl + 1;
    for line in text[first_nl + 1..].split_inclusive('\n') {
        if line.trim_end_matches(['\n', '\r']) == "---" {
            return Some(Bounds {
                yaml_start: first_nl + 1,
                yaml_end: pos,
                block_end: pos + line.len(),
            });
        }
        pos += line.len();
    }
    None
}

/// The `tags:` key line and its indented or `-` continuation lines.
fn tags_block(text: &str, b: Bounds) -> Option<Range<usize>> {
    let mut pos = b.yaml_start;
    let mut start = None;
    for line in text[b.yaml_start..b.yaml_end].split_inclusive('\n') {
        let content = line.trim_end_matches(['\n', '\r']);
        match start {
            None => {
                if let Some(rest) = content.strip_prefix("tags") {
                    if rest.trim_start().starts_with(':') {
                        start = Some(pos);
                    }
                }
            }
            Some(s) => {
                let continues = !content.trim().is_empty()
                    && (content.starts_with([' ', '\t']) || content.starts_with('-'));
                if !continues {
                    return Some(s..pos);
                }
            }
        }
        pos += line.len();
    }
    start.map(|s| s..b.yaml_end)
}

fn unquote(s: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = s.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            return inner;
        }
    }
    s
}

fn strip_comment(value: &str) -> &str {
    if value.starts_with('#') {
        return "";
    }
    value.split(" #").next().unwrap_or(value).trim()
}

fn is_yaml_non_string(s: &str) -> bool {
    matches!(
        s,
        "" | "~"
            | "null"
            | "Null"
            | "NULL"
            | "true"
            | "True"
            | "TRUE"
            | "false"
            | "False"
            | "FALSE"
    ) || s.parse::<f64>().is_ok()
        || s.starts_with("0x")
        || s.starts_with("0o")
        || matches!(
            s.to_lowercase().as_str(),
            ".inf" | "-.inf" | "+.inf" | ".nan"
        )
}

fn invalid_frontmatter() -> ToolFailure {
    ToolFailure::new(
        "INVALID_FRONTMATTER",
        "The note has invalid YAML frontmatter.",
    )
}

/// Tags listed under the frontmatter `tags:` key.
fn read_block_tags(block: &str) -> Result<Vec<String>, ToolFailure> {
    let mut lines = block.lines();
    let first = lines.next().unwrap_or("");
    let value = strip_comment(first.split_once(':').map_or("", |(_, v)| v.trim()));
    let raw: Vec<String> = if value.is_empty() {
        lines
            .filter_map(|l| l.trim_start().strip_prefix('-'))
            .map(|v| unquote(strip_comment(v.trim())).to_string())
            .filter(|v| !v.is_empty())
            .collect()
    } else if let Some(inner) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        inner
            .split(',')
            .map(|v| unquote(v.trim()).to_string())
            .filter(|v| !v.is_empty())
            .collect()
    } else if value.starts_with('[') {
        return Err(invalid_frontmatter());
    } else if is_yaml_non_string(value) {
        Vec::new()
    } else {
        unquote(value)
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    };
    raw.iter()
        .map(|t| validate_tag(t).map_err(|_| invalid_frontmatter()))
        .collect()
}

pub fn read_frontmatter_tags(text: &str) -> Result<Vec<String>, ToolFailure> {
    let Some(b) = frontmatter_bounds(text) else {
        return Ok(Vec::new());
    };
    match tags_block(text, b) {
        Some(r) => read_block_tags(&text[r]),
        None => Ok(Vec::new()),
    }
}

fn yaml_item(tag: &str) -> String {
    if is_yaml_non_string(tag) || tag == "-" {
        format!("\"{tag}\"")
    } else {
        tag.to_string()
    }
}

/// Replaces the frontmatter tag list, creating frontmatter when needed.
fn write_frontmatter_tags(text: &str, tags: &[String]) -> String {
    let nl = newline_of(text);
    let block = if tags.is_empty() {
        String::new()
    } else {
        let items: Vec<String> = tags
            .iter()
            .map(|t| format!("  - {}{nl}", yaml_item(t)))
            .collect();
        format!("tags:{nl}{}", items.concat())
    };
    match frontmatter_bounds(text) {
        Some(b) => match tags_block(text, b) {
            Some(r) => {
                // Keep the block's original line ending when it was the last line before `---`.
                format!("{}{}{}", &text[..r.start], block, &text[r.end..])
            }
            None => format!("{}{}{}", &text[..b.yaml_end], block, &text[b.yaml_end..]),
        },
        None => {
            if tags.is_empty() {
                return text.to_string();
            }
            let bom = if text.starts_with('\u{feff}') {
                "\u{feff}"
            } else {
                ""
            };
            format!("{bom}---{nl}{block}---{nl}{}", &text[bom.len()..])
        }
    }
}

/// Where the body starts (after frontmatter), and the inline tags in it.
fn inline_tags(text: &str) -> (usize, Vec<ofm::Tag>) {
    let body_start = frontmatter_bounds(text).map_or(0, |b| b.block_end);
    let tags = ofm::parse(text)
        .tags
        .into_iter()
        .filter(|t| t.range.start >= body_start)
        .collect();
    (body_start, tags)
}

/// Replaces byte ranges (sorted, non-overlapping) in `text`.
fn splice(text: &str, edits: &[(Range<usize>, String)]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (r, s) in edits {
        out.push_str(&text[last..r.start]);
        out.push_str(s);
        last = r.end;
    }
    out.push_str(&text[last..]);
    out
}

pub struct MutateOptions<'a> {
    pub op: Op,
    pub tags: &'a [String],
    pub patterns: &'a [String],
    pub location: Location,
    pub position_start: bool,
    pub normalization: Normalization,
    pub include_children: bool,
}

/// Adds or removes tags in one note. Returns the new text and the changed tags, sorted.
pub fn mutate_tags(text: &str, o: &MutateOptions) -> Result<(String, Vec<String>), ToolFailure> {
    if o.tags.len() > MAX_TAGS {
        return Err(ToolFailure::new(
            "INVALID_ARGUMENT",
            format!("At most {MAX_TAGS} tags may be supplied."),
        ));
    }
    let tags = unique_ci(
        o.tags
            .iter()
            .map(|t| normalize_tag(t, o.normalization))
            .collect::<Result<Vec<_>, _>>()?,
    );
    for p in o.patterns {
        validate_pattern(p)?;
    }
    let mut text = text.to_string();
    let mut changed: Vec<String> = Vec::new();

    if o.location.frontmatter() {
        let before = read_frontmatter_tags(&text)?;
        let after: Vec<String> = match o.op {
            Op::Add => unique_ci(before.iter().cloned().chain(tags.iter().cloned())),
            Op::Remove => before
                .iter()
                .filter(|t| {
                    let remove = matches_selection(t, &tags, o.patterns, o.include_children);
                    if remove {
                        changed.push((*t).clone());
                    }
                    !remove
                })
                .cloned()
                .collect(),
        };
        if o.op == Op::Add {
            changed.extend(after.iter().filter(|t| !contains_ci(&before, t)).cloned());
        }
        if before != after {
            text = write_frontmatter_tags(&text, &after);
        }
    }

    if o.location.content() {
        let (body_start, found) = inline_tags(&text);
        match o.op {
            Op::Add => {
                let existing: Vec<String> = found.iter().map(|t| t.name.clone()).collect();
                let additions: Vec<String> = tags
                    .iter()
                    .filter(|t| !contains_ci(&existing, t))
                    .cloned()
                    .collect();
                if !additions.is_empty() {
                    let nl = newline_of(&text);
                    let line = additions
                        .iter()
                        .map(|t| format!("#{t}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    let (head, body) = text.split_at(body_start);
                    text = if o.position_start {
                        format!("{head}{line}{nl}{body}")
                    } else {
                        let sep = if !body.is_empty() && !body.ends_with(nl) {
                            nl
                        } else {
                            ""
                        };
                        format!("{head}{body}{sep}{line}{nl}")
                    };
                    changed.extend(additions);
                }
            }
            Op::Remove => {
                let edits: Vec<(Range<usize>, String)> = found
                    .iter()
                    .filter(|t| matches_selection(&t.name, &tags, o.patterns, o.include_children))
                    .map(|t| {
                        changed.push(t.name.clone());
                        (t.range.clone(), String::new())
                    })
                    .collect();
                text = splice(&text, &edits);
            }
        }
    }

    changed.sort();
    changed.dedup();
    Ok((text, changed))
}

/// Renames a tag (and optionally its children) in one note.
/// Returns the new text and the number of replacements.
pub fn rename_tag(
    text: &str,
    old_tag: &str,
    new_tag: &str,
    location: Location,
    include_children: bool,
    normalization: Normalization,
) -> Result<(String, usize), ToolFailure> {
    let old = normalize_tag(old_tag, normalization)?;
    let new = normalize_tag(new_tag, normalization)?;
    let old_lower = old.to_lowercase();
    let mut replacements = 0;
    let mut replace = |value: &str| -> String {
        let lower = value.to_lowercase();
        if lower == old_lower {
            replacements += 1;
            return new.clone();
        }
        if include_children && lower.starts_with(&format!("{old_lower}/")) {
            replacements += 1;
            let rest: String = value.chars().skip(old.chars().count()).collect();
            return format!("{new}{rest}");
        }
        value.to_string()
    };

    let mut text = text.to_string();
    if location.frontmatter() {
        let before = read_frontmatter_tags(&text)?;
        let after = unique_ci(before.iter().map(|t| replace(t)));
        if before != after {
            text = write_frontmatter_tags(&text, &after);
        }
    }
    if location.content() {
        let (_, found) = inline_tags(&text);
        let mut edits = Vec::new();
        for t in &found {
            let renamed = replace(&t.name);
            if renamed != t.name {
                edits.push((t.range.start + 1..t.range.end, renamed));
            }
        }
        text = splice(&text, &edits);
    }
    Ok((text, replacements))
}

/// Every tag in a note with its line (frontmatter tags report line 0), for tag search.
pub fn extract_tags(text: &str) -> Result<Vec<(String, usize)>, ToolFailure> {
    let mut out: Vec<(String, usize)> = read_frontmatter_tags(text)?
        .into_iter()
        .map(|t| (t, 0))
        .collect();
    let (_, found) = inline_tags(text);
    for t in found {
        let line = text[..t.range.start].matches('\n').count() + 1;
        out.push((t.name, line));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts<'a>(op: Op, tags: &'a [String], location: Location) -> MutateOptions<'a> {
        MutateOptions {
            op,
            tags,
            patterns: &[],
            location,
            position_start: false,
            normalization: Normalization::Preserve,
            include_children: false,
        }
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn validation() {
        for ok in ["a", "#a/b", "a-1", "日本", "🚀"] {
            assert!(validate_tag(ok).is_ok(), "{ok}");
        }
        for bad in ["", "#", "123", "a b", "/a", "a/", "a//b", "a.b", "1/2"] {
            assert!(validate_tag(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn kebab() {
        assert_eq!(
            normalize_tag("MyTag/someThing_here", Normalization::Kebab).unwrap(),
            "my-tag/some-thing-here"
        );
        assert_eq!(normalize_tag("aBC", Normalization::Kebab).unwrap(), "a-bc");
    }

    #[test]
    fn wildcards() {
        assert!(wildcard_match("act*", "Active"));
        assert!(wildcard_match("*/perf", "idea/perf"));
        assert!(!wildcard_match("act*", "project"));
    }

    #[test]
    fn add_to_flow_list_keeps_other_keys_byte_exact() {
        let text = "---\ntags: [index]\naliases: [Start]\n---\n# Home\n";
        let (out, changed) = mutate_tags(
            text,
            &opts(Op::Add, &s(&["#review", "index"]), Location::Frontmatter),
        )
        .unwrap();
        assert_eq!(
            out,
            "---\ntags:\n  - index\n  - review\naliases: [Start]\n---\n# Home\n"
        );
        assert_eq!(changed, vec!["review"]);
    }

    #[test]
    fn add_creates_frontmatter_and_keeps_crlf() {
        let (out, changed) = mutate_tags(
            "Top\r\n",
            &opts(Op::Add, &s(&["b", "a"]), Location::Frontmatter),
        )
        .unwrap();
        assert_eq!(out, "---\r\ntags:\r\n  - b\r\n  - a\r\n---\r\nTop\r\n");
        assert_eq!(changed, vec!["a", "b"]);
    }

    #[test]
    fn add_appends_tags_key_when_missing() {
        let (out, _) = mutate_tags(
            "---\ntitle: x\n---\nbody",
            &opts(Op::Add, &s(&["true"]), Location::Frontmatter),
        )
        .unwrap();
        assert_eq!(out, "---\ntitle: x\ntags:\n  - \"true\"\n---\nbody");
    }

    #[test]
    fn remove_by_pattern_and_inline() {
        let text =
            "---\ntags:\n  - project\n  - active\n---\nSee #todo and #todo/sub `#todo` #keep\n";
        let tags = s(&["todo"]);
        let patterns = s(&["act*"]);
        let o = MutateOptions {
            patterns: &patterns,
            include_children: true,
            ..opts(Op::Remove, &tags, Location::Both)
        };
        let (out, changed) = mutate_tags(text, &o).unwrap();
        assert_eq!(
            out,
            "---\ntags:\n  - project\n---\nSee  and  `#todo` #keep\n"
        );
        assert_eq!(changed, vec!["active", "todo", "todo/sub"]);
    }

    #[test]
    fn remove_last_tag_drops_key() {
        let (out, _) = mutate_tags(
            "---\ntags: [a]\nx: 1\n---\n",
            &opts(Op::Remove, &s(&["a"]), Location::Frontmatter),
        )
        .unwrap();
        assert_eq!(out, "---\nx: 1\n---\n");
    }

    #[test]
    fn add_inline_at_end_and_start() {
        let (end, _) = mutate_tags(
            "Top\n# Plan\nMore",
            &opts(Op::Add, &s(&["inline/one"]), Location::Content),
        )
        .unwrap();
        assert_eq!(end, "Top\n# Plan\nMore\n#inline/one\n");
        let x = s(&["x"]);
        let o = MutateOptions {
            position_start: true,
            ..opts(Op::Add, &x, Location::Content)
        };
        let (start, _) = mutate_tags("---\na: 1\n---\nBody\n", &o).unwrap();
        assert_eq!(start, "---\na: 1\n---\n#x\nBody\n");
    }

    #[test]
    fn rename_with_children() {
        let text = "---\ntags: [idea, Other]\n---\n- Faster #idea/perf #ideas\n";
        let (out, n) = rename_tag(
            text,
            "idea",
            "concept",
            Location::Both,
            true,
            Normalization::Preserve,
        )
        .unwrap();
        assert_eq!(
            out,
            "---\ntags:\n  - concept\n  - Other\n---\n- Faster #concept/perf #ideas\n"
        );
        assert_eq!(n, 2);
    }

    #[test]
    fn scalar_and_invalid_frontmatter_tags() {
        assert_eq!(
            read_frontmatter_tags("---\ntags: a, b c\n---\n").unwrap(),
            s(&["a", "b", "c"])
        );
        assert_eq!(
            read_frontmatter_tags("---\ntags:\n---\n").unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(
            read_frontmatter_tags("---\ntags: [\"x y\"]\n---\n")
                .unwrap_err()
                .code,
            "INVALID_FRONTMATTER"
        );
    }

    #[test]
    fn extract_with_lines() {
        let text = "---\ntags: [p]\n---\nline4 #a\n";
        assert_eq!(
            extract_tags(text).unwrap(),
            vec![("p".to_string(), 0), ("a".to_string(), 4)]
        );
    }
}
