//! The 12 `obsidian_*` tools.

use crate::args::Args;
use crate::error::{ToolFailure, ToolResult};
use crate::fs::{MAX_CONTENT_BYTES, VaultFs, sha256};
use crate::tags::{self, Location, MutateOptions, Normalization, Op};
use crate::txn::{self, Change};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use live::{FileRef, NoteData};
use rayon::prelude::*;
use resolve::{LinkTable, RewriteMode};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Files matched in parallel per batch; results are still returned in order,
/// and a full page stops the search after the current batch. Batches start
/// small and double, so a query that fills a page from the first few files
/// does not build matches for thousands of files it will not return.
const SEARCH_BATCH_FIRST: usize = 64;
const SEARCH_BATCH: usize = 2048;

/// Runs a transaction, then refreshes the changed paths in the live cache so the
/// next call sees them immediately (without waiting for the file watcher).
pub(crate) fn commit(
    fs: &VaultFs,
    changes: Vec<Change>,
    touched: &[String],
) -> Result<String, ToolFailure> {
    txn::mark("read and plan");
    let result = txn::run(&fs.root, changes);
    fs.live.refresh_paths(touched);
    txn::mark("refresh");
    result
}

/// Case-insensitive `text.to_lowercase().contains(needle)` without lowercasing
/// the text when `needle` is ASCII. U+0130 and U+212A are the only characters
/// whose lowercase form contains ASCII letters, so they force the slow path.
pub(crate) fn contains_folded(text: &str, needle: &str) -> bool {
    if needle.is_ascii() {
        if live::contains_ascii_ci(text.as_bytes(), needle.as_bytes()) {
            return true;
        }
        if !(text.contains('\u{130}') || text.contains('\u{212A}')) {
            return false;
        }
    }
    text.to_lowercase().contains(needle)
}

/// `(tag, lowercase tag, line)` for every tag in a note.
type TagList = Result<Vec<(String, String, usize)>, ToolFailure>;

/// Tags of a note, extracted once per version of the note.
fn note_tags(note: &NoteData) -> Arc<TagList> {
    note.derived
        .get_or_init(|| {
            let list: TagList = tags::extract_tags(&note.text).map(|v| {
                v.into_iter()
                    .map(|(t, line)| {
                        let lower = t.to_lowercase();
                        (t, lower, line)
                    })
                    .collect()
            });
            Arc::new(list) as Arc<dyn std::any::Any + Send + Sync>
        })
        .clone()
        .downcast::<TagList>()
        .expect("derived slot holds tags")
}

pub const MAX_RESPONSE_CHARACTERS: u64 = 25_000;
const DEFAULT_READ_CHARACTERS: u64 = 20_000;
const MAX_BATCH_PATHS: usize = 500;
const DEFAULT_SEARCH_LIMIT: u64 = 50;
const MAX_SEARCH_LIMIT: u64 = 200;

pub struct Ctx<'a> {
    pub vaults: &'a BTreeMap<String, VaultFs>,
}

impl Ctx<'_> {
    pub(crate) fn vault(&self, id: &str) -> Result<&VaultFs, ToolFailure> {
        self.vaults.get(id).ok_or_else(|| {
            ToolFailure::new(
                "VAULT_NOT_FOUND",
                format!("Vault '{id}' is not configured."),
            )
            .detail(
                "available_vaults",
                json!(self.vaults.keys().collect::<Vec<_>>()),
            )
        })
    }
}

fn b64(value: &Value) -> String {
    URL_SAFE_NO_PAD.encode(value.to_string())
}

