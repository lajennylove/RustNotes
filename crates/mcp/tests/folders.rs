//! Folder rename and delete as the desktop app uses them.

use mcp::Server;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

fn vault() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::create_dir_all(root.join(".obsidian")).unwrap();
    fs::create_dir_all(root.join("Projects/Sub")).unwrap();
    fs::create_dir_all(root.join("Projects/Empty")).unwrap();
    fs::write(
        root.join("Home.md"),
        "[[Alpha]] [[Projects/Sub/Beta|b]] ![[Projects/pic.png]]\r\n",
    )
    .unwrap();
    fs::write(
        root.join("Projects/Alpha.md"),
        "[up](../Home.md) [x](Sub/Beta.md)\n",
    )
    .unwrap();
    fs::write(root.join("Projects/Sub/Beta.md"), "[[Projects/Alpha]]\n").unwrap();
    fs::write(root.join("Projects/pic.png"), [0u8, 159, 146, 150]).unwrap();
    fs::write(root.join("Projects/.hidden"), "x").unwrap();
    (dir, root)
}

fn ok(result: &Value) -> &Value {
    let data = &result["structuredContent"];
    assert_eq!(data["ok"], json!(true), "{result}");
    &data["data"]
}

fn read(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap()
}

#[test]
fn renaming_a_folder_moves_everything_and_fixes_links() {
    let (_d, root) = vault();
    let server = Server::new(vec![("v".into(), root.clone())]).unwrap();
    let result = server.move_folder_for_app(&json!({
        "vault": "v", "source": "Projects", "destination": "Archive/Work"
    }));
    let data = ok(&result);
    assert_eq!(data["moved_files"], json!(4));
    assert_eq!(data["updated_backlinks"], json!(["Home.md"]));

    assert!(!root.join("Projects").exists());
    assert!(root.join("Archive/Work/Empty").is_dir());
    assert_eq!(
        fs::read(root.join("Archive/Work/pic.png")).unwrap(),
        [0u8, 159, 146, 150]
    );
    assert_eq!(read(&root, "Archive/Work/.hidden"), "x");
    // Bare names stay, paths follow, line endings are kept.
    assert_eq!(
        read(&root, "Home.md"),
        "[[Alpha]] [[Archive/Work/Sub/Beta|b]] ![[Archive/Work/pic.png]]\r\n"
    );
    // Relative links between moved notes still work; links out are rebased.
    assert_eq!(
        read(&root, "Archive/Work/Alpha.md"),
        "[up](../../Home.md) [x](Sub/Beta.md)\n"
    );
    assert_eq!(
        read(&root, "Archive/Work/Sub/Beta.md"),
        "[[Archive/Work/Alpha]]\n"
    );

    // Undo puts every byte back.
    let id = data["transaction_id"].as_str().unwrap();
    mcp::txn::restore(&root, id).unwrap();
    assert!(
        !root.join("Archive").exists()
            || fs::read_dir(root.join("Archive")).unwrap().next().is_none()
    );
    assert_eq!(
        read(&root, "Projects/Alpha.md"),
        "[up](../Home.md) [x](Sub/Beta.md)\n"
    );
    assert!(root.join("Projects/Empty").is_dir());
    assert_eq!(
        read(&root, "Home.md"),
        "[[Alpha]] [[Projects/Sub/Beta|b]] ![[Projects/pic.png]]\r\n"
    );
}

#[test]
fn folder_moves_refuse_bad_destinations() {
    let (_d, root) = vault();
    fs::create_dir(root.join("Taken")).unwrap();
    let server = Server::new(vec![("v".into(), root.clone())]).unwrap();
    for dest in ["Taken", "Projects/Sub/Inner", "projects", ".obsidian/x"] {
        let result = server.move_folder_for_app(&json!({
            "vault": "v", "source": "Projects", "destination": dest
        }));
        assert_eq!(result["isError"], json!(true), "{dest}: {result}");
    }
    assert_eq!(read(&root, "Projects/Sub/Beta.md"), "[[Projects/Alpha]]\n");
}

#[test]
fn deleting_a_folder_trashes_it_and_can_be_undone() {
    let (_d, root) = vault();
    let server = Server::new(vec![("v".into(), root.clone())]).unwrap();
    let result = server.delete_folder_for_app(&json!({ "vault": "v", "path": "Projects" }));
    let data = ok(&result);
    assert_eq!(data["deleted_files"], json!(4));
    assert!(!root.join("Projects").exists());
    let trashed = fs::read_dir(root.join(".obsidian-mcp/trash"))
        .unwrap()
        .count();
    assert_eq!(trashed, 4, "a .md and a .json for each of the 2 notes");

    let id = data["transaction_id"].as_str().unwrap();
    mcp::txn::restore(&root, id).unwrap();
    assert_eq!(read(&root, "Projects/Sub/Beta.md"), "[[Projects/Alpha]]\n");
    assert_eq!(
        fs::read(root.join("Projects/pic.png")).unwrap(),
        [0u8, 159, 146, 150]
    );
    assert!(root.join("Projects/Empty").is_dir());
}

#[test]
fn renaming_an_attachment_fixes_embeds_and_delete_can_be_undone() {
    let (_d, root) = vault();
    let server = Server::new(vec![("v".into(), root.clone())]).unwrap();
    let result = server.move_file_for_app(&json!({
        "vault": "v", "source": "Projects/pic.png", "destination": "Media/diagram.png"
    }));
    let data = ok(&result);
    assert_eq!(data["updated_backlinks"], json!(["Home.md"]));
    assert_eq!(
        read(&root, "Home.md"),
        "[[Alpha]] [[Projects/Sub/Beta|b]] ![[Media/diagram.png]]\r\n"
    );
    assert_eq!(
        fs::read(root.join("Media/diagram.png")).unwrap(),
        [0u8, 159, 146, 150]
    );
    assert!(!root.join("Projects/pic.png").exists());

    let result = server.delete_file_for_app(&json!({ "vault": "v", "path": "Media/diagram.png" }));
    let id = ok(&result)["transaction_id"].as_str().unwrap().to_string();
    assert!(!root.join("Media/diagram.png").exists());
    mcp::txn::restore(&root, &id).unwrap();
    assert_eq!(
        fs::read(root.join("Media/diagram.png")).unwrap(),
        [0u8, 159, 146, 150]
    );
}
