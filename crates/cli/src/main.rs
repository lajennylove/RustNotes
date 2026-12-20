//! `rustnotes` command line.
//!
//! - `rustnotes index [--no-cache] <vault>`: read-only summary of a vault (links,
//!   tags, backlinks). Parsed notes are cached in the OS cache folder (never in
//!   the vault) so the next run only re-reads changed notes.
//! - `rustnotes mcp --vault id=/abs/path [--vault ...]`: MCP server over stdio,
//!   tool-compatible with obsidian-mcp@2. `serve` is accepted as an alias of `mcp`,
//!   so `obsidian-mcp serve --vault ...` configs only need a new command.
//! - `rustnotes recovery list --vault ...` / `recovery restore --vault ... --id <id>`:
//!   the transaction journal in `.obsidian-mcp/transactions` (shared with obsidian-mcp).

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "usage:
  rustnotes index [--no-cache] <path-to-vault>
  rustnotes mcp --vault <id>=<absolute-path> [--vault <id>=<absolute-path> ...]
  rustnotes recovery list --vault <id>=<absolute-path> [...]
  rustnotes recovery restore --vault <id>=<absolute-path> --id <transaction-id>";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("index") if args.len() == 2 => index(&args[1], true),
        Some("index") if args.len() == 3 && args[1] == "--no-cache" => index(&args[2], false),
        Some("mcp" | "serve") => mcp(&args[1..]),
        Some("recovery") => recovery(&args[1..]),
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

fn mcp(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let server = mcp::Server::new(parse_vaults(args)?)?;
    for (id, watching, rescan) in server.watch_status() {
        // stderr only: stdout carries the MCP protocol.
        let rescan = rescan.map_or("no".to_string(), |d| format!("every {}s", d.as_secs()));
        eprintln!("rustnotes mcp: vault '{id}': watching {watching}, full rescan {rescan}");
    }
    for (id, result) in server.recover_incomplete() {
        match result {
            Ok(ids) if ids.is_empty() => {}
            Ok(ids) => eprintln!(
                "rustnotes mcp: vault '{id}': rolled back {} interrupted transaction(s): {}",
                ids.len(),
                ids.join(", ")
            ),
            Err(e) => eprintln!("rustnotes mcp: vault '{id}': recovery failed: {e}"),
        }
    }
    server.warm_in_background();
    server.serve_stdio()?;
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