fn unb64(s: &str) -> Option<Value> {
    let bytes = URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn content_limit(content: &str) -> Result<(), ToolFailure> {
    if content.len() > MAX_CONTENT_BYTES {
        return Err(ToolFailure::new(
            "INPUT_TOO_LARGE",
            "Content exceeds the 5 MiB limit.",
        ));
    }
    Ok(())
}

fn check_if_match(expected: Option<&str>, actual: &str) -> Result<(), ToolFailure> {
    match expected {
        Some(e) if e != actual => Err(ToolFailure::revision_conflict()),
        _ => Ok(()),
    }
}

fn content_arg(a: &Args, key: &str, required: bool) -> ToolResult<String> {
    if !required && !a.has(key) {
        return Ok(String::new());
    }
    let s = a.string(
        key,
        &format!("{key} is required and must be a Markdown string."),
        0,
        usize::MAX,
    )?;
    if s.len() > MAX_CONTENT_BYTES {
        return Err(a.fail(key, "Content exceeds the 5 MiB UTF-8 byte limit."));
    }
    Ok(s)
}

pub fn call(ctx: &Ctx, name: &str, input: &Value) -> ToolResult<Value> {
    match name {
        "obsidian_list_vaults" => {
            Args::new(name, input, &[])?;
            let ids: Vec<&String> = ctx.vaults.keys().collect();
            Ok(json!({ "vaults": ids, "count": ids.len() }))
        }
        "obsidian_read_note" => read_note(
            ctx,
            &Args::new(name, input, &["vault", "path", "cursor", "max_chars"])?,
        ),
        "obsidian_create_note" => create_note(
            ctx,
            &Args::new(name, input, &["vault", "path", "content", "create_parents"])?,
        ),
        "obsidian_edit_note" => edit_note(
            ctx,
            &Args::new(
                name,
                input,
                &["vault", "path", "operation", "content", "if_match"],
            )?,
        ),
        "obsidian_delete_note" => delete_note(
            ctx,
            &Args::new(
                name,
                input,
                &[
                    "vault",
                    "path",
                    "mode",
                    "reason",
                    "backlink_action",
                    "if_match",
                    "confirm_path",
                ],
            )?,
        ),
        "obsidian_move_note" => move_note(
            ctx,
            false,
            &Args::new(
                name,
                input,
                &["vault", "source", "destination", "update_links", "if_match"],
            )?,
        ),
        "obsidian_create_directory" => create_directory(
            ctx,
            &Args::new(name, input, &["vault", "path", "recursive"])?,
        ),
        "obsidian_search_vault" => search_vault(
            ctx,
            &Args::new(
                name,
                input,
                &[
                    "vault",
                    "query",
                    "scope",
                    "mode",
                    "case_sensitive",
                    "limit",
                    "cursor",
                ],
            )?,
        ),
        "obsidian_add_tags" => {
            let a = Args::new(
                name,
                input,
                &[
                    "vault",
                    "paths",
                    "tags",
                    "location",
                    "position",
                    "normalization",
                    "expected_etags",
                ],
            )?;
            let o = tag_fields(&a, Some(Op::Add))?;
            tag_mutation(ctx, &a, o)
        }
        "obsidian_remove_tags" => {
            let a = Args::new(
                name,
                input,
                &[
                    "vault",
                    "paths",
                    "tags",
                    "patterns",
                    "location",
                    "include_children",
                    "normalization",
                    "expected_etags",
                ],
            )?;
            let o = tag_fields(&a, Some(Op::Remove))?;
            tag_mutation(ctx, &a, o)
        }
        "obsidian_manage_tags" => {
            let a = Args::new(
                name,
                input,
                &[
                    "operation",
                    "vault",
                    "paths",
                    "tags",
                    "patterns",
                    "location",
                    "position",
                    "normalization",
                    "include_children",
                    "expected_etags",
                ],
            )?;
            let o = tag_fields(&a, None)?;
            tag_mutation(ctx, &a, o)
        }
        "obsidian_rename_tag" => rename_tag(
            ctx,
            &Args::new(
                name,
                input,
                &[
                    "vault",
                    "old_tag",
                    "new_tag",
                    "location",
                    "include_children",
                    "normalization",
                    "expected_etags",
                ],
            )?,
        ),
        _ => Err(crate::args::invalid(name, "Unknown tool.")),
    }
}

fn read_note(ctx: &Ctx, a: &Args) -> ToolResult<Value> {
    let vault = a.vault()?;
    let path = a.path("path")?;
    let cursor = a.opt_string("cursor", 2048)?;
    let max_chars = a.int_or(
        "max_chars",
        DEFAULT_READ_CHARACTERS,
        1,
        MAX_RESPONSE_CHARACTERS,
    )? as usize;
    let fs = ctx.vault(&vault)?;
    let entry = fs.resolve_existing(&path, true)?;
    let read = fs.read_text(&entry)?;
    let units: Vec<u16> = read.text.encode_utf16().collect();
    let offset = match cursor {
        None => 0,
        Some(c) => {
            let bad = || {
                ToolFailure::new(
                    "INVALID_CURSOR",
                    "Read cursor is invalid or the note has changed.",
                )
            };
            let v = unb64(&c).ok_or_else(bad)?;
            let ok = v["version"] == 1
                && v["path"] == entry.relative.as_str()
                && v["etag"] == read.etag.as_str();
            let off = v["offset"].as_u64().filter(|_| ok).ok_or_else(bad)?;
            off as usize
        }
    };
    let start = offset.min(units.len());
    let end = (offset + max_chars).min(units.len());
    let content = String::from_utf16_lossy(&units[start..end]);
    let next = offset + (end - start);
    let mut out = json!({
        "path": entry.relative,
        "content": content,
        "etag": read.etag,
        "total_characters": units.len(),
        "offset": offset,
        "has_more": next < units.len(),
    });
    if next < units.len() {
        out["next_cursor"] = json!(b64(&json!({
            "version": 1, "path": entry.relative, "etag": read.etag, "offset": next
        })));
    }
    Ok(out)
}

fn create_note(ctx: &Ctx, a: &Args) -> ToolResult<Value> {
    let vault = a.vault()?;
    let path = a.path("path")?;
    let content = content_arg(a, "content", false)?;
    let create_parents = a.bool_or("create_parents", true)?;
    let fs = ctx.vault(&vault)?;
    let entry = fs.resolve_new(&path, true)?;
    if !create_parents && !entry.absolute.parent().is_some_and(|p| p.is_dir()) {
        return Err(
            ToolFailure::new("NOTE_NOT_FOUND", "The parent directory does not exist.").into(),
        );
    }
    let id = commit(
        fs,
        vec![Change::create(&entry.absolute, content.as_bytes())],
        std::slice::from_ref(&entry.relative),
    )?;
    Ok(json!({ "path": entry.relative, "etag": sha256(content.as_bytes()), "transaction_id": id }))
}

fn edit_note(ctx: &Ctx, a: &Args) -> ToolResult<Value> {
    let vault = a.vault()?;
    let path = a.path("path")?;
    let op = a.choice("operation", &["append", "prepend", "replace"], None)?;
    let content = content_arg(a, "content", true)?;
    let if_match = a.opt_etag("if_match")?;
    let fs = ctx.vault(&vault)?;
    let entry = fs.resolve_existing(&path, true)?;
    let read = fs.read_text(&entry)?;
    check_if_match(if_match.as_deref(), &read.etag)?;
    let next = match op.as_str() {
        "replace" => content,
        "append" => format!("{}{content}", read.text),
        _ => format!("{content}{}", read.text),
    };
    content_limit(&next)?;
    let id = commit(
        fs,
        vec![Change::write(
            &entry.absolute,
            next.as_bytes(),
            Some(&read.etag),
        )],
        std::slice::from_ref(&entry.relative),
    )?;
    Ok(json!({ "path": entry.relative, "etag": sha256(next.as_bytes()), "transaction_id": id }))
}

/// Rewrites links in every other note that point at `old`.
/// Notes are matched in parallel from the cache. A note that cannot mention
/// `old`'s name (as text or `%20`-encoded) cannot link to it and is skipped.
fn plan_link_updates(
    fs: &VaultFs,
    old: &str,
    new: &str,
    mode: RewriteMode,
) -> ToolResult<(Vec<Change>, Vec<String>, usize)> {
    let notes = fs.notes("")?;
    let table = LinkTable::new(notes.iter().map(|f| f.rel.clone()));
    let name = resolve::basename(resolve::strip_md(old)).to_lowercase();
    let simple = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" -_.".contains(&b));
    let encoded = name.replace(' ', "%20");
    // (path, new text if it changed, etag read, ambiguous links)
    type Planned = Option<(String, Option<String>, String, usize)>;
    let planned: Vec<Result<Planned, ToolFailure>> = notes
        .par_iter()
        .filter(|n| n.rel != old)
        .map(|note| {
            let data = fs.load(note)?;
            if simple
                && !contains_folded(&data.text, &name)
                && !contains_folded(&data.text, &encoded)
            {
                return Ok(None);
            }
            let r = resolve::rewrite_links(&data.text, &note.rel, old, new, mode, &table);
            let changed = (r.text != data.text).then_some(r.text);
            Ok(Some((
                note.rel.clone(),
                changed,
                data.etag.clone(),
                r.ambiguous,
            )))
        })
        .collect();
    let mut changes = Vec::new();
    let mut updated = Vec::new();
    let mut ambiguous = 0;
    for item in planned {
        let Some((rel, changed, etag, amb)) = item? else {
            continue;
        };
        ambiguous += amb;
        if let Some(text) = changed {
            changes.push(Change::write(
                &fs.absolute_of(&rel),
                text.into_bytes(),
                Some(&etag),
            ));
            updated.push(rel);
        }
    }
    Ok((changes, updated, ambiguous))
}

