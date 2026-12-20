//! `bench-compare --base A.json [--base ...] --head B.json [--head ...]
//!  [--threshold PCT] [--floor-ms MS]`
//!
//! Compares `bench --json` results from two builds measured on the same
//! machine. For each operation it takes the fastest time over all files of a
//! side (the least noisy statistic), and fails (exit 1) when the head is more
//! than PCT percent (default 10) *and* more than MS milliseconds (default 1)
//! slower than the base. Prints a Markdown table (for a CI job summary).

use serde_json::Value;
use std::collections::BTreeMap;
use std::process::ExitCode;

const USAGE: &str = "usage: bench-compare --base A.json [--base ...] --head B.json [--head ...] [--threshold PCT] [--floor-ms MS]";

/// Fastest `min_ns` per operation across files, keeping first-seen order.
fn best(files: &[String]) -> Result<Vec<(String, u64)>, String> {
    let mut order = Vec::new();
    let mut map: BTreeMap<String, u64> = BTreeMap::new();
    for f in files {
        let text = std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?;
        let doc: Value = serde_json::from_str(&text).map_err(|e| format!("{f}: {e}"))?;
        for r in doc["results"]
            .as_array()
            .ok_or(format!("{f}: no results"))?
        {
            let (Some(name), Some(ns)) = (r["name"].as_str(), r["min_ns"].as_u64()) else {
                return Err(format!("{f}: malformed result {r}"));
            };
            map.entry(name.to_string())
                .and_modify(|v| *v = (*v).min(ns))
                .or_insert_with(|| {
                    order.push(name.to_string());
                    ns
                });
        }
    }
    Ok(order.into_iter().map(|n| (n.clone(), map[&n])).collect())
}

fn ms(ns: u64) -> String {
    format!("{:.2} ms", ns as f64 / 1e6)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (mut base, mut head) = (Vec::new(), Vec::new());
    let (mut threshold, mut floor_ms) = (10.0_f64, 1.0_f64);
    let mut i = 0;
    while i < args.len() {
        let value = args.get(i + 1).cloned();
        let Some(value) = value else {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        };
        match args[i].as_str() {
            "--base" => base.push(value),
            "--head" => head.push(value),
            "--threshold" => threshold = value.parse().unwrap_or(f64::NAN),
            "--floor-ms" => floor_ms = value.parse().unwrap_or(f64::NAN),
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
        i += 2;
    }
    if base.is_empty() || head.is_empty() || threshold.is_nan() || floor_ms.is_nan() {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    }
    let (base, head) = match (best(&base), best(&head)) {
        (Ok(b), Ok(h)) => (b.into_iter().collect::<BTreeMap<_, _>>(), h),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("error: {e}");
            return ExitCode::from(2);
        }
    };

    let mut regressions = 0;
    println!("| Operation | Base | Head | Change | |");
    println!("|---|---:|---:|---:|---|");
    for (name, h) in &head {
        let Some(&b) = base.get(name) else {
            println!("| {name} | — | {} | | new |", ms(*h));
            continue;
        };
        let change = (*h as f64 - b as f64) / b.max(1) as f64 * 100.0;
        let slower_ms = (*h as f64 - b as f64) / 1e6;
        let regressed = change > threshold && slower_ms > floor_ms;
        regressions += usize::from(regressed);
        let mark = if regressed {
            "❌ regression"
        } else if change < -threshold && -slower_ms > floor_ms {
            "faster"
        } else {
            ""
        };
        println!(
            "| {name} | {} | {} | {change:+.1}% | {mark} |",
            ms(b),
            ms(*h)
        );
    }
    for name in base.keys().filter(|n| !head.iter().any(|(h, _)| h == *n)) {
        println!("| {name} | {} | — | | removed |", ms(base[name]));
    }
    println!(
        "\nFastest of all runs per side; a regression is > {threshold}% and > {floor_ms} ms slower."
    );
    if regressions > 0 {
        eprintln!("{regressions} benchmark regression(s)");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
