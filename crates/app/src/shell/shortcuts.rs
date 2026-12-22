//! The Settings window: Hotkeys (here), Extensions (`extensions.rs`),
//! Themes (`theme_editor.rs`), Plugins (`plugin_manager.rs`) and About
//! (`about.rs`), one tab each.
//!
//! Settings — Hotkeys (`app:open-settings`, Mod+,): every command with its
//! hotkeys; remove one (×), record a new one (+, then press the keys) or
//! go back to the default (↺). Keys are recorded portably (`Mod` is Ctrl on
//! Windows and Linux, Cmd on macOS) and saved to the vault's
//! `.obsidian/hotkeys.json`, the file Obsidian reads, rereading it and
//! checking its etag before each write. Hotkeys used by more than one
//! command are shown in red.

use super::Shell;
use app_core::commands::COMMANDS;
use app_core::hotkeys::{self, Hotkey, KeyPress, Keymap};
use gpui::AppContext as _;
use gpui::{
    AnyElement, Context, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement as _, Styled, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};

const FILE: &str = "hotkeys.json";

/// The Settings window's tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Page {
    Hotkeys,
    Extensions,
    Themes,
    Plugins,
    About,
}

pub(super) struct Shortcuts {
    pub(super) page: Page,
    pub(super) themes: super::theme_editor::ThemeEditor,
    pub(super) plugins: super::plugin_manager::PluginManager,
    pub(super) extensions: super::extensions::Extensions,
    filter: Entity<InputState>,
    /// The command whose new hotkey is being recorded.
    recording: Option<&'static str>,
    message: Option<SharedString>,
    _subscription: gpui::Subscription,
}