fn delete_note(ctx: &Ctx, a: &Args) -> ToolResult<Value> {
    let vault = a.vault()?;
    let path = a.path("path")?;
    let mode = a.choice("mode", &["trash", "permanent"], Some("trash"))?;
    let reason = a.opt_string("reason", 1000)?;
    let backlinks = a.choice(
        "backlink_action",
        &["preserve", "mark_broken"],
        Some("preserve"),
    )?;
    let if_match = a.opt_etag("if_match")?;
    let confirm = a.opt_path("confirm_path")?;
    if mode == "permanent" && confirm.is_none() {
        return Err(a.fail(
            "confirm_path",
            "confirm_path is required when mode is 'permanent'; repeat the target path exactly.",
        ));
    }
    let fs = ctx.vault(&vault)?;
    let entry = fs.resolve_existing(&path, true)?;
    let read = fs.read_text(&entry)?;
    check_if_match(if_match.as_deref(), &read.etag)?;
    if mode == "permanent" {
        let confirmed = confirm.as_deref().and_then(|c| fs.normalize(c, true).ok());
        if confirmed.as_deref() != Some(entry.relative.as_str()) {
            return Err(ToolFailure::new(
                "INVALID_ARGUMENT",
                format!(
                    "Permanent deletion requires confirm_path '{}'.",
                    entry.relative
                ),
            )
            .into());
        }
    }
    let (mut changes, updated, ambiguous) = if backlinks == "mark_broken" {
        plan_link_updates(fs, &entry.relative, "", RewriteMode::MarkBroken)?
    } else {
        (Vec::new(), Vec::new(), 0)
    };
    let mut trash_id = None;
    if mode == "trash" {
        // Same layout as obsidian-mcp, so its recovery tooling finds our trash too.
        let id = uuid::Uuid::new_v4().to_string();
        let base = fs.state_root().join("trash");
        let mut meta = json!({ "original_path": entry.relative, "deleted_at": iso_now() });
        if let Some(r) = &reason {
            meta["reason"] = json!(r);
        }
        changes.push(Change::create(
            &base.join(format!("{id}.md")),
            read.bytes.clone(),
        ));
        changes.push(Change::create(
            &base.join(format!("{id}.json")),
            meta.to_string(),
        ));
        trash_id = Some(id);
    }
    changes.push(if mode == "permanent" {
        Change::delete_permanently(&entry.absolute, &read.etag)
    } else {
        Change::delete(&entry.absolute, &read.etag)
    });
    let mut touched = updated.clone();
    touched.push(entry.relative.clone());
    let id = commit(fs, changes, &touched)?;
    let mut out = json!({ "path": entry.relative, "mode": mode });
    if let Some(t) = trash_id {
        out["trash_id"] = json!(t);
    }
    out["updated_backlinks"] = json!(updated);
    out["ambiguous_links"] = json!(ambiguous);
    out["transaction_id"] = json!(id);
    Ok(out)
}

