//! `rustnotes` command line.
//!
//! - `rustnotes index [--no-cache] <vault>`: read-only summary of a vault (links,
//!   tags, backlinks). Parsed notes are cached in the OS cache folder (never in
//!   the vault) so the next run only re-reads changed notes.
//! - `rustnotes mcp --vault id=/abs/path [--vault ...]`: MCP server over stdio,
//!   tool-compatible with obsidian-mcp@2. `serve` is accepted as an alias of `mcp`,
//!   so `obsidian-mcp serve --vault ...` configs only need a new command.
//!   `--http <addr>` serves MCP Streamable HTTP at `http://<addr>/mcp` instead
//!   (loopback only unless `RUSTNOTES_MCP_TOKEN` is set; with it set, clients
//!   must send `Authorization: Bearer <token>`).
//! - `rustnotes search [--match-case] <vault> <query>`: Obsidian search syntax
//!   (`tag:`, `line:(…)`, `[property:value]`, `/regex/`, …), read-only.
//! - `rustnotes import notion <export.zip> <vault-folder>`: Notion's
//!   "Markdown & CSV" export into a vault (a new `Notion` folder, or the root
//!   of an empty vault; a folder that is not a vault yet becomes one).
//! - `rustnotes export [--a4] <vault> <note> <out.pdf|out.html>`: a note as
//!   the reading view shows it (embeds and callouts; no Dataview/Bases
//!   results), as a PDF or a self-contained HTML file.
//! - `rustnotes recovery list --vault ...` / `recovery restore --vault ... --id <id>`:
//!   the transaction journal in `.obsidian-mcp/transactions` (shared with obsidian-mcp).

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "usage:
  rustnotes index [--no-cache] <path-to-vault>
  rustnotes mcp --vault <id>=<absolute-path> [--vault ...] [--http <host:port>]
  rustnotes search [--match-case] <path-to-vault> <query>
  rustnotes import notion <export.zip> <path-to-vault>
  rustnotes export [--a4] <path-to-vault> <note.md> <out.pdf|out.html>
  rustnotes recovery list --vault <id>=<absolute-path> [...]
  rustnotes recovery restore --vault <id>=<absolute-path> --id <transaction-id>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("index") if args.len() == 2 => index(&args[1], true),
        Some("index") if args.len() == 3 && args[1] == "--no-cache" => index(&args[2], false),
        Some("mcp" | "serve") => mcp(&args[1..]),
        Some("recovery") => recovery(&args[1..]),
        Some("import") if args.len() == 4 && args[1] == "notion" => {
            import_notion(&args[2], &args[3])
        }
        Some("export") if args.len() == 4 => export_note(&args[1], &args[2], &args[3], false),
        Some("export") if args.len() == 5 && args[1] == "--a4" => {
            export_note(&args[2], &args[3], &args[4], true)
        }
        Some("search") if args.len() == 3 => search_cmd(&args[1], &args[2], false),
        Some("search") if args.len() == 4 && args[1] == "--match-case" => {
            search_cmd(&args[2], &args[3], true)
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn export_note(
    folder: &str,
    note: &str,
    out: &str,
    a4: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let vault = vault::Vault::open(folder)?;
    let note = note.replace('\\', "/");
    let text = String::from_utf8(vault.read(&note)?.bytes)?;
    let table = resolve::LinkTable::new(vault.files());
    let load_text = |p: &str| {
        vault
            .resolve(p)
            .ok()
            .and_then(|a| std::fs::read_to_string(a).ok())
    };
    let cx = app_core::reading::Context {
        table: &table,
        load: &load_text,
        mark: None,
        base: None,
        dataview: None,
        tasks: None,
    };
    let reading = app_core::reading::render(&text, &note, &cx);
    let properties: Vec<(String, String)> = reading
        .properties
        .iter()
        .map(|p| (p.key.clone(), p.values.join(", ")))
        .collect();
    let name = resolve::basename(&note);
    let title = name.strip_suffix(".md").unwrap_or(name);
    let load = |p: &str| vault.resolve(p).ok().and_then(|a| std::fs::read(a).ok());
    let input = export::Note {
        title: Some(title),
        properties: &properties,
        markdown: &reading.markdown,
        load: &load,
    };
    let bytes = if out.to_lowercase().ends_with(".pdf") {
        let paper = if a4 {
            export::Paper::A4
        } else {
            export::Paper::Letter
        };
        export::pdf(&input, paper)?
    } else {
        export::html(&input).into_bytes()
    };
    std::fs::write(out, bytes)?;
    println!("Exported {note} to {out}");
    Ok(())
}

fn import_notion(zip: &str, folder: &str) -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(folder);
    if !root.join(".obsidian").is_dir() {
        std::fs::create_dir_all(root.join(".obsidian"))?;
    }
    let vault = vault::Vault::open(&root)?;
    let app: serde_json::Value = std::fs::read_to_string(root.join(".obsidian/app.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let options = import::notion::Options {
        markdown_links: app["useMarkdownLinks"].as_bool().unwrap_or(false),
    };
    let (base, report) = import::notion::import_into(std::path::Path::new(zip), &vault, options)?;
    let place = if base.is_empty() {
        "the vault's root".to_string()
    } else {
        format!("{base}/")
    };
    println!("Imported {} into {place}", report.summary());
    for w in &report.warnings {
        eprintln!("warning: {w}");
    }
    Ok(())
}

/// Parses `--vault id=path` (or `--vault=id=path`) arguments.
fn parse_vaults(args: &[String]) -> Result<Vec<(String, PathBuf)>, String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let spec = if let Some(v) = args[i].strip_prefix("--vault=") {
            v.to_string()
        } else if args[i] == "--vault" {
            i += 1;
            args.get(i)
                .cloned()
                .ok_or("--vault needs a value: <id>=<absolute-path>")?
        } else {
            return Err(format!("unknown argument '{}'\n{USAGE}", args[i]));
        };
        let (id, path) = spec
            .split_once('=')
            .ok_or_else(|| format!("--vault '{spec}' must look like <id>=<absolute-path>"))?;
        out.push((id.to_string(), PathBuf::from(path)));
        i += 1;
    }
    Ok(out)
}

