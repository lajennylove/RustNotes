//! File ▸ Import from Notion… (`rustnotes:import-notion`): picks Notion's
//! "Markdown & CSV" export (`.zip`) and imports it into a new `Notion`
//! folder through `import::notion` on the background executor, then opens
//! the imported top-level page. Only new files are created.

use super::Shell;
use gpui::{Context, PathPromptOptions, Window};

impl Shell {
    pub(super) fn import_notion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        let vault = self.vault.clone();
        let live = self.live.clone();
        let options = import::notion::Options {
            markdown_links: app_core::appsettings::AppSettings::load(vault.root()).markdown_links,
        };
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut picked))) = paths.await else {
                return;
            };
            if picked.is_empty() {
                return;
            }
            let zip = picked.remove(0);
            let _ = this.update(cx, |this, cx| {
                this.status = Some("Importing from Notion…".into());
                cx.notify();
            });
            let result = cx
                .background_executor()
                .spawn(async move {
                    let result = import::notion::import_into(&zip, &vault, options);
                    match &result {
                        Ok((base, _)) if !base.is_empty() => live.refresh_paths(&[base]),
                        Ok(_) => live.rescan(),
                        Err(_) => {}
                    }
                    result
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                match result {
                    Ok((base, report)) => {
                        let place = if base.is_empty() {
                            "the vault".to_string()
                        } else {
                            format!("{base}/")
                        };
                        this.status =
                            Some(format!("Imported {} into {place}", report.summary()).into());
                        if let Some(first) = report.first_note {
                            this.open(&first, true, window, cx);
                        }
                    }
                    Err(e) => this.status = Some(format!("Notion import failed: {e}").into()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