/// `rebase_own_links`: also fix the moved note's own relative links, as
/// Obsidian does. Off for the MCP tool (obsidian-mcp leaves them alone); the
/// desktop app turns it on.
pub(crate) fn move_note(ctx: &Ctx, rebase_own_links: bool, a: &Args) -> ToolResult<Value> {
    let vault = a.vault()?;
    let source = a.path("source")?;
    let destination = a.path("destination")?;
    let update_links = a.bool_or("update_links", true)?;
    let if_match = a.opt_etag("if_match")?;
    if source == destination {
        return Err(a.fail("destination", "destination must differ from source."));
    }
    let fs = ctx.vault(&vault)?;
    let from = fs.resolve_existing(&source, true)?;
    let to = fs.resolve_new(&destination, true)?;
    if from.relative == to.relative {
        return Err(
            ToolFailure::new("INVALID_ARGUMENT", "Source and destination are identical.").into(),
        );
    }
    let read = fs.read_text(&from)?;
    check_if_match(if_match.as_deref(), &read.etag)?;
    let (links, updated, ambiguous) = if update_links {
        plan_link_updates(fs, &from.relative, &to.relative, RewriteMode::Move)?
    } else {
        (Vec::new(), Vec::new(), 0)
    };
    let bytes = if rebase_own_links {
        let notes = fs.notes("")?;
        let table = LinkTable::new(notes.iter().map(|f| f.rel.clone()));
        let text = resolve::rebase_links(&read.text, &from.relative, &to.relative, &table);
        if text == read.text {
            read.bytes.clone()
        } else {
            text.into_bytes()
        }
    } else {
        read.bytes.clone()
    };
    let mut changes = vec![
        Change::create(&to.absolute, bytes),
        Change::delete(&from.absolute, &read.etag),
    ];
    changes.extend(links);
    let mut touched = updated.clone();
    touched.extend([from.relative.clone(), to.relative.clone()]);
    let id = commit(fs, changes, &touched)?;
    Ok(json!({
        "source": from.relative,
        "destination": to.relative,
        "etag": read.etag,
        "updated_backlinks": updated,
        "ambiguous_links": ambiguous,
        "transaction_id": id,
    }))
}

