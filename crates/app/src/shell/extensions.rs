//! Settings ▸ Extensions (`rustnotes:open-extensions`, Mod+Shift+X): every
//! theme and plugin in one searchable list, like Zed's Extensions page.
//! Filters by kind (all, themes, plugins) and by state (all, installed,
//! not installed). Themes: hover to preview, Use, Duplicate (an editable
//! copy, opened in the Themes tab), Edit and Delete for the user's own.
//! Plugins: on/off, Remove, Install or Update for the ones that come with
//! RustNotes; every install shows what the plugin may do first. The work
//! itself is the Themes and Plugins tabs' (`theme_editor.rs`,
//! `plugin_manager.rs`); this page lists and routes.

use super::Shell;
use super::plugins as host;
use super::shortcuts::Page;
use super::theme::{self, UserThemes};
use app_core::themegen::{Mode, Palette};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement, Rgba, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::switch::Switch;
use gpui_component::{ActiveTheme as _, Sizable as _};
use std::path::PathBuf;

/// Which kinds of extension are listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    All,
    Themes,
    Plugins,
}

/// Which install states are listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Show {
    All,
    Installed,
    NotInstalled,
}

pub(super) struct Extensions {
    pub(super) search: Entity<InputState>,
    kind: Kind,
    show: Show,
    message: Option<(SharedString, bool)>,
    /// The user theme whose Delete was clicked once.
    confirm_delete: Option<String>,
    _subscription: Subscription,
}

impl Extensions {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Extensions {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search extensions…"));
        let sub = cx.subscribe_in(&search, window, |_, _, _: &InputEvent, _, cx| cx.notify());
        Extensions {
            search,
            kind: Kind::All,
            show: Show::All,
            message: None,
            confirm_delete: None,
            _subscription: sub,
        }
    }
}

/// Where a theme comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    BuiltIn,
    Yours,
    Obsidian,
}

impl Source {
    fn label(self) -> &'static str {
        match self {
            Source::BuiltIn => "Built-in",
            Source::Yours => "Yours",
            Source::Obsidian => "Obsidian theme",
        }
    }
}

/// A plugin's state.
enum PluginState {
    /// Installed, with a newer bundled version when there is one.
    Installed {
        dir: PathBuf,
        on: bool,
        update: Option<plugins::Package>,
    },
    /// Comes with RustNotes, not installed.
    Available(plugins::Package),
    /// Installed but its manifest cannot be read.
    Broken { dir: PathBuf, error: String },
}

enum Item {
    Theme {
        name: String,
        source: Source,
        dark: bool,
        swatches: Vec<Hsla>,
    },
    Plugin {
        name: String,
        version: String,
        author: String,
        description: String,
        caps: Vec<&'static str>,
        state: Box<PluginState>,
    },
}

impl Item {
    fn installed(&self) -> bool {
        match self {
            Item::Theme { .. } => true,
            Item::Plugin { state, .. } => !matches!(**state, PluginState::Available(_)),
        }
    }

    fn is_theme(&self) -> bool {
        matches!(self, Item::Theme { .. })
    }

    /// Whether every word of `query` (lower case) is in its text.
    fn matches(&self, query: &str) -> bool {
        let text = match self {
            Item::Theme {
                name, source, dark, ..
            } => format!(
                "{name} theme {} {}",
                source.label(),
                if *dark { "dark" } else { "light" }
            ),
            Item::Plugin {
                name,
                author,
                description,
                ..
            } => format!("{name} plugin {author} {description}"),
        }
        .to_lowercase();
        query.split_whitespace().all(|w| text.contains(w))
    }
}

/// The palette colours shown as a theme's swatches.
const SWATCHES: [&str; 8] = [
    "base", "surface0", "text", "blue", "mauve", "green", "yellow", "red",
];

fn hsla(c: app_core::themegen::Rgb) -> Hsla {
    Rgba {
        r: c.0 as f32 / 255.0,
        g: c.1 as f32 / 255.0,
        b: c.2 as f32 / 255.0,
        a: 1.0,
    }
    .into()
}

impl Shell {
    fn extensions(&mut self) -> Option<&mut Extensions> {
        self.shortcuts.as_mut().map(|s| &mut s.extensions)
    }

