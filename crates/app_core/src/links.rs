//! Following links from the editor: the link under the cursor, where it
//! points, and the offset of a heading or block inside the target note.

use resolve::LinkTable;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkAt {
    /// Note or file path as written; empty for same-note links (`[[#H]]`).
    pub target: String,
    /// Heading path (`H1#H2`) or block reference (`^id`).
    pub subpath: Option<String>,
    pub range: Range<usize>,
}

/// The link whose text contains byte `offset` (its end counts, so a cursor
/// just after `]]` still follows it).
pub fn link_at(text: &str, offset: usize) -> Option<LinkAt> {
    ofm::parse(text)
        .links
        .into_iter()
        .find(|l| l.range.start <= offset && offset <= l.range.end)
        .map(|l| LinkAt {
            target: l.target,
            subpath: l.subpath,
            range: l.range,
        })
}

/// The target of a link written as a property value: `[[Cover.png]]`,
/// `![[Cover.png|300]]`, `[alt](img/a b.png)`, `<img/a b.png>` or a plain
/// path. Aliases, sizes and headings are left out; `None` for an empty
/// value or a web address.
pub fn property_link_target(value: &str) -> Option<String> {
    let v = value.trim().trim_start_matches('!');
    let target = if let Some(inner) = v.strip_prefix("[[").and_then(|r| r.strip_suffix("]]")) {
        inner.split(['|', '#']).next().unwrap_or_default()
    } else if let Some((_, rest)) = v.split_once("](").filter(|_| v.starts_with('['))
        && let Some(url) = rest.strip_suffix(')')
    {
        url.trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .split('#')
            .next()
            .unwrap_or_default()
    } else {
        v.trim_start_matches('<').trim_end_matches('>')
    };
    let target = target.trim();
    let web = target.contains("://") || target.starts_with("data:");
    (!target.is_empty() && !web).then(|| {
        // Markdown links may encode spaces.
        target.replace("%20", " ")
    })
}

/// The note a link from `source` opens, using Obsidian's best-candidate
/// rules. `None` when no note matches.
pub fn resolve_target(table: &LinkTable, target: &str, source: &str) -> Option<String> {
    table.resolve(target, source).map(str::to_string)
}

/// Where Obsidian creates the note for an unresolved link: the path as
/// written, with `.md` added, from the vault root.
pub fn new_note_path(target: &str) -> String {
    let t = target
        .trim()
        .trim_start_matches("./")
        .trim_start_matches('/');
    if t.to_ascii_lowercase().ends_with(".md") {
        t.to_string()
    } else {
        format!("{t}.md")
    }
}