fn create_directory(ctx: &Ctx, a: &Args) -> ToolResult<Value> {
    let vault = a.vault()?;
    let path = a.path("path")?;
    let recursive = a.bool_or("recursive", true)?;
    let fs = ctx.vault(&vault)?;
    let entry = fs.resolve_new(&path, false)?;
    let mut missing = Vec::new();
    let mut current = fs.root.clone();
    for part in entry.relative.split('/') {
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(m) if !m.is_dir() => {
                return Err(ToolFailure::new(
                    "ALREADY_EXISTS",
                    "A file exists in the directory path.",
                )
                .into());
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => missing.push(current.clone()),
            Err(e) => return Err(ToolFailure::from_io(&e, "create obsidian directory").into()),
        }
    }
    if missing.is_empty() {
        return Err(ToolFailure::new("ALREADY_EXISTS", "The directory already exists.").into());
    }
    if !recursive && missing.len() > 1 {
        return Err(
            ToolFailure::new("NOTE_NOT_FOUND", "The parent directory does not exist.").into(),
        );
    }
    let id = commit(
        fs,
        missing
            .into_iter()
            .map(|path| Change::Mkdir { path })
            .collect(),
        std::slice::from_ref(&entry.relative),
    )?;
    Ok(json!({ "path": entry.relative, "created": true, "transaction_id": id }))
}

fn clip(value: &str, max: usize) -> String {
    let units: Vec<u16> = value.encode_utf16().collect();
    if units.len() <= max {
        value.to_string()
    } else {
        format!("{}…", String::from_utf16_lossy(&units[..max - 1]))
    }
}

