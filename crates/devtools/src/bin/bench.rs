//! `bench <vault> [--runs N] [--json FILE] [--read-only]`: times the index build and the MCP
//! tools on a vault made by `gen-vault`. Each operation runs several times
//! (scaled by `--runs`, default 1); first / min / median are reported, and
//! with `--json` written to FILE for `bench-compare`.
//! Read-only apart from one note it creates and deletes, and the index cache
//! next to the vault; `--read-only` skips both (for a real vault).

use serde_json::{Value, json};
use std::cell::RefCell;
use std::time::{Duration, Instant};

thread_local! {
    static RESULTS: RefCell<Vec<Value>> = const { RefCell::new(Vec::new()) };
    static SCALE: RefCell<usize> = const { RefCell::new(1) };
}

/// Runs `f` `runs` times (times `--runs`). `runs == 1` marks a one-shot
/// measurement (server start, warm-up) whose repeats would measure a no-op,
/// so it is never scaled.
fn time<T>(runs: usize, mut f: impl FnMut() -> T) -> (Duration, Duration, Duration, T) {
    let runs = if runs == 1 {
        1
    } else {
        runs * SCALE.with(|s| *s.borrow())
    };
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
    RESULTS.with(|r| {
        r.borrow_mut().push(json!({
            "name": label,
            "first_ns": first.as_nanos() as u64,
            "min_ns": min.as_nanos() as u64,
            "median_ns": median.as_nanos() as u64,
        }))
    });
}

fn main() {
    const USAGE: &str = "usage: bench <vault> [--runs N] [--json FILE] [--read-only]";
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut path = None;
    let mut json_out = None;
    let mut read_only = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--runs" => {
                i += 1;
                let n: usize = args.get(i).and_then(|v| v.parse().ok()).expect(USAGE);
                SCALE.with(|s| *s.borrow_mut() = n.max(1));
            }
            "--json" => {
                i += 1;
                json_out = Some(args.get(i).expect(USAGE).clone());
            }
            "--read-only" => read_only = true,
            other if path.is_none() => path = Some(other.to_string()),
            _ => panic!("{USAGE}"),
        }
        i += 1;
    }
    let path = path.expect(USAGE);
    run(&path, read_only);
    if let Some(file) = json_out {
        let results = RESULTS.with(|r| r.borrow().clone());
        let notes = vault::Vault::open(&path)
            .map(|v| v.notes().len())
            .unwrap_or(0);
        let doc = json!({ "notes": notes, "results": results });
        std::fs::write(&file, serde_json::to_string_pretty(&doc).unwrap()).expect("write --json");
    }
}

/// With `read_only`, nothing is written in or next to the vault: the index
/// cache goes to the temporary folder and the write tests are skipped.
fn run(path: &str, read_only: bool) {
    let abs = std::fs::canonicalize(path).unwrap();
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

    // Warm start: the cache sits next to the vault folder (or, read-only, in
    // the temporary folder), never inside it.
    let cache_file = if read_only {
        std::env::temp_dir().join(format!("rustnotes-bench-{}.bin", std::process::id()))
    } else {
        vault.root().with_extension("rustnotes-index-cache.bin")
    };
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

    let r = time(1, || {
        mcp::Server::new(vec![("bench".into(), abs.clone())]).unwrap()
    });
    report("server start (list + watch)", &r, "");
    let server = r.3;
    // Load every note now, as `rustnotes mcp` does in the background, so the
    // searches below measure the warm cache.
    let r = time(1, || server.warm());
    report("server warm-up (load notes)", &r, "");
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

    // Obsidian search syntax (the app's search pane) over in-memory texts.
    let paths = vault.notes();
    let texts: Vec<String> = paths
        .iter()
        .map(|p| String::from_utf8(vault.read(p).unwrap().bytes).unwrap_or_default())
        .collect();
    // Parsed documents come from the index in the app.
    let docs: Vec<ofm::Document> = texts.iter().map(|t| ofm::parse(t)).collect();
    let notes: Vec<search::Note> = paths
        .iter()
        .zip(&texts)
        .zip(&docs)
        .map(|((p, t), d)| search::Note {
            doc: Some(d),
            ..search::Note::new(p, Some(t))
        })
        .collect();
    for (label, q) in [
        ("obsidian search: two words", "latency budget"),
        ("obsidian search: no match", "zzqx-not-here"),
        ("obsidian search: tag + not", "tag:#project -draft"),
        ("obsidian search: line:( )", "line:(rust editor)"),
        ("obsidian search: regex", r"/note \d{4}5/"),
        ("obsidian search: [property]", "[aliases:N1234]"),
    ] {
        let query = search::Query::parse(q, false).unwrap();
        let r = time(3, || query.search(&notes, search::Sort::NameAsc));
        report(label, &r, &format!("{} hits", r.3.len()));
    }
    drop(notes);
    drop(docs);

    // Desktop app: the file tree is rebuilt whenever the file list changes,
    // and the quick switcher ranks every note on each keystroke.
    let r = time(5, || {
        app_core::tree::FileTree::build(paths.iter().map(String::as_str), [])
    });
    report(
        "app: build file tree",
        &r,
        &format!("{} files", r.3.file_count()),
    );
    let open: std::collections::HashSet<String> = std::collections::HashSet::new();
    let r = time(5, || r.3.visible_rows(&open).len());
    report(
        "app: visible tree rows (collapsed)",
        &r,
        &format!("{} rows", r.3),
    );
    let r = time(5, || app_core::fuzzy::rank("note 0499", &paths, 50).len());
    report("app: quick switcher rank", &r, &format!("{} shown", r.3));
    drop(texts);

    let notes = vault.notes();
    let note = notes[1234.min(notes.len() - 1)].clone();
    let r = time(5, || {
        call(
            "obsidian_read_note",
            json!({"vault": "bench", "path": note}),
        )
    });
    report("read note", &r, "");
    if read_only {
        return;
    }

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
