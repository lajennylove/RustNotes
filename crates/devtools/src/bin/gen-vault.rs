//! `gen-vault <dir> [notes]`: writes a synthetic vault for benchmarks.
//!
//! Deterministic (fixed seed), with folders, frontmatter, wikilinks (some
//! ambiguous, some unresolved), Markdown links, nested tags, headings, block ids,
//! code blocks and comments, so every parser path is exercised.

use std::fmt::Write as _;
use std::path::PathBuf;

/// Small deterministic PRNG (xorshift64*), so runs are comparable.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const WORDS: &[&str] = &[
    "alpha", "beta", "gamma", "delta", "rust", "notes", "graph", "vault", "index", "search",
    "editor", "render", "latency", "project", "meeting", "idea", "review", "design", "plan",
    "budget", "Café", "naïve", "über", "日本", "summary", "draft", "release", "bug", "feature",
];
const TAGS: &[&str] = &[
    "project/active",
    "project/done",
    "idea",
    "idea/perf",
    "meeting",
    "todo",
    "review",
    "area/work",
    "area/home",
    "reading",
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(dir) = args.first() else {
        eprintln!("usage: gen-vault <dir> [notes=50000]");
        std::process::exit(2);
    };
    let n: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(50_000);
    let root = PathBuf::from(dir);
    std::fs::create_dir_all(root.join(".obsidian")).unwrap();
    std::fs::write(root.join(".obsidian/app.json"), "{}\n").unwrap();

    let folders = (n / 500).max(1);
    let name = |i: usize| format!("Note {i:06}");
    let folder = |i: usize| format!("Area {:03}/Sub {}", i % folders, i % 7);
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let mut bytes = 0usize;

    for i in 0..n {
        let mut s = String::new();
        if i % 3 != 0 {
            let t1 = TAGS[rng.below(TAGS.len() as u64) as usize];
            let t2 = TAGS[rng.below(TAGS.len() as u64) as usize];
            let _ = write!(
                s,
                "---\ntags: [{t1}, {t2}]\naliases: [N{i}]\ncreated: 2026-01-01\n---\n"
            );
        }
        let _ = writeln!(s, "# {}\n", name(i));
        let paragraphs = 3 + rng.below(6) as usize;
        for p in 0..paragraphs {
            let words = 20 + rng.below(60) as usize;
            for w in 0..words {
                if w > 0 {
                    s.push(' ');
                }
                s.push_str(WORDS[rng.below(WORDS.len() as u64) as usize]);
                match rng.below(40) {
                    0 => {
                        let _ = write!(s, " [[{}]]", name(rng.below(n as u64) as usize));
                    }
                    1 => {
                        let target = rng.below(n as u64) as usize;
                        let _ = write!(s, " [[{}/{}#Section|see]]", folder(target), name(target));
                    }
                    2 => {
                        let _ = write!(s, " #{}", TAGS[rng.below(TAGS.len() as u64) as usize]);
                    }
                    3 => s.push_str(" [[Missing Page]]"),
                    4 => s.push_str(" [[Shared]]"), // ambiguous: one per top folder
                    _ => {}
                }
            }
            if p == 1 {
                let _ = write!(s, " ^b{i}");
            }
            s.push_str("\n\n");
            if p == 0 {
                s.push_str("## Section\n\n");
            }
        }
        if i % 10 == 0 {
            s.push_str(
                "```rust\nlet x = \"[[not a link]] #nottag\";\n```\n%% hidden [[comment]] %%\n",
            );
        }
        let path = root.join(folder(i)).join(format!("{}.md", name(i)));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        bytes += s.len();
        std::fs::write(path, s).unwrap();
    }
    for f in 0..folders.min(20) {
        let path = root.join(format!("Area {f:03}/Shared.md"));
        std::fs::write(path, "# Shared\n").unwrap();
    }
    println!(
        "wrote {n} notes ({:.1} MB) to {}",
        bytes as f64 / 1e6,
        root.display()
    );
}