fn search_vault(ctx: &Ctx, a: &Args) -> ToolResult<Value> {
    let vault = a.vault()?;
    let query = a
        .string(
            "query",
            "Search query is required and must be a string.",
            1,
            1000,
        )
        .map_err(|e| match a.has("query") {
            true => e,
            false => a.fail("query", "Search query is required and must be a string."),
        })?;
    let scope = a.opt_path("scope")?;
    let mode = a.choice(
        "mode",
        &["content", "filename", "both", "tag"],
        Some("content"),
    )?;
    let case_sensitive = a.bool_or("case_sensitive", false)?;
    let limit = a.int_or("limit", DEFAULT_SEARCH_LIMIT, 1, MAX_SEARCH_LIMIT)? as usize;
    let cursor = a.opt_string("cursor", 4096)?;
    let fs = ctx.vault(&vault)?;

    let signature = b64(&json!([
        query,
        scope.clone().unwrap_or_default(),
        mode,
        case_sensitive
    ]));
    let (start_file, start_match) = match cursor {
        None => (0, 0),
        Some(c) => {
            let v = unb64(&c)
                .filter(|v| {
                    v["version"] == 1
                        && v["signature"].is_string()
                        && v["file"].is_u64()
                        && v["match"].is_u64()
                })
                .ok_or_else(|| {
                    ToolFailure::new("INVALID_CURSOR", "Search cursor is invalid or malformed.")
                })?;
            if v["signature"] != signature.as_str() {
                return Err(ToolFailure::new(
                    "INVALID_CURSOR",
                    "Search cursor does not match this query.",
                )
                .into());
            }
            (
                v["file"].as_u64().unwrap_or(0) as usize,
                v["match"].as_u64().unwrap_or(0) as usize,
            )
        }
    };

    let files = fs.notes(scope.as_deref().unwrap_or(""))?;
    let q = if case_sensitive {
        query.clone()
    } else {
        query.to_lowercase()
    };
    let mut matches: Vec<Value> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    // JSON length of the `matches` array so far, in UTF-16 units (as JavaScript counts).
    let mut json_len = 2usize;
    let mut next = None;

    let mut batch_start = start_file;
    let mut batch_size = SEARCH_BATCH_FIRST;
    'batches: while batch_start < files.len() {
        let batch_end = (batch_start + batch_size).min(files.len());
        batch_size = (batch_size * 2).min(SEARCH_BATCH);
        let found: Vec<Result<Vec<Value>, ToolFailure>> = files[batch_start..batch_end]
            .par_iter()
            .map(|f| file_matches(fs, f, &q, &mode, case_sensitive))
            .collect();
        for (offset, result) in found.into_iter().enumerate() {
            let fi = batch_start + offset;
            let found = match result {
                Ok(m) => m,
                Err(_) => {
                    warnings.push(format!("Skipped unreadable note: {}", files[fi].rel));
                    continue;
                }
            };
            let from = if fi == start_file { start_match } else { 0 };
            for (mi, m) in found.into_iter().enumerate().skip(from) {
                let item_len = m.to_string().encode_utf16().count();
                let candidate_len = json_len + item_len + usize::from(!matches.is_empty());
                if matches.len() + 1 > limit
                    || candidate_len as u64 > MAX_RESPONSE_CHARACTERS - 2000
                {
                    next = Some(
                        json!({ "version": 1, "signature": signature, "file": fi, "match": mi }),
                    );
                    break 'batches;
                }
                json_len = candidate_len;
                matches.push(m);
            }
        }
        batch_start = batch_end;
    }
    let mut out = json!({ "matches": matches, "count": matches.len(), "has_more": next.is_some() });
    if let Some(n) = next {
        out["next_cursor"] = json!(b64(&n));
    }
    out["warnings"] = json!(warnings);
    Ok(out)
}

