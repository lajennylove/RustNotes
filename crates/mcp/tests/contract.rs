//! Replays what obsidian-mcp@2.0.1 did (tests/golden/obsidian-mcp-2.0.1.json,
//! recorded against a copy of tests/fixtures/vaults/basic) and requires our
//! server to give the same results, in the same order, on the same vault.

use mcp::Handler;
use serde_json::Value;
use std::path::{Path, PathBuf};

fn golden() -> Value {
    serde_json::from_str(include_str!("golden/obsidian-mcp-2.0.1.json")).unwrap()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &dest);
        } else {
            std::fs::copy(entry.path(), dest).unwrap();
        }
    }
}

fn redact_uuids(v: &Value) -> Value {
    let s = v.to_string();
    let mut out = String::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    let is_uuid = |w: &[u8]| {
        w.len() == 36
            && w.iter().enumerate().all(|(j, c)| match j {
                8 | 13 | 18 | 23 => *c == b'-',
                _ => c.is_ascii_hexdigit() && !c.is_ascii_uppercase(),
            })
    };
    while i < b.len() {
        if i + 36 <= b.len() && is_uuid(&b[i..i + 36]) {
            out.push_str("<uuid>");
            i += 36;
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    serde_json::from_str(&out).unwrap()
}

fn snapshot(root: &Path, dir: &Path, out: &mut serde_json::Map<String, Value>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".obsidian-mcp" {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            snapshot(root, &path, out);
        } else {
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.insert(rel, Value::String(std::fs::read_to_string(&path).unwrap()));
        }
    }
}

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/vaults/basic")
}

#[test]
fn tools_list_is_identical() {
    assert_eq!(
        &Value::Array(mcp::tool_definitions().clone()),
        &golden()["tools"]
    );
}

#[test]
fn replays_obsidian_mcp_session() {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    copy_dir(&fixture(), &vault);
    let server = mcp::Server::new(vec![("fixture".into(), vault.clone())]).unwrap();

    let g = golden();
    let mut failures = Vec::new();
    for step in g["steps"].as_array().unwrap() {
        let label = step["label"].as_str().unwrap();
        let ours =
            redact_uuids(&server.call_tool(step["tool"].as_str().unwrap(), &step["arguments"]));
        if ours != step["result"] {
            failures.push(format!(
                "step '{label}':\n  expected {}\n  actual   {}",
                step["result"], ours
            ));
        }
    }

    // Final vault contents. One deliberate difference: obsidian-mcp re-serialises
    // frontmatter when it changes tags; we keep untouched keys byte-for-byte.
    let mut expected = g["final_vault"].as_object().unwrap().clone();
    let home = expected["Home.md"]
        .as_str()
        .unwrap()
        .replace("aliases: [ Start ]", "aliases: [Start]");
    expected.insert("Home.md".into(), Value::String(home));
    let mut actual = serde_json::Map::new();
    snapshot(&vault, &vault, &mut actual);
    for (path, want) in &expected {
        if actual.get(path) != Some(want) {
            failures.push(format!(
                "file {path}:\n  expected {want}\n  actual   {:?}",
                actual.get(path)
            ));
        }
    }
    for path in actual.keys().filter(|p| !expected.contains_key(*p)) {
        failures.push(format!("unexpected file {path}"));
    }

    // Trash uses obsidian-mcp's layout.
    let trash = vault.join(".obsidian-mcp/trash");
    let names: Vec<String> = std::fs::read_dir(&trash)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");

    assert!(
        failures.is_empty(),
        "{} mismatches:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn json_rpc_handshake_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    copy_dir(&fixture(), dir.path());
    let server = mcp::Server::new(vec![("notes".into(), dir.path().to_path_buf())]).unwrap();

    let init: Value = serde_json::from_str(
        &server
            .handle_message(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "rustnotes");

    assert!(
        server
            .handle_message(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none()
    );

    let list: Value = serde_json::from_str(
        &server
            .handle_message(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#)
            .unwrap(),
    )
    .unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    // obsidian-mcp's 12 first, unchanged, then RustNotes' own.
    assert_eq!(&tools[..12], &mcp::tool_definitions()[..]);
    assert!(
        tools[12..]
            .iter()
            .all(|t| t["name"].as_str().unwrap().starts_with("rustnotes_"))
    );
    assert_eq!(tools.len(), 15);

    let bad: Value = serde_json::from_str(
        &server
            .handle_message(r#"{"jsonrpc":"2.0","id":3,"method":"nope"}"#)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(bad["error"]["code"], -32601);

    let unknown_key = server.call_tool("obsidian_list_vaults", &serde_json::json!({"x": 1}));
    assert_eq!(unknown_key["isError"], true);
}

#[test]
fn rejects_bad_configuration() {
    let dir = tempfile::tempdir().unwrap();
    assert!(mcp::Server::new(vec![]).is_err());
    assert!(mcp::Server::new(vec![("Bad".into(), dir.path().to_path_buf())]).is_err());
    assert!(
        mcp::Server::new(vec![("ok".into(), dir.path().to_path_buf())])
            .unwrap_err()
            .contains(".obsidian")
    );
    std::fs::create_dir_all(dir.path().join(".obsidian")).unwrap();
    std::fs::create_dir_all(dir.path().join("sub/.obsidian")).unwrap();
    let overlap = mcp::Server::new(vec![
        ("a".into(), dir.path().to_path_buf()),
        ("b".into(), dir.path().join("sub")),
    ]);
    assert!(overlap.unwrap_err().contains("overlap"));
}

/// Edits made by other programs must show up in search without a restart.
#[test]
fn search_sees_outside_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("vault");
    copy_dir(&fixture(), &root);
    let server = mcp::Server::new(vec![("v".into(), root.clone())]).unwrap();
    let search = |q: &str| {
        let out = server.call_tool(
            "obsidian_search_vault",
            &serde_json::json!({"vault": "v", "query": q}),
        );
        out["structuredContent"]["data"]["count"].as_u64().unwrap()
    };
    // Warm the cache, then change files behind the server's back.
    assert_eq!(search("purple elephant"), 0);
    std::fs::write(root.join("Ideas.md"), "# Ideas\npurple elephant\n").unwrap();
    std::fs::create_dir_all(root.join("Inbox")).unwrap();
    std::fs::write(root.join("Inbox/New.md"), "a purple elephant too").unwrap();
    let start = std::time::Instant::now();
    while search("purple elephant") != 2 {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "outside changes not picked up"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    std::fs::remove_file(root.join("Inbox/New.md")).unwrap();
    while search("purple elephant") != 1 {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "delete not picked up"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}
