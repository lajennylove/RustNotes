//! The vault manager window: the known vaults (open one, rename its folder,
//! remove it from the list, show it in the file manager), and creating a
//! vault, opening a folder as a vault or adding the vaults Obsidian knows.
//! Removing from the list never touches files.

use crate::windows;
use app_core::vaults::{self, Entry};
use gpui::{
    AnyElement, Context, Entity, IntoElement, ParentElement, PathPromptOptions, Render,
    SharedString, Styled, Subscription, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _};
use std::path::{Path, PathBuf};

pub struct Manager {
    list: Vec<Entry>,
    /// Vaults Obsidian knows that are not in the list yet.
    obsidian: Vec<PathBuf>,
    /// Listed vaults whose folder was not found (checked in the background:
    /// a network share can take seconds to answer).
    missing: Vec<PathBuf>,
    /// The vault whose folder is being renamed.
    renaming: Option<PathBuf>,
    rename_input: Entity<InputState>,
    create_name: Entity<InputState>,
    create_parent: Option<PathBuf>,
    /// The last message, and whether it is an error.
    status: Option<(SharedString, bool)>,
    _subscriptions: Vec<Subscription>,
}

/// The folder new vaults go in until the user picks another: Documents,
/// else the home folder.
fn default_parent() -> Option<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)?;
    let documents = home.join("Documents");
    Some(if documents.is_dir() { documents } else { home })
}