/// Matches of `q` (already lowercased unless `case_sensitive`) in one note.
/// Filename matching never reads the note. Content and tag matching use the
/// cached text and a whole-note check first, so non-matching notes cost one
/// memchr pass and no allocation.
fn file_matches(
    fs: &VaultFs,
    file: &FileRef,
    q: &str,
    mode: &str,
    case_sensitive: bool,
) -> Result<Vec<Value>, ToolFailure> {
    let path = &file.rel;
    let fold = |s: &str| {
        if case_sensitive {
            s.to_string()
        } else {
            s.to_lowercase()
        }
    };
    let mut out = Vec::new();
    if (mode == "filename" || mode == "both") && fold(path).contains(q) {
        out.push(json!({ "path": path, "kind": "filename", "line": 0, "snippet": path }));
    }
    if mode == "filename" {
        return Ok(out);
    }
    let note = fs.load(file)?;
    let text = note.text.as_str();
    if mode == "content" || mode == "both" {
        let maybe = if case_sensitive {
            live::contains(text.as_bytes(), q.as_bytes())
        } else {
            contains_folded(text, q)
        };
        if maybe {
            for (i, line) in text.split('\n').enumerate() {
                let line = line.strip_suffix('\r').unwrap_or(line);
                let hit = if case_sensitive {
                    line.contains(q)
                } else {
                    contains_folded(line, q)
                };
                if hit {
                    out.push(json!({
                        "path": path, "kind": "content", "line": i + 1, "snippet": clip(line.trim(), 300)
                    }));
                }
            }
        }
    }
    if mode == "tag" {
        let tags = note_tags(&note);
        for (tag, lower, line) in tags.as_ref().as_ref().map_err(Clone::clone)? {
            let t = if case_sensitive { tag } else { lower };
            if t == q || (t.len() > q.len() && t.starts_with(q) && t.as_bytes()[q.len()] == b'/') {
                out.push(json!({ "path": path, "kind": "tag", "line": line, "snippet": format!("#{tag}") }));
            }
        }
    }
    Ok(out)
}

fn parse_location(s: &str) -> Location {
    match s {
        "frontmatter" => Location::Frontmatter,
        "content" => Location::Content,
        _ => Location::Both,
    }
}

fn parse_normalization(s: &str) -> Normalization {
    match s {
        "lowercase" => Normalization::Lowercase,
        "kebab" => Normalization::Kebab,
        _ => Normalization::Preserve,
    }
}

struct TagFields {
    op: Op,
    vault: String,
    paths: Vec<String>,
    tags: Vec<String>,
    patterns: Vec<String>,
    location: Location,
    position_start: bool,
    normalization: Normalization,
    include_children: bool,
    expected: Option<BTreeMap<String, String>>,
}

/// Reads the arguments shared by add, remove and manage. `op` is `None` for manage.
fn tag_fields(a: &Args, op: Option<Op>) -> ToolResult<TagFields> {
    let op = match op {
        Some(op) => op,
        None => match a.choice("operation", &["add", "remove"], None)?.as_str() {
            "add" => Op::Add,
            _ => Op::Remove,
        },
    };
    let vault = a.vault()?;
    let paths = a.strings("paths", MAX_BATCH_PATHS, 4096)?.ok_or_else(|| {
        a.fail(
            "paths",
            "paths must be an array of vault-relative note paths.",
        )
    })?;
    if paths.is_empty() {
        return Err(a.fail("paths", "At least one note path is required."));
    }
    let tags = a.strings("tags", tags::MAX_TAGS, 200)?.unwrap_or_default();
    let patterns = a
        .strings("patterns", tags::MAX_TAGS, 200)?
        .unwrap_or_default();
    if op == Op::Add && tags.is_empty() {
        return Err(a.fail("tags", "At least one tag is required for an add operation."));
    }
    if op == Op::Remove && tags.is_empty() && patterns.is_empty() {
        return Err(a.fail(
            "tags",
            "At least one tag or pattern is required for a remove operation.",
        ));
    }
    let default_location = if op == Op::Add { "frontmatter" } else { "both" };
    Ok(TagFields {
        op,
        vault,
        paths,
        tags,
        patterns,
        location: parse_location(&a.choice(
            "location",
            &["frontmatter", "content", "both"],
            Some(default_location),
        )?),
        position_start: a.choice("position", &["start", "end"], Some("end"))? == "start",
        normalization: parse_normalization(&a.choice(
            "normalization",
            &["preserve", "lowercase", "kebab"],
            Some("preserve"),
        )?),
        include_children: a.bool_or("include_children", false)?,
        expected: a.etag_map("expected_etags")?,
    })
}

