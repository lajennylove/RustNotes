//! Settings ▸ Plugins: the installed plugins (on/off, remove, open the
//! folder), plugins bundled with the app (Cover image) and installing one
//! from a folder or a `.zip`. Every install is checked first
//! (`plugins::Package`) and shows what the plugin will be allowed to do
//! before anything is copied. Changes reload the plugins in every window.

use super::Shell;
use super::plugins as host;
use app_core::settings::Settings;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement,
    PathPromptOptions, SharedString, StatefulInteractiveElement as _, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme as _, Sizable as _};
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct PluginManager {
    installed: Vec<plugins::Installed>,
    /// A checked plugin waiting for the user to confirm the install.
    pub(super) pending: Option<plugins::Package>,
    pub(super) message: Option<(SharedString, bool)>,
    /// The folder of the plugin whose Remove was clicked once.
    pub(super) confirm_remove: Option<PathBuf>,
}

impl PluginManager {
    pub(super) fn new() -> PluginManager {
        let mut m = PluginManager::default();
        m.refresh();
        m
    }

    fn refresh(&mut self) {
        self.installed = host::plugins_dir()
            .map(|d| plugins::installed(&d))
            .unwrap_or_default();
    }
}

impl Shell {
    fn manager(&mut self) -> Option<&mut PluginManager> {
        self.shortcuts.as_mut().map(|s| &mut s.plugins)
    }

    fn plugin_message(&mut self, text: impl Into<SharedString>, error: bool) {
        if let Some(m) = self.manager() {
            m.message = Some((text.into(), error));
        }
    }

