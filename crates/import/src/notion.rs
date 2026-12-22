//! Notion's "Markdown & CSV" export to vault files.
//!
//! What the export looks like (Notion Help, "Export your content", and real
//! export files): a `.zip`, sometimes holding further `…-Part-N.zip` files;
//! one Markdown file per page and one CSV per database, every name ending in
//! the page's 32-hex id (`Meeting notes 1a2b….md`), a page's subpages and
//! files in a folder with the page's name and id, and each database's rows as
//! pages in such a folder, their properties as `Key: value` lines under the
//! title. Newer exports add `<name> <id>_all.csv` with every row; it is used
//! when present. Callouts come out as `<aside>` HTML.
//!
//! What the import does:
//! - removes the ids from names, keeping names unique (` 1`, ` 2`…) and
//!   replacing characters links cannot hold;
//! - rewrites links between pages (relative paths or `notion.so` URLs) to
//!   `[[wikilinks]]` or relative Markdown links, and image links to embeds;
//! - turns database rows' property lines into front matter, typed from the
//!   database's CSV column (dates, numbers, checkboxes, tags, links);
//! - keeps each database's CSV (relation paths removed from the cells) and
//!   writes a `.base` next to it showing its rows as a table;
//! - turns `<aside>` callouts into `> [!note]` callouts;
//! - copies every other file as it is.
//!
//! [`Export::plan`] does the conversion in memory; [`Export::write`] then
//! creates the files with [`vault::Vault::create`], which never overwrites.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read, Seek};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use zip::ZipArchive;

/// The largest single file read out of the export (also for nested zips).
const MAX_FILE: u64 = 2 << 30;

trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Relative Markdown links (`[text](path)`) instead of `[[wikilinks]]`,
    /// as the vault's `useMarkdownLinks` says.
    pub markdown_links: bool,
}

#[derive(Debug, Default, Clone)]
pub struct Report {
    pub notes: usize,
    pub tables: usize,
    pub bases: usize,
    pub files: usize,
    pub warnings: Vec<String>,
    /// The top-level page to open first (its path in the vault).
    pub first_note: Option<String>,
}

impl Report {
    pub fn summary(&self) -> String {
        let mut parts = vec![plural(self.notes, "note")];
        if self.tables > 0 {
            parts.push(plural(self.tables, "table"));
        }
        if self.bases > 0 {
            parts.push(plural(self.bases, "base"));
        }
        if self.files > 0 {
            parts.push(plural(self.files, "other file"));
        }
        let mut text = parts.join(", ");
        if !self.warnings.is_empty() {
            text.push_str(&format!(" ({})", plural(self.warnings.len(), "warning")));
        }
        text
    }
}

fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{n} {word}s")
    }
}

struct Entry {
    archive: usize,
    index: usize,
    /// `/`-separated path inside the export.
    path: String,
}

/// An opened Notion export.
pub struct Export {
    archives: Vec<ZipArchive<Box<dyn ReadSeek>>>,
    entries: Vec<Entry>,
    warnings: Vec<String>,
}

enum Body {
    Bytes(Vec<u8>),
    Entry(usize),
}

struct Output {
    path: String,
    body: Body,
}

/// The files an import will create, relative to the import folder.
pub struct Plan {
    outputs: Vec<Output>,
    pub report: Report,
}

impl Plan {
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.outputs.iter().map(|o| o.path.as_str())
    }

    /// The text of a converted note, table or base (tests, previews).
    pub fn text(&self, path: &str) -> Option<String> {
        self.outputs
            .iter()
            .find(|o| o.path == path)
            .and_then(|o| match &o.body {
                Body::Bytes(b) => Some(String::from_utf8_lossy(b).into_owned()),
                Body::Entry(_) => None,
            })
    }
}

