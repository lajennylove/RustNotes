//! File ▸ Export to PDF… (`workspace:export-pdf`, Obsidian's id) and
//! Export to HTML… (`rustnotes:export-html`): the active note as the reading
//! view shows it (embeds, queries, callouts; properties when the reading
//! view shows them), laid out by the `export` crate on the background
//! executor and saved where the user picks. Never written into the vault
//! unless the user picks a folder there.

use super::Shell;
use gpui::{Context, Window};
use std::path::PathBuf;

impl Shell {
    pub(super) fn export_note(&mut self, pdf: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.workspace.active_path().map(str::to_string) else {
            self.status = Some("Open a note to export it".into());
            cx.notify();
            return;
        };
        let Some(text) = self
            .docs
            .get(&path)
            .filter(|_| path.to_lowercase().ends_with(".md"))
            .map(|o| o.doc.text().to_string())
        else {
            self.status = Some("Only notes can be exported".into());
            cx.notify();
            return;
        };
        let reading = self.render_reading_with(&path, &text, None);
        let properties: Vec<(String, String)> = if self.show_properties {
            reading
                .properties
                .iter()
                .map(|p| (p.key.clone(), p.values.join(", ")))
                .collect()
        } else {
            Vec::new()
        };
        let markdown = reading.markdown;
        let name = resolve::basename(&path).to_string();
        let title = name
            .strip_suffix(".md")
            .or_else(|| name.strip_suffix(".MD"))
            .unwrap_or(&name)
            .to_string();
        let suggested = format!("{title}.{}", if pdf { "pdf" } else { "html" });
        let picked = cx.prompt_for_new_path(&start_folder(), Some(&suggested));
        let paper = if crate::windows::known().pdf_a4() {
            export::Paper::A4
        } else {
            export::Paper::Letter
        };
        let vault = self.vault.clone();
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(out))) = picked.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.status = Some("Exporting…".into());
                cx.notify();
            });
            let result = cx
                .background_executor()
                .spawn({
                    let out = out.clone();
                    async move {
                        let load =
                            |p: &str| vault.resolve(p).ok().and_then(|a| std::fs::read(a).ok());
                        let note = export::Note {
                            title: Some(&title),
                            properties: &properties,
                            markdown: &markdown,
                            load: &load,
                        };
                        let bytes = if pdf {
                            export::pdf(&note, paper)?
                        } else {
                            export::html(&note).into_bytes()
                        };
                        std::fs::write(&out, bytes).map_err(|e| e.to_string())
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.status = Some(match result {
                    Ok(()) => format!("Exported to {}", out.display()).into(),
                    Err(e) => format!("Export failed: {e}").into(),
                });
                cx.notify();
            });
        })
        .detach();
    }
}

/// Where the save dialog opens: Documents, else the home folder.
fn start_folder() -> PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    let docs = home.join("Documents");
    if docs.is_dir() { docs } else { home }
}