    /// Moves the Themes and Plugins tabs' last message to this page.
    fn take_extension_messages(&mut self) {
        let Some(s) = self.shortcuts.as_mut() else {
            return;
        };
        if let Some(m) = s.plugins.message.take().or_else(|| s.themes.message.take()) {
            s.extensions.message = Some(m);
        }
    }

    /// Every theme and plugin, themes first, each group by name.
    fn extension_items(&self, cx: &gpui::App) -> Vec<Item> {
        let user: Vec<String> = UserThemes::get(cx).names().map(str::to_string).collect();
        let mut themes: Vec<Item> = theme::all_names(cx)
            .into_iter()
            .map(|name| {
                let source = if user.contains(&name) {
                    Source::Yours
                } else if Palette::built_in(&name).is_some() || name.starts_with("Default ") {
                    Source::BuiltIn
                } else {
                    Source::Obsidian
                };
                let palette = self.palette_of(&name, cx);
                let dark = palette.as_ref().map_or_else(
                    || theme::find(&name, cx).is_some_and(|c| c.mode.is_dark()),
                    |p| p.mode == Mode::Dark,
                );
                let swatches = palette
                    .map(|p| SWATCHES.iter().map(|k| hsla(p.get(k))).collect())
                    .unwrap_or_default();
                Item::Theme {
                    name,
                    source,
                    dark,
                    swatches,
                }
            })
            .collect();
        themes.sort_by_key(|t| match t {
            Item::Theme { name, .. } => name.to_lowercase(),
            Item::Plugin { .. } => String::new(),
        });

        let disabled = host::disabled();
        let installed = host::plugins_dir()
            .map(|d| plugins::installed(&d))
            .unwrap_or_default();
        let bundled = plugins::bundled();
        let describe = |m: &plugins::Manifest| -> Vec<&'static str> {
            m.capabilities.iter().map(|c| c.describe()).collect()
        };
        let mut plugins: Vec<Item> = Vec::new();
        let mut installed_ids: Vec<String> = Vec::new();
        for item in installed {
            match item.manifest {
                Ok(m) => {
                    installed_ids.push(m.id.clone());
                    let update = bundled
                        .iter()
                        .find(|b| b.manifest.id == m.id && b.manifest.version != m.version)
                        .cloned();
                    plugins.push(Item::Plugin {
                        caps: describe(&m),
                        state: Box::new(PluginState::Installed {
                            dir: item.dir,
                            on: !disabled.contains(&m.id),
                            update,
                        }),
                        name: m.name,
                        version: m.version,
                        author: m.author,
                        description: m.description,
                    });
                }
                Err(error) => plugins.push(Item::Plugin {
                    name: item
                        .dir
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    version: String::new(),
                    author: String::new(),
                    description: String::new(),
                    caps: Vec::new(),
                    state: Box::new(PluginState::Broken {
                        dir: item.dir,
                        error,
                    }),
                }),
            }
        }
        for p in bundled {
            if !installed_ids.contains(&p.manifest.id) {
                let m = p.manifest.clone();
                plugins.push(Item::Plugin {
                    caps: describe(&m),
                    name: m.name,
                    version: m.version,
                    author: m.author,
                    description: m.description,
                    state: Box::new(PluginState::Available(p)),
                });
            }
        }
        plugins.sort_by_key(|p| match p {
            Item::Plugin { name, .. } => name.to_lowercase(),
            Item::Theme { .. } => String::new(),
        });
        themes.extend(plugins);
        themes
    }

    fn set_extension_filter(
        &mut self,
        kind: Option<Kind>,
        show: Option<Show>,
        cx: &mut Context<Self>,
    ) {
        if let Some(e) = self.extensions() {
            if let Some(k) = kind {
                e.kind = k;
            }
            if let Some(s) = show {
                e.show = s;
            }
        }
        cx.notify();
    }

    /// Makes an editable copy of `name` and opens it in the Themes tab.
    fn duplicate_theme(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.end_theme_preview(cx);
        self.new_theme(Some(name), window, cx);
        self.open_settings(Page::Themes, window, cx);
    }

    fn edit_theme(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.end_theme_preview(cx);
        self.select_theme_for_editing(Some(name), window, cx);
        self.open_settings(Page::Themes, window, cx);
    }

    /// Deletes one of the user's themes on the second click.
    fn delete_user_theme(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(e) = self.extensions() else {
            return;
        };
        if e.confirm_delete.as_deref() != Some(name.as_str()) {
            e.confirm_delete = Some(name);
            cx.notify();
            return;
        }
        e.confirm_delete = None;
        let Some(file) = UserThemes::get(cx)
            .files
            .iter()
            .find(|f| f.name == name)
            .map(|f| f.file.clone())
        else {
            return;
        };
        self.end_theme_preview(cx);
        let message = match std::fs::remove_file(&file) {
            Ok(()) => {
                UserThemes::reload(cx);
                if cx.theme().theme_name().as_ref() == name {
                    self.choose_theme(Some(theme::DEFAULT_THEME.to_string()), cx);
                }
                (format!("Deleted {name}.").into(), false)
            }
            Err(e) => (format!("Cannot delete {name}: {e}").into(), true),
        };
        if let Some(e) = self.extensions() {
            e.message = Some(message);
        }
        cx.notify();
    }

    /// Asks to confirm installing `package` (its permissions are shown).
    fn ask_install(&mut self, package: plugins::Package, cx: &mut Context<Self>) {
        if let Some(s) = self.shortcuts.as_mut() {
            s.plugins.pending = Some(package);
            s.plugins.message = None;
            s.extensions.message = None;
        }
        cx.notify();
    }

    pub(super) fn render_extensions(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(state) = self.shortcuts.as_ref() else {
            return div().into_any_element();
        };
        let ext = &state.extensions;
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let query = ext.search.read(cx).value().trim().to_lowercase();
        let current = cx.theme().theme_name().to_string();
        let items: Vec<Item> = self
            .extension_items(cx)
            .into_iter()
            .filter(|i| match ext.kind {
                Kind::All => true,
                Kind::Themes => i.is_theme(),
                Kind::Plugins => !i.is_theme(),
            })
            .filter(|i| match ext.show {
                Show::All => true,
                Show::Installed => i.installed(),
                Show::NotInstalled => !i.installed(),
            })
            .filter(|i| i.matches(&query))
            .collect();

        let chip = |id: &'static str, label: &'static str, active: bool| {
            div()
                .id(id)
                .px_2()
                .py(px(2.))
                .rounded_md()
                .text_sm()
                .cursor_pointer()
                .border_1()
                .border_color(if active { theme.primary } else { theme.border })
                .when(active, |d| d.bg(theme.primary.opacity(0.15)))
                .text_color(if active { theme.foreground } else { muted })
                .hover(|d| d.text_color(theme.foreground))
                .child(label)
        };
        let kind_chip = |id: &'static str, label: &'static str, k: Kind| {
            chip(id, label, ext.kind == k).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                    this.set_extension_filter(Some(k), None, cx)
                }),
            )
        };
        let show_chip = |id: &'static str, label: &'static str, s: Show| {
            chip(id, label, ext.show == s).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                    this.set_extension_filter(None, Some(s), cx)
                }),
            )
        };
        let badge = |text: String| {
            div()
                .px(px(6.))
                .rounded_sm()
                .text_xs()
                .text_color(muted)
                .bg(theme.secondary)
                .child(text)
        };

        let header = div()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .border_t_1()
            .border_color(theme.border)
            .child(Input::new(&ext.search).small())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(kind_chip("ext-kind-all", "All", Kind::All))
                    .child(kind_chip("ext-kind-themes", "Themes", Kind::Themes))
                    .child(kind_chip("ext-kind-plugins", "Plugins", Kind::Plugins))
                    .child(div().w(px(16.)))
                    .child(show_chip("ext-show-all", "Any", Show::All))
                    .child(show_chip(
                        "ext-show-installed",
                        "Installed",
                        Show::Installed,
                    ))
                    .child(show_chip(
                        "ext-show-available",
                        "Not installed",
                        Show::NotInstalled,
                    ))
                    .child(div().flex_1())
                    .child(
                        Button::new("ext-install-zip")
                            .small()
                            .ghost()
                            .label("Install plugin…")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.pick_plugin(true, window, cx)
                            })),
                    )
                    .child(
                        Button::new("ext-import-theme")
                            .small()
                            .ghost()
                            .label("Import theme…")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.import_theme(window, cx)),
                            ),
                    ),
            );

        let mut list = div()
            .id("extensions-list")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_2()
            .px_3()
            .pb_3()
            .overflow_y_scroll();

        let message = ext
            .message
            .clone()
            .or_else(|| state.plugins.message.clone())
            .or_else(|| state.themes.message.clone());
        if let Some((text, error)) = message {
            list = list.child(
                div()
                    .text_sm()
                    .text_color(if error { theme.danger } else { muted })
                    .child(text),
            );
        }

        // A plugin waiting for its install to be confirmed.
        if let Some(p) = &state.plugins.pending {
            let m = &p.manifest;
            let caps: Vec<&'static str> = m.capabilities.iter().map(|c| c.describe()).collect();
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.ring)
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(format!("Install {} {}?", m.name, m.version)),
                    )
                    .child(div().text_sm().child(if caps.is_empty() {
                        "It asks for no permissions.".to_string()
                    } else {
                        "It will be able to:".to_string()
                    }))
                    .children(
                        caps.into_iter()
                            .map(|c| div().text_xs().text_color(muted).child(format!("• {c}"))),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .pt_1()
                            .child(
                                Button::new("ext-confirm-install")
                                    .small()
                                    .primary()
                                    .label("Install")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.install_pending(cx);
                                        this.take_extension_messages();
                                    })),
                            )
                            .child(
                                Button::new("ext-cancel-install")
                                    .small()
                                    .ghost()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(s) = this.shortcuts.as_mut() {
                                            s.plugins.pending = None;
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        if items.is_empty() {
            list = list.child(
                div()
                    .pt_4()
                    .text_sm()
                    .text_color(muted)
                    .child("Nothing matches. Try another search or filter."),
            );
        }

        for (i, item) in items.into_iter().enumerate() {
            let card = div()
                .id(("extension", i))
                .flex()
                .items_center()
                .gap_3()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.35));
            let title = |name: String, extra: Option<String>| {
                div()
                    .flex()
                    .items_baseline()
                    .gap_2()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(name))
                    .when_some(extra, |d, e| {
                        d.child(div().text_xs().text_color(muted).child(e))
                    })
            };
            match item {
                Item::Theme {
                    name,
                    source,
                    dark,
                    swatches,
                } => {
                    let in_use = name == current;
                    let hover_name = name.clone();
                    let (use_name, dup_name, edit_name, del_name) =
                        (name.clone(), name.clone(), name.clone(), name.clone());
                    let confirm = ext.confirm_delete.as_deref() == Some(name.as_str());
                    let strip = div().flex().rounded_sm().overflow_hidden().children(
                        swatches
                            .into_iter()
                            .map(|c| div().w(px(14.)).h(px(22.)).bg(c)),
                    );
                    list = list.child(
                        card.when(in_use, |d| d.border_color(theme.primary))
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if *hovered {
                                    this.preview_theme(Some(hover_name.clone()), cx);
                                } else {
                                    this.end_theme_preview_soon(cx);
                                }
                            }))
                            .child(strip)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(title(name, None))
                                    .child(
                                        div()
                                            .flex()
                                            .gap_1()
                                            .child(badge("Theme".into()))
                                            .child(badge(
                                                if dark { "Dark" } else { "Light" }.into(),
                                            ))
                                            .child(badge(source.label().into())),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Button::new(("ext-dup", i))
                                            .small()
                                            .ghost()
                                            .label("Duplicate")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.duplicate_theme(dup_name.clone(), window, cx)
                                            })),
                                    )
                                    .when(source == Source::Yours, |d| {
                                        d.child(
                                            Button::new(("ext-edit", i))
                                                .small()
                                                .ghost()
                                                .label("Edit")
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.edit_theme(
                                                            edit_name.clone(),
                                                            window,
                                                            cx,
                                                        )
                                                    },
                                                )),
                                        )
                                        .child(
                                            Button::new(("ext-del", i))
                                                .small()
                                                .ghost()
                                                .when(confirm, |b| b.danger())
                                                .label(if confirm { "Delete?" } else { "Delete" })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.delete_user_theme(del_name.clone(), cx)
                                                })),
                                        )
                                    })
                                    .child(
                                        div().w(px(84.)).flex().justify_end().child(
                                            Button::new(("ext-use", i))
                                                .small()
                                                .when(!in_use, |b| b.primary())
                                                .when(in_use, |b| b.ghost())
                                                .label(if in_use { "In use" } else { "Use" })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if !in_use {
                                                        this.choose_theme(
                                                            Some(use_name.clone()),
                                                            cx,
                                                        );
                                                    }
                                                })),
                                        ),
                                    ),
                            ),
                    );
                }
                Item::Plugin {
                    name,
                    version,
                    author,
                    description,
                    caps,
                    state: plugin,
                } => {
                    let plugin = *plugin;
                    let extra = match (version.is_empty(), author.is_empty()) {
                        (true, _) => None,
                        (false, true) => Some(version.clone()),
                        (false, false) => Some(format!("{version} · by {author}")),
                    };
                    let source = match &plugin {
                        PluginState::Available(_) => "Comes with RustNotes",
                        PluginState::Installed { .. } => "Installed",
                        PluginState::Broken { .. } => "Cannot load",
                    };
                    let info = div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(title(name.clone(), extra))
                        .when(!description.is_empty(), |d| {
                            d.child(div().text_sm().child(description))
                        })
                        .when(!caps.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(format!("Can: {}", caps.join("; "))),
                            )
                        })
                        .when_some(
                            match &plugin {
                                PluginState::Broken { error, .. } => Some(error.clone()),
                                _ => None,
                            },
                            |d, e| d.child(div().text_xs().text_color(theme.danger).child(e)),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_1()
                                .child(badge("Plugin".into()))
                                .child(badge(source.into())),
                        );
                    let actions = match plugin {
                        PluginState::Available(package) => div().child(
                            Button::new(("ext-install", i))
                                .small()
                                .primary()
                                .label("Install")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.ask_install(package.clone(), cx)
                                })),
                        ),
                        PluginState::Installed { dir, on, update } => {
                            let confirm = state.plugins.confirm_remove.as_ref() == Some(&dir);
                            let id = plugins::Manifest::parse(
                                &std::fs::read_to_string(dir.join("manifest.json"))
                                    .unwrap_or_default(),
                            )
                            .map(|m| m.id)
                            .unwrap_or_default();
                            let remove_name = name.clone();
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .when_some(update, |d, package| {
                                    d.child(
                                        Button::new(("ext-update", i))
                                            .small()
                                            .primary()
                                            .label("Update")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.ask_install(package.clone(), cx)
                                            })),
                                    )
                                })
                                .child(
                                    Button::new(("ext-remove", i))
                                        .small()
                                        .ghost()
                                        .when(confirm, |b| b.danger())
                                        .label(if confirm { "Remove?" } else { "Remove" })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.remove_plugin(
                                                dir.clone(),
                                                remove_name.clone(),
                                                cx,
                                            );
                                            this.take_extension_messages();
                                        })),
                                )
                                .child(Switch::new(("ext-on", i)).checked(on).small().on_click(
                                    cx.listener(move |this, checked: &bool, _, cx| {
                                        this.set_plugin_enabled(id.clone(), *checked, cx);
                                        this.take_extension_messages();
                                    }),
                                ))
                        }
                        PluginState::Broken { dir, .. } => {
                            let confirm = state.plugins.confirm_remove.as_ref() == Some(&dir);
                            div().child(
                                Button::new(("ext-remove", i))
                                    .small()
                                    .ghost()
                                    .when(confirm, |b| b.danger())
                                    .label(if confirm { "Remove?" } else { "Remove" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_plugin(dir.clone(), name.clone(), cx);
                                        this.take_extension_messages();
                                    })),
                            )
                        }
                    };
                    list = list.child(card.child(info).child(actions));
                }
            }
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(list)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .into_any_element()
    }
}
