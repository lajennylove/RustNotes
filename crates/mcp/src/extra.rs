//! RustNotes' own tools, served after obsidian-mcp's 12 under a
//! `rustnotes_` prefix. All read only: Dataview queries, Bases views and
//! backlinks, computed from the same live cache as search.

use crate::args::Args;
use crate::error::{CallError, ToolFailure, ToolResult};
use crate::fs::VaultFs;
use crate::tools::Ctx;
use app_core::backlinks::{self, Note};
use app_core::reading::{Target, parse_url};
use rayon::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// What queries read: every vault file, and Dataview's fields, lists and
/// tasks.
pub struct QueryData {
    pub data: bases::Data,
    pub pages: dql::Pages,
}

/// Query data per vault, kept while the vault is unchanged: ((generation,
/// with file times), data).
type Cached = ((u64, bool), Arc<QueryData>);

#[derive(Default)]
pub struct QueryCache(Mutex<HashMap<String, Cached>>);

impl std::fmt::Debug for QueryCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("QueryCache")
    }
}

const QUERY_MAX: usize = 20_000;

fn schema(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "properties": properties,
        "required": required,
        "additionalProperties": false
    })
}

fn read_only() -> Value {
    json!({
        "readOnlyHint": true,
        "destructiveHint": false,
        "idempotentHint": true,
        "openWorldHint": false
    })
}

/// The `rustnotes_*` tool definitions.
pub fn definitions() -> &'static Vec<Value> {
    static DEFS: OnceLock<Vec<Value>> = OnceLock::new();
    DEFS.get_or_init(|| {
        let vault = json!({ "type": "string", "minLength": 1, "maxLength": 64, "description": "Configured vault id." });
        let note = json!({ "type": "string", "minLength": 1, "maxLength": 1024, "description": "Vault-relative note that the query is shown in: `this` and `[[]]` refer to it." });
        vec![
            json!({
                "name": "rustnotes_query_dataview",
                "title": "Run Dataview Query",
                "description": "Run a Dataview (DQL) query — TABLE, LIST, TASK or CALENDAR with FROM, WHERE, SORT, GROUP BY, FLATTEN, LIMIT — over the vault and return the result as Markdown (links as [[wikilinks]]). Also evaluates a single expression when `expression` is true, as Dataview's inline `= …` queries. Read only.",
                "inputSchema": schema(json!({
                    "vault": vault,
                    "query": { "type": "string", "minLength": 1, "maxLength": QUERY_MAX, "description": "The DQL query, e.g. TABLE rating FROM #book SORT rating DESC." },
                    "expression": { "type": "boolean", "default": false, "description": "Treat `query` as one expression (inline query) instead of a full query." },
                    "note": note,
                }), &["vault", "query"]),
                "annotations": read_only(),
            }),
            json!({
                "name": "rustnotes_query_base",
                "title": "Run Bases View",
                "description": "Run an Obsidian Bases view — a .base file in the vault, or .base YAML given inline — and return its rows as a Markdown table (links as [[wikilinks]]). Read only.",
                "inputSchema": schema(json!({
                    "vault": vault,
                    "path": { "type": "string", "minLength": 1, "maxLength": 1024, "description": "Vault-relative .base file." },
                    "yaml": { "type": "string", "minLength": 1, "maxLength": QUERY_MAX, "description": "Base YAML (filters, formulas, views) instead of a file." },
                    "view": { "type": "string", "maxLength": 256, "description": "View name; the first view when omitted." },
                    "note": note,
                }), &["vault"]),
                "annotations": read_only(),
            }),
            json!({
                "name": "rustnotes_backlinks",
                "title": "List Backlinks",
                "description": "List the notes that link to a note, with the line of each link (as Obsidian's Backlinks pane), and optionally unlinked mentions of its name or aliases. Read only.",
                "inputSchema": schema(json!({
                    "vault": vault,
                    "path": { "type": "string", "minLength": 1, "maxLength": 1024, "description": "Vault-relative note path." },
                    "include_unlinked": { "type": "boolean", "default": false, "description": "Also list plain-text mentions." },
                }), &["vault", "path"]),
                "annotations": read_only(),
            }),
        ]
    })
}

pub fn is_extra(name: &str) -> bool {
    definitions().iter().any(|d| d["name"] == name)
}

