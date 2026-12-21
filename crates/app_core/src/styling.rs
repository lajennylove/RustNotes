//! How the editor styles Obsidian syntax in the source: links, tags,
//! highlights and comments get their own look, and the markup around them
//! (`[[`, `|`, `]]`, `==`) is dimmed so the text reads first.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// Syntax characters: brackets, the target before an alias, `==`.
    Markup,
    /// The visible text of a link that resolves (or of an external link).
    Link,
    /// The visible text of a link to a note that does not exist yet.
    Unresolved,
    Tag,
    Highlight,
    Comment,
}

/// Styled ranges of `text`, sorted and not overlapping. `resolves` says
/// whether a link's target exists.
pub fn spans(text: &str, resolves: &dyn Fn(&ofm::Link) -> bool) -> Vec<(Range<usize>, Style)> {
    let doc = ofm::parse(text);
    let mut out = Vec::new();
    for c in &doc.comments {
        out.push((c.clone(), Style::Comment));
    }
    let in_comment = |r: &Range<usize>| {
        doc.comments
            .iter()
            .any(|c| c.start <= r.start && r.end <= c.end)
    };
    for link in &doc.links {
        if in_comment(&link.range) {
            continue;
        }
        let style = if resolves(link) {
            Style::Link
        } else {
            Style::Unresolved
        };
        let r = link.range.clone();
        let s = &text[r.clone()];
        let bang = usize::from(link.embed);
        match link.kind {
            ofm::LinkKind::Wiki => {
                let open = r.start + bang + 2;
                let close = r.end.saturating_sub(2).max(open);
                out.push((r.start..open, Style::Markup));
                // With an alias, the target before `|` is markup too.
                let inner = &text[open..close];
                let shown = match inner.rfind('|') {
                    Some(bar) => {
                        out.push((open..open + bar + 1, Style::Markup));
                        open + bar + 1
                    }
                    None => open,
                };
                out.push((shown..close, style));
                out.push((close..r.end, Style::Markup));
            }
            ofm::LinkKind::Markdown => match s.rfind("](") {
                Some(mid) => {
                    let open = r.start + bang + 1;
                    out.push((r.start..open, Style::Markup));
                    out.push((open..r.start + mid, style));
                    out.push((r.start + mid..r.end, Style::Markup));
                }
                None => out.push((r, style)),
            },
        }
    }
    // ofm lists vault links only; external `[text](scheme:...)` links here.
    for (r, mid) in external_links(text) {
        if !in_comment(&r) {
            out.push((r.start..r.start + 1, Style::Markup));
            out.push((r.start + 1..mid, Style::Link));
            out.push((mid..r.end, Style::Markup));
        }
    }
    for t in &doc.tags {
        if !in_comment(&t.range) {
            out.push((t.range.clone(), Style::Tag));
        }
    }
    for h in &doc.highlights {
        if in_comment(h) || h.len() < 4 {
            continue;
        }
        out.push((h.start..h.start + 2, Style::Markup));
        out.push((h.start + 2..h.end - 2, Style::Highlight));
        out.push((h.end - 2..h.end, Style::Markup));
    }
    out.retain(|(r, _)| r.start < r.end);
    out.sort_by_key(|(r, _)| (r.start, r.end));
    // Comments hold the rest; drop anything that starts inside an earlier span.
    let mut kept: Vec<(Range<usize>, Style)> = Vec::with_capacity(out.len());
    for (r, s) in out {
        if kept.last().is_some_and(|(last, _)| r.start < last.end) {
            continue;
        }
        kept.push((r, s));
    }
    kept
}

/// `[text](url)` links whose url has a scheme (`https:`, `mailto:`), as
/// (whole range, offset of `](`).
fn external_links(text: &str) -> Vec<(Range<usize>, usize)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find("](") {
        let mid = from + i;
        from = mid + 2;
        let line_start = text[..mid].rfind('\n').map_or(0, |n| n + 1);
        let Some(open) = text[line_start..mid].rfind('[').map(|o| line_start + o) else {
            continue;
        };
        let rest = &text[mid + 2..];
        let Some(close) = rest
            .find([')', '\n'])
            .filter(|&c| rest.as_bytes()[c] == b')')
        else {
            continue;
        };
        let url = &rest[..close];
        let scheme = url.split_once(':').map_or("", |(s, _)| s);
        let has_scheme = scheme.len() > 1
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
            && !url.contains(' ');
        if has_scheme && open + 1 < mid {
            out.push((open..mid + 2 + close + 1, mid));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(text: &str) -> Vec<(&str, Style)> {
        spans(text, &|l| l.target != "Missing")
            .into_iter()
            .map(|(r, s)| (&text[r], s))
            .collect()
    }

    #[test]
    fn links_tags_highlights_and_comments() {
        use Style::*;
        assert_eq!(
            show(
                "See [[Note#H|shown]], [[Missing]] and [web](https://x.y) #tag ==hi== %%[[Note]]%%"
            ),
            [
                ("[[", Markup),
                ("Note#H|", Markup),
                ("shown", Link),
                ("]]", Markup),
                ("[[", Markup),
                ("Missing", Unresolved),
                ("]]", Markup),
                ("[", Markup),
                ("web", Link),
                ("](https://x.y)", Markup),
                ("#tag", Tag),
                ("==", Markup),
                ("hi", Highlight),
                ("==", Markup),
                ("%%[[Note]]%%", Comment),
            ]
        );
        assert_eq!(
            show("![[pic.png]]"),
            [("![[", Markup), ("pic.png", Link), ("]]", Markup)]
        );
    }
}