impl Export {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path)
            .map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
        Self::from_reader(Box::new(std::io::BufReader::new(file)))
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, String> {
        Self::from_reader(Box::new(Cursor::new(bytes)))
    }

    fn from_reader(reader: Box<dyn ReadSeek>) -> Result<Self, String> {
        let archive = ZipArchive::new(reader).map_err(|e| format!("Not a zip file: {e}"))?;
        let mut export = Self {
            archives: vec![archive],
            entries: Vec::new(),
            warnings: Vec::new(),
        };
        export.list(0, 0)?;
        export.strip_shared_folder();
        if !export.entries.iter().any(|e| ext_of(&e.path) == "md") {
            return Err("No Markdown pages in this zip. In Notion, export with the \"Markdown & CSV\" format.".into());
        }
        Ok(export)
    }

    fn list(&mut self, archive: usize, depth: usize) -> Result<(), String> {
        let mut nested = Vec::new();
        for index in 0..self.archives[archive].len() {
            let entry = self.archives[archive]
                .by_index(index)
                .map_err(|e| format!("Cannot read the zip: {e}"))?;
            if entry.is_dir() {
                continue;
            }
            let Some(name) = entry.enclosed_name() else {
                self.warnings.push(format!(
                    "Skipped an unsafe name: {}",
                    entry.name().unwrap_or_default()
                ));
                continue;
            };
            let path = name
                .components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/");
            let file_name = path.rsplit('/').next().unwrap_or("");
            if path.starts_with("__MACOSX/")
                || file_name.starts_with('.')
                || file_name == "Thumbs.db"
            {
                continue;
            }
            if depth == 0 && ext_of(&path) == "zip" {
                nested.push(index);
                continue;
            }
            self.entries.push(Entry {
                archive,
                index,
                path,
            });
        }
        for index in nested {
            let bytes = read_entry(&mut self.archives[archive], index)?;
            match ZipArchive::new(Box::new(Cursor::new(bytes)) as Box<dyn ReadSeek>) {
                Ok(inner) => {
                    self.archives.push(inner);
                    self.list(self.archives.len() - 1, depth + 1)?;
                }
                Err(e) => self
                    .warnings
                    .push(format!("Skipped a zip inside the export: {e}")),
            }
        }
        Ok(())
    }

    /// Drops a folder every file is in when it is not a page's own folder
    /// (`Export-<uuid>/` in some exports).
    fn strip_shared_folder(&mut self) {
        for _ in 0..3 {
            let Some(first) = self
                .entries
                .first()
                .and_then(|e| e.path.split_once('/'))
                .map(|(a, _)| a.to_string())
            else {
                return;
            };
            let prefix = format!("{first}/");
            let page = format!("{first}.md");
            if self.entries.iter().all(|e| e.path.starts_with(&prefix))
                && !self.entries.iter().any(|e| e.path == page)
            {
                for e in &mut self.entries {
                    e.path = e.path[prefix.len()..].to_string();
                }
            } else {
                return;
            }
        }
    }

    /// Converts the export. `base` is the folder the files will go in, in
    /// the vault (`""` for its root); `existing` holds the vault's file names
    /// (lowercase, notes without `.md`) so links stay unambiguous.
    pub fn plan(
        &mut self,
        options: Options,
        base: &str,
        existing: &HashSet<String>,
    ) -> Result<Plan, String> {
        let base = base.trim_matches('/').to_string();
        let names = allocate(&self.entries);
        let mut report = Report {
            warnings: std::mem::take(&mut self.warnings),
            ..Report::default()
        };

        // Where every file goes, and the notes by id.
        let mut out_of: HashMap<String, String> = HashMap::new();
        let mut by_id: HashMap<String, String> = HashMap::new();
        let mut dropped = HashSet::new();
        for (i, e) in self.entries.iter().enumerate() {
            let out = names.path_of(&e.path);
            let name = parse_name(e.path.rsplit('/').next().unwrap_or(""), false);
            if name.ext == "csv" && !name.all && name.id.is_some() {
                let all = format!("{}_all.csv", e.path.trim_end_matches(".csv"));
                if self.entries.iter().any(|o| o.path == all) {
                    dropped.insert(i);
                }
            }
            if let Some(id) = &name.id
                && (name.ext == "md" || !by_id.contains_key(id))
            {
                by_id.insert(id.clone(), out.clone());
            }
            out_of.insert(e.path.clone(), out);
        }
        let mut name_count: HashMap<String, usize> = HashMap::new();
        for (i, e) in self.entries.iter().enumerate() {
            if !dropped.contains(&i) {
                *name_count
                    .entry(link_name(&out_of[&e.path]).to_lowercase())
                    .or_default() += 1;
            }
        }
        let links = Links {
            out_of: &out_of,
            by_id: &by_id,
            name_count: &name_count,
            existing,
            base: &base,
            options,
        };

        // Databases: the CSV's columns, typed, for the rows in its folder.
        let mut tables: HashMap<String, Table> = HashMap::new();
        for (i, e) in self.entries.iter().enumerate() {
            if dropped.contains(&i) || ext_of(&e.path) != "csv" {
                continue;
            }
            let name = parse_name(e.path.rsplit('/').next().unwrap_or(""), false);
            let Some(id) = name.id else { continue };
            let bytes = read_entry(&mut self.archives[e.archive], e.index)?;
            let text = String::from_utf8_lossy(&bytes)
                .trim_start_matches('\u{feff}')
                .to_string();
            let rows = parse_csv(&text);
            let Some(header) = rows.first() else { continue };
            let kinds = (0..header.len())
                .map(|c| {
                    column_kind(
                        &header[c],
                        c,
                        rows.iter()
                            .skip(1)
                            .filter_map(|r| r.get(c).map(String::as_str)),
                    )
                })
                .collect();
            let parent = parent_of(&e.path);
            let folder = self.entries.iter().map(|o| parent_of(&o.path)).find(|p| {
                parent_of(p) == parent
                    && parse_name(p.rsplit('/').next().unwrap_or(""), true)
                        .id
                        .as_deref()
                        == Some(&id)
            });
            if let Some(folder) = folder {
                tables.insert(
                    folder.to_string(),
                    Table {
                        columns: header.clone(),
                        kinds,
                    },
                );
            }
        }

        let mut outputs = Vec::new();
        for (i, e) in self.entries.iter().enumerate() {
            if dropped.contains(&i) {
                continue;
            }
            let out = out_of[&e.path].clone();
            match ext_of(&e.path).as_str() {
                "md" => {
                    let bytes = read_entry(&mut self.archives[e.archive], e.index)?;
                    let text = String::from_utf8_lossy(&bytes);
                    let table = tables.get(parent_of(&e.path));
                    let note = convert_note(&text, &e.path, &out, table, &links);
                    outputs.push(Output {
                        path: out,
                        body: Body::Bytes(note.into_bytes()),
                    });
                    report.notes += 1;
                }
                "csv" => {
                    let bytes = read_entry(&mut self.archives[e.archive], e.index)?;
                    let text = String::from_utf8_lossy(&bytes);
                    let cleaned = RELATION_PATH.replace_all(&text, "").into_owned();
                    let name = parse_name(e.path.rsplit('/').next().unwrap_or(""), false);
                    let folder = name.id.as_ref().and_then(|id| {
                        tables.keys().find(|f| {
                            parent_of(f) == parent_of(&e.path)
                                && parse_name(f.rsplit('/').next().unwrap_or(""), true)
                                    .id
                                    .as_ref()
                                    == Some(id)
                        })
                    });
                    if let Some(folder) = folder {
                        let table = &tables[folder];
                        let base_path = format!("{}.base", out.trim_end_matches(".csv"));
                        let folder_out = join(&base, &names.dir_of(folder));
                        outputs.push(Output {
                            path: base_path,
                            body: Body::Bytes(
                                base_file(&folder_out, &stem_of(&out), table).into_bytes(),
                            ),
                        });
                        report.bases += 1;
                    }
                    outputs.push(Output {
                        path: out,
                        body: Body::Bytes(cleaned.into_bytes()),
                    });
                    report.tables += 1;
                }
                _ => {
                    outputs.push(Output {
                        path: out,
                        body: Body::Entry(i),
                    });
                    report.files += 1;
                }
            }
        }
        report.first_note = outputs
            .iter()
            .filter(|o| o.path.ends_with(".md"))
            .min_by_key(|o| (o.path.matches('/').count(), o.path.to_lowercase()))
            .map(|o| join(&base, &o.path));
        Ok(Plan { outputs, report })
    }

    /// Creates the planned files under `base` in the vault. Never overwrites:
    /// a file that already exists is skipped with a warning.
    pub fn write(
        &mut self,
        plan: Plan,
        vault: &vault::Vault,
        base: &str,
    ) -> Result<Report, String> {
        let base = base.trim_matches('/');
        let mut report = plan.report;
        for output in plan.outputs {
            let rel = join(base, &output.path);
            let bytes = match output.body {
                Body::Bytes(b) => b,
                Body::Entry(i) => {
                    let e = &self.entries[i];
                    read_entry(&mut self.archives[e.archive], e.index)?
                }
            };
            match vault.create(&rel, &bytes) {
                Ok(_) => {}
                Err(vault::VaultError::AlreadyExists(_)) => report
                    .warnings
                    .push(format!("{rel} already exists; skipped")),
                Err(e) => return Err(format!("Cannot write {rel}: {e}")),
            }
        }
        Ok(report)
    }
}

