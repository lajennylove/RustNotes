//! Built-in MCP server, tool-compatible with obsidian-mcp@2.
//!
//! It serves the same 12 `obsidian_*` tools with the same input schemas, result
//! shapes, error codes and cursor formats (see `tests/golden`), so an MCP client
//! configured for obsidian-mcp only needs a different `command`. Tool schemas
//! come from obsidian-mcp 2.0.1 (MIT); see NOTICE.md.
//!
//! Transport: newline-delimited JSON-RPC over stdio. Streamable HTTP comes later.

mod args;
pub mod deferred;
pub mod error;
pub mod extra;
mod folders;
pub mod fs;
pub mod tags;
mod tools;
pub mod txn;

use error::CallError;
use fs::VaultFs;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::OnceLock;

pub const SERVER_NAME: &str = "rustnotes";
/// The JSON-RPC reply to unparseable input.
pub(crate) fn parse_error() -> Value {
    json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } })
}

#[cfg(feature = "http")]
pub mod http;

pub(crate) const PROTOCOL_VERSIONS: &[&str] =
    &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const INSTRUCTIONS: &str = "Use obsidian_list_vaults when a vault id is unknown. All paths are relative to an explicitly configured vault. Read a note and use its etag before editing when concurrent changes are possible. Deleted notes are kept under .obsidian-mcp/trash. The read-only rustnotes_* tools run Dataview queries and Bases views and list backlinks.";

/// The tool definitions (`tools/list`), exactly as obsidian-mcp 2.0.1 publishes them.
pub fn tool_definitions() -> &'static Vec<Value> {
    static TOOLS: OnceLock<Vec<Value>> = OnceLock::new();
    TOOLS
        .get_or_init(|| serde_json::from_str(include_str!("tools.json")).expect("valid tools.json"))
}

/// Every tool served: obsidian-mcp's, then RustNotes' own (`rustnotes_*`).
pub fn all_tool_definitions() -> Vec<Value> {
    tool_definitions()
        .iter()
        .chain(extra::definitions())
        .cloned()
        .collect()
}

fn tool_title(name: &str) -> &str {
    tool_definitions()
        .iter()
        .chain(extra::definitions())
        .find(|t| t["name"] == name)
        .and_then(|t| t["title"].as_str())
        .unwrap_or(name)
}

#[derive(Debug)]
pub struct Server {
    vaults: BTreeMap<String, VaultFs>,
    /// Data for the `rustnotes_query_*` tools, per vault.
    queries: extra::QueryCache,
}

fn valid_vault_id(id: &str) -> bool {
    let mut chars = id.chars();
    id.len() <= 64
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// The checks on `(id, path)` pairs that need no disk access: at least one
/// vault, valid unique ids, absolute paths.
pub fn check_config(vaults: &[(String, PathBuf)]) -> Result<(), String> {
    if vaults.is_empty() {
        return Err("At least one --vault is required.".into());
    }
    for (i, (id, root)) in vaults.iter().enumerate() {
        if !valid_vault_id(id) {
            return Err(format!(
                "Vault id '{id}' is invalid: use 1-64 lowercase letters, numbers, underscores or hyphens, beginning with a letter."
            ));
        }
        if vaults[..i].iter().any(|(other, _)| other == id) {
            return Err(format!("Vault id '{id}' is configured twice."));
        }
        if !root.is_absolute() {
            return Err(format!("Vault '{id}' must use an absolute path."));
        }
    }
    Ok(())
}

/// Answers JSON-RPC messages: a [`Server`], or a [`deferred::Deferred`] one
/// that opens its vaults after it starts answering.
pub trait Handler: Send + Sync {
    /// Handles one parsed JSON-RPC message; `None` for notifications and
    /// responses, which get no reply.
    fn handle_value(&self, msg: &Value) -> Option<Value>;

    /// Handles one JSON-RPC message; returns the response line, if any.
    fn handle_message(&self, line: &str) -> Option<String> {
        match serde_json::from_str::<Value>(line) {
            Ok(msg) => self.handle_value(&msg).map(|v| v.to_string()),
            Err(_) => Some(parse_error().to_string()),
        }
    }

    /// Serves MCP over stdin/stdout until stdin closes.
    fn serve_stdio(&self) -> std::io::Result<()> {
        let stdin = std::io::stdin();
        let mut stdout = std::io::stdout().lock();
        for line in stdin.lock().lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Some(reply) = self.handle_message(&line) {
                writeln!(stdout, "{reply}")?;
                stdout.flush()?;
            }
        }
        txn::wait_for_unlocks();
        Ok(())
    }
}

