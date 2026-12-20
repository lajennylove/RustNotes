//! `rustnotes index <vault>`: read-only summary of a vault.
//!
//! Used in phase 1 to compare our link and tag counts with what Obsidian shows.
//! Link resolution here is a simple basename match; the `resolve` crate will
//! replace it with Obsidian's full rules.

use std::collections::{BTreeMap, HashMap};
use std::process::ExitCode;
use std::time::Instant;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, path] if cmd == "index" => match index(path) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("usage: rustnotes index <path-to-vault>");
            ExitCode::from(2)
        }
    }
}

/// Lowercased file name without the `.md` extension: how `[[Name]]` usually resolves.
fn link_key(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_lowercase();
    lower
        .strip_suffix(".md")
        .map(str::to_string)
        .unwrap_or(lower)
}

fn index(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let started = Instant::now();
    let vault = vault::Vault::open(path)?;
    let files = vault.files();
    let notes = vault.notes();

    let mut by_key: HashMap<String, Vec<&str>> = HashMap::new();
    for f in &files {
        by_key.entry(link_key(f)).or_default().push(f);
        by_key.entry(f.to_lowercase()).or_default().push(f);
    }

    let mut links = 0usize;
    let mut unresolved: BTreeMap<String, usize> = BTreeMap::new();
    let mut backlinks: HashMap<&str, usize> = HashMap::new();
    let mut tags: BTreeMap<String, usize> = BTreeMap::new();
    let mut unreadable = 0usize;

    for note in &notes {
        let content = match vault.read(note) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("skip {note}: {e}");
                unreadable += 1;
                continue;
            }
        };
        let text = String::from_utf8_lossy(&content.bytes);
        let doc = ofm::parse(&text);
        for tag in doc.all_tags() {
            *tags.entry(tag.to_lowercase()).or_default() += 1;
        }
        for link in &doc.links {
            if link.target.is_empty() {
                continue; // same-note link
            }
            links += 1;
            let target = link.target.replace('\\', "/");
            let resolved = by_key
                .get(&target.to_lowercase())
                .or_else(|| by_key.get(&link_key(&target)));
            match resolved.and_then(|v| v.first()) {
                Some(&dest) => *backlinks.entry(dest).or_default() += 1,
                None => *unresolved.entry(link.target.clone()).or_default() += 1,
            }
        }
    }

    println!("Vault:            {}", vault.root().display());
    println!("Files:            {}", files.len());
    println!("Notes:            {}", notes.len());
    println!("Links:            {links}");
    println!(
        "Unresolved links: {} ({} distinct)",
        unresolved.values().sum::<usize>(),
        unresolved.len()
    );
    println!("Distinct tags:    {}", tags.len());
    if unreadable > 0 {
        println!("Unreadable notes: {unreadable}");
    }

    let mut top_tags: Vec<_> = tags.iter().collect();
    top_tags.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    println!("\nTop tags:");
    for (tag, n) in top_tags.iter().take(10) {
        println!("  #{tag:<30} {n}");
    }

    let mut top_linked: Vec<_> = backlinks.into_iter().collect();
    top_linked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    println!("\nMost linked notes:");
    for (note, n) in top_linked.iter().take(10) {
        println!("  {note:<40} {n}");
    }

    println!("\nDone in {:.1?}", started.elapsed());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::link_key;

    #[test]
    fn link_keys() {
        assert_eq!(link_key("Projects/Project Alpha.md"), "project alpha");
        assert_eq!(link_key("img.PNG"), "img.png");
    }
}