/// Imports `zip` into `vault`: into a new `Notion` folder (`Notion 1`…), or
/// into the vault's root when the vault has no files yet. Returns the folder
/// (`""` for the root) and what was created.
pub fn import_into(
    zip: &Path,
    vault: &vault::Vault,
    options: Options,
) -> Result<(String, Report), String> {
    let mut export = Export::open(zip)?;
    let files = vault.files();
    let base = if files.is_empty() {
        String::new()
    } else {
        free_folder(vault.root(), "Notion")
    };
    let existing: HashSet<String> = files.iter().map(|f| link_name(f).to_lowercase()).collect();
    let plan = export.plan(options, &base, &existing)?;
    let report = export.write(plan, vault, &base)?;
    Ok((base, report))
}

/// A free folder name in the vault: `Notion`, then `Notion 1`, `Notion 2`…
pub fn free_folder(root: &Path, name: &str) -> String {
    let mut candidate = name.to_string();
    let mut n = 1;
    while root.join(&candidate).exists() {
        candidate = format!("{name} {n}");
        n += 1;
    }
    candidate
}

fn read_entry(
    archive: &mut ZipArchive<Box<dyn ReadSeek>>,
    index: usize,
) -> Result<Vec<u8>, String> {
    let entry = archive
        .by_index(index)
        .map_err(|e| format!("Cannot read the zip: {e}"))?;
    if entry.size() > MAX_FILE {
        return Err(format!(
            "{} is too large to import",
            entry.name().unwrap_or_default()
        ));
    }
    let mut bytes = Vec::with_capacity(entry.size() as usize);
    entry
        .take(MAX_FILE)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Cannot read the zip: {e}"))?;
    Ok(bytes)
}

// ---------------------------------------------------------------- names

#[derive(Debug, PartialEq)]
struct Name {
    stem: String,
    id: Option<String>,
    ext: String,
    all: bool,
}

static ID_SUFFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.*?)\s*\b([0-9a-f]{32})$").unwrap());

fn parse_name(raw: &str, is_dir: bool) -> Name {
    let (mut stem, mut ext) = (raw.to_string(), String::new());
    if !is_dir
        && let Some((s, e)) = raw.rsplit_once('.')
        && !s.is_empty()
        && !e.is_empty()
        && e.len() <= 10
        && e.chars().all(|c| c.is_ascii_alphanumeric())
    {
        stem = s.to_string();
        ext = e.to_ascii_lowercase();
    }
    let mut all = false;
    if ext == "csv"
        && let Some(s) = stem.strip_suffix("_all")
    {
        stem = s.to_string();
        all = true;
    }
    let mut id = None;
    if let Some(c) = ID_SUFFIX.captures(&stem) {
        id = Some(c[2].to_string());
        stem = c[1].to_string();
    } else if all {
        // `_all` only means something next to an id.
        stem.push_str("_all");
        all = false;
    }
    Name {
        stem: clean(&stem),
        id,
        ext,
        all,
    }
}

