//! Folder rename and delete for the desktop app. These are not MCP tools
//! (obsidian-mcp has none), but they use the same journal, trash layout and
//! write lock, so `rustnotes recovery` can undo them like any tool call.

use crate::args::Args;
use crate::error::{ToolFailure, ToolResult};
use crate::fs::{VaultFs, sha256};
use crate::tools::{Ctx, commit, contains_folded};
use crate::txn::{Change, iso_now};
use rayon::prelude::*;
use resolve::LinkTable;
use serde_json::{Value, json};
use std::collections::HashMap;

/// Above this many moved names, every note is checked instead of prefiltering
/// by name (the prefilter would cost more than it saves).
const PREFILTER_NAMES: usize = 256;

/// Everything under a folder: sub-folders (parents first) and files, as
/// vault-relative paths. Hidden files count too, so the folder ends up empty.
struct Contents {
    dirs: Vec<String>,
    files: Vec<String>,
}

fn walk(fs: &VaultFs, folder: &str) -> ToolResult<Contents> {
    let mut out = Contents {
        dirs: vec![folder.to_string()],
        files: Vec::new(),
    };
    let mut i = 0;
    while i < out.dirs.len() {
        let dir = out.dirs[i].clone();
        i += 1;
        let entries = std::fs::read_dir(fs.absolute_of(&dir))
            .map_err(|e| ToolFailure::from_io(&e, "list the folder"))?;
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| ToolFailure::from_io(&e, "list the folder"))?;
            let kind = entry
                .file_type()
                .map_err(|e| ToolFailure::from_io(&e, "inspect the folder"))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if kind.is_symlink() {
                return Err(ToolFailure::new(
                    "SYMLINK_NOT_ALLOWED",
                    format!("{dir}/{name} is a link; move or remove it first."),
                )
                .into());
            }
            names.push((name, kind.is_dir()));
        }
        names.sort();
        for (name, is_dir) in names {
            let rel = format!("{dir}/{name}");
            if is_dir {
                out.dirs.push(rel);
            } else {
                out.files.push(rel);
            }
        }
    }
    Ok(out)
}

fn existing_folder(fs: &VaultFs, input: &str) -> ToolResult<String> {
    let entry = fs.resolve_existing(input, false)?;
    if !entry.absolute.is_dir() {
        return Err(ToolFailure::new("NOTE_NOT_FOUND", "The folder does not exist.").into());
    }
    Ok(entry.relative)
}

fn moved(path: &str, from: &str, to: &str) -> String {
    format!("{to}{}", &path[from.len()..])
}

/// Renames or moves `source` to `destination` (which must not exist) with
/// every file in it, and fixes links to and from the moved notes.
pub(crate) fn move_folder(ctx: &Ctx, a: &Args) -> ToolResult<Value> {
    let fs = ctx.vault(&a.vault()?)?;
    let from = existing_folder(fs, &a.path("source")?)?;
    let to = fs.resolve_new(&a.path("destination")?, false)?.relative;
    if from == to {
        return Err(a.fail("destination", "destination must differ from source."));
    }
    if from.to_lowercase() == to.to_lowercase() {
        return Err(ToolFailure::new(
            "INVALID_ARGUMENT",
            "Renaming a folder only by letter case is not supported yet; rename it to another name first.",
        )
        .into());
    }
    if fs.absolute_of(&to).exists() {
        return Err(ToolFailure::new("ALREADY_EXISTS", "The destination already exists.").into());
    }
    if to.starts_with(&format!("{from}/")) {
        return Err(a.fail("destination", "A folder cannot move into itself."));
    }
    let contents = walk(fs, &from)?;
    move_tree(fs, &from, &to, contents)
}

/// Renames or moves one file of any kind (attachments included) and fixes
/// the links and embeds that point at it.
pub(crate) fn move_file(ctx: &Ctx, a: &Args) -> ToolResult<Value> {
    let fs = ctx.vault(&a.vault()?)?;
    let from = fs.resolve_existing(&a.path("source")?, false)?;
    if !from.absolute.is_file() {
        return Err(ToolFailure::new("NOTE_NOT_FOUND", "The file does not exist.").into());
    }
    let from = from.relative;
    let to = fs.resolve_new(&a.path("destination")?, false)?.relative;
    if from == to {
        return Err(a.fail("destination", "destination must differ from source."));
    }
    if from.to_lowercase() == to.to_lowercase() {
        return Err(ToolFailure::new(
            "INVALID_ARGUMENT",
            "Renaming a file only by letter case is not supported yet; rename it to another name first.",
        )
        .into());
    }
    if fs.absolute_of(&to).exists() {
        return Err(ToolFailure::new("ALREADY_EXISTS", "The destination already exists.").into());
    }
    let contents = Contents {
        dirs: Vec::new(),
        files: vec![from.clone()],
    };
    move_tree(fs, &from, &to, contents)
}

/// Deletes one file that is not a note (notes go through
/// `obsidian_delete_note`). Its bytes stay in the journal, so
/// `rustnotes recovery restore` brings it back.
pub(crate) fn delete_file(ctx: &Ctx, a: &Args) -> ToolResult<Value> {
    let fs = ctx.vault(&a.vault()?)?;
    let entry = fs.resolve_existing(&a.path("path")?, false)?;
    if !entry.absolute.is_file() {
        return Err(ToolFailure::new("NOTE_NOT_FOUND", "The file does not exist.").into());
    }
    let bytes =
        std::fs::read(&entry.absolute).map_err(|e| ToolFailure::from_io(&e, "read a file"))?;
    let changes = vec![Change::delete(&entry.absolute, &sha256(&bytes))];
    let id = commit(fs, changes, std::slice::from_ref(&entry.relative))?;
    Ok(json!({ "path": entry.relative, "transaction_id": id }))
}

