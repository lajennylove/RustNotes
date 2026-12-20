//! Link resolution and link rewriting.
//!
//! [`LinkTable::resolve_strict`] follows the rules obsidian-mcp uses when it rewrites
//! links. A link resolves when it matches a vault path exactly, matches a path
//! relative to the linking note, or (when it has no `/`) names a unique file.
//! Two notes with the same name make the link ambiguous, and rewriting leaves it alone.
//!
//! [`LinkTable::resolve`] is for display, backlinks and the graph. It never reports
//! "ambiguous": like Obsidian, it picks the best candidate.

use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution {
    Resolved(String),
    Ambiguous(Vec<String>),
    Missing,
}

/// Lookup tables over every file path in a vault (vault-relative, `/` separators).
#[derive(Debug, Clone, Default)]
pub struct LinkTable {
    /// Lowercase path without `.md` → real path.
    exact: HashMap<String, String>,
    /// Lowercase file name without `.md` → real paths, sorted.
    by_name: HashMap<String, Vec<String>>,
}

/// Removes a trailing `.md` (any case).
pub fn strip_md(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 3 && b[b.len() - 3..].eq_ignore_ascii_case(b".md") {
        &s[..s.len() - 3]
    } else {
        s
    }
}

fn key(path: &str) -> String {
    strip_md(path).to_lowercase()
}