/// A name links can hold: no `\ / : * ? " < > | # ^ [ ]`, no leading or
/// trailing dots and spaces.
fn clean(stem: &str) -> String {
    let mut out = String::with_capacity(stem.len());
    for c in stem.chars() {
        match c {
            '/' | '\\' | ':' => out.push('-'),
            '*' | '?' | '"' | '<' | '>' | '|' | '#' | '^' | '[' | ']' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let short: String = trimmed.chars().take(120).collect();
    if short.is_empty() {
        "Untitled".into()
    } else {
        short
    }
}

/// Clean names for every folder and file, unique within their folder. A page
/// and its folder (same id) get the same name.
struct Names {
    dirs: HashMap<String, String>,
    files: HashMap<String, String>,
}

impl Names {
    fn dir_of(&self, dir: &str) -> String {
        if dir.is_empty() {
            String::new()
        } else {
            self.dirs[dir].clone()
        }
    }

    fn path_of(&self, file: &str) -> String {
        self.files[file].clone()
    }
}

fn allocate(entries: &[Entry]) -> Names {
    // Children of every folder: (raw name, is_dir).
    let mut children: HashMap<String, Vec<(String, bool)>> = HashMap::new();
    let mut seen = HashSet::new();
    for e in entries {
        let parts: Vec<&str> = e.path.split('/').collect();
        for depth in 0..parts.len() {
            let parent = parts[..depth].join("/");
            let is_dir = depth + 1 < parts.len();
            let key = (parent.clone(), parts[depth].to_string(), is_dir);
            if seen.insert(key) {
                children
                    .entry(parent)
                    .or_default()
                    .push((parts[depth].to_string(), is_dir));
            }
        }
    }
    let mut names = Names {
        dirs: HashMap::new(),
        files: HashMap::new(),
    };
    let mut parents: Vec<String> = children.keys().cloned().collect();
    parents.sort_by_key(|p| {
        (
            p.matches('/').count() + usize::from(!p.is_empty()),
            p.clone(),
        )
    });
    for parent in parents {
        let out_parent = names.dir_of(&parent);
        let mut kids = children[&parent].clone();
        // Pages (with ids) first, so attachments make way for them.
        kids.sort_by_key(|(raw, is_dir)| (parse_name(raw, *is_dir).id.is_none(), raw.clone()));
        let mut stems: HashMap<String, String> = HashMap::new(); // id -> stem
        let mut taken_stems = HashSet::new();
        let mut taken_files = HashSet::new();
        for (raw, is_dir) in kids {
            let name = parse_name(&raw, is_dir);
            let full = |stem: &str| -> String {
                if is_dir || name.ext.is_empty() {
                    stem.to_string()
                } else {
                    format!("{stem}.{}", name.ext)
                }
            };
            let chosen = match &name.id {
                Some(id) => {
                    let stem = stems
                        .entry(id.clone())
                        .or_insert_with(|| {
                            let stem = unique(&name.stem, |s| {
                                let l = s.to_lowercase();
                                taken_stems.contains(&l)
                                    || ["md", "csv", "base"]
                                        .iter()
                                        .any(|x| taken_files.contains(&format!("{l}.{x}")))
                            });
                            taken_stems.insert(stem.to_lowercase());
                            stem
                        })
                        .clone();
                    for x in ["md", "csv", "base"] {
                        taken_files.insert(format!("{}.{x}", stem.to_lowercase()));
                    }
                    full(&stem)
                }
                None if is_dir => {
                    let stem = unique(&name.stem, |s| taken_stems.contains(&s.to_lowercase()));
                    taken_stems.insert(stem.to_lowercase());
                    stem
                }
                None => {
                    let stem = unique(&name.stem, |s| {
                        taken_files.contains(&full(s).to_lowercase())
                    });
                    let f = full(&stem);
                    taken_files.insert(f.to_lowercase());
                    f
                }
            };
            let original = join(&parent, &raw);
            let out = join(&out_parent, &chosen);
            if is_dir {
                names.dirs.insert(original, out);
            } else {
                names.files.insert(original, out);
            }
        }
    }
    names
}

fn unique(stem: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(stem) {
        return stem.to_string();
    }
    (1..)
        .map(|n| format!("{stem} {n}"))
        .find(|c| !taken(c))
        .expect("an unused name")
}

fn join(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (true, _) => b.to_string(),
        (_, true) => a.to_string(),
        _ => format!("{a}/{b}"),
    }
}

fn parent_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(p, _)| p)
}

fn ext_of(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or("");
    name.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

fn stem_of(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or("");
    name.rsplit_once('.').map_or(name, |(s, _)| s).to_string()
}

/// The name a wikilink uses: notes without `.md`, other files with their
/// extension.
fn link_name(out: &str) -> String {
    let name = out.rsplit('/').next().unwrap_or(out);
    name.strip_suffix(".md").unwrap_or(name).to_string()
}

// ---------------------------------------------------------------- links

struct Links<'a> {
    out_of: &'a HashMap<String, String>,
    by_id: &'a HashMap<String, String>,
    name_count: &'a HashMap<String, usize>,
    existing: &'a HashSet<String>,
    base: &'a str,
    options: Options,
}

static ID_ANYWHERE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"([0-9a-f]{32})(?:[^0-9a-f]|$)").unwrap());

impl Links<'_> {
    /// The new path (in the import) of a link target written in the page at
    /// `from` (its path in the export).
    fn target(&self, from: &str, url: &str) -> Option<String> {
        let url = url.split(['#', '?']).next().unwrap_or(url);
        let remote = url.starts_with("http://") || url.starts_with("https://");
        if remote && !(url.contains("notion.so") || url.contains("notion.site")) {
            return None;
        }
        if !remote {
            let decoded = percent_decode(url);
            if let Some(out) = self
                .out_of
                .get(&normalize(&join(parent_of(from), &decoded)))
            {
                return Some(out.clone());
            }
        }
        let id = ID_ANYWHERE
            .captures_iter(url)
            .last()
            .map(|c| c[1].to_string())?;
        self.by_id.get(&id).cloned()
    }

    /// The link text for a target: its name when that is unique, else its
    /// path in the vault.
    fn wiki_target(&self, out: &str) -> String {
        let name = link_name(out);
        let lower = name.to_lowercase();
        if self.name_count.get(&lower).copied().unwrap_or(0) <= 1 && !self.existing.contains(&lower)
        {
            name
        } else {
            let full = join(self.base, out);
            full.strip_suffix(".md").unwrap_or(&full).to_string()
        }
    }

    fn link(&self, from_out: &str, target: &str, text: &str, embed: bool) -> String {
        let bang = if embed { "!" } else { "" };
        if self.options.markdown_links {
            let rel = relative(parent_of(from_out), target);
            return format!("{bang}[{text}]({})", percent_encode(&rel));
        }
        let t = self.wiki_target(target);
        let shown = link_name(target);
        if embed || text.is_empty() || text == shown || text == t {
            format!("{bang}[[{t}]]")
        } else {
            format!("[[{t}|{}]]", text.replace(['[', ']', '|'], " "))
        }
    }
}

