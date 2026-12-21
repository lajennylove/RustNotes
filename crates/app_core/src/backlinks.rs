//! What links to a note and what it links to: Obsidian's Backlinks and
//! Outgoing links panes.
//!
//! Callers parse each note once ([`Note::new`]) and keep the result while the
//! note is unchanged; [`backlinks`] then scans them in parallel.

use crate::links;
use rayon::prelude::*;
use resolve::LinkTable;
use std::ops::Range;
use std::sync::Arc;

/// Longest context shown for a mention, in characters.
const CONTEXT_CHARS: usize = 160;

/// A parsed note, as [`backlinks`] needs it. The text is shared with
/// whoever loaded it (a vault-wide cache holds it already).
pub struct Note {
    pub path: String,
    text: Arc<dyn AsRef<str> + Send + Sync>,
    pub doc: ofm::Document,
}

impl Note {
    pub fn new<T: AsRef<str> + Send + Sync + 'static>(
        path: impl Into<String>,
        text: Arc<T>,
    ) -> Self {
        let doc = ofm::parse((*text).as_ref());
        Self {
            path: path.into(),
            text,
            doc,
        }
    }

    pub fn text(&self) -> &str {
        (*self.text).as_ref()
    }
}

/// A line where a note is mentioned (several mentions on one line are one
/// entry, as in Obsidian; `range` is the first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    /// Byte range in the source note (the link, or the mentioned name).
    pub range: Range<usize>,
    /// Zero-based line number.
    pub line: usize,
    /// The line, trimmed and cut to a readable length.
    pub context: String,
}

/// The mentions in one source note, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub source: String,
    pub mentions: Vec<Mention>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Backlinks {
    /// Notes with a link to the target, by path.
    pub linked: Vec<Group>,
    /// Notes that name the target (its file name or an alias) as a whole
    /// word outside any link, as Obsidian's "Unlinked mentions".
    pub unlinked: Vec<Group>,
}

impl Backlinks {
    pub fn linked_count(&self) -> usize {
        self.linked.iter().map(|g| g.mentions.len()).sum()
    }
}

/// Links into `target` from `notes`, and plain mentions of its name.
/// `aliases` are the target's own aliases (from its frontmatter).
pub fn backlinks(
    target: &str,
    aliases: &[String],
    notes: &[Arc<Note>],
    table: &LinkTable,
) -> Backlinks {
    let name = resolve::strip_md(resolve::basename(target)).to_lowercase();
    let mut names: Vec<String> = std::iter::once(name)
        .chain(aliases.iter().map(|a| a.trim().to_lowercase()))
        .filter(|n| !n.is_empty())
        .collect();
    names.dedup();
    let found: Vec<(Option<Group>, Option<Group>)> = notes
        .par_iter()
        .filter(|n| n.path != target)
        .map(|note| {
            let lines = LineIndex::new(note.text());
            let linked: Vec<Mention> = note
                .doc
                .links
                .iter()
                .filter(|l| !l.target.is_empty())
                .filter(|l| {
                    links::resolve_target(table, &l.target, &note.path).as_deref() == Some(target)
                })
                .map(|l| lines.mention(note.text(), l.range.clone()))
                .collect();
            let linked = one_per_line(linked);
            let unlinked = unlinked_mentions(note, &names, &lines);
            let group = |mentions: Vec<Mention>| {
                (!mentions.is_empty()).then(|| Group {
                    source: note.path.clone(),
                    mentions,
                })
            };
            (group(linked), group(unlinked))
        })
        .collect();
    let mut out = Backlinks::default();
    for (linked, unlinked) in found {
        out.linked.extend(linked);
        out.unlinked.extend(unlinked);
    }
    let by_path = |a: &Group, b: &Group| {
        a.source
            .to_lowercase()
            .cmp(&b.source.to_lowercase())
            .then_with(|| a.source.cmp(&b.source))
    };
    out.linked.sort_by(by_path);
    out.unlinked.sort_by(by_path);
    out
}

/// Whole-word, case-insensitive occurrences of `names` outside links,
/// comments and the frontmatter. ASCII case folding only, so byte offsets
/// stay those of the note.
fn unlinked_mentions(note: &Note, names: &[String], lines: &LineIndex) -> Vec<Mention> {
    let text = note.text();
    let lower = text.to_ascii_lowercase();
    let skip: Vec<Range<usize>> = note
        .doc
        .links
        .iter()
        .map(|l| l.range.clone())
        .chain(note.doc.comments.iter().cloned())
        .chain(note.doc.frontmatter.iter().map(|f| f.range.clone()))
        .collect();
    let mut found: Vec<Range<usize>> = Vec::new();
    for name in names {
        // Names with non-ASCII letters match only as written in lowercase.
        let mut from = 0;
        while let Some(i) = lower[from..].find(name.as_str()) {
            let start = from + i;
            let end = start + name.len();
            from = start + name.len().max(1);
            let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
            if word(text[..start].chars().next_back()) || word(text[end..].chars().next()) {
                continue;
            }
            if skip.iter().any(|s| s.start < end && start < s.end) {
                continue;
            }
            if found.iter().any(|f| f.start < end && start < f.end) {
                continue;
            }
            found.push(start..end);
        }
    }
    found.sort_by_key(|r| r.start);
    one_per_line(found.into_iter().map(|r| lines.mention(text, r)).collect())
}