    /// Picks a plugin folder or `.zip`, checks it on the background
    /// executor and asks to confirm.
    pub(super) fn pick_plugin(&mut self, zip: bool, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: zip,
            directories: !zip,
            multiple: false,
            prompt: Some("Install plugin".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut picked))) = paths.await else {
                return;
            };
            if picked.is_empty() {
                return;
            }
            let path = picked.remove(0);
            let package = cx
                .background_executor()
                .spawn(async move {
                    if zip {
                        let bytes =
                            std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                        plugins::Package::from_zip(&bytes)
                    } else {
                        plugins::Package::from_dir(&path)
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                match package {
                    Ok(p) => {
                        if let Some(m) = this.manager() {
                            m.pending = Some(p);
                            m.message = None;
                        }
                    }
                    Err(e) => this.plugin_message(format!("Not installed: {e}"), true),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn install_pending(&mut self, cx: &mut Context<Self>) {
        let Some(package) = self.manager().and_then(|m| m.pending.take()) else {
            return;
        };
        let Some(dir) = host::plugins_dir() else {
            return;
        };
        let name = package.manifest.name.clone();
        match package.install(&dir) {
            Ok(_) => {
                // A plugin installed again is on, even if it was off before.
                let id = package.manifest.id.clone();
                let _ = crate::windows::update_settings(|s: &mut Settings| {
                    s.set_plugin_enabled(&id, true)
                });
                host::reload(cx);
                self.plugin_message(format!("Installed {name}."), false);
            }
            Err(e) => self.plugin_message(format!("Cannot install {name}: {e}"), true),
        }
        if let Some(m) = self.manager() {
            m.refresh();
        }
        cx.notify();
    }

    pub(super) fn set_plugin_enabled(&mut self, id: String, on: bool, cx: &mut Context<Self>) {
        if let Err(e) =
            crate::windows::update_settings(|s: &mut Settings| s.set_plugin_enabled(&id, on))
        {
            self.plugin_message(format!("Cannot save the setting: {e}"), true);
        }
        host::reload(cx);
        cx.notify();
    }

    pub(super) fn remove_plugin(&mut self, dir: PathBuf, name: String, cx: &mut Context<Self>) {
        let Some(m) = self.manager() else {
            return;
        };
        if m.confirm_remove.as_ref() != Some(&dir) {
            m.confirm_remove = Some(dir);
            cx.notify();
            return;
        }
        m.confirm_remove = None;
        let Some(plugins_dir) = host::plugins_dir() else {
            return;
        };
        match plugins::remove(&plugins_dir, &dir) {
            Ok(()) => {
                host::reload(cx);
                self.plugin_message(format!("Removed {name}."), false);
            }
            Err(e) => self.plugin_message(format!("Cannot remove {name}: {e}"), true),
        }
        if let Some(m) = self.manager() {
            m.refresh();
        }
        cx.notify();
    }

    pub(super) fn render_plugin_manager(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(state) = self.shortcuts.as_ref().map(|s| &s.plugins) else {
            return div().into_any_element();
        };
        let theme = cx.theme().clone();
        let loaded = host::host(cx);
        let disabled = host::disabled();
        let muted = theme.muted_foreground;
        let caps = |list: &[plugins::Capability]| {
            if list.is_empty() {
                return div()
                    .text_xs()
                    .text_color(muted)
                    .child("Asks for no permissions.");
            }
            div().flex().flex_col().children(list.iter().map(|c| {
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("• {}", c.describe()))
            }))
        };
        let section = |text: &'static str| {
            div()
                .pt_3()
                .pb_1()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(muted)
                .child(text)
        };
        let card = || {
            div()
                .flex()
                .gap_3()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
        };
        let mut body = div()
            .id("plugin-manager")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .overflow_y_scroll()
            .border_t_1()
            .border_color(theme.border);
        body = body.child(
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("plugin-install-zip")
                        .small()
                        .primary()
                        .label("Install from .zip…")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.pick_plugin(true, window, cx)),
                        ),
                )
                .child(
                    Button::new("plugin-install-folder")
                        .small()
                        .label("Install from folder…")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.pick_plugin(false, window, cx)),
                        ),
                )
                .child(
                    Button::new("plugin-open-folder")
                        .small()
                        .ghost()
                        .label("Open plugins folder")
                        .on_click(cx.listener(|this, _, _, cx| this.open_plugins_folder(cx))),
                ),
        );
        body = body.child(div().text_xs().text_color(muted).child(
            "Plugins are WebAssembly modules that run in a sandbox: they only get what \
                     they ask for below, and never change files themselves. Obsidian's JavaScript \
                     plugins do not run in RustNotes.",
        ));
        if let Some((text, error)) = state.message.clone() {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(if error { theme.danger } else { muted })
                    .child(text),
            );
        }
        if let Some(p) = &state.pending {
            let m = &p.manifest;
            let replaces = state
                .installed
                .iter()
                .find(|i| i.manifest.as_ref().is_ok_and(|x| x.id == m.id))
                .and_then(|i| i.manifest.as_ref().ok())
                .map(|old| format!("This replaces version {} that is installed.", old.version));
            body = body.child(
                card()
                    .border_color(theme.ring)
                    .flex_col()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(format!("Install {} {}?", m.name, m.version)),
                    )
                    .when(!m.description.is_empty(), |d| {
                        d.child(div().text_sm().child(m.description.clone()))
                    })
                    .child(div().text_sm().child("It will be able to:"))
                    .child(caps(&m.capabilities))
                    .when_some(replaces, |d, r| {
                        d.child(div().text_xs().text_color(muted).child(r))
                    })
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("plugin-confirm")
                                    .small()
                                    .primary()
                                    .label("Install")
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.install_pending(cx)),
                                    ),
                            )
                            .child(
                                Button::new("plugin-cancel")
                                    .small()
                                    .ghost()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(m) = this.manager() {
                                            m.pending = None;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        body = body.child(section("INSTALLED"));
        if state.installed.is_empty() {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("No plugins yet. Install one below or from a .zip."),
            );
        }
        for (i, item) in state.installed.iter().enumerate() {
            let folder = item
                .dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let dir = item.dir.clone();
            let open_dir = item.dir.clone();
            let confirm = state.confirm_remove.as_ref() == Some(&item.dir);
            match &item.manifest {
                Ok(m) => {
                    let on = !disabled.contains(&m.id);
                    let error = loaded
                        .errors
                        .iter()
                        .find(|(f, _)| *f == folder)
                        .map(|(_, e)| e.clone());
                    let commands = loaded
                        .plugin(&m.id)
                        .map(|p| p.commands.len())
                        .unwrap_or_default();
                    let id = m.id.clone();
                    let name = m.name.clone();
                    let by = if m.author.is_empty() {
                        String::new()
                    } else {
                        format!(" · {}", m.author)
                    };
                    body = body.child(
                        card()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .items_baseline()
                                            .child(
                                                div()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .child(m.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child(format!("{}{by}", m.version)),
                                            ),
                                    )
                                    .when(!m.description.is_empty(), |d| {
                                        d.child(div().text_sm().child(m.description.clone()))
                                    })
                                    .child(caps(&m.capabilities))
                                    .when(commands > 0, |d| {
                                        d.child(div().text_xs().text_color(muted).child(format!(
                                            "{commands} command{} in the command palette",
                                            if commands == 1 { "" } else { "s" }
                                        )))
                                    })
                                    .when_some(error, |d, e| {
                                        d.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.danger)
                                                .child(format!("Not loaded: {e}")),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_end()
                                    .gap_2()
                                    .child(
                                        Switch::new(("plugin-on", i)).checked(on).small().on_click(
                                            cx.listener(move |this, checked: &bool, _, cx| {
                                                this.set_plugin_enabled(id.clone(), *checked, cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap_1()
                                            .child(
                                                Button::new(("plugin-folder", i))
                                                    .xsmall()
                                                    .ghost()
                                                    .label("Folder")
                                                    .on_click(cx.listener(move |_, _, _, cx| {
                                                        cx.open_with_system(&open_dir)
                                                    })),
                                            )
                                            .child(
                                                Button::new(("plugin-remove", i))
                                                    .xsmall()
                                                    .danger()
                                                    .label(if confirm {
                                                        "Click again to remove"
                                                    } else {
                                                        "Remove"
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.remove_plugin(
                                                                dir.clone(),
                                                                name.clone(),
                                                                cx,
                                                            )
                                                        },
                                                    )),
                                            ),
                                    ),
                            ),
                    );
                }
                Err(e) => {
                    body = body.child(
                        card()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div().font_weight(gpui::FontWeight::SEMIBOLD).child(folder),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.danger)
                                            .child(format!("Not loaded: {e}")),
                                    ),
                            )
                            .child(
                                Button::new(("plugin-remove", i))
                                    .xsmall()
                                    .danger()
                                    .label(if confirm {
                                        "Click again to remove"
                                    } else {
                                        "Remove"
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_plugin(dir.clone(), folder_name(&dir), cx)
                                    })),
                            ),
                    );
                }
            }
        }

        body = body.child(section("COMES WITH RUSTNOTES"));
        for (i, p) in plugins::bundled().into_iter().enumerate() {
            let m = p.manifest.clone();
            let installed = state
                .installed
                .iter()
                .filter_map(|x| x.manifest.as_ref().ok())
                .find(|x| x.id == m.id)
                .map(|x| x.version.clone());
            let label = match &installed {
                None => "Install",
                Some(v) if *v != m.version => "Update",
                Some(_) => "Installed",
            };
            let done = label == "Installed";
            body = body.child(
                card()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .items_baseline()
                                    .child(
                                        div()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(m.name.clone()),
                                    )
                                    .child(
                                        div().text_xs().text_color(muted).child(m.version.clone()),
                                    ),
                            )
                            .child(div().text_sm().child(m.description.clone())),
                    )
                    .child(
                        div().w(px(110.)).flex().justify_end().child(
                            Button::new(("plugin-bundled", i))
                                .small()
                                .when(!done, |b| b.primary())
                                .when(done, |b| b.ghost())
                                .label(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if done {
                                        return;
                                    }
                                    if let Some(m) = this.manager() {
                                        m.pending = Some(p.clone());
                                        m.message = None;
                                    }
                                    cx.notify();
                                })),
                        ),
                    ),
            );
        }
        body.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .into_any_element()
    }
}

fn folder_name(dir: &std::path::Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}