fn normalize(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for p in path.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            p => parts.push(p),
        }
    }
    parts.join("/")
}

fn relative(from_dir: &str, to: &str) -> String {
    let from: Vec<&str> = from_dir.split('/').filter(|s| !s.is_empty()).collect();
    let to_parts: Vec<&str> = to.split('/').collect();
    let common = from
        .iter()
        .zip(&to_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut out: Vec<&str> = vec![".."; from.len() - common];
    out.extend(&to_parts[common..]);
    out.join("/")
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(v) = u8::from_str_radix(
                std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"),
                16,
            )
        {
            out.push(v);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '%' => out.push_str("%25"),
            c => out.push(c),
        }
    }
    out
}

// ---------------------------------------------------------------- notes

struct Table {
    columns: Vec<String>,
    kinds: Vec<Kind>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Title,
    Text,
    Checkbox,
    Number,
    Date,
    Tags,
    Links,
}

static LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(!?)\[((?:[^\[\]]|\[[^\[\]]*\])*)\]\((?:<([^>]*)>|([^()\s]*(?:\([^()\s]*\)[^()\s]*)*))\)",
    )
    .unwrap()
});
/// ` (Page%20Name%20<id>.md)` after a relation's page name.
static RELATION_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s*\((?:[^()]*?)[0-9a-f]{32}\.md\)").unwrap());

fn convert_note(text: &str, from: &str, out: &str, table: Option<&Table>, links: &Links) -> String {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let mut lines: Vec<&str> = text.split('\n').collect();

    // A database row: its property lines become front matter.
    let mut front = String::new();
    if let Some(table) = table {
        let start = lines.iter().position(|l| !l.trim().is_empty()).unwrap_or(0);
        let mut i = start + usize::from(lines.get(start).is_some_and(|l| l.starts_with("# ")));
        while lines.get(i).is_some_and(|l| l.trim().is_empty()) {
            i += 1;
        }
        let first = i;
        let mut props = Vec::new();
        while let Some(line) = lines.get(i) {
            let Some((key, value)) = line
                .split_once(": ")
                .or_else(|| line.strip_suffix(':').map(|k| (k, "")))
            else {
                break;
            };
            let Some(col) = table.columns.iter().position(|c| c == key) else {
                break;
            };
            props.push((col, value.trim().to_string()));
            i += 1;
        }
        if !props.is_empty() {
            for (col, value) in props {
                front.push_str(&property(
                    &table.columns[col],
                    table.kinds[col],
                    &value,
                    from,
                    links,
                ));
            }
            // The blank line after the properties goes too; the one after
            // the title stays.
            while lines.get(i).is_some_and(|l| l.trim().is_empty()) {
                i += 1;
            }
            lines.drain(first..i);
        }
    }

    let mut body = String::with_capacity(text.len());
    let mut fence: Option<String> = None;
    let mut aside: Option<Vec<String>> = None;
    for line in lines {
        let trimmed = line.trim_start();
        if let Some(marker) = &fence {
            if trimmed.starts_with(marker.as_str()) {
                fence = None;
            }
            body.push_str(line);
            body.push('\n');
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = Some(trimmed[..3].to_string());
            body.push_str(line);
            body.push('\n');
            continue;
        }
        if let Some(inner) = &mut aside {
            if trimmed.starts_with("</aside>") {
                body.push_str(&callout(inner));
                aside = None;
            } else {
                inner.push(rewrite_links(line, from, out, links));
            }
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("<aside>") {
            if let Some(one) = rest.strip_suffix("</aside>") {
                body.push_str(&callout(&[rewrite_links(one, from, out, links)]));
            } else {
                aside = Some(if rest.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![rewrite_links(rest, from, out, links)]
                });
            }
            continue;
        }
        body.push_str(&rewrite_links(line, from, out, links));
        body.push('\n');
    }
    if let Some(inner) = aside {
        body.push_str(&callout(&inner));
    }
    while body.ends_with("\n\n") {
        body.pop();
    }
    if front.is_empty() {
        body
    } else {
        format!("---\n{front}---\n{body}")
    }
}

