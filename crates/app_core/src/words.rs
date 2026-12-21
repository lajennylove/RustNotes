//! Word and character counts for the status bar (Obsidian's Word count
//! core plugin): the frontmatter is left out; each CJK character counts as
//! a word, as Obsidian counts them.

/// (words, characters) of a note's text. Characters do not include line
/// breaks.
pub fn count(text: &str) -> (usize, usize) {
    let body = match ofm_body_start(text) {
        Some(start) => &text[start..],
        None => text,
    };
    let mut words = 0;
    let mut in_word = false;
    let mut chars = 0;
    for c in body.chars() {
        if c != '\n' && c != '\r' {
            chars += 1;
        }
        if is_cjk(c) {
            words += 1;
            in_word = false;
        } else if c.is_whitespace() {
            in_word = false;
        } else if !in_word {
            // A run of punctuation alone ("—", "-") is not a word.
            if c.is_alphanumeric() {
                words += 1;
                in_word = true;
            }
        }
    }
    (words, chars)
}

/// Where the text after a `---` frontmatter block starts.
fn ofm_body_start(text: &str) -> Option<usize> {
    let rest = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;
    let head = text.len() - rest.len();
    let mut at = head;
    for line in rest.split_inclusive('\n') {
        at += line.len();
        if line.trim_end() == "---" {
            return Some(at);
        }
    }
    None
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff | 0xac00..=0xd7af)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_words_and_characters() {
        assert_eq!(count("Hello world"), (2, 11));
        assert_eq!(count("---\ntags: [a]\n---\nOne two — three.\n"), (3, 16));
        assert_eq!(count("日本語 text"), (4, 8));
        assert_eq!(count(""), (0, 0));
        assert_eq!(count("don't stop-me now"), (3, 17));
    }
}