pub fn call(ctx: &Ctx, cache: &QueryCache, name: &str, input: &Value) -> ToolResult<Value> {
    match name {
        "rustnotes_query_dataview" => {
            let a = Args::new(name, input, &["vault", "query", "expression", "note"])?;
            let fs = ctx.vault(&a.vault()?)?;
            let query = a.string("query", "Query is required.", 1, QUERY_MAX)?;
            let expression = a.bool_or("expression", false)?;
            let note = a.opt_path("note")?;
            let times = dql::needs_times(&query);
            let qd = data(fs, cache, times);
            let cx = dql::Ctx {
                data: &qd.data,
                pages: &qd.pages,
                this: note.as_deref().and_then(|n| qd.data.index_of(n)),
                now: bases::now(),
            };
            let md = if expression {
                dql::inline_markdown(&query, &cx)
            } else {
                dql::query_markdown(&query, &cx)
            };
            if let Some(err) = md.strip_prefix("*Dataview: ") {
                return Err(
                    ToolFailure::new("QUERY_FAILED", unescape(err.trim_end_matches('*'))).into(),
                );
            }
            Ok(json!({ "markdown": wikilinks(&md) }))
        }
        "rustnotes_query_base" => {
            let a = Args::new(name, input, &["vault", "path", "yaml", "view", "note"])?;
            let fs = ctx.vault(&a.vault()?)?;
            let yaml = match (a.opt_path("path")?, a.opt_string("yaml", QUERY_MAX)?) {
                (Some(p), None) => {
                    let entry = fs.resolve_existing(&p, false)?;
                    fs.read_text(&entry)?.text
                }
                (None, Some(y)) => y,
                _ => return Err(a.fail("path", "Give either path or yaml.")),
            };
            let base = bases::parse(&yaml)
                .map_err(|e| CallError::from(ToolFailure::new("QUERY_FAILED", e)))?;
            let view_name = a.opt_string("view", 256)?;
            let view = base.view_index(view_name.as_deref());
            if view_name.is_some() && base.views.get(view).map(|v| &v.name) != view_name.as_ref() {
                return Err(ToolFailure::new(
                    "VIEW_NOT_FOUND",
                    "The base has no view of that name.",
                )
                .detail(
                    "views",
                    json!(
                        base.views
                            .iter()
                            .map(|v| v.name.clone())
                            .collect::<Vec<_>>()
                    ),
                )
                .into());
            }
            let qd = data(fs, cache, bases::query::needs_times(&base));
            let note = a.opt_path("note")?;
            let me = note.as_deref().and_then(|n| qd.data.index_of(n));
            let out = bases::run(&base, view, &qd.data, me, bases::now());
            let md = bases::query::markdown(&base, view, &out, &qd.data);
            Ok(json!({
                "markdown": wikilinks(&md),
                "matched": out.matched,
                "views": base.views.iter().map(|v| v.name.clone()).collect::<Vec<_>>(),
                "errors": out.errors,
            }))
        }
        "rustnotes_backlinks" => {
            let a = Args::new(name, input, &["vault", "path", "include_unlinked"])?;
            let fs = ctx.vault(&a.vault()?)?;
            let entry = fs.resolve_existing(&a.path("path")?, true)?;
            let unlinked = a.bool_or("include_unlinked", false)?;
            let target = entry.relative.clone();
            let live = &fs.live;
            let files = live.markdown_under("");
            let notes: Vec<Arc<Note>> = files
                .par_iter()
                .filter_map(|f| {
                    let data = live.load(f).ok()?;
                    Some(Arc::new(Note::new(f.rel.clone(), data)))
                })
                .collect();
            let table = resolve::LinkTable::new(live.files().into_iter().map(|f| f.rel));
            let aliases = notes
                .iter()
                .find(|n| n.path == target)
                .and_then(|n| n.doc.frontmatter.as_ref())
                .map(|f| f.aliases.clone())
                .unwrap_or_default();
            let found = backlinks::backlinks(&target, &aliases, &notes, &table);
            let groups = |gs: &[backlinks::Group]| -> Value {
                json!(
                    gs.iter()
                        .map(|g| json!({
                            "source": g.source,
                            "mentions": g.mentions.iter().map(|m| json!({
                                "line": m.line + 1,
                                "text": m.context,
                            })).collect::<Vec<_>>(),
                        }))
                        .collect::<Vec<_>>()
                )
            };
            let mut out = json!({
                "path": target,
                "linked": groups(&found.linked),
                "linked_count": found.linked_count(),
            });
            if unlinked {
                out["unlinked"] = groups(&found.unlinked);
            }
            Ok(out)
        }
        _ => Err(ToolFailure::new("TOOL_NOT_FOUND", format!("Tool {name} not found")).into()),
    }
}