impl Manager {
    pub fn new(message: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let create_name = cx.new(|cx| InputState::new(window, cx).placeholder("Vault name"));
        let subscriptions = vec![
            cx.subscribe_in(&rename_input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.finish_rename(window, cx);
                }
            }),
            cx.subscribe_in(&create_name, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.create(window, cx);
                }
            }),
        ];
        let mut manager = Manager {
            list: Vec::new(),
            obsidian: Vec::new(),
            missing: Vec::new(),
            renaming: None,
            rename_input,
            create_name,
            create_parent: default_parent(),
            status: message.map(|m| (m.into(), true)),
            _subscriptions: subscriptions,
        };
        manager.reload(cx);
        manager
    }

    /// Rereads the list (another window may have changed it).
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.list = windows::known().vaults();
        self.obsidian = vaults::obsidian_vaults()
            .into_iter()
            .filter(|p| !self.list.iter().any(|e| vaults::same(&e.path, p)))
            .collect();
        let paths: Vec<PathBuf> = self.list.iter().map(|e| e.path.clone()).collect();
        cx.spawn(async move |this, cx| {
            let missing = cx
                .background_executor()
                .spawn(async move {
                    use rayon::prelude::*;
                    paths
                        .into_par_iter()
                        .filter(|p| !p.is_dir())
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.missing = missing;
                cx.notify();
            });
        })
        .detach();
    }

    pub fn show_error(&mut self, message: String, cx: &mut Context<Self>) {
        self.status = Some((message.into(), true));
        self.reload(cx);
        cx.notify();
    }

    fn report(&mut self, result: Result<String, String>, cx: &mut Context<Self>) {
        self.status = Some(match result {
            Ok(m) => (m.into(), false),
            Err(e) => (e.into(), true),
        });
        self.reload(cx);
        cx.notify();
    }

    /// Opens a vault and closes the manager once its window is there.
    fn open(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        match windows::open_vault(&path, cx) {
            Ok(task) => cx
                .spawn_in(window, async move |_, cx| {
                    task.await;
                    let _ = cx.update(|window, _| window.remove_window());
                })
                .detach(),
            Err(e) => self.report(Err(e), cx),
        }
    }

    fn remove(&mut self, path: &Path, cx: &mut Context<Self>) {
        let name = vaults::name(path);
        let result = windows::update_settings(|s| {
            s.remove_vault(path);
        })
        .map(|()| format!("Removed {name} from the list. Its files are untouched."));
        self.report(result, cx);
    }

    fn start_rename(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if windows::is_open(&path, cx) {
            self.report(
                Err(format!(
                    "Close the {} window before renaming it.",
                    vaults::name(&path)
                )),
                cx,
            );
            return;
        }
        let name = vaults::name(&path);
        self.rename_input.update(cx, |input, cx| {
            input.set_value(name, window, cx);
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        self.renaming = Some(path);
        self.status = None;
        cx.notify();
    }

    fn finish_rename(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(from) = self.renaming.take() else {
            return;
        };
        let name = self.rename_input.read(cx).value().to_string();
        if windows::is_open(&from, cx) {
            return self.report(Err("Close its window before renaming it.".into()), cx);
        }
        // The window layout is kept per vault path: carry it over.
        let state = app_core::session::default_state_dir();
        let old_session = state.as_ref().map(|d| {
            let root = std::fs::canonicalize(&from).unwrap_or_else(|_| from.clone());
            app_core::session::session_file(d, &root)
        });
        let result = vaults::rename(&from, &name).and_then(|to| {
            if let (Some(dir), Some(old)) = (&state, &old_session) {
                let root = std::fs::canonicalize(&to).unwrap_or_else(|_| to.clone());
                let _ = std::fs::rename(old, app_core::session::session_file(dir, &root));
            }
            windows::update_settings(|s| s.rename_vault(&from, &to))?;
            Ok(format!("Renamed to {}.", vaults::name(&to)))
        });
        self.report(result, cx);
    }

    fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.renaming = None;
        cx.notify();
    }

    fn pick_folder(
        &mut self,
        prompt: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, PathBuf, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let picked = match paths.await {
                Ok(Ok(Some(mut p))) if !p.is_empty() => Ok(p.remove(0)),
                Ok(Ok(_)) | Err(_) => return,
                Ok(Err(e)) => Err(format!("Cannot show the folder picker: {e}")),
            };
            let _ = this.update_in(cx, |this, window, cx| match picked {
                Ok(path) => then(this, path, window, cx),
                Err(e) => this.report(Err(e), cx),
            });
        })
        .detach();
    }

    /// "Open folder as vault": a folder without `.obsidian/` gets an empty
    /// one, as Obsidian does, so both apps treat it as a vault.
    fn open_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_folder("Open as vault", window, cx, |this, path, window, cx| {
            if !vaults::is_vault(&path)
                && let Err(e) = std::fs::create_dir(path.join(".obsidian"))
            {
                return this.report(
                    Err(format!("Cannot make {} a vault: {e}", path.display())),
                    cx,
                );
            }
            this.open(path, window, cx);
        });
    }

    fn choose_parent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_folder("Choose", window, cx, |this, path, _, cx| {
            this.create_parent = Some(path);
            cx.notify();
        });
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.create_name.read(cx).value().to_string();
        let Some(parent) = self.create_parent.clone() else {
            return self.report(Err("Choose where to put the vault.".into()), cx);
        };
        match vaults::create(&parent, name.trim_end_matches(['\r', '\n'])) {
            Ok(path) => {
                self.create_name
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.open(path, window, cx);
            }
            Err(e) => self.report(Err(e), cx),
        }
    }

    /// "Import from Notion": Notion's Markdown & CSV export (`.zip`) becomes
    /// a new vault named `Notion` (`Notion 1`…) in a folder the user picks,
    /// then opens.
    fn import_notion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut picked))) = paths.await else {
                return;
            };
            if picked.is_empty() {
                return;
            }
            let zip = picked.remove(0);
            let _ = this.update_in(cx, |this, window, cx| {
                this.pick_folder(
                    "Create the vault here",
                    window,
                    cx,
                    move |this, parent, window, cx| this.run_notion_import(zip, parent, window, cx),
                );
            });
        })
        .detach();
    }

    fn run_notion_import(
        &mut self,
        zip: PathBuf,
        parent: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.status = Some(("Importing from Notion…".into(), false));
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            let name = import::notion::free_folder(&parent, "Notion");
            let path = vaults::create(&parent, &name)?;
            let vault = vault::Vault::open(&path).map_err(|e| e.to_string())?;
            import::notion::import_into(&zip, &vault, import::notion::Options::default())
                .map(|_| path.clone())
                .map_err(|e| format!("{e} (the new vault is {})", path.display()))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(path) => this.open(path, window, cx),
                Err(e) => this.report(Err(format!("Notion import failed: {e}")), cx),
            });
        })
        .detach();
    }

    fn add_from_obsidian(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let n = paths.len();
        let result = windows::update_settings(|s| {
            for p in &paths {
                s.add_vault(p);
            }
        })
        .map(|()| match n {
            1 => "Added 1 vault from Obsidian.".to_string(),
            n => format!("Added {n} vaults from Obsidian."),
        });
        self.report(result, cx);
    }

    fn render_row(&self, index: usize, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let path = entry.path.clone();
        let exists = !self.missing.iter().any(|m| m == &path);
        let open = windows::is_open(&path, cx);
        let renaming = self
            .renaming
            .as_ref()
            .is_some_and(|r| vaults::same(r, &path));
        let badge = |text: &'static str, color| {
            div()
                .px_1()
                .text_xs()
                .rounded_sm()
                .border_1()
                .border_color(color)
                .text_color(color)
                .child(text)
        };
        let title: AnyElement = if renaming {
            div()
                .flex()
                .gap_1()
                .items_center()
                .child(
                    div()
                        .w(px(220.))
                        .child(Input::new(&self.rename_input).small()),
                )
                .child(
                    Button::new(("rename-ok", index))
                        .primary()
                        .xsmall()
                        .label("Rename")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.finish_rename(window, cx)),
                        ),
                )
                .child(
                    Button::new(("rename-cancel", index))
                        .ghost()
                        .xsmall()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, _, cx| this.cancel_rename(cx))),
                )
                .into_any_element()
        } else {
            div()
                .flex()
                .gap_2()
                .items_center()
                .child(div().font_semibold().child(entry.name()))
                .when(open, |d| d.child(badge("open", theme.green)))
                .when(!exists, |d| d.child(badge("not found", theme.red)))
                .into_any_element()
        };
        let (p_open, p_button, p_rename, p_show, p_remove) = (
            path.clone(),
            path.clone(),
            path.clone(),
            path.clone(),
            path.clone(),
        );
        div()
            .id(("vault", index))
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .rounded_md()
            .when(!renaming, |d| {
                d.cursor_pointer()
                    .hover(|d| d.bg(theme.secondary))
                    .on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.open(p_open.clone(), window, cx)
                        }),
                    )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(title)
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(path.display().to_string()),
                    ),
            )
            .when(!renaming, |d| {
                d.child(
                    Button::new(("vault-rename", index))
                        .ghost()
                        .xsmall()
                        .label("Rename")
                        .tooltip("Rename the vault's folder")
                        .disabled(!exists || open)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.start_rename(p_rename.clone(), window, cx)
                        })),
                )
                .child(
                    Button::new(("vault-show", index))
                        .ghost()
                        .xsmall()
                        .label("Show")
                        .tooltip("Show in the file manager")
                        .disabled(!exists)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.reveal_path(&p_show);
                        })),
                )
                .child(
                    Button::new(("vault-remove", index))
                        .ghost()
                        .xsmall()
                        .label("Remove")
                        .tooltip("Remove from the list (files are kept)")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.remove(&p_remove.clone(), cx)
                        })),
                )
                // The row opens on click too; the button says so.
                .child(
                    Button::new(("vault-open", index))
                        .primary()
                        .xsmall()
                        .label(if open { "Switch to" } else { "Open" })
                        .tooltip("Open this vault in RustNotes")
                        .disabled(!exists)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open(p_button.clone(), window, cx)
                        })),
                )
            })
            .into_any_element()
    }

    fn section(
        title: &'static str,
        text: &'static str,
        body: impl IntoElement,
        cx: &App,
    ) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .pb_4()
            .mb_4()
            .border_b_1()
            .border_color(theme.border)
            .child(div().font_semibold().child(title))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(text),
            )
            .child(body)
    }
}