fn callout(lines: &[String]) -> String {
    let mut lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let mut out = String::from("> [!note]\n");
    for l in lines {
        let l = l.trim_end();
        if l.is_empty() {
            out.push_str(">\n");
        } else {
            out.push_str("> ");
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

fn rewrite_links(line: &str, from: &str, out: &str, links: &Links) -> String {
    LINK.replace_all(line, |c: &regex::Captures| {
        let embed = !c[1].is_empty();
        let text = &c[2];
        let url = c.get(3).or(c.get(4)).map_or("", |m| m.as_str());
        match links.target(from, url) {
            Some(target) => links.link(out, &target, text, embed),
            None => c[0].to_string(),
        }
    })
    .into_owned()
}

fn property(key: &str, kind: Kind, value: &str, from: &str, links: &Links) -> String {
    let key = yaml_key(key);
    if value.is_empty() {
        return format!("{key}:\n");
    }
    match kind {
        Kind::Checkbox => format!("{key}: {}\n", value == "Yes"),
        Kind::Number if value.parse::<f64>().is_ok() => format!("{key}: {value}\n"),
        Kind::Date => match parse_date(value) {
            Some(d) => format!("{key}: {d}\n"),
            None => match value
                .split_once(" → ")
                .and_then(|(a, b)| Some((parse_date(a)?, parse_date(b)?)))
            {
                Some((a, b)) => format!("{key}: {}\n", yaml_str(&format!("{a} → {b}"))),
                None => format!("{key}: {}\n", yaml_str(value)),
            },
        },
        Kind::Tags => {
            let tags: Vec<String> = value
                .split(',')
                .map(|t| {
                    t.trim()
                        .trim_start_matches('#')
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join("-")
                        .chars()
                        .filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '/'))
                        .collect::<String>()
                })
                .filter(|t| !t.is_empty() && !t.chars().all(|c| c.is_ascii_digit()))
                .collect();
            // `tags` is the key Obsidian reads tags from.
            list("tags", tags.iter().map(|t| yaml_str(t)))
        }
        Kind::Links => {
            let mut items = Vec::new();
            let mut rest = value;
            // `Name (path.md), Other (path.md)`: one link per page.
            for m in RELATION_PATH.find_iter(value) {
                let path = m
                    .as_str()
                    .trim()
                    .trim_start_matches('(')
                    .trim_end_matches(')');
                let name = rest[..m.start() - (value.len() - rest.len())]
                    .trim()
                    .trim_start_matches(',')
                    .trim();
                rest = &value[m.end()..];
                // Properties hold wikilinks whatever the vault's link style.
                items.push(match links.target(from, path) {
                    Some(t) => format!("[[{}]]", links.wiki_target(&t)),
                    None => format!("[[{name}]]"),
                });
            }
            if items.is_empty() {
                items = value
                    .split(", ")
                    .map(|n| format!("[[{}]]", n.trim()))
                    .collect();
            }
            list(&key, items.iter().map(|i| yaml_str(i)))
        }
        _ => format!("{key}: {}\n", yaml_str(value)),
    }
}

fn list(key: &str, items: impl Iterator<Item = String>) -> String {
    let mut out = format!("{key}:\n");
    for i in items {
        out.push_str("  - ");
        out.push_str(&i);
        out.push('\n');
    }
    out
}

fn column_kind<'a>(name: &str, index: usize, values: impl Iterator<Item = &'a str>) -> Kind {
    if index == 0 {
        return Kind::Title;
    }
    if name.eq_ignore_ascii_case("tags") {
        return Kind::Tags;
    }
    let values: Vec<&str> = values.map(str::trim).filter(|v| !v.is_empty()).collect();
    if values.is_empty() {
        return Kind::Text;
    }
    let all = |f: &dyn Fn(&str) -> bool| values.iter().all(|v| f(v));
    if all(&|v| v == "Yes" || v == "No") {
        Kind::Checkbox
    } else if all(&|v| {
        v.parse::<f64>().is_ok() && !(v.len() > 1 && v.starts_with('0') && !v.starts_with("0."))
    }) {
        Kind::Number
    } else if all(&|v| {
        parse_date(v).is_some()
            || v.split_once(" → ")
                .is_some_and(|(a, b)| parse_date(a).is_some() && parse_date(b).is_some())
    }) {
        Kind::Date
    } else if all(&|v| RELATION_PATH.is_match(v)) {
        Kind::Links
    } else {
        Kind::Text
    }
}

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// Notion's `December 22, 2026` (with an optional `3:05 PM` or `15:05`), or
/// `2026-12-22`/`2026/12/22`, as `2026-12-22` or `2026-12-22T15:05`.
fn parse_date(s: &str) -> Option<String> {
    static ISO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\d{4})[-/](\d{1,2})[-/](\d{1,2})(?:[ T](\d{1,2}):(\d{2}))?$").unwrap()
    });
    let s = s.trim();
    let (y, m, d, rest) = if let Some(c) = ISO.captures(s) {
        let time = c.get(4).map(|h| format!("{}:{}", h.as_str(), &c[5]));
        (
            c[1].parse::<u32>().ok()?,
            c[2].parse::<u32>().ok()?,
            c[3].parse::<u32>().ok()?,
            time,
        )
    } else {
        let (month, rest) = s.split_once(' ')?;
        let m = MONTHS
            .iter()
            .position(|n| n.eq_ignore_ascii_case(month) || n[..3].eq_ignore_ascii_case(month))?
            as u32
            + 1;
        let (day, rest) = rest.split_once(", ")?;
        let (year, time) = match rest.split_once(' ') {
            Some((y, t)) => (y, Some(t.to_string())),
            None => (rest, None),
        };
        (year.parse().ok()?, m, day.trim().parse().ok()?, time)
    };
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || !(1000..=9999).contains(&y) {
        return None;
    }
    let date = format!("{y:04}-{m:02}-{d:02}");
    let Some(time) = rest else { return Some(date) };
    let time = time.trim();
    let (clock, pm) = if let Some(t) = time.strip_suffix(" PM").or(time.strip_suffix("PM")) {
        (t.trim(), Some(true))
    } else if let Some(t) = time.strip_suffix(" AM").or(time.strip_suffix("AM")) {
        (t.trim(), Some(false))
    } else {
        (time, None)
    };
    let (h, min) = clock.split_once(':')?;
    let (mut h, min) = (h.parse::<u32>().ok()?, min.get(..2)?.parse::<u32>().ok()?);
    match pm {
        Some(true) if h < 12 => h += 12,
        Some(false) if h == 12 => h = 0,
        _ => {}
    }
    if h > 23 || min > 59 {
        return None;
    }
    Some(format!("{date}T{h:02}:{min:02}"))
}

fn yaml_key(key: &str) -> String {
    let plain = !key.is_empty()
        && key
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
        && key
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-' | '.'))
        && !key.ends_with(' ');
    if plain { key.to_string() } else { quote(key) }
}