/// The vault's query data, rebuilt when the vault changed (or file times are
/// needed and the cached data has none).
fn data(fs: &VaultFs, cache: &QueryCache, times: bool) -> Arc<QueryData> {
    let generation = fs.live.generation();
    if let Some(((g, t), d)) = cache.0.lock().unwrap().get(&fs.id)
        && *g == generation
        && (*t || !times)
    {
        return d.clone();
    }
    let built = Arc::new(build(fs, times));
    cache
        .0
        .lock()
        .unwrap()
        .insert(fs.id.clone(), ((generation, times), built.clone()));
    built
}

fn build(fs: &VaultFs, times: bool) -> QueryData {
    let live = &fs.live;
    let files = live.files();
    let loaded: Vec<Option<(Arc<live::NoteData>, ofm::Document)>> = files
        .par_iter()
        .map(|f| {
            if !f.is_markdown() {
                return None;
            }
            let data = live.load(f).ok()?;
            let doc = ofm::parse(&data.text);
            Some((data, doc))
        })
        .collect();
    let stamps: Vec<(Option<std::time::SystemTime>, Option<std::time::SystemTime>)> = if times {
        files
            .par_iter()
            .map(|f| {
                std::fs::metadata(fs.root.join(&f.rel))
                    .map_or((None, None), |m| (m.created().ok(), m.modified().ok()))
            })
            .collect()
    } else {
        vec![(None, None); files.len()]
    };
    let inputs: Vec<bases::FileInput> = files
        .iter()
        .zip(&loaded)
        .zip(&stamps)
        .map(|((f, l), (created, modified))| bases::FileInput {
            path: &f.rel,
            size: f.len,
            text: l.as_ref().map(|(d, _)| d.text.as_str()),
            doc: l.as_ref().map(|(_, doc)| doc),
            created: *created,
            modified: *modified,
        })
        .collect();
    let data = bases::Data::build(&inputs);
    let pages = dql::Pages::build(&data, &inputs);
    QueryData { data, pages }
}

/// Text escaped for a Markdown label, back to plain text.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(&n) = chars.peek()
            && n.is_ascii_punctuation()
        {
            out.push(n);
            chars.next();
            continue;
        }
        out.push(c);
    }
    out
}

/// The reading view's `[label](<rn:file/…>)` links as `[[path#sub|label]]`,
/// which an assistant can read and reuse (`\|` inside table rows).
pub fn wikilinks(md: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r#"\[((?:\\.|[^\]\\])*)\]\(<(rn:(?:file|new)/[^>]*)>(?: "[^"]*")?\)"#)
            .expect("valid regex")
    });
    md.split_inclusive('\n')
        .map(|line| {
            let bar = if line.trim_start().starts_with('|') {
                "\\|"
            } else {
                "|"
            };
            re.replace_all(line, |caps: &regex::Captures| {
                let label = unescape(&caps[1]);
                let (target, sub) = match parse_url(&caps[2]) {
                    Target::File { path, subpath } => (path, subpath),
                    Target::Missing { target } => (target, None),
                    _ => return caps[0].to_string(),
                };
                let target = match &sub {
                    Some(s) => format!("{target}#{s}"),
                    None => target,
                };
                let shown = resolve::strip_md(resolve::basename(&target)).to_string();
                if label.is_empty() || label == shown {
                    format!("[[{target}]]")
                } else {
                    format!("[[{target}{bar}{label}]]")
                }
            })
            .into_owned()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rn_links_become_wikilinks() {
        assert_eq!(
            wikilinks("| [Elden Ring](<rn:file/Games/Elden%20Ring.md>) | [x](<rn:new/Nope>) |"),
            "| [[Games/Elden Ring.md]] | [[Nope\\|x]] |"
        );
        assert_eq!(
            wikilinks("- [a \\* b](<rn:file/N.md#Head>)"),
            "- [[N.md#Head|a * b]]"
        );
    }
}
