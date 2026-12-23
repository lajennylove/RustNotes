//! Parses the reading view's Markdown into events and finds its callouts.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// What an event means beyond itself.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Mark {
    None,
    /// Part of a callout's `[!kind]` marker: left out.
    Skip,
    /// The start of a callout (a quote whose first line is `[!kind]`).
    CalloutStart(String),
    /// The end of a callout.
    CalloutEnd,
}

pub(crate) struct Prepared {
    pub events: Vec<Event<'static>>,
    /// One per event.
    pub marks: Vec<Mark>,
}

pub(crate) fn prepare(markdown: &str) -> Prepared {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH;
    let events: Vec<Event<'static>> = Parser::new_ext(markdown, options)
        .map(Event::into_static)
        .collect();
    let mut marks = vec![Mark::None; events.len()];
    for i in 0..events.len() {
        if !matches!(events[i], Event::Start(Tag::BlockQuote(_)))
            || !matches!(events.get(i + 1), Some(Event::Start(Tag::Paragraph)))
        {
            continue;
        }
        // The first line's text: `[`, `!kind`, `]` may come as separate events.
        let mut j = i + 2;
        let mut first = String::new();
        while let Some(Event::Text(t)) = events.get(j) {
            first.push_str(t);
            j += 1;
        }
        let Some(kind) = first
            .strip_prefix("[!")
            .and_then(|r| r.strip_suffix(']'))
            .filter(|k| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        else {
            continue;
        };
        if !matches!(
            events.get(j),
            Some(Event::SoftBreak | Event::End(TagEnd::Paragraph))
        ) {
            continue;
        }
        let Some(end) = matching_end(&events, i) else {
            continue;
        };
        marks[i] = Mark::CalloutStart(kind.to_ascii_lowercase());
        marks[end] = Mark::CalloutEnd;
        for m in &mut marks[i + 2..j] {
            *m = Mark::Skip;
        }
        if matches!(events[j], Event::SoftBreak) {
            marks[j] = Mark::Skip;
        }
    }
    Prepared { events, marks }
}

/// The index of the `End` that closes the `Start` at `start`.
pub(crate) fn matching_end(events: &[Event], start: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (k, e) in events.iter().enumerate().skip(start) {
        match e {
            Event::Start(_) => depth += 1,
            Event::End(_) => {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

/// The plain text of the events (an image's alt text, a code block).
pub(crate) fn plain_text(events: &[Event]) -> String {
    let mut out = String::new();
    for e in events {
        match e {
            Event::Text(t) | Event::Code(t) | Event::InlineMath(t) | Event::DisplayMath(t) => {
                out.push_str(t)
            }
            Event::SoftBreak | Event::HardBreak => out.push(' '),
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callouts_are_found_and_their_marker_left_out() {
        let p = prepare("> [!warning]\n> **Careful**\n>\n> body\n\n> plain [!x]\n");
        let starts: Vec<_> = p
            .marks
            .iter()
            .filter_map(|m| match m {
                Mark::CalloutStart(k) => Some(k.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(starts, ["warning"]);
        let kept: String = p
            .events
            .iter()
            .zip(&p.marks)
            .filter(|(_, m)| **m != Mark::Skip)
            .map(|(e, _)| plain_text(std::slice::from_ref(e)))
            .collect();
        assert_eq!(kept, "Carefulbodyplain [!x]");
    }
}