impl Handler for Server {
    fn handle_value(&self, msg: &Value) -> Option<Value> {
        respond(msg, |name, args| self.call_tool_catching(name, args))
    }
}

/// The reply to one message, with `call` running `tools/call`. Everything
/// else (`initialize`, `ping`, `tools/list`) needs no vault.
pub(crate) fn respond(msg: &Value, call: impl FnOnce(&str, &Value) -> Value) -> Option<Value> {
    let id = msg.get("id").cloned()?; // notifications get no reply
    msg.get("method")?; // a response from the client: no reply
    let method = msg["method"].as_str().unwrap_or("");
    let params = &msg["params"];
    let result = match method {
        "initialize" => {
            let requested = params["protocolVersion"].as_str().unwrap_or("");
            let version = if PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                PROTOCOL_VERSIONS[0]
            };
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": SERVER_NAME, "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS,
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": all_tool_definitions() })),
        "tools/call" => match params["name"].as_str() {
            Some(name) => Ok(call(name, &params["arguments"])),
            None => Err((-32602, "Missing tool name".to_string())),
        },
        other => Err((-32601, format!("Method not found: {other}"))),
    };
    Some(match result {
        Ok(r) => json!({ "jsonrpc": "2.0", "id": id, "result": r }),
        Err((code, message)) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
        }
    })
}

impl Server {
    /// Configures vaults from `(id, absolute path)` pairs, with obsidian-mcp's checks.
    pub fn new(vaults: Vec<(String, PathBuf)>) -> Result<Self, String> {
        Self::with_options(vaults, live::Options::default())
    }

    /// Like [`Server::new`], but each vault is listed on a background thread,
    /// so a server on a slow network share answers `initialize` at once
    /// (clients give up after a few seconds); tool calls wait for the list.
    pub fn new_listing_in_background(vaults: Vec<(String, PathBuf)>) -> Result<Self, String> {
        Self::with_options(
            vaults,
            live::Options {
                background_scan: true,
                ..live::Options::default()
            },
        )
    }

    /// Like [`Server::new`], with options for each vault's live view (the
    /// desktop app lists in the background so its window opens at once).
    pub fn with_options(
        vaults: Vec<(String, PathBuf)>,
        options: live::Options,
    ) -> Result<Self, String> {
        check_config(&vaults)?;
        let mut map = BTreeMap::new();
        for (id, root) in vaults {
            let root = std::fs::canonicalize(&root)
                .map_err(|e| format!("Vault '{id}' path cannot be resolved: {e}"))?;
            if !root.join(".obsidian").is_dir() {
                return Err(format!(
                    "Vault '{id}' does not contain an .obsidian directory. Open it in Obsidian once (or create .obsidian) and retry."
                ));
            }
            for (other_id, other) in &map {
                let other: &VaultFs = other;
                if root.starts_with(&other.root) || other.root.starts_with(&root) {
                    return Err(format!("Vaults '{other_id}' and '{id}' overlap."));
                }
            }
            let live = live::LiveVault::open(&root, options.clone())
                .map_err(|e| format!("Vault '{id}' cannot be listed: {e}"))?;
            map.insert(
                id.clone(),
                VaultFs {
                    id,
                    root,
                    live: std::sync::Arc::new(live),
                },
            );
        }
        Ok(Self {
            vaults: map,
            queries: Default::default(),
        })
    }

    /// Loads every note into memory on background threads, so the first search
    /// does not pay for reading the whole vault.
    pub fn warm_in_background(&self) {
        for fs in self.vaults.values() {
            let live = fs.live.clone();
            std::thread::spawn(move || live.warm());
        }
    }

    /// Loads every note into memory, waiting until done.
    pub fn warm(&self) {
        for fs in self.vaults.values() {
            fs.live.warm();
        }
    }

