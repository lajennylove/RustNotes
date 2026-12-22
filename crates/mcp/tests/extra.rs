//! RustNotes' own `rustnotes_*` tools on a copy of the fixture vault.

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let target = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &target);
        } else {
            std::fs::copy(e.path(), &target).unwrap();
        }
    }
}

fn server() -> (tempfile::TempDir, mcp::Server) {
    let dir = tempfile::tempdir().unwrap();
    let vault = dir.path().join("vault");
    copy_dir(
        &PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/vaults/basic"),
        &vault,
    );
    std::fs::write(
        vault.join("Books.base"),
        "filters: 'file.hasTag(\"index\")'\nviews:\n  - type: table\n    name: Indexed\n",
    )
    .unwrap();
    let server = mcp::Server::new(vec![("v".into(), vault)]).unwrap();
    (dir, server)
}

fn data(r: &Value) -> &Value {
    assert_eq!(r["structuredContent"]["ok"], true, "{r}");
    &r["structuredContent"]["data"]
}

#[test]
fn dataview_queries() {
    let (_dir, s) = server();
    let r = s.call_tool(
        "rustnotes_query_dataview",
        &json!({"vault": "v", "query": "LIST FROM \"Projects\""}),
    );
    assert_eq!(data(&r)["markdown"], "- [[Projects/Project Alpha.md]]\n");
    let r = s.call_tool(
        "rustnotes_query_dataview",
        &json!({"vault": "v", "query": "TABLE file.aliases AS Aliases FROM #index"}),
    );
    assert!(
        data(&r)["markdown"]
            .as_str()
            .unwrap()
            .contains("| [[Home.md]] | Start |"),
        "{r}"
    );
    let r = s.call_tool(
        "rustnotes_query_dataview",
        &json!({"vault": "v", "query": "length(this.file.outlinks)", "expression": true, "note": "Home.md"}),
    );
    assert_eq!(data(&r)["markdown"], "3");
    let r = s.call_tool(
        "rustnotes_query_dataview",
        &json!({"vault": "v", "query": "LIST WHERE"}),
    );
    assert_eq!(r["isError"], true);
    assert!(
        r["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("QUERY_FAILED")
    );
}

#[test]
fn bases_and_backlinks() {
    let (_dir, s) = server();
    let r = s.call_tool(
        "rustnotes_query_base",
        &json!({"vault": "v", "path": "Books.base"}),
    );
    let d = data(&r);
    assert_eq!(d["matched"], 1);
    assert!(d["markdown"].as_str().unwrap().contains("[[Home.md"), "{d}");
    let r = s.call_tool(
        "rustnotes_query_base",
        &json!({"vault": "v", "path": "Books.base", "view": "Nope"}),
    );
    assert!(
        r["content"][0]["text"]
            .as_str()
            .unwrap()
            .starts_with("VIEW_NOT_FOUND")
    );

    let r = s.call_tool(
        "rustnotes_backlinks",
        &json!({"vault": "v", "path": "Home.md", "include_unlinked": true}),
    );
    let d = data(&r);
    assert_eq!(d["linked_count"], 1);
    assert_eq!(d["linked"][0]["source"], "Ideas.md");
    assert_eq!(d["linked"][0]["mentions"][0]["line"], 5);
    assert!(d["unlinked"].is_array());
}

/// File names with accents and dashes around a date (`file.day` scans the
/// name): a panic here once killed the HTTP server's workers one by one.
#[test]
fn dataview_on_accented_names() {
    let (dir, _) = server();
    let vault = dir.path().join("vault");
    for name in [
        "Reunión — 2021-04-16.md",
        "Café — notas.md",
        "Diário 2021-04-17 — São Paulo.md",
    ] {
        std::fs::write(vault.join(name), "x\n").unwrap();
    }
    let s = mcp::Server::new(vec![("v".into(), vault)]).unwrap();
    let r = s.call_tool(
        "rustnotes_query_dataview",
        &json!({"vault": "v", "query": "LIST WHERE file.day SORT file.day"}),
    );
    let md = data(&r)["markdown"].as_str().unwrap();
    assert!(md.contains("Reunión — 2021-04-16"), "{md}");
    assert!(md.contains("Diário 2021-04-17 — São Paulo"), "{md}");
    assert!(!md.contains("Café"), "{md}");
}