fn yaml_str(value: &str) -> String {
    let lower = value.to_ascii_lowercase();
    let special = matches!(
        lower.as_str(),
        "true" | "false" | "yes" | "no" | "null" | "~" | "on" | "off"
    ) || value.parse::<f64>().is_ok()
        || parse_date(value).is_some_and(|d| d == value);
    let plain = !value.is_empty()
        && !special
        && value.chars().next().is_some_and(|c| c.is_alphanumeric())
        && !value.ends_with(' ')
        && !value.contains(": ")
        && !value.contains(" #")
        && !value.ends_with(':')
        && !value.chars().any(|c| {
            matches!(
                c,
                '"' | '\''
                    | '\\'
                    | '{'
                    | '}'
                    | '['
                    | ']'
                    | ','
                    | '&'
                    | '*'
                    | '!'
                    | '|'
                    | '>'
                    | '%'
                    | '@'
                    | '`'
            ) || c.is_control()
        });
    if plain {
        value.to_string()
    } else {
        quote(value)
    }
}

fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn base_file(folder: &str, name: &str, table: &Table) -> String {
    let mut out = String::from("filters:\n  and:\n");
    out.push_str(&format!(
        "    - {}\n",
        quote(&format!("file.folder == {}", quote(folder)))
    ));
    out.push_str("    - file.ext == \"md\"\n");
    out.push_str(&format!(
        "views:\n  - type: table\n    name: {}\n    order:\n      - file.name\n",
        yaml_str(name)
    ));
    for (column, kind) in table.columns.iter().zip(&table.kinds) {
        if *kind != Kind::Title {
            out.push_str(&format!("      - {}\n", yaml_str(column)));
        }
    }
    out
}

