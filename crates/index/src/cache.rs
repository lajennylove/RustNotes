//! Warm-start cache for the index: parsed notes saved outside the vault.
//!
//! A note is reused when its size and modification time match the cached
//! entry; anything else is read and parsed again. The cache is only an
//! accelerator: if it is missing, stale, from another parser version or
//! corrupt, the index is simply rebuilt from the vault.
//!
//! Format (little-endian, varint lengths): magic, format version,
//! [`ofm::VERSION`], vault root, record count, then one length-prefixed record
//! per note (so records decode in parallel).

use ofm::{BlockId, Document, Frontmatter, Heading, Link, LinkKind, Tag};
use rayon::prelude::*;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const MAGIC: &[u8; 8] = b"RNINDEX\0";
const FORMAT: u32 = 2;

/// What the cache remembers about one note.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub etag: String,
    pub doc: Document,
}

/// The per-user cache folder: `%LOCALAPPDATA%\RustNotes\cache` on Windows,
/// `~/Library/Caches/RustNotes` on macOS, `$XDG_CACHE_HOME/rustnotes` (or
/// `~/.cache/rustnotes`) elsewhere. `None` when no home folder is known.
pub fn default_cache_dir() -> Option<PathBuf> {
    let env = |k: &str| {
        std::env::var_os(k)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if cfg!(windows) {
        env("LOCALAPPDATA").map(|d| d.join("RustNotes").join("cache"))
    } else if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Caches/RustNotes"))
    } else {
        env("XDG_CACHE_HOME")
            .map(|d| d.join("rustnotes"))
            .or_else(|| env("HOME").map(|h| h.join(".cache/rustnotes")))
    }
}

/// The cache file for a vault inside `cache_dir`, named by a hash of the
/// vault's path.
pub fn cache_file(cache_dir: &Path, vault_root: &Path) -> PathBuf {
    let digest = Sha256::digest(vault_root.to_string_lossy().as_bytes());
    let name: String = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    cache_dir.join(format!("index-{name}.bin"))
}

// ---------------------------------------------------------------------------
// Encoding

struct Out(Vec<u8>);

impl Out {
    fn uint(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.0.push((v as u8) | 0x80);
            v >>= 7;
        }
        self.0.push(v as u8);
    }
    fn str(&mut self, s: &str) {
        self.uint(s.len() as u64);
        self.0.extend_from_slice(s.as_bytes());
    }
    fn opt_str(&mut self, s: &Option<String>) {
        match s {
            None => self.uint(0),
            Some(s) => {
                self.uint(s.len() as u64 + 1);
                self.0.extend_from_slice(s.as_bytes());
            }
        }
    }
    fn range(&mut self, r: &Range<usize>) {
        self.uint(r.start as u64);
        self.uint((r.end - r.start) as u64);
    }
    fn strs(&mut self, v: &[String]) {
        self.uint(v.len() as u64);
        for s in v {
            self.str(s);
        }
    }
    fn time(&mut self, t: Option<SystemTime>) {
        match t.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()) {
            None => self.uint(0),
            Some(d) => {
                self.uint(d.as_secs() + 1);
                self.uint(u64::from(d.subsec_nanos()));
            }
        }
    }
    fn doc(&mut self, d: &Document) {
        match &d.frontmatter {
            None => self.uint(0),
            Some(f) => {
                self.uint(1);
                self.range(&f.range);
                self.str(&f.raw);
                self.strs(&f.tags);
                self.strs(&f.aliases);
            }
        }
        self.uint(d.links.len() as u64);
        for l in &d.links {
            let flags = u64::from(l.kind == LinkKind::Markdown) | (u64::from(l.embed) << 1);
            self.uint(flags);
            self.str(&l.target);
            self.opt_str(&l.subpath);
            self.opt_str(&l.alias);
            self.range(&l.range);
        }
        self.uint(d.tags.len() as u64);
        for t in &d.tags {
            self.str(&t.name);
            self.range(&t.range);
        }
        self.uint(d.headings.len() as u64);
        for h in &d.headings {
            self.uint(u64::from(h.level));
            self.str(&h.text);
            self.range(&h.range);
        }
        self.uint(d.block_ids.len() as u64);
        for b in &d.block_ids {
            self.str(&b.id);
            self.range(&b.range);
        }
        for ranges in [&d.comments, &d.highlights] {
            self.uint(ranges.len() as u64);
            for r in ranges {
                self.range(r);
            }
        }
    }
}

