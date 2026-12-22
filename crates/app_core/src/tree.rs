//! File-explorer tree: folders first, then files, each sorted by name
//! ignoring case (Obsidian's default "File name (A to Z)").
//!
//! Built once per change of the file list; flattening the visible rows only
//! walks expanded folders, so toggling a folder in a 50k-note vault is cheap.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Node {
    name: String,
    path: String,
    is_dir: bool,
    children: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub depth: usize,
    /// Shown name: Markdown files without `.md`.
    pub name: String,
    /// Vault-relative path (`/` separators); folders have no trailing slash.
    pub path: String,
    pub is_dir: bool,
    pub expanded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileTree {
    /// `nodes[0]` is the vault root.
    nodes: Vec<Node>,
}

fn sort_key(n: &Node) -> (bool, String, &str) {
    (!n.is_dir, n.name.to_lowercase(), n.name.as_str())
}

impl FileTree {
    /// Builds the tree from file paths plus folders that hold no files yet.
    pub fn build<'a>(
        files: impl IntoIterator<Item = &'a str>,
        extra_dirs: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let mut nodes = vec![Node {
            name: String::new(),
            path: String::new(),
            is_dir: true,
            children: Vec::new(),
        }];
        let mut dirs: HashMap<String, usize> = HashMap::new();
        fn dir(nodes: &mut Vec<Node>, dirs: &mut HashMap<String, usize>, path: &str) -> usize {
            if path.is_empty() {
                return 0;
            }
            if let Some(&i) = dirs.get(path) {
                return i;
            }
            let (parent, name) = match path.rfind('/') {
                Some(i) => (&path[..i], &path[i + 1..]),
                None => ("", path),
            };
            let p = dir(nodes, dirs, parent);
            let i = nodes.len();
            nodes.push(Node {
                name: name.to_string(),
                path: path.to_string(),
                is_dir: true,
                children: Vec::new(),
            });
            nodes[p].children.push(i);
            dirs.insert(path.to_string(), i);
            i
        }
        for d in extra_dirs {
            let d = d.trim_matches('/');
            dir(&mut nodes, &mut dirs, d);
        }
        for f in files {
            let (parent, name) = match f.rfind('/') {
                Some(i) => (&f[..i], &f[i + 1..]),
                None => ("", f),
            };
            let p = dir(&mut nodes, &mut dirs, parent);
            let i = nodes.len();
            nodes.push(Node {
                name: name.to_string(),
                path: f.to_string(),
                is_dir: false,
                children: Vec::new(),
            });
            nodes[p].children.push(i);
        }
        for i in 0..nodes.len() {
            if nodes[i].children.len() > 1 {
                let mut children = std::mem::take(&mut nodes[i].children);
                children.sort_by(|&a, &b| sort_key(&nodes[a]).cmp(&sort_key(&nodes[b])));
                nodes[i].children = children;
            }
        }
        FileTree { nodes }
    }

    pub fn file_count(&self) -> usize {
        self.nodes.iter().filter(|n| !n.is_dir).count()
    }

    /// Rows currently shown, given the set of expanded folder paths.
    pub fn visible_rows(&self, expanded: &HashSet<String>) -> Vec<Row> {
        let mut out = Vec::new();
        let mut stack: Vec<(usize, usize)> = self.nodes[0]
            .children
            .iter()
            .rev()
            .map(|&c| (c, 0))
            .collect();
        while let Some((i, depth)) = stack.pop() {
            let n = &self.nodes[i];
            let open = n.is_dir && expanded.contains(&n.path);
            let name = if n.is_dir {
                n.name.clone()
            } else {
                display_name(&n.name).to_string()
            };
            out.push(Row {
                depth,
                name,
                path: n.path.clone(),
                is_dir: n.is_dir,
                expanded: open,
            });
            if open {
                stack.extend(n.children.iter().rev().map(|&c| (c, depth + 1)));
            }
        }
        out
    }
}

/// File name as Obsidian shows it: `.md` hidden, other extensions kept.
pub fn display_name(file_name: &str) -> &str {
    match file_name.len().checked_sub(3) {
        Some(i) if file_name.is_char_boundary(i) && file_name[i..].eq_ignore_ascii_case(".md") => {
            &file_name[..i]
        }
        _ => file_name,
    }
}

/// Every ancestor folder of `path`, outermost first (to reveal a file).
pub fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(move |(i, _)| &path[..i])
}

/// What a file-tree row shows its icon for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Folder,
    FolderOpen,
    Note,
    Canvas,
    Base,
    Drawing,
    Image,
    Pdf,
    Audio,
    Video,
    Code,
    Data,
    Archive,
    Other,
}

