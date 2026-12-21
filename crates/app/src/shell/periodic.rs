//! Daily notes and Templates (Obsidian's core plugins of the same names).
//! Settings are read from `.obsidian/daily-notes.json` and
//! `.obsidian/templates.json` each time, so changes made in Obsidian apply
//! at once; RustNotes never writes them.

use super::{Overlay, Pick, Shell};
use app_core::daily::DailySettings;
use app_core::fuzzy;
use app_core::templater;
use app_core::templates::TemplateSettings;
use app_core::unique::UniqueSettings;
use gpui::{Context, SharedString, Window};
use jiff::Zoned;
use jiff::civil::DateTime;

impl Shell {
    /// Opens today's daily note (creating it from the template), or with
    /// `step` the previous/next existing one.
    pub(super) fn open_daily(
        &mut self,
        step: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = DailySettings::load(self.vault.root());
        let now = Zoned::now().datetime();
        let path = match step {
            None => settings.path_for(now.date()),
            Some(forward) => {
                // From the daily note shown, or from today.
                let from = self
                    .workspace
                    .active_path()
                    .and_then(|p| settings.date_of(p))
                    .unwrap_or(now.date());
                let paths = self.notes.iter().map(|f| f.rel.as_str());
                match settings.adjacent(paths, from, forward) {
                    Some(p) => p.to_string(),
                    None => {
                        let which = if forward { "next" } else { "previous" };
                        self.status = Some(format!("There is no {which} daily note.").into());
                        cx.notify();
                        return;
                    }
                }
            }
        };
        self.open_daily_path(path, &settings, window, cx);
    }

    /// The daily note for `date` (Calendar pane), created if missing.
    pub(super) fn open_daily_date(
        &mut self,
        date: jiff::civil::Date,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = DailySettings::load(self.vault.root());
        let path = settings.path_for(date);
        self.open_daily_path(path, &settings, window, cx);
    }

    /// Opens daily note `path`, creating it from the template if missing.
    fn open_daily_path(
        &mut self,
        path: String,
        settings: &DailySettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = Zoned::now().datetime();
        let exists = self.vault.resolve(&path).is_ok_and(|p| p.is_file());
        let mut cursor = None;
        if !exists {
            let date = settings.date_of(&path).unwrap_or(now.date());
            let content = match &settings.template {
                Some(t) => match self.vault.read(t) {
                    Ok(c) => {
                        let title = note_title(&path);
                        let at = date.to_datetime(now.time());
                        // `{{date}}` in a daily note's template uses the
                        // daily-note format, as obsidian-daily-notes-interface
                        // does.
                        let mut fill = TemplateSettings::load(self.vault.root());
                        fill.date_format = settings.format.clone();
                        let text = fill.fill(&String::from_utf8_lossy(&c.bytes), &title, at);
                        let (text, at) = self.templater(text, &path, at);
                        cursor = at;
                        text
                    }
                    Err(_) => {
                        self.status =
                            Some(format!("Daily note template {t} was not found.").into());
                        String::new()
                    }
                },
                None => String::new(),
            };
            if let Err(e) = self.create_at(&path, content.as_bytes()) {
                self.status = Some(e.into());
                cx.notify();
                return;
            }
        }
        self.open(&path, false, window, cx);
        if let Some(at) = cursor {
            self.jump_to_offset(&path, at, window, cx);
        }
    }

    /// Unique note creator: a new note named by the time (settings in
    /// `.obsidian/zk-prefixer.json`), from its template if one is set.
    pub(super) fn create_unique(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = UniqueSettings::load(self.vault.root());
        let now = Zoned::now().datetime();
        let vault = self.vault.clone();
        let path = settings.path_for(now, &|p| vault.resolve(p).is_ok_and(|a| a.exists()));
        let mut cursor = None;
        let content = match &settings.template {
            Some(t) => match self.vault.read(t) {
                Ok(c) => {
                    let text = TemplateSettings::load(self.vault.root()).fill(
                        &String::from_utf8_lossy(&c.bytes),
                        &note_title(&path),
                        now,
                    );
                    let (text, at) = self.templater(text, &path, now);
                    cursor = at;
                    text
                }
                Err(_) => {
                    self.status = Some(format!("Unique note template {t} was not found.").into());
                    String::new()
                }
            },
            None => String::new(),
        };
        if let Err(e) = self.create_at(&path, content.as_bytes()) {
            self.status = Some(e.into());
            cx.notify();
            return;
        }
        self.open(&path, false, window, cx);
        if let Some(at) = cursor {
            self.jump_to_offset(&path, at, window, cx);
        }
    }