    /// Rolls back transactions that a crash left half-done (ours or
    /// obsidian-mcp's) and prunes old journal entries. Call once at startup.
    /// Returns `(vault id, rolled-back transaction ids or error)`.
    pub fn recover_incomplete(&self) -> Vec<(String, Result<Vec<String>, String>)> {
        self.vaults
            .values()
            .map(|v| {
                let r = txn::recover_incomplete(&v.root).map_err(|e| e.message);
                if matches!(&r, Ok(ids) if !ids.is_empty()) {
                    v.live.rescan();
                }
                txn::prune_journal(&v.root);
                (v.id.clone(), r)
            })
            .collect()
    }

    /// [`Server::recover_incomplete`] on a thread per vault, reporting on
    /// stderr. Writes to a vault wait until its recovery is done.
    pub fn recover_in_background(&self) {
        for v in self.vaults.values() {
            let id = v.id.clone();
            let live = v.live.clone();
            txn::recover_in_background(v.root.clone(), move |result| match result {
                Ok(ids) if ids.is_empty() => {}
                Ok(ids) => {
                    live.rescan();
                    eprintln!(
                        "rustnotes mcp: vault '{id}': rolled back {} interrupted transaction(s): {}",
                        ids.len(),
                        ids.join(", ")
                    );
                }
                Err(e) => eprintln!(
                    "rustnotes mcp: vault '{id}': recovery failed: {}",
                    e.message
                ),
            });
        }
    }

    /// Journal entries of one vault, newest first (`recovery list`).
    pub fn recovery_list(&self, vault: &str) -> Option<Vec<serde_json::Value>> {
        self.vaults.get(vault).map(|v| txn::list(&v.root))
    }

    /// Undoes a committed transaction (`recovery restore`). Returns the id of
    /// the transaction that did the undo.
    pub fn recovery_restore(&self, vault: &str, id: &str) -> Result<String, String> {
        let v = self.vaults.get(vault).ok_or("unknown vault")?;
        let r = txn::restore(&v.root, id).map_err(|e| format!("{}: {}", e.code, e.message));
        v.live.rescan();
        r
    }

    /// How each vault is kept current: `(id, watching, rescan interval)`.
    pub fn watch_status(&self) -> Vec<(String, bool, Option<std::time::Duration>)> {
        self.vaults
            .values()
            .map(|v| (v.id.clone(), v.live.is_watching(), v.live.rescan_interval()))
            .collect()
    }

    /// The live view of vault `id` (shared with an embedding app, so the
    /// folder is watched once).
    pub fn live(&self, id: &str) -> Option<std::sync::Arc<live::LiveVault>> {
        self.vaults.get(id).map(|v| v.live.clone())
    }

    /// The canonical root of vault `id`.
    pub fn root(&self, id: &str) -> Option<&std::path::Path> {
        self.vaults.get(id).map(|v| v.root.as_path())
    }

    /// Runs one tool and returns the MCP `tools/call` result.
    pub fn call_tool(&self, name: &str, arguments: &Value) -> Value {
        txn::trace_begin();
        let result = self.call_tool_untraced(name, arguments);
        txn::trace_end(name);
        result
    }

    fn call_tool_untraced(&self, name: &str, arguments: &Value) -> Value {
        let ctx = tools::Ctx {
            vaults: &self.vaults,
        };
        if extra::is_extra(name) {
            return Self::tool_result(name, extra::call(&ctx, &self.queries, name, arguments));
        }
        if !tool_definitions().iter().any(|t| t["name"] == name) {
            return json!({
                "content": [{ "type": "text", "text": format!("Tool {name} not found") }],
                "isError": true
            });
        }
        Self::tool_result(name, tools::call(&ctx, name, arguments))
    }

    /// `obsidian_move_note` as the desktop app uses it: the moved note's own
    /// relative links are rebased too, in the same transaction. Arguments and
    /// result are the tool's.
    pub fn move_note_for_app(&self, arguments: &Value) -> Value {
        let ctx = tools::Ctx {
            vaults: &self.vaults,
        };
        let name = "obsidian_move_note";
        let result = args::Args::new(
            name,
            arguments,
            &["vault", "source", "destination", "update_links", "if_match"],
        )
        .and_then(|a| tools::move_note(&ctx, true, &a));
        Self::tool_result(name, result)
    }