/// RFC 4180 rows (quoted fields, doubled quotes, line breaks inside quotes).
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let mut any = false;
    while let Some(c) = chars.next() {
        any = true;
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    field.push('"');
                    chars.next();
                }
                '"' => quoted = false,
                c => field.push(c),
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            ',' => row.push(std::mem::take(&mut field)),
            '\r' => {}
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                any = false;
            }
            c => field.push(c),
        }
    }
    if any {
        row.push(field);
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const P: &str = "0123456789abcdef0123456789abcdef";
    const T: &str = "fedcba9876543210fedcba9876543210";
    const A: &str = "11111111111111111111111111111111";
    const B: &str = "22222222222222222222222222222222";
    const U: &str = "33333333333333333333333333333333";

    fn zip(files: &[(String, Vec<u8>)]) -> Vec<u8> {
        let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, bytes) in files {
            out.start_file(name.as_str(), options).unwrap();
            out.write_all(bytes).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    fn sample() -> Vec<u8> {
        let page = format!(
            "# Projects\n\nOur work. See [Tasks](Projects%20{P}/Tasks%20{T}.csv) and [Ship it](https://www.notion.so/Ship-it-{B}).\n\n![](Projects%20{P}/diagram.png)\n\n<aside>\n💡 Keep it small.\n\n</aside>\n\n```\n[not](a%20link.md)\n```\n"
        );
        let row_a = format!(
            "# Write docs\n\nStatus: Done\nDue: December 22, 2026\nDone: Yes\nEstimate: 3\nTags: docs, launch day\nBlocked by: Ship it (Ship%20it%20{B}.md)\n\nStart with [Ship it](Ship%20it%20{B}.md).\n"
        );
        let row_b = "# Ship it\n\nStatus: Doing\nDue: December 24, 2026 3:30 PM\nDone: No\nEstimate: 5\nTags: launch day\nBlocked by: \n".to_string();
        let csv = "Name,Status,Due,Done,Estimate,Tags,Blocked by\nWrite docs,Done,\"December 22, 2026\",Yes,3,\"docs, launch day\",Ship it (Ship%20it%2022222222222222222222222222222222.md)\nShip it,Doing,\"December 24, 2026 3:30 PM\",No,5,launch day,\n";
        let inner = zip(&[
            (format!("Projects {P}.md"), page.into_bytes()),
            (
                format!("Projects {P}/Tasks {T}.csv"),
                b"Name\nold\n".to_vec(),
            ),
            (
                format!("Projects {P}/Tasks {T}_all.csv"),
                csv.as_bytes().to_vec(),
            ),
            (
                format!("Projects {P}/Tasks {T}/Write docs {A}.md"),
                row_a.into_bytes(),
            ),
            (
                format!("Projects {P}/Tasks {T}/Ship it {B}.md"),
                row_b.into_bytes(),
            ),
            (format!("Projects {P}/diagram.png"), b"PNG".to_vec()),
            (format!("Untitled {U}.md"), b"# Q&A: plans?\n".to_vec()),
            (
                format!("Untitled {}.md", "4".repeat(32)),
                b"second\n".to_vec(),
            ),
            ("__MACOSX/._x".to_string(), b"junk".to_vec()),
        ]);
        zip(&[("Export-1234-Part-1.zip".to_string(), inner)])
    }

    fn plan(options: Options) -> Plan {
        let mut export = Export::from_bytes(sample()).unwrap();
        export.plan(options, "Notion", &HashSet::new()).unwrap()
    }

    #[test]
    fn names_lose_their_ids_and_stay_unique() {
        let plan = plan(Options::default());
        let mut paths: Vec<&str> = plan.paths().collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                "Projects.md",
                "Projects/Tasks.base",
                "Projects/Tasks.csv",
                "Projects/Tasks/Ship it.md",
                "Projects/Tasks/Write docs.md",
                "Projects/diagram.png",
                "Untitled 1.md",
                "Untitled.md",
            ]
        );
        assert_eq!(plan.report.notes, 5);
        assert_eq!(plan.report.tables, 1);
        assert_eq!(plan.report.bases, 1);
        assert_eq!(plan.report.files, 1);
        assert_eq!(parse_name("Q&A: plans? x", false).stem, "Q&A- plans x");
    }

    #[test]
    fn pages_get_wikilinks_embeds_and_callouts() {
        let plan = plan(Options::default());
        let page = plan.text("Projects.md").unwrap();
        assert!(
            page.contains("See [[Tasks.csv|Tasks]] and [[Ship it]]."),
            "{page}"
        );
        assert!(page.contains("![[diagram.png]]"), "{page}");
        assert!(page.contains("> [!note]\n> 💡 Keep it small.\n"), "{page}");
        assert!(page.contains("```\n[not](a%20link.md)\n```"), "{page}");
        assert!(!page.contains("aside"), "{page}");
    }

    #[test]
    fn markdown_links_are_relative() {
        let plan = plan(Options {
            markdown_links: true,
        });
        let page = plan.text("Projects.md").unwrap();
        assert!(
            page.contains("[Ship it](Projects/Tasks/Ship%20it.md)"),
            "{page}"
        );
        assert!(page.contains("![](Projects/diagram.png)"), "{page}");
        let row = plan.text("Projects/Tasks/Write docs.md").unwrap();
        assert!(row.contains("Start with [Ship it](Ship%20it.md)."), "{row}");
    }

    #[test]
    fn rows_get_typed_front_matter() {
        let plan = plan(Options::default());
        let row = plan.text("Projects/Tasks/Write docs.md").unwrap();
        assert_eq!(
            row,
            "---\nStatus: Done\nDue: 2026-12-22\nDone: true\nEstimate: 3\ntags:\n  - docs\n  - launch-day\nBlocked by:\n  - \"[[Ship it]]\"\n---\n# Write docs\n\nStart with [[Ship it]].\n"
        );
        let other = plan.text("Projects/Tasks/Ship it.md").unwrap();
        assert!(
            other.starts_with("---\nStatus: Doing\nDue: 2026-12-24T15:30\nDone: false\n"),
            "{other}"
        );
        assert!(other.contains("Blocked by:\n---\n# Ship it\n"), "{other}");
    }

    #[test]
    fn databases_keep_their_csv_and_get_a_base() {
        let plan = plan(Options::default());
        let csv = plan.text("Projects/Tasks.csv").unwrap();
        assert!(
            csv.starts_with("Name,Status,Due"),
            "the _all CSV wins: {csv}"
        );
        assert!(csv.contains(",Ship it\n"), "relation paths dropped: {csv}");
        let base = plan.text("Projects/Tasks.base").unwrap();
        assert!(
            base.contains("- \"file.folder == \\\"Notion/Projects/Tasks\\\"\""),
            "{base}"
        );
        assert!(
            base.contains("      - file.name\n      - Status\n      - Due\n"),
            "{base}"
        );
        assert!(base.contains("      - Blocked by\n"), "{base}");
    }

    #[test]
    fn writes_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".obsidian")).unwrap();
        let vault = vault::Vault::open(dir.path()).unwrap();
        let base = free_folder(dir.path(), "Notion");
        assert_eq!(base, "Notion");
        let mut export = Export::from_bytes(sample()).unwrap();
        let plan = export
            .plan(Options::default(), &base, &HashSet::new())
            .unwrap();
        let report = export.write(plan, &vault, &base).unwrap();
        assert!(report.warnings.is_empty(), "{:?}", report.warnings);
        assert_eq!(
            std::fs::read(dir.path().join("Notion/Projects/diagram.png")).unwrap(),
            b"PNG"
        );
        assert_eq!(free_folder(dir.path(), "Notion"), "Notion 1");
    }

    #[test]
    fn the_base_lists_the_rows() {
        let plan = plan(Options::default());
        let texts: Vec<(String, Option<String>)> = plan
            .paths()
            .map(|p| {
                (
                    format!("Notion/{p}"),
                    p.ends_with(".md").then(|| plan.text(p).unwrap()),
                )
            })
            .chain([(
                "Elsewhere.md".to_string(),
                Some("Status: Done\n".to_string()),
            )])
            .collect();
        let inputs: Vec<bases::data::FileInput> = texts
            .iter()
            .map(|(path, text)| bases::data::FileInput {
                path,
                size: 0,
                text: text.as_deref(),
                doc: None,
                created: None,
                modified: None,
            })
            .collect();
        let data = bases::data::Data::build(&inputs);
        let base = bases::base::parse(&plan.text("Projects/Tasks.base").unwrap()).unwrap();
        let now = jiff::civil::date(2026, 12, 22).at(9, 0, 0, 0);
        let out = bases::query::run(&base, 0, &data, None, now);
        let rows: usize = out.groups.iter().map(|g| g.rows.len()).sum();
        assert_eq!(rows, 2, "{:?}", out.errors);
        let names: Vec<&str> = out.columns.iter().map(|c| c.title.as_str()).collect();
        assert!(
            names.contains(&"Status") && names.contains(&"Due"),
            "{names:?}"
        );
    }

    #[test]
    fn dates() {
        assert_eq!(
            parse_date("December 22, 2026").as_deref(),
            Some("2026-12-22")
        );
        assert_eq!(
            parse_date("Dec 2, 2026 12:05 AM").as_deref(),
            Some("2026-12-02T00:05")
        );
        assert_eq!(parse_date("2026/1/5").as_deref(), Some("2026-01-05"));
        assert_eq!(parse_date("tomorrow"), None);
    }

    #[test]
    fn not_a_notion_export() {
        let only_images = zip(&[("a.png".to_string(), b"x".to_vec())]);
        assert!(Export::from_bytes(only_images).is_err());
        assert!(Export::from_bytes(b"not a zip".to_vec()).is_err());
    }
}