/// Splits `--http <addr>` / `--http=<addr>` out of `args`.
fn take_http(args: &[String]) -> Result<(Option<String>, Vec<String>), String> {
    let mut http = None;
    let mut rest = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if let Some(v) = args[i].strip_prefix("--http=") {
            http = Some(v.to_string());
        } else if args[i] == "--http" {
            i += 1;
            http = Some(
                args.get(i)
                    .cloned()
                    .ok_or("--http needs an address such as 127.0.0.1:8765")?,
            );
        } else {
            rest.push(args[i].clone());
        }
        i += 1;
    }
    Ok((http, rest))
}

fn mcp(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (http, args) = take_http(args)?;
    let options = live::Options {
        background_scan: true,
        ..live::Options::default()
    };
    // `initialize` is answered before the vaults are opened: on a network
    // share that is asleep, opening can outlast the client's patience.
    let server = mcp::deferred::Deferred::start(parse_vaults(&args)?, options, |server| {
        for (id, watching, rescan) in server.watch_status() {
            // stderr only: stdout carries the MCP protocol.
            let rescan = rescan.map_or("no".to_string(), |d| format!("every {}s", d.as_secs()));
            eprintln!("rustnotes mcp: vault '{id}': watching {watching}, full rescan {rescan}");
        }
        // In the background: waiting for another writer's lock (a network
        // share, iCloud) must not hold up tool calls. Writes wait for it.
        server.recover_in_background();
        server.warm_in_background();
    })?;
    match http {
        None => {
            use mcp::Handler;
            server.serve_stdio()?
        }
        Some(addr) => {
            let token = std::env::var("RUSTNOTES_MCP_TOKEN").ok();
            let authenticated = token.as_deref().is_some_and(|t| !t.is_empty());
            let options = mcp::http::HttpOptions { token, workers: 4 };
            let running = mcp::http::serve(server, &addr, options)?;
            eprintln!(
                "rustnotes mcp: serving {} ({})",
                running.url(),
                if authenticated {
                    "bearer token required"
                } else {
                    "no token; loopback only"
                }
            );
            running.join();
        }
    }
    Ok(())
}

