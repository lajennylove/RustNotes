//! Daily notes and Templates (Obsidian's core plugins of the same names).
//! Settings are read from `.obsidian/daily-notes.json` and
//! `.obsidian/templates.json` each time, so changes made in Obsidian apply
//! at once; RustNotes never writes them.

use super::{Overlay, Pick, Shell};
use app_core::daily::DailySettings;
use app_core::fuzzy;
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
                        fill.fill(&String::from_utf8_lossy(&c.bytes), &title, at)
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
    }

    /// Unique note creator: a new note named by the time (settings in
    /// `.obsidian/zk-prefixer.json`), from its template if one is set.
    pub(super) fn create_unique(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = UniqueSettings::load(self.vault.root());
        let now = Zoned::now().datetime();
        let vault = self.vault.clone();
        let path = settings.path_for(now, &|p| vault.resolve(p).is_ok_and(|a| a.exists()));
        let content = match &settings.template {
            Some(t) => match self.vault.read(t) {
                Ok(c) => TemplateSettings::load(self.vault.root()).fill(
                    &String::from_utf8_lossy(&c.bytes),
                    &note_title(&path),
                    now,
                ),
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
        self.insert_text(filled, window, cx);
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
