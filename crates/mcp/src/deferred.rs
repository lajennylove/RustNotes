//! A server that answers before its vaults are open.
//!
//! Opening a vault touches its folder (resolve the path, find `.obsidian`,
//! start watching), which on a network share that is asleep, or on iCloud,
//! can take tens of seconds. MCP clients give up on a server that has not
//! answered `initialize` within a few seconds (Claude Code: 30 s), so
//! [`Deferred`] answers `initialize`, `ping` and `tools/list` at once and
//! opens the vaults on a thread. Tool calls wait for it. If opening fails
//! (the share is unreachable), the call reports why and the next call tries
//! again, so the server never has to be restarted.

use crate::{Handler, Server, check_config, respond};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

type OnOpen = Box<dyn Fn(&Server) + Send + Sync>;

pub struct Deferred {
    vaults: Vec<(String, PathBuf)>,
    options: live::Options,
    server: OnceLock<Server>,
    /// Held while a thread opens the vaults, so only one does.
    opening: Mutex<()>,
    on_open: OnOpen,
}

impl Deferred {
    /// Checks the configuration (ids, absolute paths) at once, without
    /// touching the disk, and starts opening the vaults on a thread.
    /// `on_open` runs once, when they are open.
    pub fn start(
        vaults: Vec<(String, PathBuf)>,
        options: live::Options,
        on_open: impl Fn(&Server) + Send + Sync + 'static,
    ) -> Result<Arc<Self>, String> {
        check_config(&vaults)?;
        let me = Arc::new(Self {
            vaults,
            options,
            server: OnceLock::new(),
            opening: Mutex::new(()),
            on_open: Box::new(on_open),
        });
        let bg = me.clone();
        std::thread::Builder::new()
            .name("mcp-open".into())
            .spawn(move || {
                if let Err(e) = bg.server() {
                    eprintln!("rustnotes mcp: {e} (tried again on the next tool call)");
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(me)
    }

    /// The open server, opening the vaults first if no one has yet (or the
    /// last try failed). Waits while another thread is opening them.
    pub fn server(&self) -> Result<&Server, String> {
        if let Some(s) = self.server.get() {
            return Ok(s);
        }
        let _guard = self.opening.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(s) = self.server.get() {
            return Ok(s);
        }
        let server = Server::with_options(self.vaults.clone(), self.options.clone())?;
        let server = self.server.get_or_init(|| server);
        (self.on_open)(server);
        Ok(server)
    }

    /// Whether the vaults are open.
    pub fn is_open(&self) -> bool {
        self.server.get().is_some()
    }
}

impl Handler for Deferred {
    fn handle_value(&self, msg: &Value) -> Option<Value> {
        respond(msg, |name, args| match self.server() {
            Ok(server) => server.call_tool_catching(name, args),
            Err(e) => json!({
                "content": [{
                    "type": "text",
                    "text": format!("{name} could not run: {e}. The vault is opened again on the next call.")
                }],
                "isError": true
            }),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn call(d: &Deferred, id: u32, method: &str, params: Value) -> Value {
        d.handle_value(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .unwrap()
    }

    #[test]
    fn bad_configuration_is_refused_at_once() {
        assert!(Deferred::start(vec![], live::Options::default(), |_| {}).is_err());
        let relative = vec![("v".into(), PathBuf::from("relative/path"))];
        assert!(Deferred::start(relative, live::Options::default(), |_| {}).is_err());
    }

    #[test]
    fn answers_without_a_vault_and_retries_tool_calls() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("v");
        let opened = Arc::new(AtomicUsize::new(0));
        let count = opened.clone();
        let d = Deferred::start(
            vec![("v".into(), root.clone())],
            live::Options::default(),
            move |_| {
                count.fetch_add(1, Ordering::SeqCst);
            },
        )
        .unwrap();
        // The folder does not exist yet: the protocol still works.
        let init = call(
            &d,
            1,
            "initialize",
            json!({ "protocolVersion": "2025-06-18" }),
        );
        assert_eq!(init["result"]["serverInfo"]["name"], "rustnotes");
        let tools = call(&d, 2, "tools/list", json!({}));
        assert!(tools["result"]["tools"].as_array().unwrap().len() >= 12);
        let failed = call(
            &d,
            3,
            "tools/call",
            json!({ "name": "obsidian_list_vaults", "arguments": {} }),
        );
        assert_eq!(failed["result"]["isError"], true);
        assert!(!d.is_open());

        // The share comes back: the next call opens it.
        std::fs::create_dir_all(root.join(".obsidian")).unwrap();
        std::fs::write(root.join("Note.md"), "hi").unwrap();
        let listed = call(
            &d,
            4,
            "tools/call",
            json!({ "name": "obsidian_list_vaults", "arguments": {} }),
        );
        assert_ne!(listed["result"]["isError"], true, "{listed}");
        assert!(d.is_open());
        call(
            &d,
            5,
            "tools/call",
            json!({ "name": "obsidian_list_vaults", "arguments": {} }),
        );
        assert_eq!(opened.load(Ordering::SeqCst), 1);
    }
}