/// The last path segment.
pub fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The folder part of a path; `""` for the vault root.
pub fn dirname(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// Joins `rel` onto `dir` and resolves `.` and `..` segments.
pub fn join_normalize(dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in dir.split('/').chain(rel.split('/')) {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// The path of `to` relative to the folder `from_dir`, like `path.posix.relative`.
pub fn relative_path(from_dir: &str, to: &str) -> String {
    let from: Vec<&str> = from_dir.split('/').filter(|s| !s.is_empty()).collect();
    let to_parts: Vec<&str> = to.split('/').filter(|s| !s.is_empty()).collect();
    let common = from
        .iter()
        .zip(&to_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut out: Vec<&str> = vec![".."; from.len() - common];
    out.extend(&to_parts[common..]);
    out.join("/")
}

impl LinkTable {
    pub fn new<I, S>(paths: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut table = Self::default();
        for p in paths {
            table.insert(p.into());
        }
        table
    }

    pub fn insert(&mut self, path: String) {
        let k = key(&path);
        let names = self.by_name.entry(basename(&k).to_string()).or_default();
        if let Err(pos) = names.binary_search(&path) {
            names.insert(pos, path.clone());
        }
        self.exact.insert(k, path);
    }

    pub fn remove(&mut self, path: &str) {
        let k = key(path);
        if self.exact.get(&k).is_some_and(|p| p == path) {
            self.exact.remove(&k);
        }
        if let Some(names) = self.by_name.get_mut(basename(&k)) {
            names.retain(|p| p != path);
            if names.is_empty() {
                self.by_name.remove(basename(&k));
            }
        }
    }

    pub fn contains(&self, path: &str) -> bool {
        self.exact.get(&key(path)).is_some_and(|p| p == path)
    }

    /// Conservative resolution (obsidian-mcp rules), used before rewriting links.
    pub fn resolve_strict(&self, target: &str, source: &str) -> Resolution {
        let target = target.trim();
        if target.is_empty() {
            return Resolution::Missing;
        }
        let normalized = strip_md(target.strip_prefix("./").unwrap_or(target)).to_lowercase();
        // obsidian-mcp@2 compares this path without lowercasing the folder, so it
        // misses `./Note` links inside capitalised folders. We resolve them.
        if let Some(p) = self.exact.get(&normalized) {
            return Resolution::Resolved(p.clone());
        }
        let relative = strip_md(&join_normalize(dirname(source), &normalized)).to_lowercase();
        if let Some(p) = self.exact.get(&relative) {
            return Resolution::Resolved(p.clone());
        }
        if target.contains('/') {
            return Resolution::Missing;
        }
        match self.by_name.get(basename(&normalized)).map(Vec::as_slice) {
            Some([one]) => Resolution::Resolved(one.clone()),
            Some(many) if many.len() > 1 => Resolution::Ambiguous(many.to_vec()),
            _ => Resolution::Missing,
        }
    }

    /// Best-effort resolution for display and backlinks: never ambiguous.
    /// Among several candidates it prefers the linking note's folder, then the
    /// shortest path, then alphabetical order. `Folder/Note` also matches any
    /// path that ends with `/Folder/Note`.
    pub fn resolve(&self, target: &str, source: &str) -> Option<&str> {
        match self.resolve_strict(target, source) {
            Resolution::Resolved(p) => self.exact.get(&key(&p)).map(String::as_str),
            Resolution::Ambiguous(c) => {
                let best = self.pick(c.iter().map(String::as_str), source)?;
                self.exact.get(&key(best)).map(String::as_str)
            }
            Resolution::Missing => {
                let normalized = strip_md(target.trim()).to_lowercase();
                if !normalized.contains('/') {
                    return None;
                }
                let suffix = format!("/{normalized}");
                let candidates = self.by_name.get(basename(&normalized))?;
                let matching = candidates
                    .iter()
                    .filter(|p| key(p).ends_with(&suffix))
                    .map(String::as_str);
                self.pick(matching, source)
            }
        }
    }

    fn pick<'a>(
        &'a self,
        candidates: impl Iterator<Item = &'a str>,
        source: &str,
    ) -> Option<&'a str> {
        let dir = dirname(source);
        candidates.min_by(|a, b| {
            let rank = |p: &str| (dirname(p) != dir, p.matches('/').count());
            rank(a).cmp(&rank(b)).then(a.cmp(b))
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RewriteMode {
    /// Point links at the new path.
    Move,
    /// Wrap links in `~~strikethrough~~` (the target is being deleted).
    MarkBroken,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewriteResult {
    pub text: String,
    /// Links left alone because they are ambiguous and one candidate is `old_path`.
    pub ambiguous: usize,
}

/// Rewrites every link in `text` (a note at `source`) that resolves to `old_path`.
/// Only the link itself changes; every other byte is kept.
pub fn rewrite_links(
    text: &str,
    source: &str,
    old_path: &str,
    new_path: &str,
    mode: RewriteMode,
    table: &LinkTable,
) -> RewriteResult {
    let doc = ofm::parse(text);
    let mut out = String::with_capacity(text.len() + 32);
    let mut last = 0;
    let mut ambiguous = 0;
    for link in &doc.links {
        if link.target.is_empty() {
            continue;
        }
        match table.resolve_strict(&link.target, source) {
            Resolution::Ambiguous(candidates) => {
                // Only count links that might have meant `old_path`. obsidian-mcp@2
                // counts every ambiguous link in the note, related or not.
                if candidates.iter().any(|c| c == old_path) {
                    ambiguous += 1;
                }
                continue;
            }
            Resolution::Resolved(p) if p == old_path => {}
            _ => continue,
        }
        let original = &text[link.range.clone()];
        let replacement = match mode {
            RewriteMode::MarkBroken => format!("~~{original}~~"),
            RewriteMode::Move => replace_target(original, link, source, new_path),
        };
        out.push_str(&text[last..link.range.start]);
        out.push_str(&replacement);
        last = link.range.end;
    }
    out.push_str(&text[last..]);
    RewriteResult {
        text: out,
        ambiguous,
    }
}

fn replace_target(original: &str, link: &ofm::Link, source: &str, new_path: &str) -> String {
    let embed = if link.embed { "!" } else { "" };
    let anchor = link
        .subpath
        .as_ref()
        .map(|s| format!("#{s}"))
        .unwrap_or_default();
    match link.kind {
        ofm::LinkKind::Wiki => {
            let target = format_wiki_target(&link.target, new_path);
            let sep = if original.contains("\\|") { "\\|" } else { "|" };
            let alias = link
                .alias
                .as_ref()
                .map(|a| format!("{sep}{a}"))
                .unwrap_or_default();
            format!("{embed}[[{target}{anchor}{alias}]]")
        }
        ofm::LinkKind::Markdown => {
            let label_start = embed.len() + 1;
            let label_end = original.find("](").unwrap_or(label_start);
            let label = &original[label_start..label_end];
            let angled = original[label_end..].starts_with("](<");
            let (lt, gt) = if angled { ("<", ">") } else { ("", "") };
            let target = format_markdown_target(&link.target, new_path, source);
            let encoded: Vec<String> = target.split('/').map(encode_uri_component).collect();
            format!("{embed}[{label}]({lt}{}{anchor}{gt})", encoded.join("/"))
        }
    }
}

/// Rewrites the links of a note that moves from `old_source` to
/// `new_source`, so each still points where it did (as Obsidian does when it
/// moves a file). Only links whose target would change are touched, so bare
/// `[[Name]]` links are left alone; every other byte is kept. `table` lists
/// the vault before the move. Ambiguous and unresolved links stay as they are.
pub fn rebase_links(text: &str, old_source: &str, new_source: &str, table: &LinkTable) -> String {
    let doc = ofm::parse(text);
    let moved = |p: String| {
        if p == old_source {
            new_source.to_string()
        } else {
            p
        }
    };
    let mut out = String::with_capacity(text.len() + 32);
    let mut last = 0;
    for link in &doc.links {
        if link.target.is_empty() {
            continue;
        }
        let Resolution::Resolved(before) = table.resolve_strict(&link.target, old_source) else {
            continue;
        };
        let before = moved(before);
        let after = match table.resolve_strict(&link.target, new_source) {
            Resolution::Resolved(p) => Some(moved(p)),
            _ => None,
        };
        if after.as_deref() == Some(before.as_str()) {
            continue;
        }
        out.push_str(&text[last..link.range.start]);
        out.push_str(&replace_target(
            &text[link.range.clone()],
            link,
            new_source,
            &before,
        ));
        last = link.range.end;
    }
    out.push_str(&text[last..]);
    out
}

/// Rewrites the links of the note `old_source` (now at `new_source`, which
/// may be the same) after several files moved at once, as when a folder is
/// renamed. `moves` maps old paths to new ones; `before` and `after` list the
/// vault before and after the moves. A link is changed only when, read from
/// its new place against the new vault, it would no longer reach the file it
/// reached before; every other byte is kept. Ambiguous and unresolved links
/// stay as they are.
pub fn rewrite_for_moves(
    text: &str,
    old_source: &str,
    new_source: &str,
    moves: &HashMap<String, String>,
    before: &LinkTable,
    after: &LinkTable,
) -> String {
    let doc = ofm::parse(text);
    let mut out = String::with_capacity(text.len() + 32);
    let mut last = 0;
    for link in &doc.links {
        if link.target.is_empty() {
            continue;
        }
        let Resolution::Resolved(was) = before.resolve_strict(&link.target, old_source) else {
            continue;
        };
        let now = moves.get(&was).cloned().unwrap_or(was);
        if after.resolve_strict(&link.target, new_source) == Resolution::Resolved(now.clone()) {
            continue;
        }
        out.push_str(&text[last..link.range.start]);
        out.push_str(&replace_target(
            &text[link.range.clone()],
            link,
            new_source,
            &now,
        ));
        last = link.range.end;
    }
    out.push_str(&text[last..]);
    out
}

/// Keeps the link's style: a bare name stays a bare name, a path stays a path,
/// and an explicit `.md` stays.
pub fn format_wiki_target(original: &str, destination: &str) -> String {
    let ext = if strip_md(original).len() != original.len() {
        ".md"
    } else {
        ""
    };
    let dest = strip_md(destination);
    let base = if original.contains('/') {
        dest
    } else {
        basename(dest)
    };
    format!("{base}{ext}")
}

/// Like [`format_wiki_target`], but `./` and `../` links stay relative to the note.
pub fn format_markdown_target(original: &str, destination: &str, source: &str) -> String {
    if original.starts_with("./") || original.starts_with("../") {
        let ext = if strip_md(original).len() != original.len() {
            ".md"
        } else {
            ""
        };
        let mut rel = relative_path(dirname(source), strip_md(destination));
        if !rel.starts_with('.') {
            rel = format!("./{rel}");
        }
        return format!("{rel}{ext}");
    }
    format_wiki_target(original, destination)
}

/// JavaScript's `encodeURIComponent`.
pub fn encode_uri_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table() -> LinkTable {
        LinkTable::new([
            "Home.md",
            "Ideas.md",
            "Projects/Project Alpha.md",
            "Projects/Notes.md",
            "Archive/Notes.md",
            "img.png",
        ])
    }

    #[test]
    fn strict_resolution() {
        let t = table();
        use Resolution::*;
        assert_eq!(t.resolve_strict("home", "x.md"), Resolved("Home.md".into()));
        assert_eq!(
            t.resolve_strict("Ideas.md", "x.md"),
            Resolved("Ideas.md".into())
        );
        assert_eq!(
            t.resolve_strict("Project Alpha", "Home.md"),
            Resolved("Projects/Project Alpha.md".into())
        );
        assert_eq!(
            t.resolve_strict("../Ideas.md", "Projects/Project Alpha.md"),
            Resolved("Ideas.md".into())
        );
        assert_eq!(
            t.resolve_strict("./Notes", "Projects/Project Alpha.md"),
            Resolved("Projects/Notes.md".into())
        );
        assert!(matches!(t.resolve_strict("Notes", "Home.md"), Ambiguous(c) if c.len() == 2));
        assert_eq!(t.resolve_strict("Other/Notes", "Home.md"), Missing);
        assert_eq!(
            t.resolve_strict("img.png", "Home.md"),
            Resolved("img.png".into())
        );
    }

    #[test]
    fn display_resolution_picks_best_candidate() {
        let t = table();
        assert_eq!(
            t.resolve("Notes", "Archive/Index.md"),
            Some("Archive/Notes.md")
        );
        assert_eq!(
            t.resolve("Notes", "Projects/x.md"),
            Some("Projects/Notes.md")
        );
        assert_eq!(t.resolve("Notes", "Home.md"), Some("Archive/Notes.md"));
        assert_eq!(
            t.resolve("Projects/Notes", "Home.md"),
            Some("Projects/Notes.md")
        );
        assert_eq!(t.resolve("Missing", "Home.md"), None);
    }

    #[test]
    fn insert_and_remove() {
        let mut t = table();
        t.remove("Archive/Notes.md");
        assert_eq!(
            t.resolve_strict("Notes", "Home.md"),
            Resolution::Resolved("Projects/Notes.md".into())
        );
        t.insert("New.md".into());
        assert!(t.contains("New.md"));
    }

    #[test]
    fn path_helpers() {
        assert_eq!(join_normalize("Projects", "../Ideas"), "Ideas");
        assert_eq!(join_normalize("", "../x"), "../x");
        assert_eq!(
            relative_path("Projects", "Archive/Idea Bank"),
            "../Archive/Idea Bank"
        );
        assert_eq!(relative_path("", "a/b"), "a/b");
        assert_eq!(encode_uri_component("Idea Bank(1)"), "Idea%20Bank(1)");
    }

    // Matches what obsidian-mcp@2.0.1 produced in tests/golden (crates/mcp).
    #[test]
    fn rewrite_on_move_matches_obsidian_mcp() {
        let mut t = LinkTable::new(["Home.md", "Ideas.md", "Projects/Project Alpha.md"]);
        let home = "See [[Project Alpha]] and [[Ideas#Later|later ideas]].\n`[[Ideas]]`\n";
        let alpha = "Related: [[Ideas#^fast-search]] and [notes](../Ideas.md).\n";
        let r1 = rewrite_links(
            home,
            "Home.md",
            "Ideas.md",
            "Archive/Idea Bank.md",
            RewriteMode::Move,
            &t,
        );
        assert_eq!(
            r1.text,
            "See [[Project Alpha]] and [[Idea Bank#Later|later ideas]].\n`[[Ideas]]`\n"
        );
        let r2 = rewrite_links(
            alpha,
            "Projects/Project Alpha.md",
            "Ideas.md",
            "Archive/Idea Bank.md",
            RewriteMode::Move,
            &t,
        );
        assert_eq!(
            r2.text,
            "Related: [[Idea Bank#^fast-search]] and [notes](../Archive/Idea%20Bank.md).\n"
        );

        t.insert("Other/Ideas.md".into());
        let r3 = rewrite_links(home, "Home.md", "Ideas.md", "X.md", RewriteMode::Move, &t);
        // The root-level exact match wins over the new same-named note, so it is not ambiguous.
        assert!(r3.text.contains("[[X#Later|later ideas]]"), "{}", r3.text);
        assert_eq!(r3.ambiguous, 0);
    }

    #[test]
    fn rewrite_mark_broken_and_tables() {
        let t = LinkTable::new(["A.md", "Sub/B.md", "Dup/B.md"]);
        let text = "| [[A\\|alias]] | ![[A]] | [[B]] |";
        let r = rewrite_links(text, "x.md", "A.md", "", RewriteMode::MarkBroken, &t);
        assert_eq!(r.text, "| ~~[[A\\|alias]]~~ | ~~![[A]]~~ | [[B]] |");
        assert_eq!(r.ambiguous, 0, "[[B]] is ambiguous but cannot mean A");
        let b = rewrite_links(text, "x.md", "Sub/B.md", "", RewriteMode::MarkBroken, &t);
        assert_eq!(b.text, text);
        assert_eq!(b.ambiguous, 1);
        let m = rewrite_links(text, "x.md", "A.md", "Z/New A.md", RewriteMode::Move, &t);
        assert_eq!(m.text, "| [[New A\\|alias]] | ![[New A]] | [[B]] |");
    }

    #[test]
    fn folder_moves_fix_links_inside_and_outside() {
        let old = [
            "Home.md",
            "Projects/Alpha.md",
            "Projects/Sub/Beta.md",
            "Projects/pic.png",
        ];
        let moves: HashMap<String, String> = [
            ("Projects/Alpha.md", "Work/Alpha.md"),
            ("Projects/Sub/Beta.md", "Work/Sub/Beta.md"),
            ("Projects/pic.png", "Work/pic.png"),
        ]
        .into_iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let before = LinkTable::new(old);
        let after = LinkTable::new(
            old.iter()
                .map(|p| moves.get(*p).cloned().unwrap_or(p.to_string())),
        );
        // Outside note: bare names stay, folder paths follow.
        let home = "[[Alpha]] [[Projects/Sub/Beta|b]] ![[Projects/pic.png]] [x](Projects/Alpha.md)";
        assert_eq!(
            rewrite_for_moves(home, "Home.md", "Home.md", &moves, &before, &after),
            "[[Alpha]] [[Work/Sub/Beta|b]] ![[Work/pic.png]] [x](Work/Alpha.md)"
        );
        // Moved note: relative links inside the folder still work, links out are rebased.
        let alpha = "[x](Sub/Beta.md) [h](../Home.md) [[Home]]";
        assert_eq!(
            rewrite_for_moves(
                alpha,
                "Projects/Alpha.md",
                "Work/Alpha.md",
                &moves,
                &before,
                &after
            ),
            alpha
        );
        let beta = "[[Projects/Alpha]] [up](../Alpha.md)";
        assert_eq!(
            rewrite_for_moves(
                beta,
                "Projects/Sub/Beta.md",
                "Work/Sub/Beta.md",
                &moves,
                &before,
                &after
            ),
            "[[Work/Alpha]] [up](../Alpha.md)"
        );
    }

    #[test]
    fn rebase_keeps_targets_of_a_moved_note() {
        let t = table();
        let text = "[[Ideas]] [up](../Ideas.md) [same](./Notes.md) [[Projects/Notes]] [[Notes]] [[Nope]]\n";
        let out = rebase_links(
            text,
            "Projects/Project Alpha.md",
            "Projects/Deep/Project Alpha.md",
            &t,
        );
        assert_eq!(
            out,
            "[[Ideas]] [up](../../Ideas.md) [same](../Notes.md) [[Projects/Notes]] [[Notes]] [[Nope]]\n"
        );
        // Nothing to do when the folder stays the same.
        assert_eq!(
            rebase_links(text, "Projects/Project Alpha.md", "Projects/Renamed.md", &t),
            text
        );
    }
}