use gpui::App;

impl Render for Manager {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _ = window;
        let rows: Vec<AnyElement> = self
            .list
            .clone()
            .iter()
            .enumerate()
            .map(|(i, e)| self.render_row(i, e, cx))
            .collect();
        let theme = cx.theme();
        let empty = rows.is_empty();
        let list = div()
            .id("vault-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p_2()
            .when(empty, |d| {
                d.child(
                    div()
                        .p_3()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("No vaults yet. Create one or open a folder on the right."),
                )
            })
            .children(rows);

        let parent = self
            .create_parent
            .as_ref()
            .map_or("(choose a folder)".to_string(), |p| p.display().to_string());
        let create = Self::section(
            "Create new vault",
            "A new folder with an empty .obsidian folder inside.",
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(Input::new(&self.create_name).small())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .truncate()
                                .child(format!("In {parent}")),
                        )
                        .child(
                            Button::new("create-browse")
                                .small()
                                .label("Browse…")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.choose_parent(window, cx)
                                })),
                        )
                        .child(
                            Button::new("create")
                                .primary()
                                .small()
                                .label("Create")
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.create(window, cx)),
                                ),
                        ),
                ),
            cx,
        );
        let open = Self::section(
            "Open folder as vault",
            "Any folder of Markdown files, including an Obsidian vault.",
            Button::new("open-folder")
                .small()
                .label("Open…")
                .on_click(cx.listener(|this, _, window, cx| this.open_folder(window, cx))),
            cx,
        );
        let notion = Self::section(
            "Import from Notion",
            "In Notion, Settings ▸ Export all workspace content as Markdown & CSV, then pick the .zip. It becomes a new vault.",
            Button::new("import-notion")
                .small()
                .label("Import…")
                .on_click(cx.listener(|this, _, window, cx| this.import_notion(window, cx))),
            cx,
        );
        let obsidian = (!self.obsidian.is_empty()).then(|| {
            let all = self.obsidian.clone();
            let items = self.obsidian.iter().enumerate().map(|(i, p)| {
                let one = p.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .truncate()
                            .child(p.display().to_string()),
                    )
                    .child(
                        Button::new(("obsidian-add", i))
                            .ghost()
                            .xsmall()
                            .label("Add")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.add_from_obsidian(vec![one.clone()], cx)
                            })),
                    )
            });
            Self::section(
                "Vaults in Obsidian",
                "Obsidian's own list, read only.",
                div().flex().flex_col().gap_1().children(items).child(
                    Button::new("obsidian-all")
                        .small()
                        .label("Add all")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.add_from_obsidian(all.clone(), cx)
                        })),
                ),
                cx,
            )
        });

        let theme = cx.theme();
        let status = self.status.clone().map(|(text, error)| {
            div()
                .px_4()
                .py_2()
                .text_sm()
                .border_t_1()
                .border_color(theme.border)
                .text_color(if error {
                    theme.red
                } else {
                    theme.muted_foreground
                })
                .child(text)
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            // The app draws the title bar (see `windows::window_options`).
            .child(gpui_component::TitleBar::new().child(div().text_sm().child("Vaults")))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .w(px(460.))
                            .h_full()
                            .flex()
                            .flex_col()
                            .border_r_1()
                            .border_color(theme.border)
                            .bg(theme.sidebar)
                            .child(div().px_4().pt_3().pb_1().font_semibold().child("Vaults"))
                            .child(list),
                    )
                    .child(
                        div()
                            .id("vault-actions")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_y_scroll()
                            .p_4()
                            .child(create)
                            .child(open)
                            .child(notion)
                            .children(obsidian),
                    ),
            )
            .children(status)
    }
}