struct In<'a>(&'a [u8]);

impl<'a> In<'a> {
    fn uint(&mut self) -> Option<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = self.0.split_first()?;
            self.0 = rest;
            v |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Some(v);
            }
        }
        None
    }
    fn usize(&mut self) -> Option<usize> {
        usize::try_from(self.uint()?).ok()
    }
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.0.len() {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }
    fn str(&mut self) -> Option<String> {
        let n = self.usize()?;
        String::from_utf8(self.bytes(n)?.to_vec()).ok()
    }
    fn opt_str(&mut self) -> Option<Option<String>> {
        match self.usize()? {
            0 => Some(None),
            n => Some(Some(String::from_utf8(self.bytes(n - 1)?.to_vec()).ok()?)),
        }
    }
    fn range(&mut self) -> Option<Range<usize>> {
        let start = self.usize()?;
        let len = self.usize()?;
        Some(start..start.checked_add(len)?)
    }
    /// A count of items each at least one byte long: bounded by what is left,
    /// so a corrupt count cannot trigger a huge allocation.
    fn count(&mut self) -> Option<usize> {
        let n = self.usize()?;
        (n <= self.0.len()).then_some(n)
    }
    fn strs(&mut self) -> Option<Vec<String>> {
        let n = self.count()?;
        (0..n).map(|_| self.str()).collect()
    }
    fn time(&mut self) -> Option<Option<SystemTime>> {
        match self.uint()? {
            0 => Some(None),
            secs => {
                let nanos = u32::try_from(self.uint()?).ok()?;
                let d = Duration::new(secs - 1, nanos);
                Some(SystemTime::UNIX_EPOCH.checked_add(d))
            }
        }
    }
    fn doc(&mut self) -> Option<Document> {
        let frontmatter = match self.uint()? {
            0 => None,
            _ => Some(Frontmatter {
                range: self.range()?,
                raw: self.str()?,
                tags: self.strs()?,
                aliases: self.strs()?,
            }),
        };
        let n = self.count()?;
        let mut links = Vec::with_capacity(n);
        for _ in 0..n {
            let flags = self.uint()?;
            links.push(Link {
                kind: if flags & 1 == 1 {
                    LinkKind::Markdown
                } else {
                    LinkKind::Wiki
                },
                embed: flags & 2 == 2,
                target: self.str()?,
                subpath: self.opt_str()?,
                alias: self.opt_str()?,
                range: self.range()?,
            });
        }
        let n = self.count()?;
        let tags = (0..n)
            .map(|_| {
                Some(Tag {
                    name: self.str()?,
                    range: self.range()?,
                })
            })
            .collect::<Option<_>>()?;
        let n = self.count()?;
        let headings = (0..n)
            .map(|_| {
                Some(Heading {
                    level: u8::try_from(self.uint()?).ok()?,
                    text: self.str()?,
                    range: self.range()?,
                })
            })
            .collect::<Option<_>>()?;
        let n = self.count()?;
        let block_ids = (0..n)
            .map(|_| {
                Some(BlockId {
                    id: self.str()?,
                    range: self.range()?,
                })
            })
            .collect::<Option<_>>()?;
        let n = self.count()?;
        let comments = (0..n).map(|_| self.range()).collect::<Option<_>>()?;
        let n = self.count()?;
        let highlights = (0..n).map(|_| self.range()).collect::<Option<_>>()?;
        Some(Document {
            frontmatter,
            links,
            tags,
            headings,
            block_ids,
            comments,
            highlights,
        })
    }
}

