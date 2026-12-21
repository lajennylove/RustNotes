//! Crash reports (opt-in): when the app panics, a report is written to the
//! OS state folder (never a vault). On the next start the user is asked
//! whether to send it; sending opens a prefilled GitHub issue that they
//! review and submit themselves, so nothing leaves the machine unseen.
//!
//! A report holds the version, OS, the panic message and location, and a
//! backtrace. Paths under the home folder are shortened to `~`, and vault
//! folders to `<vault>`, so note names in panic messages do not travel with
//! their folders.

use std::path::{Path, PathBuf};

/// The folder for reports under the state folder.
pub fn dir(state_dir: &Path) -> PathBuf {
    state_dir.join("crashes")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// Unix milliseconds.
    pub time_ms: i64,
    pub version: String,
    pub os: String,
    pub arch: String,
    pub thread: String,
    pub message: String,
    pub location: String,
    pub backtrace: String,
}

impl Report {
    /// The report as Markdown, the body of an issue.
    pub fn to_markdown(&self) -> String {
        format!(
            "**Version:** {}\n**OS:** {} ({})\n**Thread:** {}\n**Where:** `{}`\n\n\
             ```\n{}\n```\n\n<details><summary>Backtrace</summary>\n\n```\n{}\n```\n\n</details>\n",
            self.version,
            self.os,
            self.arch,
            self.thread,
            self.location,
            self.message.trim(),
            self.backtrace.trim()
        )
    }

    /// A one-line title for the issue.
    pub fn title(&self) -> String {
        let first = self.message.lines().next().unwrap_or("").trim();
        let short: String = first.chars().take(80).collect();
        format!("Crash: {short}")
    }

    /// Shortens paths: `home` becomes `~`, each of `vaults` becomes
    /// `<vault>` (longest first, so nested folders are caught).
    pub fn redacted(mut self, home: Option<&Path>, vaults: &[PathBuf]) -> Report {
        let mut swaps: Vec<(String, &str)> = vaults
            .iter()
            .map(|v| (v.to_string_lossy().into_owned(), "<vault>"))
            .collect();
        if let Some(h) = home {
            swaps.push((h.to_string_lossy().into_owned(), "~"));
        }
        swaps.retain(|(from, _)| from.len() > 3);
        swaps.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
        for field in [&mut self.message, &mut self.location, &mut self.backtrace] {
            for (from, to) in &swaps {
                for variant in [from.clone(), from.replace('\\', "/")] {
                    *field = field.replace(&variant, to);
                }
            }
        }
        self
    }
}

/// Writes `report` as `<time>.md` in `dir`.
pub fn write(dir: &Path, report: &Report) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{}.md", report.time_ms));
    let text = format!("# {}\n\n{}", report.title(), report.to_markdown());
    std::fs::write(&path, text)?;
    Ok(path)
}

/// Reports waiting for an answer, oldest first.
pub fn pending(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "md"))
        .collect();
    out.sort();
    out
}

/// A saved report's title and body (the file's first line is the title).
pub fn read(path: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(path).ok()?;
    let (first, body) = text.split_once('\n').unwrap_or((&text, ""));
    Some((
        first.trim_start_matches('#').trim().to_string(),
        body.trim_start().to_string(),
    ))
}

/// Longest issue body sent in the URL; browsers and GitHub refuse very
/// long URLs, so the backtrace is cut.
const MAX_BODY: usize = 6000;

/// The page that opens a new issue on `repo` (`owner/name`) with `title`
/// and `body` filled in.
pub fn issue_url(repo: &str, title: &str, body: &str) -> String {
    let mut body = body.to_string();
    if body.len() > MAX_BODY {
        let mut cut = MAX_BODY;
        while !body.is_char_boundary(cut) {
            cut -= 1;
        }
        body.truncate(cut);
        body.push_str("\n…(cut; the full report is in the app's crashes folder)\n```\n");
    }
    format!(
        "https://github.com/{repo}/issues/new?title={}&body={}&labels=crash",
        encode(title),
        encode(&body)
    )
}

/// Percent-encodes everything but unreserved characters.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Report {
        Report {
            time_ms: 1_700_000_000_000,
            version: "0.2.0".into(),
            os: "windows".into(),
            arch: "x86_64".into(),
            thread: "main".into(),
            message: "index out of bounds in C:\\Users\\ann\\Notes\\Work\\Plan.md".into(),
            location: "crates/app/src/shell.rs:10:5".into(),
            backtrace: "at C:\\Users\\ann\\.cargo\\registry\\x.rs".into(),
        }
    }

    #[test]
    fn reports_are_redacted_saved_and_listed() {
        let r = sample().redacted(
            Some(Path::new("C:\\Users\\ann")),
            &[PathBuf::from("C:\\Users\\ann\\Notes")],
        );
        assert_eq!(r.message, "index out of bounds in <vault>\\Work\\Plan.md");
        assert_eq!(r.backtrace, "at ~\\.cargo\\registry\\x.rs");
        let tmp = tempfile::tempdir().unwrap();
        let d = dir(tmp.path());
        assert!(pending(&d).is_empty());
        let saved = write(&d, &r).unwrap();
        assert_eq!(pending(&d), std::slice::from_ref(&saved));
        let (title, body) = read(&saved).unwrap();
        assert_eq!(
            title,
            "Crash: index out of bounds in <vault>\\Work\\Plan.md"
        );
        assert!(body.starts_with("**Version:** 0.2.0\n"));
    }

    #[test]
    fn issue_urls_are_encoded_and_bounded() {
        let url = issue_url("me/rustnotes", "Crash: a & b", "x y\n");
        assert_eq!(
            url,
            "https://github.com/me/rustnotes/issues/new?title=Crash%3A%20a%20%26%20b&body=x%20y%0A&labels=crash"
        );
        let long = issue_url("me/r", "t", &"é".repeat(10_000));
        assert!(long.len() < 40_000);
    }
}
