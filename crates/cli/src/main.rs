//! `rustnotes` command line.
//!
//! - `rustnotes index <vault>`: read-only summary of a vault (links, tags, backlinks).
//! - `rustnotes mcp --vault id=/abs/path [--vault ...]`: MCP server over stdio,
//!   tool-compatible with obsidian-mcp@2. `serve` is accepted as an alias of `mcp`,
//!   so `obsidian-mcp serve --vault ...` configs only need a new command.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

const USAGE: &str = "usage:
  rustnotes index <path-to-vault>
  rustnotes mcp --vault <id>=<absolute-path> [--vault <id>=<absolute-path> ...]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("index") if args.len() == 2 => index(&args[1]),
        Some("mcp" | "serve") => mcp(&args[1..]),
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
    server.warm_in_background();
    server.serve_stdio()?;
    Ok(())
}

fn index(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let started = Instant::now();
    let vault = vault::Vault::open(path)?;
    let index = index::Index::build(&vault);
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

    println!("\nIndexed in {elapsed:.1?}");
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
