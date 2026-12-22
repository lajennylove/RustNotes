//! An open note: its text, what is on disk, and safe saving.
//!
//! - Byte-exact: the text is kept exactly as read (line endings, frontmatter,
//!   trailing whitespace) and saved exactly as edited.
//! - Outside writers: every save checks the etag the document was loaded
//!   from, so a change made by obsidian-mcp, git or Obsidian is never
//!   overwritten silently. A clean document follows outside changes; a dirty
//!   one goes into conflict and the user chooses.

use vault::{Vault, VaultError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskState {
    /// The disk holds what we last read or wrote.
    InSync,
    /// The disk changed while we had unsaved edits.
    Conflict {
        disk_text: String,
        disk_etag: String,
    },
    /// The file was deleted or moved away; saving recreates it.
    Deleted,
}

#[derive(Debug)]
pub enum OpenError {
    NotUtf8,
    Vault(VaultError),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::NotUtf8 => f.write_str("the file is not valid UTF-8 text"),
            OpenError::Vault(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for OpenError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveOutcome {
    /// Nothing to save.
    Unchanged,
    Saved,
    /// The disk changed since it was read: nothing was written; see
    /// [`Document::disk_state`].
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiskReaction {
    Unchanged,
    /// The document was clean and now shows the new disk text.
    Reloaded,
    /// The document had edits; it is now in [`DiskState::Conflict`].
    Conflict,
    Deleted,
}

#[derive(Debug, Clone)]
pub struct Document {
    path: String,
    text: String,
    /// The text as last read from or written to disk.
    saved: String,
    /// Etag of `saved` on disk (`None` when the file does not exist).
    etag: Option<String>,
    state: DiskState,
}

fn read_text(vault: &Vault, path: &str) -> Result<Option<(String, String)>, OpenError> {
    match vault.read(path) {
        Ok(c) => {
            let text = String::from_utf8(c.bytes).map_err(|_| OpenError::NotUtf8)?;
            Ok(Some((text, c.etag)))
        }
        Err(VaultError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(OpenError::Vault(e)),
    }
}

impl Document {
    pub fn open(vault: &Vault, path: &str) -> Result<Self, OpenError> {
        let (text, etag) = read_text(vault, path)?.ok_or_else(|| {
            OpenError::Vault(VaultError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("{path} does not exist"),
            )))
        })?;
        Ok(Document {
            path: path.to_string(),
            saved: text.clone(),
            text,
            etag: Some(etag),
            state: DiskState::InSync,
        })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn disk_state(&self) -> &DiskState {
        &self.state
    }

    pub fn is_dirty(&self) -> bool {
        self.text != self.saved || self.state == DiskState::Deleted
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
    }

    /// Saves if dirty. Never overwrites a file that changed on disk since it
    /// was read; that becomes a conflict instead.
    pub fn save(&mut self, vault: &Vault) -> Result<SaveOutcome, VaultError> {
        if matches!(self.state, DiskState::Conflict { .. }) {
            return Ok(SaveOutcome::Conflict);
        }
        if !self.is_dirty() {
            return Ok(SaveOutcome::Unchanged);
        }
        let written = match &self.etag {
            Some(etag) => vault.write(&self.path, self.text.as_bytes(), Some(etag)),
            None => vault.create(&self.path, self.text.as_bytes()),
        };
        match written {
            Ok(etag) => {
                self.saved = self.text.clone();
                self.etag = Some(etag);
                self.state = DiskState::InSync;
                Ok(SaveOutcome::Saved)
            }
            Err(VaultError::Conflict { .. } | VaultError::AlreadyExists(_)) => {
                self.disk_changed(vault).map_err(|e| match e {
                    OpenError::Vault(v) => v,
                    OpenError::NotUtf8 => VaultError::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "file on disk is not UTF-8",
                    )),
                })?;
                Ok(match self.state {
                    DiskState::InSync => {
                        // The disk now holds exactly our text (written elsewhere).
                        SaveOutcome::Saved
                    }
                    _ => SaveOutcome::Conflict,
                })
            }
            Err(e) => Err(e),
        }
    }

    /// Takes the disk side of `saved`, a copy of this document that was
    /// saved elsewhere (a background thread), keeping this document's text:
    /// edits made meanwhile stay unsaved.
    pub fn adopt_save(&mut self, saved: &Document) {
        self.saved = saved.saved.clone();
        self.etag = saved.etag.clone();
        self.state = saved.state.clone();
    }

    /// Re-reads the file after a change notification and reacts to it.
    pub fn disk_changed(&mut self, vault: &Vault) -> Result<DiskReaction, OpenError> {
        let Some((disk_text, disk_etag)) = read_text(vault, &self.path)? else {
            if self.etag.is_none() {
                return Ok(DiskReaction::Unchanged);
            }
            self.etag = None;
            self.state = DiskState::Deleted;
            return Ok(DiskReaction::Deleted);
        };
        if self.etag.as_deref() == Some(disk_etag.as_str()) {
            if self.state == DiskState::Deleted {
                self.state = DiskState::InSync;
            }
            return Ok(DiskReaction::Unchanged);
        }
        if disk_text == self.text {
            // Someone wrote exactly what we have (for example our own save
            // through another path): adopt it.
            self.saved = disk_text;
            self.etag = Some(disk_etag);
            self.state = DiskState::InSync;
            return Ok(DiskReaction::Unchanged);
        }
        if !self.is_dirty() || self.state == DiskState::Deleted && self.text == self.saved {
            self.text = disk_text.clone();
            self.saved = disk_text;
            self.etag = Some(disk_etag);
            self.state = DiskState::InSync;
            return Ok(DiskReaction::Reloaded);
        }
        self.state = DiskState::Conflict {
            disk_text,
            disk_etag,
        };
        Ok(DiskReaction::Conflict)
    }

    /// Resolves a conflict by writing our text over the disk version.
    pub fn keep_mine(&mut self, vault: &Vault) -> Result<SaveOutcome, VaultError> {
        if let DiskState::Conflict {
            disk_etag,
            disk_text,
        } = &self.state
        {
            self.etag = Some(disk_etag.clone());
            self.saved = disk_text.clone();
            self.state = DiskState::InSync;
        }
        self.save(vault)
    }

    /// Resolves a conflict by dropping our edits for the disk version.
    pub fn take_theirs(&mut self) {
        if let DiskState::Conflict {
            disk_text,
            disk_etag,
        } = std::mem::replace(&mut self.state, DiskState::InSync)
        {
            self.text = disk_text.clone();
            self.saved = disk_text;
            self.etag = Some(disk_etag);
        }
    }

    /// Follows a rename or move done elsewhere (the content is unchanged).
    pub fn set_path(&mut self, path: impl Into<String>) {
        self.path = path.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vault() -> (tempfile::TempDir, Vault) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".obsidian")).unwrap();
        let v = Vault::open(dir.path()).unwrap();
        (dir, v)
    }

    #[test]
    fn saves_byte_exact() {
        let (_d, v) = vault();
        let original = "---\r\ntags: [a]\r\n---\r\nline  \r\n\tend";
        v.create("n.md", original.as_bytes()).unwrap();
        let mut doc = Document::open(&v, "n.md").unwrap();
        assert_eq!(doc.save(&v).unwrap(), SaveOutcome::Unchanged);
        doc.set_text(original.replace("end", "END"));
        assert!(doc.is_dirty());
        assert_eq!(doc.save(&v).unwrap(), SaveOutcome::Saved);
        assert!(!doc.is_dirty());
        assert_eq!(
            std::fs::read(v.root().join("n.md")).unwrap(),
            original.replace("end", "END").as_bytes()
        );
    }

    #[test]
    fn clean_documents_follow_the_disk() {
        let (_d, v) = vault();
        v.create("n.md", b"one").unwrap();
        let mut doc = Document::open(&v, "n.md").unwrap();
        std::fs::write(v.root().join("n.md"), "two").unwrap();
        assert_eq!(doc.disk_changed(&v).unwrap(), DiskReaction::Reloaded);
        assert_eq!(doc.text(), "two");
        assert_eq!(doc.disk_changed(&v).unwrap(), DiskReaction::Unchanged);
    }

    #[test]
    fn outside_change_with_edits_is_a_conflict_never_overwritten() {
        let (_d, v) = vault();
        v.create("n.md", b"base").unwrap();
        let mut doc = Document::open(&v, "n.md").unwrap();
        doc.set_text("mine");
        std::fs::write(v.root().join("n.md"), "theirs").unwrap();

        // Saving without having seen the change: nothing is written.
        assert_eq!(doc.save(&v).unwrap(), SaveOutcome::Conflict);
        assert_eq!(
            std::fs::read_to_string(v.root().join("n.md")).unwrap(),
            "theirs"
        );
        assert!(
            matches!(doc.disk_state(), DiskState::Conflict { disk_text, .. } if disk_text == "theirs")
        );
        assert_eq!(doc.save(&v).unwrap(), SaveOutcome::Conflict);

        // Keep mine: overwrite deliberately, against the etag we saw.
        assert_eq!(doc.keep_mine(&v).unwrap(), SaveOutcome::Saved);
        assert_eq!(
            std::fs::read_to_string(v.root().join("n.md")).unwrap(),
            "mine"
        );

        // Take theirs.
        doc.set_text("mine again");
        std::fs::write(v.root().join("n.md"), "theirs 2").unwrap();
        assert_eq!(doc.disk_changed(&v).unwrap(), DiskReaction::Conflict);
        doc.take_theirs();
        assert_eq!(doc.text(), "theirs 2");
        assert!(!doc.is_dirty());
    }

    #[test]
    fn keep_mine_still_refuses_a_newer_change() {
        let (_d, v) = vault();
        v.create("n.md", b"base").unwrap();
        let mut doc = Document::open(&v, "n.md").unwrap();
        doc.set_text("mine");
        std::fs::write(v.root().join("n.md"), "theirs").unwrap();
        doc.disk_changed(&v).unwrap();
        // Another change lands after the conflict was shown.
        std::fs::write(v.root().join("n.md"), "theirs, later").unwrap();
        assert_eq!(doc.keep_mine(&v).unwrap(), SaveOutcome::Conflict);
        assert_eq!(
            std::fs::read_to_string(v.root().join("n.md")).unwrap(),
            "theirs, later"
        );
    }

    #[test]
    fn deleted_files_are_recreated_on_save() {
        let (_d, v) = vault();
        v.create("n.md", b"text").unwrap();
        let mut doc = Document::open(&v, "n.md").unwrap();
        std::fs::remove_file(v.root().join("n.md")).unwrap();
        assert_eq!(doc.disk_changed(&v).unwrap(), DiskReaction::Deleted);
        assert!(doc.is_dirty());
        assert_eq!(doc.save(&v).unwrap(), SaveOutcome::Saved);
        assert_eq!(
            std::fs::read_to_string(v.root().join("n.md")).unwrap(),
            "text"
        );
        // Someone else recreated it first: conflict, not overwrite.
        std::fs::remove_file(v.root().join("n.md")).unwrap();
        doc.disk_changed(&v).unwrap();
        doc.set_text("mine");
        std::fs::write(v.root().join("n.md"), "theirs").unwrap();
        assert_eq!(doc.save(&v).unwrap(), SaveOutcome::Conflict);
        assert_eq!(
            std::fs::read_to_string(v.root().join("n.md")).unwrap(),
            "theirs"
        );
    }

    #[test]
    fn a_save_made_on_a_copy_keeps_later_edits() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join(".obsidian")).unwrap();
        std::fs::write(dir.path().join("n.md"), "one").unwrap();
        let vault = Vault::open(dir.path()).unwrap();
        let mut doc = Document::open(&vault, "n.md").unwrap();
        doc.set_text("two");
        let mut copy = doc.clone();
        doc.set_text("three");
        assert_eq!(copy.save(&vault).unwrap(), SaveOutcome::Saved);
        doc.adopt_save(&copy);
        assert_eq!(doc.text(), "three");
        assert!(doc.is_dirty());
        assert_eq!(doc.save(&vault).unwrap(), SaveOutcome::Saved);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("n.md")).unwrap(),
            "three"
        );
    }
}
