//! The Tags view (Obsidian's Tags core plugin): every tag of the vault with
//! the number of notes that use it, nested by `/`.

use std::collections::HashMap;

/// One line of the tag tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagRow {
    /// The full tag without `#` (`project/alpha`).
    pub tag: String,
    /// The last part (`alpha`).
    pub name: String,
    pub depth: usize,
    /// Notes with this tag or one nested under it.
    pub notes: usize,
}

/// Builds the tree from each note's tags (without `#`, any case: tags
/// are case-insensitive; the first spelling seen is shown).
pub fn tree<'a>(notes: impl IntoIterator<Item = Vec<&'a str>>) -> Vec<TagRow> {
    // lower-case tag -> (shown spelling, notes)
    let mut counts: HashMap<String, (String, usize)> = HashMap::new();
    for tags in notes {
        let mut seen: Vec<String> = Vec::new();
        for t in tags {
            let t = t.trim_start_matches('#').trim_matches('/');
            if t.is_empty() {
                continue;
            }
            // The tag and each parent of it.
            let mut end = 0;
            let parts: Vec<&str> = t.split('/').collect();
            for (i, part) in parts.iter().enumerate() {
                end += part.len() + usize::from(i > 0);
                let prefix = &t[..end];
                let key = prefix.to_lowercase();
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key.clone());
                counts
                    .entry(key)
                    .or_insert_with(|| (prefix.to_string(), 0))
                    .1 += 1;
            }
        }
    }
    let mut rows: Vec<TagRow> = counts
        .into_values()
        .map(|(tag, notes)| TagRow {
            depth: tag.matches('/').count(),
            name: tag.rsplit('/').next().unwrap_or(&tag).to_string(),
            tag,
            notes,
        })
        .collect();
    rows.sort_by(|a, b| {
        a.tag
            .to_lowercase()
            .split('/')
            .cmp(b.tag.to_lowercase().split('/'))
    });
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nests_and_counts() {
        let rows = tree(vec![
            vec!["#project/alpha", "todo"],
            vec!["Project/beta", "project/alpha"],
            vec!["Todo"],
        ]);
        let shown: Vec<(String, usize, usize)> = rows
            .iter()
            .map(|r| (r.tag.clone(), r.depth, r.notes))
            .collect();
        assert_eq!(
            shown,
            vec![
                ("project".into(), 0, 2),
                ("project/alpha".into(), 1, 2),
                ("Project/beta".into(), 1, 1),
                ("todo".into(), 0, 2),
            ]
        );
        assert_eq!(rows[1].name, "alpha");
    }
}