fn recovery(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let (cmd, rest) = args.split_first().ok_or(USAGE)?;
    let mut id = None;
    let mut vault_args = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        if let Some(v) = rest[i].strip_prefix("--id=") {
            id = Some(v.to_string());
        } else if rest[i] == "--id" {
            i += 1;
            id = Some(rest.get(i).ok_or("--id needs a value")?.clone());
        } else {
            vault_args.push(rest[i].clone());
        }
        i += 1;
    }
    let vaults = parse_vaults(&vault_args)?;
    let ids: Vec<String> = vaults.iter().map(|v| v.0.clone()).collect();
    let server = mcp::Server::new(vaults)?;
    match cmd.as_str() {
        "list" => {
            let mut out = serde_json::Map::new();
            for v in &ids {
                out.insert(
                    v.clone(),
                    server.recovery_list(v).unwrap_or_default().into(),
                );
            }
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
        "restore" => {
            let id = id.ok_or("recovery restore needs --id <transaction-id>")?;
            let [vault] = ids.as_slice() else {
                return Err("recovery restore works on exactly one --vault".into());
            };
            let tx = server.recovery_restore(vault, &id)?;
            println!("restored {id} (as transaction {tx})");
        }
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn search_cmd(path: &str, query: &str, match_case: bool) -> Result<(), Box<dyn std::error::Error>> {
    use rayon::prelude::*;
    let query = search::Query::parse(query, match_case)?;
    let started = Instant::now();
    let vault = vault::Vault::open(path)?;
    let files = vault.files_with_meta();
    let texts: Vec<Option<String>> = files
        .par_iter()
        .map(|f| {
            let lower = f.path.to_ascii_lowercase();
            if !(lower.ends_with(".md") || lower.ends_with(".canvas")) {
                return None;
            }
            let bytes = vault.read(&f.path).ok()?.bytes;
            String::from_utf8(bytes).ok()
        })
        .collect();
    let read = started.elapsed();
    let notes: Vec<search::Note> = files
        .iter()
        .zip(&texts)
        .map(|(f, t)| search::Note {
            modified: f.modified,
            ..search::Note::new(&f.path, t.as_deref())
        })
        .collect();
    let t = Instant::now();
    let hits = query.search(&notes, search::Sort::NameAsc);
    let searched = t.elapsed();
    for hit in &hits {
        let text = texts[hit.index].as_deref().unwrap_or("");
        let matches = query.highlights(&notes[hit.index]);
        match matches.first() {
            Some(r) => {
                let line_start = text[..r.start].rfind('\n').map_or(0, |i| i + 1);
                let line_end = text[r.end..].find('\n').map_or(text.len(), |i| r.end + i);
                let line: String = text[line_start..line_end]
                    .trim()
                    .chars()
                    .take(100)
                    .collect();
                println!("{}  ({} matches)  {line}", hit.path, matches.len());
            }
            None => println!("{}", hit.path),
        }
    }
    eprintln!(
        "{} of {} files matched; read {read:.1?}, searched {searched:.1?}",
        hits.len(),
        files.len()
    );
    Ok(())
}

fn index(path: &str, use_cache: bool) -> Result<(), Box<dyn std::error::Error>> {
    let started = Instant::now();
    let vault = vault::Vault::open(path)?;
    let cache_file = index::cache::default_cache_dir()
        .filter(|_| use_cache)
        .map(|dir| index::cache::cache_file(&dir, vault.root()));
    let (index, reused) = match &cache_file {
        Some(file) => {
            let (index, stats, saved) = index::Index::open_cached(&vault, file);
            if let Err(e) = saved {
                eprintln!("warning: index cache not saved ({}): {e}", file.display());
            }
            (index, Some(stats.reused))
        }
        None => (index::Index::build(&vault), None),
    };
    let elapsed = started.elapsed();

    let unresolved = index.unresolved();
    let unresolved_total: usize = index
        .notes()
        .flat_map(|n| n.doc.links.iter().zip(&n.resolved))
        .filter(|(l, r)| !l.target.is_empty() && r.is_none())
        .count();
    let tags = index.tag_counts();

    println!("Vault:            {}", vault.root().display());
    println!("Files:            {}", index.files().count());
    println!("Notes:            {}", index.note_count());
    println!("Links:            {}", index.link_count());
    println!(
        "Unresolved links: {unresolved_total} ({} distinct)",
        unresolved.len()
    );
    println!("Distinct tags:    {}", tags.len());
    if !index.skipped.is_empty() {
        println!("Skipped notes:    {}", index.skipped.len());
        for (p, why) in index.skipped.iter().take(10) {
            println!("  {p}: {why}");
        }
    }

    let mut top_tags: Vec<_> = tags.iter().collect();
    top_tags.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    println!("\nTop tags (notes using each):");
    for (tag, n) in top_tags.iter().take(10) {
        println!("  #{tag:<30} {n}");
    }

    let mut top_linked: Vec<(&str, usize)> = index
        .files()
        .map(|f| (f, index.backlinks(f).len()))
        .filter(|(_, n)| *n > 0)
        .collect();
    top_linked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    println!("\nMost linked notes (linking notes):");
    for (note, n) in top_linked.iter().take(10) {
        println!("  {note:<40} {n}");
    }

    match (reused, &cache_file) {
        (Some(n), Some(file)) => println!(
            "\nIndexed in {elapsed:.1?} ({n} of {} notes from cache {})",
            index.note_count(),
            file.display()
        ),
        _ => println!("\nIndexed in {elapsed:.1?} (no cache)"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_vaults;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn http_argument() {
        let (http, rest) =
            super::take_http(&args(&["--vault", "a=/x", "--http", "127.0.0.1:0"])).unwrap();
        assert_eq!(http.as_deref(), Some("127.0.0.1:0"));
        assert_eq!(rest, args(&["--vault", "a=/x"]));
        let (http, _) = super::take_http(&args(&["--http=localhost:9"])).unwrap();
        assert_eq!(http.as_deref(), Some("localhost:9"));
        assert!(super::take_http(&args(&["--http"])).is_err());
    }

    #[test]
    fn vault_arguments() {
        let v = parse_vaults(&args(&[
            "--vault",
            "kb=//server/share/kb",
            "--vault=a=C:/x=y",
        ]))
        .unwrap();
        assert_eq!(v[0].0, "kb");
        assert_eq!(v[0].1.to_string_lossy(), "//server/share/kb");
        assert_eq!(v[1].0, "a");
        assert_eq!(v[1].1.to_string_lossy(), "C:/x=y");
        assert!(parse_vaults(&args(&["--vault"])).is_err());
        assert!(parse_vaults(&args(&["--bogus"])).is_err());
        assert!(parse_vaults(&args(&["--vault", "nopath"])).is_err());
    }
}