fn header(out: &mut Out, vault_root: &Path) {
    out.0.extend_from_slice(MAGIC);
    out.uint(u64::from(FORMAT));
    out.uint(u64::from(ofm::VERSION));
    out.str(&vault_root.to_string_lossy());
}

/// Encodes `entries` for `vault_root`.
pub(crate) fn encode<'a>(
    vault_root: &Path,
    entries: impl ExactSizeIterator<Item = (&'a str, &'a Entry)>,
) -> Vec<u8> {
    let mut out = Out(Vec::new());
    header(&mut out, vault_root);
    out.uint(entries.len() as u64);
    let mut record = Out(Vec::new());
    for (path, e) in entries {
        record.0.clear();
        record.str(path);
        record.uint(e.len);
        record.time(e.modified);
        record.str(&e.etag);
        record.doc(&e.doc);
        out.uint(record.0.len() as u64);
        out.0.extend_from_slice(&record.0);
    }
    out.0
}

/// Decodes a cache written for `vault_root` by this version; `None` if it is
/// for another vault or version, or damaged.
pub(crate) fn decode(bytes: &[u8], vault_root: &Path) -> Option<HashMap<String, Entry>> {
    let mut expected = Out(Vec::new());
    header(&mut expected, vault_root);
    let mut input = In(bytes.strip_prefix(expected.0.as_slice())?);
    let n = input.count()?;
    let mut records = Vec::with_capacity(n);
    for _ in 0..n {
        let len = input.usize()?;
        records.push(input.bytes(len)?);
    }
    if !input.0.is_empty() {
        return None;
    }
    records
        .into_par_iter()
        .map(|r| {
            let mut input = In(r);
            let path = input.str()?;
            let entry = Entry {
                len: input.uint()?,
                modified: input.time()?,
                etag: input.str()?,
                doc: input.doc()?,
            };
            input.0.is_empty().then_some((path, entry))
        })
        .collect()
}

/// Reads the cache file; `None` when missing or unusable.
pub(crate) fn load(file: &Path, vault_root: &Path) -> Option<HashMap<String, Entry>> {
    decode(&std::fs::read(file).ok()?, vault_root)
}

/// Writes the cache file atomically. Refuses to write inside the vault.
pub(crate) fn save(file: &Path, vault_root: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if file.starts_with(vault_root) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the index cache must not be inside the vault",
        ));
    }
    let dir = file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.persist(file).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_every_field() {
        let text = "---\ntags: [a, b]\naliases: [X]\n---\n# Title\n[[T#H|al]] ![e](f.png) #tag/x ^blk\n## Sub\n[[#local]]";
        let entry = Entry {
            len: 42,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_789)),
            etag: "abc".into(),
            doc: ofm::parse(text),
        };
        let root = Path::new("/vault");
        let bytes = encode(root, [("n.md", &entry)].into_iter());
        let back = decode(&bytes, root).unwrap();
        let got = &back["n.md"];
        assert_eq!(got.doc, entry.doc);
        assert_eq!(got.modified, entry.modified);
        assert_eq!((got.len, got.etag.as_str()), (42, "abc"));
        assert!(!got.doc.links.is_empty() && got.doc.frontmatter.is_some());

        // Another vault, truncation and garbage are all rejected.
        assert!(decode(&bytes, Path::new("/other")).is_none());
        assert!(decode(&bytes[..bytes.len() - 1], root).is_none());
        let mut bad = bytes.clone();
        let at = bad.len() - 3;
        bad.truncate(at);
        bad.extend_from_slice(&[0xff; 12]);
        assert!(decode(&bad, root).is_none());
    }

    #[test]
    fn never_writes_into_the_vault() {
        let dir = tempfile::tempdir().unwrap();
        let err = save(&dir.path().join("x.bin"), dir.path(), b"x").unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }
}
