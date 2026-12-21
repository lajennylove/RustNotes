//! The files a base looks at: every file of the vault with its `file.*`
//! values, and for notes their properties, tags and links.

use crate::value::{Date, Link, Value, parse_date};
use rayon::prelude::*;
use resolve::LinkTable;
use serde_yaml::Value as Y;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

/// One vault file, as the caller knows it.
pub struct FileInput<'a> {
    /// Vault-relative, `/` separators.
    pub path: &'a str,
    pub size: u64,
    /// The text of a Markdown note (`None` for other files, or when it
    /// could not be read).
    pub text: Option<&'a str>,
    /// The note already parsed (else `text` is parsed here).
    pub doc: Option<&'a ofm::Document>,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
}

#[derive(Debug, Clone)]
pub struct FileData {
    pub path: String,
    pub name: String,
    pub basename: String,
    pub folder: String,
    pub ext: String,
    pub size: u64,
    pub ctime: Option<Date>,
    pub mtime: Option<Date>,
    /// Frontmatter and inline tags, without `#`, each once.
    pub tags: Vec<String>,
    /// Links in the body and in properties.
    pub links: Vec<Arc<Link>>,
    pub embeds: Vec<Arc<Link>>,
    /// Frontmatter properties, in file order.
    pub props: Vec<(String, Value)>,
}

pub struct Data {
    pub files: Vec<FileData>,
    table: LinkTable,
    by_path: HashMap<String, u32>,
    backlinks: OnceLock<Vec<Vec<u32>>>,
}

fn civil(t: SystemTime) -> Option<Date> {
    let ts = jiff::Timestamp::try_from(t).ok()?;
    Some(Date {
        dt: ts.to_zoned(jiff::tz::TimeZone::system()).datetime(),
        time: true,
    })
}

impl Data {
    /// Reads every file's values; notes are parsed in parallel.
    pub fn build(inputs: &[FileInput]) -> Data {
        let table = LinkTable::new(inputs.iter().map(|f| f.path.to_string()));
        let by_path: HashMap<String, u32> = inputs
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.to_string(), i as u32))
            .collect();
        let resolve = |target: &str, source: &str| -> Option<u32> {
            let p = table.resolve(target, source)?;
            by_path.get(p).copied()
        };
        let files = inputs.par_iter().map(|f| read_file(f, &resolve)).collect();
        Data {
            files,
            table,
            by_path,
            backlinks: OnceLock::new(),
        }
    }

    /// The file a link target or path means, seen from file `from`.
    pub fn find(&self, target: &str, from: u32) -> Option<u32> {
        let target = target.trim();
        let target = target.split(['#', '|']).next().unwrap_or(target).trim();
        if target.is_empty() {
            return None;
        }
        if let Some(&i) = self.by_path.get(target) {
            return Some(i);
        }
        let source = self
            .files
            .get(from as usize)
            .map_or("", |f| f.path.as_str());
        let p = self.table.resolve(target, source)?;
        self.by_path.get(p).copied()
    }

    pub fn index_of(&self, path: &str) -> Option<u32> {
        self.by_path.get(path).copied()
    }

    /// Files that link to or embed file `i` (computed once, on first use).
    pub fn backlinks(&self, i: u32) -> &[u32] {
        let all = self.backlinks.get_or_init(|| {
            let mut out = vec![Vec::new(); self.files.len()];
            for (from, f) in self.files.iter().enumerate() {
                for l in f.links.iter().chain(&f.embeds) {
                    if let Some(to) = l.file {
                        let list: &mut Vec<u32> = &mut out[to as usize];
                        if list.last() != Some(&(from as u32)) {
                            list.push(from as u32);
                        }
                    }
                }
            }
            out
        });
        all.get(i as usize).map_or(&[], Vec::as_slice)
    }
}

