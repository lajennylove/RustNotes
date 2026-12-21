//! Obsidian's "Files and links" settings from `.obsidian/app.json` (read
//! only): where new notes and attachments go, and how new links are
//! written.

use resolve::{
    LinkTable, Resolution, basename, dirname, encode_uri_component, relative_path, strip_md,
};
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NewFileLocation {
    /// The vault root (Obsidian's default).
    #[default]
    Root,
    /// The folder of the active file.
    Current,
    /// `newFileFolderPath`.
    Folder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LinkFormat {
    /// The shortest path that still finds the file (Obsidian's default).
    #[default]
    Shortest,
    /// Relative to the note.
    Relative,
    /// From the vault root.
    Absolute,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AppSettings {
    pub new_file_location: NewFileLocation,
    pub new_file_folder: String,
    /// `attachmentFolderPath` as written: `/` (vault root), `./` or
    /// `./sub` (beside the note), or a folder.
    pub attachment_folder: String,
    pub link_format: LinkFormat,
    pub markdown_links: bool,
    /// New editors start in Source mode (`livePreview: false`), not Live
    /// Preview.
    pub source_mode: bool,
}

impl AppSettings {
    pub fn parse(json: &str) -> Self {
        let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
        let text = |k: &str| v[k].as_str().unwrap_or("").trim().to_string();
        Self {
            new_file_location: match text("newFileLocation").as_str() {
                "current" => NewFileLocation::Current,
                "folder" => NewFileLocation::Folder,
                _ => NewFileLocation::Root,
            },
            new_file_folder: text("newFileFolderPath").trim_matches('/').to_string(),
            attachment_folder: text("attachmentFolderPath"),
            link_format: match text("newLinkFormat").as_str() {
                "relative" => LinkFormat::Relative,
                "absolute" => LinkFormat::Absolute,
                _ => LinkFormat::Shortest,
            },
            markdown_links: v["useMarkdownLinks"].as_bool().unwrap_or(false),
            source_mode: !v["livePreview"].as_bool().unwrap_or(true),
        }
    }

    pub fn load(vault_root: &Path) -> Self {
        std::fs::read_to_string(vault_root.join(".obsidian/app.json"))
            .map(|s| Self::parse(&s))
            .unwrap_or_default()
    }

    /// The folder for a new note, given the active file.
    pub fn new_note_folder(&self, active: Option<&str>) -> String {
        match self.new_file_location {
            NewFileLocation::Root => String::new(),
            NewFileLocation::Current => active.map(|p| dirname(p).to_string()).unwrap_or_default(),
            NewFileLocation::Folder => self.new_file_folder.clone(),
        }
    }

    /// The folder for attachments of the note at `note` ("" is the root).
    pub fn attachment_folder_for(&self, note: &str) -> String {
        let raw = self.attachment_folder.trim();
        if raw.is_empty() || raw == "/" {
            return String::new();
        }
        if let Some(rest) = raw.strip_prefix("./") {
            let rest = rest.trim_matches('/');
            let dir = dirname(note);
            return match (dir.is_empty(), rest.is_empty()) {
                (true, _) => rest.to_string(),
                (false, true) => dir.to_string(),
                (false, false) => format!("{dir}/{rest}"),
            };
        }
        raw.trim_matches('/').to_string()
    }

    /// A free path for attachment `name` of `note`; `exists` says which
    /// paths are taken (a taken name gets ` 1`, ` 2`… before the extension).
    pub fn attachment_path(&self, note: &str, name: &str, exists: &dyn Fn(&str) -> bool) -> String {
        let folder = self.attachment_folder_for(note);
        let join = |n: &str| {
            if folder.is_empty() {
                n.to_string()
            } else {
                format!("{folder}/{n}")
            }
        };
        let (stem, ext) = match name.rfind('.') {
            Some(i) if i > 0 => (&name[..i], &name[i..]),
            _ => (name, ""),
        };
        let mut path = join(name);
        let mut k = 1;
        while exists(&path) {
            path = join(&format!("{stem} {k}{ext}"));
            k += 1;
        }
        path
    }

    /// An embed of vault file `target` written into `note`, in the vault's
    /// link style (`![[…]]` or `![](…)`, shortest / relative / absolute).
    pub fn embed(&self, target: &str, note: &str, table: &LinkTable) -> String {
        let is_note = target.to_ascii_lowercase().ends_with(".md");
        let path = match self.link_format {
            LinkFormat::Absolute => target.to_string(),
            LinkFormat::Relative => relative_path(dirname(note), target),
            LinkFormat::Shortest => {
                // The bare name only when no other file has it.
                let name = basename(target);
                if matches!(table.resolve_strict(name, note), Resolution::Resolved(p) if p == target)
                {
                    name.to_string()
                } else {
                    target.to_string()
                }
            }
        };
        if self.markdown_links {
            let encoded: Vec<String> = path.split('/').map(encode_uri_component).collect();
            format!("![]({})", encoded.join("/"))
        } else {
            let shown = if is_note { strip_md(&path) } else { &path };
            format!("![[{shown}]]")
        }
    }
}

/// Whether core plugin `id` (e.g. `slash-command`) is on in
/// `.obsidian/core-plugins.json`: an object of `id: bool` (current
/// Obsidian) or a list of enabled ids (older versions).
pub fn core_plugin_enabled(json: &str, id: &str) -> bool {
    match serde_json::from_str::<Value>(json) {
        Ok(Value::Object(m)) => m.get(id).and_then(Value::as_bool).unwrap_or(false),
        Ok(Value::Array(a)) => a.iter().any(|v| v.as_str() == Some(id)),
        _ => false,
    }
}

/// Obsidian's name for a pasted image: `Pasted image YYYYMMDDHHmmss.ext`.
pub fn pasted_image_name(now: jiff::civil::DateTime, ext: &str) -> String {
    format!("Pasted image {}.{ext}", now.strftime("%Y%m%d%H%M%S"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_and_links() {
        let s = AppSettings::parse(
            r#"{"newFileLocation":"folder","newFileFolderPath":"/Inbox/","attachmentFolderPath":"./assets","newLinkFormat":"shortest"}"#,
        );
        assert_eq!(s.new_note_folder(Some("A/B.md")), "Inbox");
        assert_eq!(s.attachment_folder_for("Notes/Day.md"), "Notes/assets");
        assert_eq!(s.attachment_folder_for("Day.md"), "assets");
        let taken = |p: &str| p == "Notes/assets/pic.png";
        assert_eq!(
            s.attachment_path("Notes/Day.md", "pic.png", &taken),
            "Notes/assets/pic 1.png"
        );
        let table = LinkTable::new([
            "Notes/Day.md".to_string(),
            "Notes/assets/pic.png".to_string(),
            "Other/pic.png".to_string(),
            "img/solo.png".to_string(),
        ]);
        assert_eq!(
            s.embed("img/solo.png", "Notes/Day.md", &table),
            "![[solo.png]]"
        );
        // Two files named pic.png: the shortest link that finds this one.
        assert_eq!(
            s.embed("Other/pic.png", "Notes/Day.md", &table),
            "![[Other/pic.png]]"
        );
        let md = AppSettings::parse(
            r#"{"useMarkdownLinks":true,"newLinkFormat":"relative","attachmentFolderPath":"./"}"#,
        );
        assert_eq!(md.attachment_folder_for("Notes/Day.md"), "Notes");
        assert_eq!(
            md.embed("img/my pic.png", "Notes/Day.md", &table),
            "![](../img/my%20pic.png)"
        );
        let d = AppSettings::parse("{}");
        assert_eq!(d.attachment_folder_for("Notes/Day.md"), "");
        assert_eq!(d.new_note_folder(Some("A/B.md")), "");
        assert_eq!(
            AppSettings::parse(r#"{"newFileLocation":"current"}"#).new_note_folder(Some("A/B.md")),
            "A"
        );
        assert!(core_plugin_enabled(
            r#"{"slash-command":true}"#,
            "slash-command"
        ));
        assert!(!core_plugin_enabled(
            r#"{"slash-command":false}"#,
            "slash-command"
        ));
        assert!(core_plugin_enabled(
            r#"["outline","slash-command"]"#,
            "slash-command"
        ));
        assert!(!core_plugin_enabled("", "slash-command"));
        let now = jiff::civil::date(2024, 3, 9).at(14, 5, 7, 0);
        assert_eq!(
            pasted_image_name(now, "png"),
            "Pasted image 20240309140507.png"
        );
    }
}
