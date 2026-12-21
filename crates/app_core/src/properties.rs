//! Editing a note's properties (YAML frontmatter) without touching anything
//! else: each change rewrites only the lines of the property it changes, in
//! the note's own line endings, so the rest of the file stays byte-for-byte.

use std::collections::HashMap;
use std::ops::Range;

/// What kind of value a property holds (Obsidian Help: "Properties").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    List,
    Number,
    Checkbox,
    Date,
    DateTime,
}

impl Kind {
    fn from_obsidian(name: &str) -> Option<Kind> {
        Some(match name {
            "text" => Kind::Text,
            "multitext" | "tags" | "aliases" => Kind::List,
            "number" => Kind::Number,
            "checkbox" => Kind::Checkbox,
            "date" => Kind::Date,
            "datetime" => Kind::DateTime,
            _ => return None,
        })
    }
}

/// Property types from `.obsidian/types.json` (read only; Obsidian owns it).
#[derive(Debug, Clone, Default)]
pub struct Types(HashMap<String, Kind>);

impl Types {
    pub fn parse(json: &str) -> Types {
        let mut map = HashMap::new();
        if let Ok(serde_json::Value::Object(root)) = serde_json::from_str(json)
            && let Some(serde_json::Value::Object(types)) = root.get("types")
        {
            for (key, value) in types {
                if let Some(kind) = value.as_str().and_then(Kind::from_obsidian) {
                    map.insert(key.to_lowercase(), kind);
                }
            }
        }
        Types(map)
    }

    pub fn load(vault_root: &std::path::Path) -> Types {
        std::fs::read_to_string(vault_root.join(".obsidian").join("types.json"))
            .map(|t| Types::parse(&t))
            .unwrap_or_default()
    }

    /// The kind of `key`: its configured type, else one guessed from the
    /// value, as Obsidian does for properties it has no type for.
    pub fn kind(&self, key: &str, prop: Option<&Property>) -> Kind {
        let lower = key.to_lowercase();
        if let Some(&k) = self.0.get(&lower) {
            return k;
        }
        if matches!(lower.as_str(), "tags" | "aliases" | "cssclasses") {
            return Kind::List;
        }
        let Some(p) = prop else {
            return Kind::Text;
        };
        if p.list {
            return Kind::List;
        }
        match p.values.first().map(String::as_str) {
            Some("true" | "false") => Kind::Checkbox,
            Some(v) if !v.is_empty() && v.parse::<f64>().is_ok() => Kind::Number,
            _ => Kind::Text,
        }
    }
}

/// One top-level property and where it is in the note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Property {
    pub key: String,
    pub values: Vec<String>,
    /// Written as a list (`[a, b]` or `- a` lines).
    pub list: bool,
    /// Bytes of the note it occupies: its key line and the lines under it,
    /// line breaks included.
    pub range: Range<usize>,
    /// Written as an inline `[a, b]` list.
    inline: bool,
}

/// Where the YAML lines are: after the opening `---` line, up to the
/// closing one.
fn body(text: &str) -> Option<Range<usize>> {
    let fm = ofm::parse(text).frontmatter?;
    let start = text[fm.range.clone()].find('\n')? + 1 + fm.range.start;
    // The closing `---` line starts right after the last line break before
    // the end of the block.
    let block = &text[fm.range.clone()];
    let close = block.trim_end_matches(['\n', '\r']).rfind('\n')? + 1 + fm.range.start;
    Some(start..close.max(start))
}

/// The note's properties, in order.
pub fn list(text: &str) -> Vec<Property> {
    let Some(body) = body(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut offset = body.start;
    let lines: Vec<&str> = text[body.clone()].split_inclusive('\n').collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let start = offset;
        offset += line.len();
        i += 1;
        let content = line.trim_end_matches(['\n', '\r']);
        let top =
            !content.starts_with([' ', '\t']) && !content.trim_start().starts_with(['#', '-']);
        if !top || !content.contains(':') {
            continue;
        }
        while i < lines.len() {
            let l = lines[i].trim_end_matches(['\n', '\r']);
            if l.trim().is_empty() || l.starts_with([' ', '\t']) || l.trim_start().starts_with('-')
            {
                offset += lines[i].len();
                i += 1;
            } else {
                break;
            }
        }
        // Blank lines after the last item belong to the gap, not the property.
        let mut end = offset;
        while end > start {
            let before = &text[start..end];
            let last = before[..before.len() - 1].rfind('\n').map_or(0, |n| n + 1);
            if before[last..].trim().is_empty() && last > 0 {
                end = start + last;
            } else {
                break;
            }
        }
        let raw = &text[start..end];
        let Some(p) = ofm::properties(raw).into_iter().next() else {
            continue;
        };
        let value = content.split_once(':').map_or("", |(_, v)| v.trim());
        let inline = value.starts_with('[');
        let list = inline || (value.is_empty() && !p.null);
        out.push(Property {
            key: p.key,
            values: p.values,
            list,
            range: start..end,
            inline,
        });
    }
    out
}

fn newline_of(text: &str) -> &'static str {
    match text.find('\n') {
        Some(i) if i > 0 && text.as_bytes()[i - 1] == b'\r' => "\r\n",
        _ => "\n",
    }
}