fn read_file(f: &FileInput, resolve: &(dyn Fn(&str, &str) -> Option<u32> + Sync)) -> FileData {
    let path = f.path.to_string();
    let name = resolve::basename(&path).to_string();
    let (basename, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 => (name[..dot].to_string(), name[dot + 1..].to_string()),
        _ => (name.clone(), String::new()),
    };
    let folder = resolve::dirname(&path).to_string();
    let mut data = FileData {
        path,
        name,
        basename,
        folder,
        ext,
        size: f.size,
        ctime: f.created.and_then(civil),
        mtime: f.modified.and_then(civil),
        tags: Vec::new(),
        links: Vec::new(),
        embeds: Vec::new(),
        props: Vec::new(),
    };
    let Some(text) = f.text else {
        return data;
    };
    let parsed;
    let doc = match f.doc {
        Some(d) => d,
        None => {
            parsed = ofm::parse(text);
            &parsed
        }
    };
    let mut seen = std::collections::HashSet::new();
    for t in doc.all_tags() {
        let t = t.trim_start_matches('#');
        if !t.is_empty() && seen.insert(t.to_lowercase()) {
            data.tags.push(t.to_string());
        }
    }
    let make = |target: &str, display: Option<String>| -> Arc<Link> {
        Arc::new(Link {
            target: target.to_string(),
            display,
            file: match target.split('#').next().unwrap_or("") {
                "" => None,
                t => resolve(t, f.path),
            },
        })
    };
    for l in &doc.links {
        if l.target.is_empty() || l.target.contains("://") {
            continue;
        }
        let link = make(&l.target, l.alias.clone());
        if l.embed {
            data.embeds.push(link);
        } else {
            data.links.push(link);
        }
    }
    if let Some(front) = &doc.frontmatter {
        data.props = properties(&front.raw, &|target| make(target, None));
        for (_, v) in &data.props {
            collect_links(v, &mut data.links);
        }
    }
    data
}

fn collect_links(v: &Value, out: &mut Vec<Arc<Link>>) {
    match v {
        Value::Link(l) => out.push(l.clone()),
        Value::List(items) => items.iter().for_each(|i| collect_links(i, out)),
        _ => {}
    }
}

/// Frontmatter as values: YAML when it parses, else Obsidian-lenient text
/// (so a stray colon doesn't hide every property).
pub fn properties(raw: &str, link: &dyn Fn(&str) -> Arc<Link>) -> Vec<(String, Value)> {
    match serde_yaml::from_str::<Y>(raw) {
        Ok(Y::Mapping(m)) => m
            .iter()
            .filter_map(|(k, v)| {
                let key = match k {
                    Y::String(s) => s.clone(),
                    Y::Number(n) => n.to_string(),
                    Y::Bool(b) => b.to_string(),
                    _ => return None,
                };
                Some((key, yaml_value(v, link)))
            })
            .collect(),
        Ok(_) => Vec::new(),
        Err(_) => ofm::properties(raw)
            .into_iter()
            .map(|p| {
                let v = if p.null {
                    Value::Null
                } else if p.values.len() == 1 {
                    text_value(&p.values[0], link)
                } else {
                    Value::list(p.values.iter().map(|s| text_value(s, link)).collect())
                };
                (p.key, v)
            })
            .collect(),
    }
}

fn yaml_value(v: &Y, link: &dyn Fn(&str) -> Arc<Link>) -> Value {
    match v {
        Y::Null => Value::Null,
        Y::Bool(b) => Value::Bool(*b),
        Y::Number(n) => Value::Number(n.as_f64().unwrap_or(f64::NAN)),
        Y::String(s) => text_value(s, link),
        Y::Sequence(items) => Value::list(items.iter().map(|i| yaml_value(i, link)).collect()),
        Y::Mapping(m) => Value::Object(Arc::new(
            m.iter()
                .filter_map(|(k, v)| Some((k.as_str()?.to_string(), yaml_value(v, link))))
                .collect(),
        )),
        Y::Tagged(t) => yaml_value(&t.value, link),
    }
}

/// A property string: `[[wikilink]]` becomes a link, `YYYY-MM-DD[ HH:mm]`
/// a date, anything else stays text.
fn text_value(s: &str, link: &dyn Fn(&str) -> Arc<Link>) -> Value {
    let t = s.trim();
    if let Some(inner) = t.strip_prefix("[[").and_then(|x| x.strip_suffix("]]"))
        && !inner.contains("]]")
    {
        let (target, alias) = match inner.split_once('|') {
            Some((a, b)) => (a, Some(b.to_string())),
            None => (inner, None),
        };
        let mut l = (*link(target)).clone();
        l.display = alias;
        return Value::Link(Arc::new(l));
    }
    if let Some(d) = parse_date(t) {
        return Value::Date(d);
    }
    Value::str(s)
}