    /// Renames or moves a folder with everything in it (`vault`, `source`,
    /// `destination`), fixing links to and from the moved notes. Journaled like
    /// a tool call. Not an MCP tool: obsidian-mcp has no folder moves.
    pub fn move_folder_for_app(&self, arguments: &Value) -> Value {
        let ctx = tools::Ctx {
            vaults: &self.vaults,
        };
        let name = "obsidian_move_note";
        let result = args::Args::new(name, arguments, &["vault", "source", "destination"])
            .and_then(|a| folders::move_folder(&ctx, &a));
        Self::tool_result(name, result)
    }

    /// Renames or moves one file of any kind (`vault`, `source`,
    /// `destination`), fixing links and embeds that point at it. App-only.
    pub fn move_file_for_app(&self, arguments: &Value) -> Value {
        let ctx = tools::Ctx {
            vaults: &self.vaults,
        };
        let name = "obsidian_move_note";
        let result = args::Args::new(name, arguments, &["vault", "source", "destination"])
            .and_then(|a| folders::move_file(&ctx, &a));
        Self::tool_result(name, result)
    }

    /// Deletes one non-note file (`vault`, `path`); undoable with
    /// `rustnotes recovery restore`. App-only.
    pub fn delete_file_for_app(&self, arguments: &Value) -> Value {
        let ctx = tools::Ctx {
            vaults: &self.vaults,
        };
        let name = "obsidian_delete_note";
        let result = args::Args::new(name, arguments, &["vault", "path"])
            .and_then(|a| folders::delete_file(&ctx, &a));
        Self::tool_result(name, result)
    }

    /// Moves a folder and everything in it to the trash (`vault`, `path`,
    /// `reason`). Journaled, so `rustnotes recovery restore` undoes it.
    pub fn delete_folder_for_app(&self, arguments: &Value) -> Value {
        let ctx = tools::Ctx {
            vaults: &self.vaults,
        };
        let name = "obsidian_delete_note";
        let result = args::Args::new(name, arguments, &["vault", "path", "reason"])
            .and_then(|a| folders::delete_folder(&ctx, &a));
        Self::tool_result(name, result)
    }

    fn tool_result(name: &str, result: Result<Value, CallError>) -> Value {
        let title = tool_title(name);
        match result {
            Ok(data) => {
                let pretty = serde_json::to_string_pretty(&data).unwrap_or_default();
                let mut text = format!("{title} succeeded.\n{pretty}");
                let units: Vec<u16> = text.encode_utf16().collect();
                let max = tools::MAX_RESPONSE_CHARACTERS as usize;
                if units.len() > max {
                    text = format!("{}…", String::from_utf16_lossy(&units[..max - 1]));
                }
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": { "ok": true, "data": data }
                })
            }
            Err(CallError::Tool(f)) => json!({
                "isError": true,
                "content": [{ "type": "text", "text": format!("{}: {}", f.code, f.message) }],
                "structuredContent": { "ok": false, "error": f.to_json() }
            }),
            Err(CallError::Invalid(text)) => json!({
                "content": [{ "type": "text", "text": text }],
                "isError": true
            }),
        }
    }

    /// `call_tool`, with a panic turned into an error result: a bug in one
    /// tool must not take down the stdio loop or an HTTP worker (with every
    /// worker gone, the server would accept connections and never answer).
    /// A write interrupted this way is left like one interrupted by a crash,
    /// and `recover_incomplete` rolls it back at the next start.
    pub(crate) fn call_tool_catching(&self, name: &str, args: &Value) -> Value {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.call_tool(name, args)))
        {
            Ok(v) => v,
            Err(panic) => {
                let why = panic
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| panic.downcast_ref::<&str>().copied())
                    .unwrap_or("unknown panic");
                json!({
                    "content": [{
                        "type": "text",
                        "text": format!("{name} failed with an internal error: {why}. Please report it at https://github.com/lajennylove/RustNotes/issues")
                    }],
                    "isError": true
                })
            }
        }
    }
}