impl Shell {
    pub(super) fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(Page::Hotkeys, window, cx);
    }

    /// Opens the Settings window on `page` (or switches to it).
    pub(super) fn open_settings(
        &mut self,
        page: Page,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.shortcuts.is_none() {
            // Pick up changes made elsewhere (Obsidian, git) since startup.
            self.reload_keymap();
            let filter =
                cx.new(|cx| InputState::new(window, cx).placeholder("Filter commands or keys…"));
            let sub = cx.subscribe_in(&filter, window, |_, _, _: &InputEvent, _, cx| cx.notify());
            let themes = super::theme_editor::ThemeEditor::new(window, cx);
            let extensions = super::extensions::Extensions::new(window, cx);
            self.overlay = None;
            self.shortcuts = Some(Shortcuts {
                page,
                themes,
                plugins: super::plugin_manager::PluginManager::new(),
                extensions,
                filter,
                recording: None,
                message: None,
                _subscription: sub,
            });
            let current = gpui_component::ActiveTheme::theme(&**cx)
                .theme_name()
                .to_string();
            self.select_theme_for_editing(Some(current), window, cx);
        }
        if let Some(s) = self.shortcuts.as_mut() {
            s.page = page;
            s.recording = None;
            if page == Page::Hotkeys {
                let filter = s.filter.clone();
                filter.update(cx, |input, cx| input.focus(window, cx));
            } else if page == Page::Extensions {
                let search = s.extensions.search.clone();
                search.update(cx, |input, cx| input.focus(window, cx));
            } else {
                // Keys (Esc) still reach the window while no input has focus.
                self.focus.focus(window, cx);
            }
        }
        cx.notify();
    }

    fn close_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A theme hovered on the Extensions page is only a preview.
        self.end_theme_preview(cx);
        self.shortcuts = None;
        self.focus_active_editor(window, cx);
        cx.notify();
    }

    /// Rereads hotkeys.json into the keymap.
    pub(super) fn reload_keymap(&mut self) -> Option<vault::FileContent> {
        let current = self.vault.read_config(FILE).ok().flatten();
        let text = current
            .as_ref()
            .map(|c| String::from_utf8_lossy(&c.bytes).into_owned());
        self.keymap = Keymap::new(text.as_deref(), cfg!(target_os = "macos")).0;
        current
    }

    /// Keys pressed while the hotkeys editor is open; `true` when used.
    pub(super) fn shortcuts_key(
        &mut self,
        press: &KeyPress,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self.shortcuts.as_mut() else {
            return false;
        };
        let plain = !press.ctrl && !press.meta && !press.alt && !press.shift;
        if state.page != Page::Hotkeys {
            if press.key == "escape" && plain {
                self.close_shortcuts(window, cx);
                return true;
            }
            return false;
        }
        let Some(command) = state.recording else {
            if press.key == "escape" && plain {
                self.close_shortcuts(window, cx);
                return true;
            }
            // Typing goes to the filter; commands are off while editing.
            return false;
        };
        if press.key == "escape" && plain {
            state.recording = None;
            state.message = None;
            cx.notify();
            return true;
        }
        let Some(hotkey) = Hotkey::from_press(press, self.keymap.is_mac()) else {
            // A modifier on its own: wait for the rest.
            return true;
        };
        state.recording = None;
        let mut keys = self.keymap.hotkeys(command).to_vec();
        if !keys
            .iter()
            .any(|h| h.same_keys(&hotkey, self.keymap.is_mac()))
        {
            keys.push(hotkey.clone());
        }
        let others = self.keymap.conflicts(&hotkey, command);
        self.save_hotkeys(command, Some(keys), cx);
        if !others.is_empty()
            && let Some(state) = self.shortcuts.as_mut()
            && state.message.is_none()
        {
            let names: Vec<&str> = others.iter().map(|id| command_name(id)).collect();
            state.message = Some(
                format!(
                    "{} is also used by: {}",
                    hotkey.label(self.keymap.is_mac()),
                    names.join(", ")
                )
                .into(),
            );
        }
        cx.notify();
        true
    }

    /// Writes `command`'s hotkeys (`None`: back to the default).
    fn save_hotkeys(&mut self, command: &str, keys: Option<Vec<Hotkey>>, cx: &mut Context<Self>) {
        let current = self.reload_keymap();
        let text = current
            .as_ref()
            .map(|c| String::from_utf8_lossy(&c.bytes).into_owned());
        let out = hotkeys::write_override(text.as_deref(), command, keys.as_deref());
        let etag = current.as_ref().map(|c| c.etag.as_str());
        let message = match self.vault.write_config(FILE, out.as_bytes(), etag) {
            Ok(_) => {
                self.reload_keymap();
                None
            }
            Err(e) => Some(format!("Cannot save hotkeys.json: {e}").into()),
        };
        if let Some(state) = self.shortcuts.as_mut() {
            state.message = message;
        }
        cx.notify();
    }

    pub(super) fn render_shortcuts(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(state) = self.shortcuts.as_ref() else {
            return div().into_any_element();
        };
        match state.page {
            Page::Hotkeys => {}
            Page::About => {
                let body = self.render_about(cx);
                return self.render_settings_frame(Page::About, body, cx);
            }
            Page::Extensions => {
                let body = self.render_extensions(cx);
                return self.render_settings_frame(Page::Extensions, body, cx);
            }
            Page::Themes => {
                let body = self.render_theme_editor(cx);
                return self.render_settings_frame(Page::Themes, body, cx);
            }
            Page::Plugins => {
                let body = self.render_plugin_manager(cx);
                return self.render_settings_frame(Page::Plugins, body, cx);
            }
        }
        let theme = cx.theme();
        let mac = self.keymap.is_mac();
        let query = state.filter.read(cx).value().trim().to_lowercase();
        let rows = COMMANDS
            .iter()
            .filter(|c| {
                query.is_empty()
                    || c.name.to_lowercase().contains(&query)
                    || c.id.contains(&query)
                    || self
                        .keymap
                        .hotkeys(c.id)
                        .iter()
                        .any(|h| h.label(mac).to_lowercase().contains(&query))
            })
            .map(|c| {
                let id = c.id;
                let recording = state.recording == Some(id);
                let chips = self.keymap.hotkeys(id).iter().enumerate().map(|(i, h)| {
                    let clash = !self.keymap.conflicts(h, id).is_empty();
                    div()
                        .id(SharedString::from(format!("hk-{id}-{i}")))
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .rounded_sm()
                        .border_1()
                        .border_color(if clash { theme.danger } else { theme.border })
                        .when(clash, |d| d.text_color(theme.danger))
                        .text_xs()
                        .child(h.label(mac))
                        .child(
                            div()
                                .id(SharedString::from(format!("hk-x-{id}-{i}")))
                                .text_color(theme.muted_foreground)
                                .hover(|d| d.text_color(theme.foreground))
                                .cursor_pointer()
                                .child("×")
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                                        let mut keys = this.keymap.hotkeys(id).to_vec();
                                        if i < keys.len() {
                                            keys.remove(i);
                                        }
                                        this.save_hotkeys(id, Some(keys), cx);
                                    }),
                                ),
                        )
                });
                let custom = self.keymap.is_custom(id);
                let button = |key: String, label: &'static str, tip: &'static str| {
                    div()
                        .id(SharedString::from(key))
                        .px_2()
                        .rounded_sm()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .hover(|d| d.bg(theme.secondary_hover).text_color(theme.foreground))
                        .cursor_pointer()
                        .child(label)
                        .tooltip(move |window, cx| {
                            gpui_component::tooltip::Tooltip::new(tip).build(window, cx)
                        })
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .when(recording, |d| d.bg(theme.secondary))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().text_sm().child(c.name))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(id)),
                    )
                    .children(chips)
                    .when(recording, |d| {
                        d.child(
                            div()
                                .px_2()
                                .rounded_sm()
                                .border_1()
                                .border_color(theme.ring)
                                .text_xs()
                                .child("Press keys… (Esc cancels)"),
                        )
                    })
                    .when(custom, |d| {
                        d.child(
                            button(format!("hk-reset-{id}"), "↺", "Restore the default")
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                                        this.save_hotkeys(id, None, cx);
                                    }),
                                ),
                        )
                    })
                    .child(
                        button(format!("hk-add-{id}"), "+", "Add a hotkey").on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                                this.focus.focus(window, cx);
                                if let Some(s) = this.shortcuts.as_mut() {
                                    s.recording = Some(id);
                                    s.message = None;
                                }
                                cx.notify();
                            }),
                        ),
                    )
            })
            .collect::<Vec<_>>();
        let empty = rows.is_empty();
        let hint = if mac {
            "Changes are saved to .obsidian/hotkeys.json (shared with Obsidian). ⌘ is written as Mod, so the same hotkeys work as Ctrl on Windows and Linux."
        } else {
            "Changes are saved to .obsidian/hotkeys.json (shared with Obsidian). Ctrl is written as Mod, so the same hotkeys work as Cmd on macOS."
        };
        let body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(hint),
            )
            .child(div().px_3().py_2().child(Input::new(&state.filter).small()))
            .when_some(state.message.clone(), |d, m| {
                d.child(
                    div()
                        .px_3()
                        .pb_2()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(m),
                )
            })
            .child(
                div()
                    .id("shortcuts-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .border_t_1()
                    .border_color(theme.border)
                    .children(rows)
                    .when(empty, |d| {
                        d.child(
                            div()
                                .p_3()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child("No command matches."),
                        )
                    }),
            )
            .into_any_element();
        self.render_settings_frame(Page::Hotkeys, body, cx)
    }

    /// The Settings window around a page: backdrop, title, tabs, close.
    fn render_settings_frame(
        &self,
        page: Page,
        body: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let tab = |p: Page, label: &'static str| {
            let active = p == page;
            div()
                .id(SharedString::from(format!("settings-tab-{label}")))
                .px_3()
                .py_1()
                .text_sm()
                .cursor_pointer()
                .border_b_2()
                .border_color(if active {
                    theme.primary
                } else {
                    gpui::transparent_black()
                })
                .text_color(if active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .hover(|d| d.text_color(theme.foreground))
                .child(label)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                        this.open_settings(p, window, cx)
                    }),
                )
        };
        div()
            .id("shortcuts-backdrop")
            .absolute()
            .inset_0()
            .bg(gpui::black().opacity(0.35))
            .flex()
            .justify_center()
            .items_start()
            .pt(px(50.))
            // Hotkeys close on a click outside; the other pages have colour
            // pickers and file prompts whose popups lie outside the window.
            .when(page == Page::Hotkeys, |d| {
                d.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                        this.close_shortcuts(window, cx)
                    }),
                )
            })
            .child(
                div()
                    .id("shortcuts")
                    .w(px(900.))
                    .h(px(660.))
                    .max_h_full()
                    .flex()
                    .flex_col()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background)
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_3()
                            .pt_2()
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .pr_3()
                                    .child("Settings"),
                            )
                            .child(tab(Page::Hotkeys, "Hotkeys"))
                            .child(tab(Page::Extensions, "Extensions"))
                            .child(tab(Page::Themes, "Themes"))
                            .child(tab(Page::Plugins, "Plugins"))
                            .child(tab(Page::About, "About"))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id("shortcuts-close")
                                    .px_2()
                                    .cursor_pointer()
                                    .text_color(theme.muted_foreground)
                                    .hover(|d| d.text_color(theme.foreground))
                                    .child("×")
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            |this, _: &gpui::MouseDownEvent, window, cx| {
                                                this.close_shortcuts(window, cx)
                                            },
                                        ),
                                    ),
                            ),
                    )
                    .child(body),
            )
            .into_any_element()
    }
}

fn command_name(id: &str) -> &'static str {
    COMMANDS.iter().find(|c| c.id == id).map_or("?", |c| c.name)
}
