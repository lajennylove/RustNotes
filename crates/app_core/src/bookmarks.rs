//! Obsidian's Bookmarks (`.obsidian/bookmarks.json`). Edits change the
//! JSON document in place, so unknown keys and item kinds (graph views,
//! future types) survive; the file is written the way Obsidian writes it
//! (`JSON.stringify(data, null, 2)`).
//!
//! The file holds `{"items": [...]}`; each item has a `type` (`file`,
//! `folder`, `search`, `url`, `group`, `graph`, ...), a `ctime` in
//! milliseconds and an optional `title`; files have `path` and an optional
//! `subpath` (`#Heading`, `#^block`), folders `path`, searches `query`,
//! URLs `url`, groups their own `items`.

use serde_json::{Map, Value, json};

/// The file name inside `.obsidian/`.
pub const FILE: &str = "bookmarks.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    File {
        path: String,
        subpath: Option<String>,
    },
    Folder {
        path: String,
    },
    Search {
        query: String,
    },
    Url {
        url: String,
    },
    Group {
        items: Vec<Bookmark>,
    },
    /// A type RustNotes does not handle (such as a saved graph view).
    Other {
        kind: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bookmark {
    pub kind: Kind,
    pub title: Option<String>,
}

impl Bookmark {
    /// The text Obsidian shows: the title, else the file's name (with its
    /// subpath), the folder's name, the query or the URL.
    pub fn label(&self) -> String {
        if let Some(t) = &self.title {
            return t.clone();
        }
        let name = |p: &str| {
            let base = p.rsplit('/').next().unwrap_or(p);
            base.strip_suffix(".md").unwrap_or(base).to_string()
        };
        match &self.kind {
            Kind::File { path, subpath } => {
                let sub = subpath.as_deref().unwrap_or("");
                let sub = sub.strip_prefix('#').unwrap_or(sub);
                if sub.is_empty() {
                    name(path)
                } else {
                    format!("{} › {}", name(path), sub.trim_start_matches('^'))
                }
            }
            Kind::Folder { path } => name(path),
            Kind::Search { query } => query.clone(),
            Kind::Url { url } => url.clone(),
            Kind::Group { .. } => "Untitled group".into(),
            Kind::Other { kind } => kind.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bookmarks {
    doc: Value,
}

impl Default for Bookmarks {
    fn default() -> Self {
        Self {
            doc: json!({ "items": [] }),
        }
    }
}

impl Bookmarks {
    /// Parses the file. An invalid file is an error, so it is never
    /// overwritten.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.trim().is_empty() {
            return Ok(Self::default());
        }
        let doc: Value =
            serde_json::from_str(text).map_err(|e| format!("bookmarks.json is not valid: {e}"))?;
        if !doc.is_object() || !(doc["items"].is_array() || doc.get("items").is_none()) {
            return Err("bookmarks.json has no items list".into());
        }
        Ok(Self { doc })
    }

    /// The file's text, as Obsidian writes it.
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(&self.doc).unwrap_or_default()
    }

    pub fn items(&self) -> Vec<Bookmark> {
        read_items(&self.doc["items"])
    }

    /// Is `path` bookmarked as a whole file (in any group)?
    pub fn has_file(&self, path: &str) -> bool {
        fn walk(items: &Value, path: &str) -> bool {
            items.as_array().is_some_and(|list| {
                list.iter().any(|i| {
                    (is_whole_file(i, path)) || (i["type"] == "group" && walk(&i["items"], path))
                })
            })
        }
        walk(&self.doc["items"], path)
    }

    /// Adds a file bookmark at the end of the top-level list.
    pub fn add_file(&mut self, path: &str, subpath: Option<&str>, ctime: i64) {
        let mut item = Map::new();
        item.insert("type".into(), "file".into());
        item.insert("ctime".into(), ctime.into());
        item.insert("path".into(), path.into());
        if let Some(sub) = subpath.filter(|s| !s.is_empty()) {
            item.insert("subpath".into(), sub.into());
        }
        self.push(Value::Object(item));
    }

    pub fn add_search(&mut self, query: &str, ctime: i64) {
        self.push(json!({ "type": "search", "ctime": ctime, "query": query }));
    }

    fn push(&mut self, item: Value) {
        let doc = self.doc.as_object_mut().expect("checked in parse");
        let items = doc.entry("items").or_insert_with(|| json!([]));
        if let Some(list) = items.as_array_mut() {
            list.push(item);
        }
    }

    /// Removes the whole-file bookmarks of `path` (in any group). True if
    /// any was removed.
    pub fn remove_file(&mut self, path: &str) -> bool {
        fn walk(items: &mut Value, path: &str) -> bool {
            let Some(list) = items.as_array_mut() else {
                return false;
            };
            let before = list.len();
            list.retain(|i| !is_whole_file(i, path));
            let mut removed = list.len() != before;
            for i in list.iter_mut().filter(|i| i["type"] == "group") {
                removed |= walk(&mut i["items"], path);
            }
            removed
        }
        walk(&mut self.doc["items"], path)
    }

    /// Follows a moved file or folder: bookmarks of `from`, or of anything
    /// under it when it is a folder, now point at `to`. True if any changed.
    pub fn rename(&mut self, from: &str, to: &str) -> bool {
        fn walk(items: &mut Value, from: &str, to: &str) -> bool {
            let Some(list) = items.as_array_mut() else {
                return false;
            };
            let prefix = format!("{from}/");
            let mut changed = false;
            for i in list.iter_mut() {
                if i["type"] == "group" {
                    changed |= walk(&mut i["items"], from, to);
                    continue;
                }
                if !(i["type"] == "file" || i["type"] == "folder") {
                    continue;
                }
                let Some(path) = i["path"].as_str() else {
                    continue;
                };
                let new = if path == from {
                    to.to_string()
                } else if let Some(rest) = path.strip_prefix(&prefix) {
                    format!("{to}/{rest}")
                } else {
                    continue;
                };
                i["path"] = new.into();
                changed = true;
            }
            changed
        }
        walk(&mut self.doc["items"], from, to)
    }
}

fn is_whole_file(item: &Value, path: &str) -> bool {
    item["type"] == "file"
        && item["path"] == path
        && item["subpath"].as_str().is_none_or(str::is_empty)
}

fn read_items(items: &Value) -> Vec<Bookmark> {
    let text = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
    items
        .as_array()
        .map(|list| {
            list.iter()
                .map(|i| {
                    let kind = match i["type"].as_str().unwrap_or_default() {
                        "file" => Kind::File {
                            path: text(i, "path"),
                            subpath: i["subpath"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map(str::to_string),
                        },
                        "folder" => Kind::Folder {
                            path: text(i, "path"),
                        },
                        "search" => Kind::Search {
                            query: text(i, "query"),
                        },
                        "url" => Kind::Url {
                            url: text(i, "url"),
                        },
                        "group" => Kind::Group {
                            items: read_items(&i["items"]),
                        },
                        other => Kind::Other {
                            kind: other.to_string(),
                        },
                    };
                    Bookmark {
                        kind,
                        title: i["title"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_string),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r##"{
  "items": [
    {
      "type": "file",
      "ctime": 1700000000000,
      "path": "Projects/Alpha.md"
    },
    {
      "type": "group",
      "ctime": 1700000000001,
      "items": [
        {
          "type": "file",
          "ctime": 1700000000002,
          "path": "Projects/Alpha.md",
          "subpath": "#Plan"
        },
        {
          "type": "folder",
          "ctime": 1700000000003,
          "path": "Projects"
        }
      ],
      "title": "Work"
    },
    {
      "type": "graph",
      "ctime": 1700000000004,
      "title": "Graph",
      "options": {
        "search": "",
        "showTags": false
      }
    },
    {
      "type": "search",
      "ctime": 1700000000005,
      "query": "tag:#todo"
    }
  ],
  "rustnotesUnknown": true
}"##;

    #[test]
    fn reads_items_and_writes_them_back_unchanged() {
        let b = Bookmarks::parse(SAMPLE).unwrap();
        assert_eq!(b.to_json(), SAMPLE);
        let items = b.items();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].label(), "Alpha");
        let Kind::Group { items: inner } = &items[1].kind else {
            panic!("group expected");
        };
        assert_eq!(items[1].label(), "Work");
        assert_eq!(inner[0].label(), "Alpha › Plan");
        assert_eq!(inner[1].label(), "Projects");
        assert_eq!(items[2].label(), "Graph");
        assert_eq!(items[3].label(), "tag:#todo");
        assert!(Bookmarks::parse("{nope").is_err());
        assert_eq!(Bookmarks::parse("").unwrap().items(), vec![]);
    }

    #[test]
    fn add_remove_and_rename() {
        let mut b = Bookmarks::parse(SAMPLE).unwrap();
        assert!(b.has_file("Projects/Alpha.md"));
        assert!(!b.has_file("Home.md"));
        b.add_file("Home.md", None, 42);
        assert!(b.has_file("Home.md"));
        assert!(b.to_json().contains(
            "    {\n      \"type\": \"file\",\n      \"ctime\": 42,\n      \"path\": \"Home.md\"\n    }"
        ));

        // Renaming the folder moves the file bookmarks and the folder one.
        assert!(b.rename("Projects", "Work/Projects"));
        assert!(b.has_file("Work/Projects/Alpha.md"));
        let text = b.to_json();
        assert!(text.contains("\"path\": \"Work/Projects\""));
        assert!(!b.rename("Nothing", "Else"));

        // Removing keeps the heading bookmark.
        assert!(b.remove_file("Work/Projects/Alpha.md"));
        assert!(!b.has_file("Work/Projects/Alpha.md"));
        assert!(b.to_json().contains("\"subpath\": \"#Plan\""));
        assert!(b.to_json().contains("\"rustnotesUnknown\": true"));
    }
}
