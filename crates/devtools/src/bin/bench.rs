//! `bench <vault>`: times the index build and the MCP tools on a vault made by
//! `gen-vault`. Each operation runs 5 times; min / median are reported.
//! Read-only apart from one note it creates and deletes.

use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn time<T>(runs: usize, mut f: impl FnMut() -> T) -> (Duration, Duration, Duration, T) {
    let mut times = Vec::with_capacity(runs);
    let mut last = None;
    for _ in 0..runs {
        // Free the previous result outside the timed region.
        drop(last.take());
        let start = Instant::now();
        last = Some(f());
        times.push(start.elapsed());
    }
    let first = times[0];
    times.sort();
    (first, times[0], times[runs / 2], last.unwrap())
}

fn report(
    label: &str,
    (first, min, median, _): &(Duration, Duration, Duration, impl Sized),
    extra: &str,
) {
    println!("{label:<32} first {first:>9.2?}  min {min:>9.2?}  median {median:>9.2?}  {extra}");
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: bench <vault>");
    let abs = std::fs::canonicalize(&path).unwrap();
    let vault = vault::Vault::open(&abs).unwrap();

    let r = time(3, || index::Index::build_with_stats(&vault));
    let (idx, stats) = &r.3;
    report(
        "index build (parallel)",
        &r,
        &format!("{} notes, {} links", idx.note_count(), idx.link_count()),
    );
    println!(
        "  last run: list {:.2?}, read+parse {:.2?}, assemble {:.2?}, link {:.2?}",
        stats.list, stats.read_parse, stats.assemble, stats.link
    );

    // Warm start: the cache sits next to the vault folder, never inside it.
    let cache_file = vault.root().with_extension("rustnotes-index-cache.bin");
    let _ = std::fs::remove_file(&cache_file);
    let (_, _, saved) = index::Index::open_cached(&vault, &cache_file);
    saved.expect("save index cache");
    let size = std::fs::metadata(&cache_file).map(|m| m.len()).unwrap_or(0);
    let r = time(3, || index::Index::open_cached(&vault, &cache_file));
    let (_, stats, _) = &r.3;
    report(
        "index warm start (cache)",
        &r,
        &format!("{} reused, cache {:.1} MB", stats.reused, size as f64 / 1e6),
    );
    println!(
        "  last run: cache load {:.2?}, list {:.2?}, reuse+parse {:.2?}, assemble {:.2?}, link {:.2?}",
        stats.cache_load, stats.list, stats.read_parse, stats.assemble, stats.link
    );
    let _ = std::fs::remove_file(&cache_file);

    let start = Instant::now();
    let server = mcp::Server::new(vec![("bench".into(), abs.clone())]).unwrap();
    println!(
        "{:<32} {:>15.2?}",
        "server start (list + watch)",
        start.elapsed()
    );
    let call = |name: &str, args: Value| -> Value {
        let out = server.call_tool(name, &args);
        assert!(out.get("isError").is_none(), "{name} failed: {out}");
        out["structuredContent"]["data"].clone()
    };
    let count = |v: &Value| format!("{} matches, more: {}", v["count"], v["has_more"]);

    for (label, args) in [
        (
            "search content, common word",
            json!({"vault": "bench", "query": "latency"}),
        ),
        (
            "search content, no match",
            json!({"vault": "bench", "query": "zzqx-not-here"}),
        ),
        (
            "search content, case-sensitive",
            json!({"vault": "bench", "query": "Café", "case_sensitive": true}),
        ),
        (
            "search filename",
            json!({"vault": "bench", "query": "note 0499", "mode": "filename"}),
        ),
        (
            "search tag (rare match)",
            json!({"vault": "bench", "query": "nope", "mode": "tag"}),
        ),
        (
            "search tag (many matches)",
            json!({"vault": "bench", "query": "project", "mode": "tag"}),
        ),
    ] {
        let r = time(5, || call("obsidian_search_vault", args.clone()));
        report(label, &r, &count(&r.3));
    }

    let note = vault.notes().into_iter().nth(1234).unwrap();
    let r = time(5, || {
        call(
            "obsidian_read_note",
            json!({"vault": "bench", "path": note}),
        )
    });
    report("read note", &r, "");

    let r = time(5, || {
        call(
            "obsidian_create_note",
            json!({"vault": "bench", "path": "zz-bench/tmp", "content": "x"}),
        );
        call(
            "obsidian_delete_note",
            json!({"vault": "bench", "path": "zz-bench/tmp", "mode": "permanent", "confirm_path": "zz-bench/tmp.md"}),
        )
    });
    report("create + delete note", &r, "");

    // Renaming a tag to itself scans and checks every note without changing any.
    let r = time(3, || {
        call(
            "obsidian_rename_tag",
            json!({"vault": "bench", "old_tag": "no-such-tag", "new_tag": "x"}),
        )
    });
    report("rename tag scan (no changes)", &r, "");
}