/// Moves `contents` (everything under `from`, or `from` itself when it is a
/// file) to `to` in one transaction, fixing links both ways.
fn move_tree(fs: &VaultFs, from: &str, to: &str, contents: Contents) -> ToolResult<Value> {
    let (from, to) = (from.to_string(), to.to_string());
    let moves: HashMap<String, String> = contents
        .files
        .iter()
        .map(|f| (f.clone(), moved(f, &from, &to)))
        .collect();

    let all: Vec<String> = fs.live.files().into_iter().map(|f| f.rel).collect();
    let before = LinkTable::new(all.iter().cloned());
    let after = LinkTable::new(
        all.iter()
            .map(|p| moves.get(p).cloned().unwrap_or(p.clone())),
    );

    // Create the new folders first (missing parents, then empty sub-folders
    // too), parents first.
    let mut changes: Vec<Change> = Vec::new();
    let mut parent = String::new();
    for part in to.split('/').take(to.split('/').count() - 1) {
        if !parent.is_empty() {
            parent.push('/');
        }
        parent.push_str(part);
        if !fs.absolute_of(&parent).exists() {
            changes.push(Change::Mkdir {
                path: fs.absolute_of(&parent),
            });
        }
    }
    changes.extend(contents.dirs.iter().map(|d| Change::Mkdir {
        path: fs.absolute_of(&moved(d, &from, &to)),
    }));

    // The moved files, with their own links rebased.
    let mut touched: Vec<String> = Vec::new();
    for file in &contents.files {
        let new = &moves[file];
        let old_abs = fs.absolute_of(file);
        let bytes = std::fs::read(&old_abs).map_err(|e| ToolFailure::from_io(&e, "read a file"))?;
        let etag = sha256(&bytes);
        let data = match std::str::from_utf8(&bytes) {
            Ok(text) if file.to_lowercase().ends_with(".md") => {
                let rebased = resolve::rewrite_for_moves(text, file, new, &moves, &before, &after);
                if rebased == text {
                    bytes
                } else {
                    rebased.into_bytes()
                }
            }
            _ => bytes,
        };
        changes.push(Change::create(&fs.absolute_of(new), data));
        changes.push(Change::delete(&old_abs, &etag));
        touched.push(file.clone());
        touched.push(new.clone());
    }

    // Notes elsewhere that link into the folder.
    let names: Vec<String> = moves
        .keys()
        .map(|p| resolve::basename(resolve::strip_md(p)).to_lowercase())
        .collect();
    let prefilter = names.len() <= PREFILTER_NAMES;
    let prefix = format!("{from}/");
    let notes = fs.notes("")?;
    let planned: Vec<ToolResult<Option<(String, String, String)>>> = notes
        .par_iter()
        .filter(|n| !n.rel.starts_with(&prefix))
        .map(|note| {
            let data = fs.load(note)?;
            if prefilter
                && !names.iter().any(|n| {
                    contains_folded(&data.text, n)
                        || contains_folded(&data.text, &n.replace(' ', "%20"))
                })
            {
                return Ok(None);
            }
            let text = resolve::rewrite_for_moves(
                &data.text, &note.rel, &note.rel, &moves, &before, &after,
            );
            Ok((text != data.text).then(|| (note.rel.clone(), text, data.etag.clone())))
        })
        .collect();
    let mut updated = Vec::new();
    for item in planned {
        if let Some((rel, text, etag)) = item? {
            changes.push(Change::write(
                &fs.absolute_of(&rel),
                text.into_bytes(),
                Some(&etag),
            ));
            updated.push(rel);
        }
    }
    updated.sort();

    // Remove the old folders, deepest first.
    changes.extend(contents.dirs.iter().rev().map(|d| Change::Rmdir {
        path: fs.absolute_of(d),
    }));
    touched.extend(updated.iter().cloned());
    let id = commit(fs, changes, &touched)?;
    fs.live.rescan();
    Ok(json!({
        "source": from,
        "destination": to,
        "moved_files": contents.files.len(),
        "updated_backlinks": updated,
        "transaction_id": id,
    }))
}

/// Moves a folder and everything in it to the trash. Notes get an
/// obsidian-mcp trash entry each; every file is kept in the journal too, so
/// `rustnotes recovery restore` brings the whole folder back.
pub(crate) fn delete_folder(ctx: &Ctx, a: &Args) -> ToolResult<Value> {
    let fs = ctx.vault(&a.vault()?)?;
    let folder = existing_folder(fs, &a.path("path")?)?;
    let reason = a.opt_string("reason", 1000)?;
    let contents = walk(fs, &folder)?;
    let base = fs.state_root().join("trash");
    let mut changes = Vec::new();
    for file in &contents.files {
        let abs = fs.absolute_of(file);
        let bytes = std::fs::read(&abs).map_err(|e| ToolFailure::from_io(&e, "read a file"))?;
        let etag = sha256(&bytes);
        if file.to_lowercase().ends_with(".md") {
            let id = uuid::Uuid::new_v4().to_string();
            let mut meta = json!({ "original_path": file, "deleted_at": iso_now() });
            if let Some(r) = &reason {
                meta["reason"] = json!(r);
            }
            changes.push(Change::create(&base.join(format!("{id}.md")), bytes));
            changes.push(Change::create(
                &base.join(format!("{id}.json")),
                meta.to_string(),
            ));
        }
        changes.push(Change::delete(&abs, &etag));
    }
    changes.extend(contents.dirs.iter().rev().map(|d| Change::Rmdir {
        path: fs.absolute_of(d),
    }));
    let id = commit(fs, changes, &contents.files)?;
    fs.live.rescan();
    Ok(json!({
        "path": folder,
        "deleted_files": contents.files.len(),
        "transaction_id": id,
    }))
}