fn one_per_line(mut mentions: Vec<Mention>) -> Vec<Mention> {
    mentions.dedup_by_key(|m| m.line);
    mentions
}

/// A note's outgoing links, one entry per target, in order of first use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    /// The target as written (for unresolved links) or its vault path.
    pub target: String,
    /// The vault path the link resolves to, if any.
    pub path: Option<String>,
    /// Where the first link to it is.
    pub first: Range<usize>,
    pub count: usize,
}

pub fn outgoing(source: &str, doc: &ofm::Document, table: &LinkTable) -> Vec<Outgoing> {
    let mut out: Vec<Outgoing> = Vec::new();
    for link in &doc.links {
        if link.target.is_empty() {
            continue;
        }
        let path = links::resolve_target(table, &link.target, source);
        let key = path.clone().unwrap_or_else(|| link.target.clone());
        match out.iter_mut().find(|o| o.target == key) {
            Some(o) => o.count += 1,
            None => out.push(Outgoing {
                target: key,
                path,
                first: link.range.clone(),
                count: 1,
            }),
        }
    }
    out
}

/// Line starts, for turning byte offsets into lines and context.
struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    fn new(text: &str) -> Self {
        let starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self { starts }
    }

    fn mention(&self, text: &str, range: Range<usize>) -> Mention {
        let line = self.starts.partition_point(|&s| s <= range.start) - 1;
        let start = self.starts[line];
        let end = self
            .starts
            .get(line + 1)
            .map_or(text.len(), |&e| e.saturating_sub(1));
        Mention {
            context: context(&text[start..end.max(start)], range.start - start),
            range,
            line,
        }
    }
}

/// `line` trimmed; when long, a window of it around byte `at`.
fn context(line: &str, at: usize) -> String {
    let line = line.trim_end_matches('\r');
    if line.chars().count() <= CONTEXT_CHARS {
        return line.trim().to_string();
    }
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let pos = chars.partition_point(|(i, _)| *i < at);
    let from = pos.saturating_sub(CONTEXT_CHARS / 3);
    let to = (from + CONTEXT_CHARS).min(chars.len());
    let mut s: String = chars[from..to].iter().map(|(_, c)| c).collect();
    if from > 0 {
        s.insert(0, '…');
    }
    if to < chars.len() {
        s.push('…');
    }
    s.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notes(list: &[(&str, &str)]) -> Vec<Arc<Note>> {
        list.iter()
            .map(|(p, t)| Arc::new(Note::new(*p, Arc::new(t.to_string()))))
            .collect()
    }

    #[test]
    fn linked_and_unlinked_mentions() {
        let notes = notes(&[
            (
                "Ideas.md",
                "---\naliases: [Backlog]\n---\nSelf mention of Ideas.\n",
            ),
            (
                "A.md",
                "See [[Ideas]] and [x](Ideas.md#Later).\nMore ideas here, and the backlog.\n",
            ),
            (
                "B.md",
                "No link: Ideas, %%Ideas%% and IdeasX and [[Other|Ideas]].\n",
            ),
            ("Folder/C.md", "---\ntitle: Ideas\n---\n[[Folder/C]] only\n"),
        ]);
        let table = LinkTable::new(notes.iter().map(|n| n.path.clone()));
        let b = backlinks("Ideas.md", &["Backlog".to_string()], &notes, &table);
        assert_eq!(b.linked.len(), 1);
        assert_eq!(b.linked[0].source, "A.md");
        let m = &b.linked[0].mentions;
        // Two links on one line: one entry.
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].line, 0);
        assert_eq!(m[0].context, "See [[Ideas]] and [x](Ideas.md#Later).");
        assert_eq!(b.linked_count(), 1);

        let sources: Vec<_> = b.unlinked.iter().map(|g| g.source.as_str()).collect();
        assert_eq!(sources, ["A.md", "B.md"]);
        // "ideas" and "backlog" on line 1 of A; only the bare word in B.
        assert_eq!(b.unlinked[0].mentions.len(), 1);
        assert_eq!(b.unlinked[0].mentions[0].line, 1);
        assert_eq!(b.unlinked[1].mentions.len(), 1);
        let r = b.unlinked[1].mentions[0].range.clone();
        assert_eq!(&notes[2].text()[r], "Ideas");
    }

    #[test]
    fn outgoing_links_are_grouped_by_target() {
        let table = LinkTable::new(["A.md", "Ideas.md"]);
        let text = "[[Ideas]], [[Missing]], [[Ideas#Later]], [[#Local]]";
        let out = outgoing("A.md", &ofm::parse(text), &table);
        let shown: Vec<_> = out
            .iter()
            .map(|o| (o.target.as_str(), o.path.is_some(), o.count))
            .collect();
        assert_eq!(shown, [("Ideas.md", true, 2), ("Missing", false, 1)]);
    }

    #[test]
    fn long_lines_are_cut_around_the_mention() {
        let line = format!("{}[[X]]{}", "a".repeat(300), "b".repeat(300));
        let c = context(&line, 300);
        assert!(c.starts_with('…') && c.ends_with('…'));
        assert!(c.contains("[[X]]"));
        assert!(c.chars().count() <= CONTEXT_CHARS + 2);
    }
}