    /// Templater tags in `text` (a template being put into `target`) filled
    /// in; the cursor's byte offset if the template sets one.
    fn templater(&mut self, text: String, target: &str, now: DateTime) -> (String, Option<usize>) {
        if !templater::has_tags(&text) {
            return (text, None);
        }
        let current = match self.docs.get(target) {
            Some(o) => o.doc.text().to_string(),
            None => self
                .vault
                .read(target)
                .map(|c| String::from_utf8_lossy(&c.bytes).into_owned())
                .unwrap_or_default(),
        };
        let frontmatter = |key: &str| frontmatter_value(&current, key);
        let meta = self
            .vault
            .resolve(target)
            .ok()
            .and_then(|p| std::fs::metadata(p).ok());
        let local = |t: std::io::Result<std::time::SystemTime>| {
            let t = jiff::Timestamp::try_from(t.ok()?).ok()?;
            Some(t.to_zoned(jiff::tz::TimeZone::system()).datetime())
        };
        let root = self.vault.root().to_string_lossy().into_owned();
        let file = templater::FileInfo {
            path: target,
            vault_root: &root,
            created: meta.as_ref().and_then(|m| local(m.created())),
            modified: meta.as_ref().and_then(|m| local(m.modified())),
            frontmatter: &frontmatter,
            selection: "",
        };
        let out = templater::render(&text, &file, now);
        if let Some(w) = out.warnings.first() {
            self.status = Some(w.clone().into());
        }
        (out.text, out.cursor)
    }

    /// The templates matching `query`, for the "Insert template" picker.
    pub(super) fn template_picks(&self, query: &str) -> Vec<(SharedString, Pick)> {
        let settings = TemplateSettings::load(self.vault.root());
        let Some(folder) = &settings.folder else {
            return vec![(
                "Set a template folder in Obsidian's Templates settings first.".into(),
                Pick::Cancel,
            )];
        };
        let paths = settings.templates(self.notes.iter().map(|f| f.rel.as_str()));
        if paths.is_empty() {
            return vec![(format!("No templates in {folder}.").into(), Pick::Cancel)];
        }
        let shown = |p: &str| {
            p.strip_prefix(folder.as_str())
                .unwrap_or(p)
                .trim_start_matches('/')
                .trim_end_matches(".md")
                .to_string()
        };
        let names: Vec<String> = paths.iter().map(|p| shown(p)).collect();
        let order: Vec<usize> = if query.trim().is_empty() {
            (0..paths.len()).collect()
        } else {
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            fuzzy::rank(query, &refs, super::OVERLAY_RESULTS)
                .into_iter()
                .map(|(i, _)| i)
                .collect()
        };
        order
            .into_iter()
            .take(super::OVERLAY_RESULTS)
            .map(|i| {
                (
                    names[i].clone().into(),
                    Pick::InsertTemplate(paths[i].to_string()),
                )
            })
            .collect()
    }

    pub(super) fn insert_template(
        &mut self,
        template: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.workspace.active_path().map(str::to_string) else {
            self.status = Some("Open a note to insert a template into.".into());
            return;
        };
        let text = match self.vault.read(template) {
            Ok(c) => String::from_utf8_lossy(&c.bytes).into_owned(),
            Err(e) => {
                self.status = Some(format!("Cannot read {template}: {e}").into());
                return;
            }
        };
        let filled =
            TemplateSettings::load(self.vault.root()).fill(&text, &note_title(&path), now());
        let (filled, cursor) = self.templater(filled, &path, now());
        let start = self
            .docs
            .get(&path)
            .map(|o| o.editor.read(cx).selected_range().start);
        self.insert_text(filled, window, cx);
        if let (Some(at), Some(start)) = (cursor, start) {
            self.jump_to_offset(&path, start + at, window, cx);
        }
    }

    /// Inserts the date (or `time`) in the Templates formats.
    pub(super) fn insert_now(&mut self, time: bool, window: &mut Window, cx: &mut Context<Self>) {
        let settings = TemplateSettings::load(self.vault.root());
        let format = if time {
            &settings.time_format
        } else {
            &settings.date_format
        };
        let text = app_core::moment::format(format, now());
        self.insert_text(text, window, cx);
    }

    /// Replaces the selection (or inserts at the cursor) in the active note,
    /// leaving the reading view for the editor if needed.
    pub(super) fn insert_text(
        &mut self,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.workspace.active_path().map(str::to_string) else {
            self.status = Some("Open a note first.".into());
            return;
        };
        if self
            .workspace
            .pane()
            .active_tab()
            .is_some_and(|t| t.reading)
        {
            self.workspace.toggle_reading();
        }
        if !self.ensure_doc(&path, window, cx) {
            return;
        }
        self.focus_active_editor(window, cx);
        if let Some(open) = self.docs.get(&path) {
            open.editor.update(cx, |e, cx| e.replace(text, window, cx));
        }
        cx.notify();
    }

    pub(super) fn open_template_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_overlay(Overlay::Template, window, cx);
    }
}

fn now() -> DateTime {
    Zoned::now().datetime()
}

/// A note's title: its file name without folders or `.md`.
fn note_title(path: &str) -> String {
    resolve::strip_md(resolve::basename(path)).to_string()
}

/// A plain frontmatter value (`key: value` on one line, quotes removed).
fn frontmatter_value(text: &str, key: &str) -> Option<String> {
    let body = text
        .strip_prefix("---\n")
        .or_else(|| text.strip_prefix("---\r\n"))?;
    for line in body.lines() {
        let line = line.trim_end();
        if line == "---" {
            break;
        }
        if let Some((k, v)) = line.split_once(':')
            && k.trim() == key
        {
            let v = v.trim();
            return Some(v.trim_matches(|c| c == '"' || c == '\'').to_string());
        }
    }
    None
}
