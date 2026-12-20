//! Fuzzy matching for the quick switcher and command palette.
//!
//! The query's characters must appear in order (case-insensitive). The score
//! rewards matches at word starts (after `/`, space, `-`, `_`, `.`, or a
//! lower→upper case change), consecutive runs, and matches in the file name
//! rather than the folders; it penalises gaps. Space-separated query words
//! must each match.

use rayon::prelude::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub score: i64,
    /// Byte offsets (in the candidate) of the matched characters.
    pub positions: Vec<usize>,
}

fn is_boundary(prev: Option<char>, c: char) -> bool {
    match prev {
        None => true,
        Some(p) => {
            matches!(p, '/' | ' ' | '-' | '_' | '.' | '(' | '[')
                || (p.is_lowercase() && c.is_uppercase())
        }
    }
}

fn eq_ci(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

/// Best match of one query word, starting the search at each candidate
/// start position and keeping the best (greedy per start; cheap and good).
fn match_word(word: &[char], chars: &[(usize, char)], name_start: usize) -> Option<Match> {
    let first = *word.first()?;
    let mut best: Option<Match> = None;
    for (start_index, &(_, c)) in chars.iter().enumerate() {
        if !eq_ci(c, first) {
            continue;
        }
        let mut positions = Vec::with_capacity(word.len());
        let mut score: i64 = 0;
        let mut ci = start_index;
        let mut last: Option<usize> = None;
        let mut ok = true;
        for &q in word {
            while ci < chars.len() && !eq_ci(chars[ci].1, q) {
                ci += 1;
            }
            if ci == chars.len() {
                ok = false;
                break;
            }
            let (byte, c) = chars[ci];
            let prev = ci.checked_sub(1).map(|i| chars[i].1);
            score += 10;
            if is_boundary(prev, c) {
                score += 30;
            }
            if c == q {
                score += 1; // exact case
            }
            if byte >= name_start {
                score += 15;
            }
            match last {
                Some(l) if l + 1 == ci => score += 25,
                Some(l) => score -= (ci - l - 1).min(20) as i64,
                None => score -= (ci.min(30)) as i64 / 3,
            }
            positions.push(byte);
            last = Some(ci);
            ci += 1;
        }
        // A match that ends a word ("42" in "0042.md") beats one inside it.
        let ends_word = ci >= chars.len() || matches!(chars[ci].1, '.' | ' ' | '/' | '-' | '_');
        if ok && ends_word {
            score += 10;
        }
        if ok && best.as_ref().is_none_or(|b| score > b.score) {
            best = Some(Match { score, positions });
        }
    }
    best
}

/// Scores `candidate` against `query`; `None` if some query word is missing.
pub fn score(query: &str, candidate: &str) -> Option<Match> {
    let chars: Vec<(usize, char)> = candidate.char_indices().collect();
    let name_start = candidate.rfind('/').map_or(0, |i| i + 1);
    let mut total = Match {
        score: 0,
        positions: Vec::new(),
    };
    let mut words = 0;
    for word in query.split_whitespace() {
        let word: Vec<char> = word.chars().collect();
        let m = match_word(&word, &chars, name_start)?;
        total.score += m.score;
        total.positions.extend(m.positions);
        words += 1;
    }
    if words == 0 {
        return None;
    }
    total.positions.sort_unstable();
    total.positions.dedup();
    // Shorter candidates win ties.
    total.score -= (chars.len() / 8) as i64;
    Some(total)
}

/// Ranks `candidates` against `query` in parallel; returns up to `limit`
/// `(index, match)` pairs, best first (ties: shorter, then alphabetical).
pub fn rank<S: AsRef<str> + Sync>(
    query: &str,
    candidates: &[S],
    limit: usize,
) -> Vec<(usize, Match)> {
    let mut hits: Vec<(usize, Match)> = candidates
        .par_iter()
        .enumerate()
        .filter_map(|(i, c)| score(query, c.as_ref()).map(|m| (i, m)))
        .collect();
    let key = |(i, m): &(usize, Match)| {
        (
            std::cmp::Reverse(m.score),
            candidates[*i].as_ref().len(),
            candidates[*i].as_ref().to_lowercase(),
        )
    };
    if hits.len() > limit {
        hits.select_nth_unstable_by_key(limit, key);
        hits.truncate(limit);
    }
    hits.sort_by_cached_key(key);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_characters_in_order() {
        assert!(score("pa", "Projects/Alpha.md").is_some());
        assert!(score("ap", "Projects/Alpha.md").is_some()); // a…p in "Alpha"
        assert!(score("zz", "Projects/Alpha.md").is_none());
        assert!(score("", "x").is_none());
        assert_eq!(score("ALP", "Alpha").unwrap().positions, [0, 1, 2]);
        assert!(score("été", "Notes/Été.md").is_some());
    }

    #[test]
    fn ranks_name_starts_and_runs_first() {
        let c = [
            "Archive/old plan.md",
            "Projects/Plan.md",
            "people/Paul Lane.md",
            "Planning/Ideas.md",
            "Templates/Daily.md",
        ];
        let ranked: Vec<&str> = rank("plan", &c, 10).iter().map(|(i, _)| c[*i]).collect();
        assert_eq!(ranked[0], "Projects/Plan.md");
        assert!(!ranked.contains(&"Templates/Daily.md"));
        // Multiple words must all match.
        let ranked: Vec<&str> = rank("arch plan", &c, 10)
            .iter()
            .map(|(i, _)| c[*i])
            .collect();
        assert_eq!(ranked, ["Archive/old plan.md"]);
    }

    #[test]
    fn limit_keeps_the_best() {
        let c: Vec<String> = (0..1000).map(|i| format!("Area/Note {i:04}.md")).collect();
        let top = rank("note 42", &c, 5);
        assert_eq!(top.len(), 5);
        assert_eq!(c[top[0].0], "Area/Note 0042.md");
        assert_eq!(rank("note 0042", &c, 5).len(), 1);
    }
}