fn normalize(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Byte offset of the start of the line that `subpath` names in `text`: the
/// last heading of a `H1#H2` path (matched in order, ignoring case and
/// spacing) or the line holding `^block-id`.
pub fn locate(text: &str, subpath: &str) -> Option<usize> {
    let doc = ofm::parse(text);
    let line_start = |at: usize| text[..at].rfind('\n').map_or(0, |i| i + 1);
    if let Some(id) = subpath.strip_prefix('^') {
        return doc
            .block_ids
            .iter()
            .find(|b| b.id.eq_ignore_ascii_case(id))
            .map(|b| line_start(b.range.start));
    }
    let parts: Vec<String> = subpath
        .split('#')
        .filter(|p| !p.trim().is_empty())
        .map(normalize)
        .collect();
    let mut want = parts.iter();
    let mut next = want.next()?;
    for h in &doc.headings {
        if normalize(&h.text) == *next {
            match want.next() {
                Some(n) => next = n,
                None => return Some(line_start(h.range.start)),
            }
        }
    }
    None
}

/// 0-based line and character column of byte `offset`.
pub fn line_col(text: &str, offset: usize) -> (u32, u32) {
    let offset = offset.min(text.len());
    let before = &text[..offset];
    let line = before.matches('\n').count() as u32;
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    (line, text[start..offset].chars().count() as u32)
}

/// Where an offset in `old` lands in `new` after an outside change: text
/// before the changed part keeps its offset, text after it moves with it, and
/// an offset inside the change goes to its start. Always a char boundary.
pub fn shift_offset(old: &str, new: &str, offset: usize) -> usize {
    let offset = offset.min(old.len());
    let prefix = old
        .bytes()
        .zip(new.bytes())
        .take_while(|(a, b)| a == b)
        .count();
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old
        .bytes()
        .rev()
        .zip(new.bytes().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    let mut at = if offset >= old.len() - suffix {
        offset + new.len() - old.len()
    } else {
        offset.min(prefix)
    };
    at = at.min(new.len());
    while !new.is_char_boundary(at) {
        at -= 1;
    }
    at
}

#[cfg(test)]
mod tests {
    #[test]
    fn offsets_follow_outside_edits() {
        let old = "one\ntwo\nthree";
        // A line added above the cursor moves it down with its text.
        assert_eq!(shift_offset(old, "zero\none\ntwo\nthree", 8), 13);
        // A change after the cursor leaves it alone.
        assert_eq!(shift_offset(old, "one\ntwo\nthree!", 2), 2);
        // Inside a replaced part: to its start.
        assert_eq!(shift_offset(old, "one\nTWO\nthree", 5), 4);
        assert_eq!(shift_offset("é", "", 1), 0);
        assert_eq!(shift_offset("aé", "aéé", 3), 5);
    }

    use super::*;
    #[test]
    fn property_values_as_links() {
        for (value, want) in [
            ("[[An Image.jpeg]]", Some("An Image.jpeg")),
            ("![[img/a.png|300]]", Some("img/a.png")),
            ("[[Note#Part|alias]]", Some("Note")),
            ("[alt](img/a%20b.png)", Some("img/a b.png")),
            ("[alt](<img/a b.png>)", Some("img/a b.png")),
            ("  covers/x.webp ", Some("covers/x.webp")),
            ("https://example.com/a.png", None),
            ("[[ ]]", None),
            ("", None),
        ] {
            assert_eq!(property_link_target(value).as_deref(), want, "{value}");
        }
    }

    const TEXT: &str =
        "# Top\n\nSee [[Ideas#Later|later]] and [x](Sub/B.md).\n\n## Later\nstuff ^blk\n";

    #[test]
    fn finds_the_link_under_the_cursor() {
        let at = TEXT.find("Ideas").unwrap();
        let l = link_at(TEXT, at).unwrap();
        assert_eq!(
            (l.target.as_str(), l.subpath.as_deref()),
            ("Ideas", Some("Later"))
        );
        let end = TEXT.find("]] and").unwrap() + 2;
        assert!(link_at(TEXT, end).is_some(), "just after ]] still counts");
        assert_eq!(link_at(TEXT, 2), None);
        assert_eq!(
            link_at(TEXT, TEXT.find("x]").unwrap()).unwrap().target,
            "Sub/B.md"
        );
    }

    #[test]
    fn locates_headings_and_blocks() {
        assert_eq!(locate(TEXT, "Later"), TEXT.find("## Later"));
        assert_eq!(locate(TEXT, "top#LATER"), TEXT.find("## Later"));
        assert_eq!(locate(TEXT, "Later#Top"), None);
        assert_eq!(locate(TEXT, "^blk"), TEXT.find("stuff"));
        assert_eq!(locate(TEXT, "^nope"), None);
        assert_eq!(line_col(TEXT, TEXT.find("stuff").unwrap()), (5, 0));
        assert_eq!(line_col("é\nab", 5), (1, 2));
    }

    #[test]
    fn resolves_and_names_new_notes() {
        let table = LinkTable::new(["Ideas.md", "Sub/B.md"]);
        assert_eq!(
            resolve_target(&table, "ideas", "Home.md").as_deref(),
            Some("Ideas.md")
        );
        assert_eq!(resolve_target(&table, "Missing", "Home.md"), None);
        assert_eq!(new_note_path("New idea"), "New idea.md");
        assert_eq!(new_note_path("./Sub/C.md"), "Sub/C.md");
    }
}