/// A YAML scalar, quoted only when it has to be.
fn scalar(value: &str) -> String {
    let needs = value.is_empty()
        || value != value.trim()
        || value.starts_with([
            '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%',
            '@', '`',
        ])
        || value.contains(": ")
        || value.contains(" #")
        || value.ends_with(':')
        || value.contains(['\n', '\r', '\t']);
    if !needs {
        return value.to_string();
    }
    let mut out = String::from("\"");
    for c in value.chars() {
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

fn write(key: &str, values: &[String], list: bool, inline: bool, nl: &str) -> String {
    let key = scalar(key);
    if !list {
        let v = values.first().map(String::as_str).unwrap_or("");
        return if v.is_empty() {
            format!("{key}:{nl}")
        } else {
            format!("{key}: {}{nl}", scalar(v))
        };
    }
    if values.is_empty() {
        return format!("{key}: []{nl}");
    }
    if inline {
        let items: Vec<String> = values.iter().map(|v| scalar(v)).collect();
        return format!("{key}: [{}]{nl}", items.join(", "));
    }
    let mut out = format!("{key}:{nl}");
    for v in values {
        out.push_str(&format!("  - {}{nl}", scalar(v)));
    }
    out
}

/// Sets `key` (matched case-insensitively) to `values`. An existing property
/// keeps its place and its list style; a new one goes last, and a note
/// without properties gets a frontmatter block.
pub fn set(text: &str, key: &str, values: &[String], list: bool) -> String {
    let nl = newline_of(text);
    let props = list_props(text);
    if let Some(p) = props.iter().find(|p| p.key.eq_ignore_ascii_case(key)) {
        if p.values == values && p.list == list {
            return text.to_string();
        }
        let new = write(&p.key, values, list, p.inline && list, nl);
        return splice(text, p.range.clone(), &new);
    }
    let new = write(key, values, list, false, nl);
    match body(text) {
        Some(b) => {
            // Make sure the line before is finished.
            let mut insert = new;
            if b.end > 0 && !text[..b.end].ends_with('\n') {
                insert.insert_str(0, nl);
            }
            splice(text, b.end..b.end, &insert)
        }
        None => format!("---{nl}{new}---{nl}{text}"),
    }
}

/// Removes `key`; the note is unchanged when it has no such property.
pub fn remove(text: &str, key: &str) -> String {
    match list_props(text)
        .into_iter()
        .find(|p| p.key.eq_ignore_ascii_case(key))
    {
        Some(p) => splice(text, p.range, ""),
        None => text.to_string(),
    }
}

/// Renames `old` to `new`, keeping its value and place.
pub fn rename(text: &str, old: &str, new: &str) -> String {
    let nl = newline_of(text);
    match list_props(text)
        .into_iter()
        .find(|p| p.key.eq_ignore_ascii_case(old))
    {
        Some(p) => {
            let line = write(new, &p.values, p.list, p.inline, nl);
            splice(text, p.range, &line)
        }
        None => text.to_string(),
    }
}

fn list_props(text: &str) -> Vec<Property> {
    list(text)
}

fn splice(text: &str, range: Range<usize>, with: &str) -> String {
    let mut out = String::with_capacity(text.len() + with.len());
    out.push_str(&text[..range.start]);
    out.push_str(with);
    out.push_str(&text[range.end..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTE: &str = "---\ntitle: \"Hello\"   # kept\ntags:\n  - a\n  - b\n\nrating: 3\nnested:\n  x: 1\n---\nBody\n";

    #[test]
    fn lists_properties_with_their_bytes() {
        let props = list(NOTE);
        let keys: Vec<&str> = props.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["title", "tags", "rating", "nested"]);
        assert_eq!(&NOTE[props[1].range.clone()], "tags:\n  - a\n  - b\n");
        assert!(props[1].list);
        assert_eq!(props[2].values, ["3"]);
    }

    #[test]
    fn set_changes_only_that_property() {
        let out = set(NOTE, "rating", &["4".into()], false);
        assert_eq!(out, NOTE.replace("rating: 3", "rating: 4"));
        let out = set(NOTE, "tags", &["a".into(), "c d".into()], true);
        assert_eq!(out, NOTE.replace("  - b\n", "  - c d\n"));
        // Unchanged values leave the text alone, comments and all.
        assert_eq!(set(NOTE, "TITLE", &["Hello".into()], false), NOTE);
    }

    #[test]
    fn set_adds_and_creates_frontmatter_in_the_notes_line_endings() {
        let out = set(NOTE, "status", &["draft: 1".into()], false);
        assert!(out.ends_with("  x: 1\nstatus: \"draft: 1\"\n---\nBody\n"));
        let crlf = "Just text\r\n";
        assert_eq!(
            set(crlf, "done", &["true".into()], false),
            "---\r\ndone: true\r\n---\r\nJust text\r\n"
        );
        let inline = "---\ntags: [a, b]\n---\n";
        assert_eq!(
            set(inline, "tags", &["a".into()], true),
            "---\ntags: [a]\n---\n"
        );
    }

    #[test]
    fn remove_and_rename() {
        let out = remove(NOTE, "tags");
        assert_eq!(out, NOTE.replace("tags:\n  - a\n  - b\n", ""));
        let out = rename(NOTE, "rating", "score");
        assert_eq!(out, NOTE.replace("rating: 3", "score: 3"));
    }

    #[test]
    fn kinds_come_from_types_json_then_the_value() {
        let types = Types::parse(r#"{"types":{"due":"date","Done":"checkbox"}}"#);
        assert_eq!(types.kind("due", None), Kind::Date);
        assert_eq!(types.kind("done", None), Kind::Checkbox);
        let props = list(NOTE);
        assert_eq!(types.kind("tags", Some(&props[1])), Kind::List);
        assert_eq!(types.kind("rating", Some(&props[2])), Kind::Number);
        assert_eq!(types.kind("title", Some(&props[0])), Kind::Text);
    }
}