impl FileKind {
    /// A row's kind from its path (case-insensitive extension).
    pub fn of(path: &str, is_dir: bool, expanded: bool) -> FileKind {
        if is_dir {
            return if expanded {
                FileKind::FolderOpen
            } else {
                FileKind::Folder
            };
        }
        let lower = path.to_ascii_lowercase();
        if lower.ends_with(".excalidraw.md") || lower.ends_with(".excalidraw") {
            return FileKind::Drawing;
        }
        let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
        match ext {
            "md" => FileKind::Note,
            "canvas" => FileKind::Canvas,
            "base" => FileKind::Base,
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "avif" | "ico" | "tif"
            | "tiff" | "heic" => FileKind::Image,
            "pdf" => FileKind::Pdf,
            "mp3" | "wav" | "flac" | "ogg" | "m4a" | "3gp" | "aac" | "opus" => FileKind::Audio,
            "mp4" | "webm" | "ogv" | "mov" | "mkv" | "avi" => FileKind::Video,
            "rs" | "js" | "mjs" | "ts" | "tsx" | "jsx" | "py" | "sh" | "ps1" | "css" | "html"
            | "htm" | "c" | "h" | "cpp" | "hpp" | "cs" | "go" | "java" | "kt" | "rb" | "lua"
            | "php" | "swift" | "sql" | "wat" => FileKind::Code,
            "json" | "yaml" | "yml" | "toml" | "csv" | "tsv" | "xml" | "ini" => FileKind::Data,
            "zip" | "7z" | "tar" | "gz" | "tgz" | "rar" | "bz2" | "xz" => FileKind::Archive,
            _ => FileKind::Other,
        }
    }

    /// A short lower-case name, used for icon file names.
    pub fn name(self) -> &'static str {
        match self {
            FileKind::Folder => "folder",
            FileKind::FolderOpen => "folder-open",
            FileKind::Note => "note",
            FileKind::Canvas => "canvas",
            FileKind::Base => "base",
            FileKind::Drawing => "drawing",
            FileKind::Image => "image",
            FileKind::Pdf => "pdf",
            FileKind::Audio => "audio",
            FileKind::Video => "video",
            FileKind::Code => "code",
            FileKind::Data => "data",
            FileKind::Archive => "archive",
            FileKind::Other => "other",
        }
    }

    pub const ALL: [FileKind; 14] = [
        FileKind::Folder,
        FileKind::FolderOpen,
        FileKind::Note,
        FileKind::Canvas,
        FileKind::Base,
        FileKind::Drawing,
        FileKind::Image,
        FileKind::Pdf,
        FileKind::Audio,
        FileKind::Video,
        FileKind::Code,
        FileKind::Data,
        FileKind::Archive,
        FileKind::Other,
    ];
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_kinds() {
        use super::FileKind as K;
        assert_eq!(K::of("a/B.MD", false, false), K::Note);
        assert_eq!(K::of("a/x.excalidraw.md", false, false), K::Drawing);
        assert_eq!(K::of("Board.canvas", false, false), K::Canvas);
        assert_eq!(K::of("Tasks.base", false, false), K::Base);
        assert_eq!(K::of("img/Sunset.PNG", false, false), K::Image);
        assert_eq!(K::of("x.pdf", false, false), K::Pdf);
        assert_eq!(K::of("x.flac", false, false), K::Audio);
        assert_eq!(K::of("x.mp4", false, false), K::Video);
        assert_eq!(K::of("x.rs", false, false), K::Code);
        assert_eq!(K::of("x.json", false, false), K::Data);
        assert_eq!(K::of("x.zip", false, false), K::Archive);
        assert_eq!(K::of("README", false, false), K::Other);
        assert_eq!(K::of("folder.md", true, false), K::Folder);
        assert_eq!(K::of("folder", true, true), K::FolderOpen);
    }

    use super::*;

    fn names(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| {
                format!(
                    "{}{}{}",
                    "  ".repeat(r.depth),
                    r.name,
                    if r.is_dir { "/" } else { "" }
                )
            })
            .collect()
    }

    #[test]
    fn folders_first_case_insensitive_and_collapsed() {
        let tree = FileTree::build(
            [
                "b.md",
                "A.md",
                "z/x.md",
                "Daily/2024.md",
                "img.png",
                "z/y/deep.md",
            ],
            ["Empty"],
        );
        assert_eq!(tree.file_count(), 6);
        let rows = tree.visible_rows(&HashSet::new());
        assert_eq!(
            names(&rows),
            ["Daily/", "Empty/", "z/", "A", "b", "img.png"]
        );
        let open: HashSet<String> = ["z".to_string(), "z/y".to_string()].into();
        assert_eq!(
            names(&tree.visible_rows(&open)),
            [
                "Daily/", "Empty/", "z/", "  y/", "    deep", "  x", "A", "b", "img.png"
            ]
        );
        // A collapsed parent hides an expanded child.
        let open: HashSet<String> = ["z/y".to_string()].into();
        assert_eq!(tree.visible_rows(&open).len(), 6);
    }

    #[test]
    fn helpers() {
        assert_eq!(display_name("Note.MD"), "Note");
        assert_eq!(display_name("a.canvas"), "a.canvas");
        assert_eq!(display_name("é"), "é");
        assert_eq!(ancestors("a/b/c.md").collect::<Vec<_>>(), ["a", "a/b"]);
    }
}