fn check_expected(
    expected: &Option<BTreeMap<String, String>>,
    path: &str,
    etag: &str,
) -> Result<(), ToolFailure> {
    check_if_match(
        expected
            .as_ref()
            .and_then(|m| m.get(path))
            .map(String::as_str),
        etag,
    )
}

fn tag_mutation(ctx: &Ctx, _a: &Args, f: TagFields) -> ToolResult<Value> {
    let fs = ctx.vault(&f.vault)?;
    let mut seen = std::collections::HashSet::new();
    let paths: Vec<&String> = f.paths.iter().filter(|p| seen.insert(p.as_str())).collect();
    let options = MutateOptions {
        op: f.op,
        tags: &f.tags,
        patterns: &f.patterns,
        location: f.location,
        position_start: f.position_start,
        normalization: f.normalization,
        include_children: f.include_children,
    };
    let mut changes = Vec::new();
    let mut updated = Vec::new();
    for p in &paths {
        let entry = fs.resolve_existing(p, true)?;
        let read = fs.read_text(&entry)?;
        check_expected(&f.expected, &entry.relative, &read.etag)?;
        let (text, changed) = tags::mutate_tags(&read.text, &options)?;
        if text != read.text {
            changes.push(Change::write(
                &entry.absolute,
                text.into_bytes(),
                Some(&read.etag),
            ));
            updated.push(json!({ "path": entry.relative, "tags": changed }));
        }
    }
    let unchanged = paths.len() - updated.len();
    let touched: Vec<String> = updated
        .iter()
        .filter_map(|u| u["path"].as_str().map(str::to_string))
        .collect();
    let id = if changes.is_empty() {
        Value::Null
    } else {
        json!(commit(fs, changes, &touched)?)
    };
    Ok(json!({ "updated": updated, "unchanged_count": unchanged, "transaction_id": id }))
}

fn rename_tag(ctx: &Ctx, a: &Args) -> ToolResult<Value> {
    let vault = a.vault()?;
    let old_tag = a.string(
        "old_tag",
        "old_tag is required and must be a tag string.",
        1,
        200,
    )?;
    let new_tag = a.string(
        "new_tag",
        "new_tag is required and must be a tag string.",
        1,
        200,
    )?;
    let location = parse_location(&a.choice(
        "location",
        &["frontmatter", "content", "both"],
        Some("both"),
    )?);
    let include_children = a.bool_or("include_children", false)?;
    let normalization = parse_normalization(&a.choice(
        "normalization",
        &["preserve", "lowercase", "kebab"],
        Some("preserve"),
    )?);
    let expected = a.etag_map("expected_etags")?;
    tags::normalize_tag(&old_tag, normalization)?;
    tags::normalize_tag(&new_tag, normalization)?;
    let fs = ctx.vault(&vault)?;
    // A note can only contain the tag (or a child) if it contains its name.
    let needle = tags::normalize_tag(&old_tag, normalization)?.to_lowercase();
    type Renamed = Option<(String, String, String, usize)>;
    let results: Vec<Result<Renamed, ToolFailure>> = fs
        .notes("")?
        .par_iter()
        .map(|note| {
            let data = fs.load(note)?;
            check_expected(&expected, &note.rel, &data.etag)?;
            if !contains_folded(&data.text, &needle) {
                return Ok(None);
            }
            let (text, n) = tags::rename_tag(
                &data.text,
                &old_tag,
                &new_tag,
                location,
                include_children,
                normalization,
            )?;
            Ok((n > 0).then(|| (note.rel.clone(), text, data.etag.clone(), n)))
        })
        .collect();
    let mut changes = Vec::new();
    let mut updated = Vec::new();
    let mut touched = Vec::new();
    for r in results {
        if let Some((rel, text, etag, n)) = r? {
            changes.push(Change::write(
                &fs.absolute_of(&rel),
                text.into_bytes(),
                Some(&etag),
            ));
            updated.push(json!({ "path": rel, "replacements": n }));
            touched.push(rel);
        }
    }
    let id = if changes.is_empty() {
        Value::Null
    } else {
        json!(commit(fs, changes, &touched)?)
    };
    Ok(json!({ "updated": updated, "transaction_id": id }))
}

pub use crate::txn::iso_now;
