//! Settings ▸ Themes: every theme in a list (a click applies it), and an
//! editor for the user's own themes. A theme is a palette of 26 colours
//! (`app_core::themegen`) from which every interface, editor and syntax
//! colour is made; each change applies at once and is saved to
//! `<state>/themes/<name>.json` shortly after. Built-in, vault and imported
//! themes are not edited in place: "Duplicate" makes an editable copy.
//! "Import…" copies a gpui-component theme file (`.json`) or an Obsidian
//! theme (`.css`, through `app_core::csstheme`) into the themes folder.

use super::Shell;
use super::theme::{self, UserThemes};
use app_core::themegen::{self, GROUPS, Mode, Palette, Rgb, UserTheme};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement, PathPromptOptions, Rgba, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Task, Window, div,
    prelude::FluentBuilder as _, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme as _, Sizable as _};
use std::path::PathBuf;

pub(super) struct ThemeEditor {
    /// The theme on the right.
    selected: Option<String>,
    name: Entity<InputState>,
    pickers: Vec<(&'static str, Entity<ColorPickerState>)>,
    pub(super) message: Option<(SharedString, bool)>,
    confirm_delete: bool,
    save: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

fn to_hsla(c: Rgb) -> Hsla {
    Rgba {
        r: c.0 as f32 / 255.0,
        g: c.1 as f32 / 255.0,
        b: c.2 as f32 / 255.0,
        a: 1.0,
    }
    .into()
}

fn to_rgb(c: Hsla) -> Rgb {
    let c = Rgba::from(c);
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgb(b(c.r), b(c.g), b(c.b))
}

impl ThemeEditor {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Shell>) -> ThemeEditor {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Theme name"));
        let mut subs =
            vec![
                cx.subscribe_in(&name, window, |this, _, e: &InputEvent, window, cx| {
                    if matches!(e, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        this.rename_theme(window, cx);
                    }
                }),
            ];
        let mut pickers = Vec::new();
        for (_, rows) in GROUPS {
            for (key, _) in rows.iter() {
                let key: &'static str = key;
                let state = cx.new(|cx| ColorPickerState::new(window, cx));
                subs.push(cx.subscribe_in(
                    &state,
                    window,
                    move |this, _, e: &ColorPickerEvent, _, cx| {
                        let ColorPickerEvent::Change(Some(c)) = e else {
                            return;
                        };
                        this.change_palette(|p| p.set(key, to_rgb(*c)), cx);
                    },
                ));
                pickers.push((key, state));
            }
        }
        ThemeEditor {
            selected: None,
            name,
            pickers,
            message: None,
            confirm_delete: false,
            save: None,
            _subscriptions: subs,
        }
    }
}

impl Shell {
    fn editor_state(&mut self) -> Option<&mut ThemeEditor> {
        self.shortcuts.as_mut().map(|s| &mut s.themes)
    }

    fn theme_message(&mut self, text: impl Into<SharedString>, error: bool) {
        if let Some(e) = self.editor_state() {
            e.message = Some((text.into(), error));
        }
    }

    /// Shows `name` on the right; its colours go into the pickers when it
    /// is one of the user's own.
    pub(super) fn select_theme_for_editing(
        &mut self,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editable = name
            .as_deref()
            .and_then(|n| UserThemes::get(cx).editable(n))
            .and_then(|t| t.palette.clone());
        let Some(state) = self.editor_state() else {
            return;
        };
        state.selected = name.clone();
        state.confirm_delete = false;
        let (input, pickers) = (state.name.clone(), state.pickers.clone());
        if let (Some(name), Some(palette)) = (name, editable) {
            input.update(cx, |i, cx| i.set_value(name, window, cx));
            for (key, picker) in pickers {
                let color = to_hsla(palette.get(key));
                picker.update(cx, |p, cx| p.set_value(color, window, cx));
            }
        }
        cx.notify();
    }

    /// The editable theme on the right, if any.
    fn edited(&self, cx: &gpui::App) -> Option<UserTheme> {
        let name = self.shortcuts.as_ref()?.themes.selected.clone()?;
        UserThemes::get(cx).editable(&name).cloned()
    }

    /// Changes the edited theme's palette: applied at once, saved shortly.
    fn change_palette(&mut self, change: impl FnOnce(&mut Palette), cx: &mut Context<Self>) {
        let Some(mut theme) = self.edited(cx) else {
            return;
        };
        let Some(mut palette) = theme.palette.clone() else {
            return;
        };
        change(&mut palette);
        if theme.palette.as_ref() == Some(&palette) {
            return;
        }
        theme.set_palette(palette);
        let mut files = UserThemes::get(cx).files.clone();
        if let Some(slot) = files.iter_mut().find(|f| f.file == theme.file) {
            *slot = theme.clone();
        }
        UserThemes::set(files, cx);
        if cx.theme().theme_name().as_ref() == theme.name {
            theme::apply(Some(&theme.name), cx);
            self.restyle_all(cx);
        }
        // Sliders send many changes: write once they settle.
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(400))
                .await;
            let result = cx
                .background_executor()
                .spawn(async move { theme.save(None) })
                .await;
            if let Err(e) = result {
                let _ = this.update(cx, |this, cx| {
                    this.theme_message(format!("Cannot save the theme: {e}"), true);
                    cx.notify();
                });
            }
        });
        if let Some(state) = self.editor_state() {
            state.save = Some(task);
        }
        cx.notify();
    }

    fn rename_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut theme) = self.edited(cx) else {
            return;
        };
        let Some(state) = self.editor_state() else {
            return;
        };
        let new = state.name.read(cx).value().trim().to_string();
        if new == theme.name {
            return;
        }
        let input = state.name.clone();
        if new.is_empty() || theme::exists(&new, cx) {
            let old = theme.name.clone();
            input.update(cx, |i, cx| i.set_value(old, window, cx));
            let why = if new.is_empty() {
                "A theme needs a name.".to_string()
            } else {
                format!("There is already a theme called {new}.")
            };
            self.theme_message(why, true);
            cx.notify();
            return;
        }
        let Some(dir) = theme::themes_dir() else {
            return;
        };
        let (old_name, old_file) = (theme.name.clone(), theme.file.clone());
        theme.rename(&dir, &new);
        if theme.file != old_file && theme.file.exists() {
            let old = old_name.clone();
            input.update(cx, |i, cx| i.set_value(old, window, cx));
            self.theme_message(format!("{} already exists.", theme.file.display()), true);
            cx.notify();
            return;
        }
        if let Err(e) = theme.save(Some(&old_file)) {
            self.theme_message(format!("Cannot rename the theme: {e}"), true);
            cx.notify();
            return;
        }
        UserThemes::reload(cx);
        let current = cx.theme().theme_name().as_ref() == old_name;
        if current {
            self.choose_theme(Some(new.clone()), cx);
        }
        self.theme_message("", false);
        self.select_theme_for_editing(Some(new), window, cx);
    }

    /// The palette of any theme: its own, a built-in one's, or one read
    /// back from its colours.
    pub(super) fn palette_of(&self, name: &str, cx: &gpui::App) -> Option<Palette> {
        if let Some(t) = UserThemes::get(cx).editable(name) {
            return t.palette.clone();
        }
        if let Some(p) = Palette::built_in(name) {
            return Some(p);
        }
        let config = theme::find(name, cx)?;
        let json = serde_json::to_value(&*config).ok()?;
        let mode = if config.mode.is_dark() {
            Mode::Dark
        } else {
            Mode::Light
        };
        let colors = json.get("colors")?.as_object()?;
        Some(Palette::from_colors(mode, colors))
    }

    /// A new editable theme, a copy of `from` (the current theme if
    /// `None`), applied and shown in the editor.
    pub(super) fn new_theme(
        &mut self,
        from: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from = from.unwrap_or_else(|| cx.theme().theme_name().to_string());
        let Some(palette) = self.palette_of(&from, cx) else {
            return;
        };
        let Some(dir) = theme::themes_dir() else {
            return;
        };
        let name = themegen::unique_name(&format!("{from} (mine)"), |n| {
            theme::exists(n, cx) || dir.join(themegen::file_name(n)).exists()
        });
        let theme = UserTheme::new(&dir, &name, palette);
        if let Err(e) = theme.save(None) {
            self.theme_message(format!("Cannot save the theme: {e}"), true);
            cx.notify();
            return;
        }
        UserThemes::reload(cx);
        self.choose_theme(Some(name.clone()), cx);
        self.theme_message(
            format!("Made {name}. Change its colours below; they apply at once."),
            false,
        );
        self.select_theme_for_editing(Some(name), window, cx);
    }

    fn delete_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(theme) = self.edited(cx) else {
            return;
        };
        let Some(state) = self.editor_state() else {
            return;
        };
        if !state.confirm_delete {
            state.confirm_delete = true;
            cx.notify();
            return;
        }
        if let Err(e) = std::fs::remove_file(&theme.file) {
            self.theme_message(format!("Cannot delete the theme: {e}"), true);
            cx.notify();
            return;
        }
        UserThemes::reload(cx);
        if cx.theme().theme_name().as_ref() == theme.name {
            self.choose_theme(Some(theme::DEFAULT_THEME.to_string()), cx);
        }
        self.theme_message(format!("Deleted {}.", theme.name), false);
        let current = cx.theme().theme_name().to_string();
        self.select_theme_for_editing(Some(current), window, cx);
    }

    pub(super) fn import_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import theme".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(mut picked))) = paths.await else {
                return;
            };
            if picked.is_empty() {
                return;
            }
            let path = picked.remove(0);
            let _ = this.update_in(cx, |this, window, cx| {
                match this.import_theme_file(&path, cx) {
                    Ok(name) => {
                        this.choose_theme(Some(name.clone()), cx);
                        this.theme_message(format!("Imported {name}."), false);
                        this.select_theme_for_editing(Some(name), window, cx);
                    }
                    Err(e) => {
                        this.theme_message(e, true);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Copies a theme file into the themes folder; the first theme's name.
    fn import_theme_file(
        &mut self,
        path: &PathBuf,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Imported".into());
        let is_css = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("css"));
        let json = if is_css {
            let parsed = app_core::csstheme::parse(&text);
            app_core::csstheme::theme_json(&stem, &parsed)
                .ok_or("No theme colours found in that CSS file.")?
        } else {
            text
        };
        let themes = theme::parse_set(&json).map_err(|e| format!("Not a theme file: {e}"))?;
        let first = themes.first().ok_or("The file holds no themes.")?;
        if let Some(taken) = themes.iter().find(|t| theme::exists(&t.name, cx)) {
            return Err(format!("There is already a theme called {}.", taken.name));
        }
        let dir = theme::themes_dir().ok_or("No folder for themes.")?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = themegen::unique_name(&stem, |n| dir.join(themegen::file_name(n)).exists());
        std::fs::write(dir.join(themegen::file_name(&file)), &json).map_err(|e| e.to_string())?;
        let name = first.name.to_string();
        UserThemes::reload(cx);
        Ok(name)
    }

    fn open_themes_folder(&mut self, cx: &mut Context<Self>) {
        let Some(dir) = theme::themes_dir() else {
            return;
        };
        match std::fs::create_dir_all(&dir) {
            Ok(()) => cx.open_with_system(&dir),
            Err(e) => self.theme_message(format!("Cannot create {}: {e}", dir.display()), true),
        }
    }

    pub(super) fn render_theme_editor(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(state) = self.shortcuts.as_ref().map(|s| &s.themes) else {
            return div().into_any_element();
        };
        let theme = cx.theme().clone();
        let current = cx.theme().theme_name().to_string();
        let saved = theme::saved_theme();
        let users: Vec<String> = UserThemes::get(cx).names().map(str::to_string).collect();
        let row = |key: String, label: String, active: bool, selected: bool| {
            div()
                .id(SharedString::from(key))
                .px_2()
                .py_1()
                .rounded_sm()
                .text_sm()
                .truncate()
                .cursor_pointer()
                .when(selected, |d| d.bg(theme.list_active))
                .hover(|d| d.bg(theme.list_hover))
                .child(format!("{}{label}", if active { "✓ " } else { "   " }))
        };
        let list_row = |name: String, cx: &mut Context<Self>| {
            let selected = state.selected.as_deref() == Some(name.as_str());
            let active = saved.as_deref() == Some(name.as_str());
            row(format!("theme-row-{name}"), name.clone(), active, selected).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.choose_theme(Some(name.clone()), cx);
                    this.select_theme_for_editing(Some(name.clone()), window, cx);
                },
            ))
        };
        let mut left = div()
            .id("theme-list")
            .w(px(240.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_0p5()
            .p_2()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(theme.border);
        let heading = |text: &'static str| {
            div()
                .px_2()
                .pt_2()
                .pb_1()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(text)
        };
        left = left.child(heading("YOUR THEMES"));
        if users.is_empty() {
            left = left.child(
                div()
                    .px_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("None yet: duplicate a theme to make your own."),
            );
        }
        for name in &users {
            left = left.child(list_row(name.clone(), cx));
        }
        left = left.child(heading("OTHER THEMES")).child(
            row(
                "theme-row-system".into(),
                "Follow system appearance".into(),
                saved.is_none(),
                false,
            )
            .on_click(cx.listener(|this, _, _, cx| this.choose_theme(None, cx))),
        );
        for name in theme::all_names(cx) {
            if !users.contains(&name) {
                left = left.child(list_row(name, cx));
            }
        }

        let selected = state.selected.clone();
        let edited = self.edited(cx);
        let mut right = div()
            .id("theme-detail")
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .overflow_y_scroll();
        right = right.child(
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("theme-new")
                        .small()
                        .primary()
                        .label("New theme")
                        .tooltip("A copy of the current theme that you can change")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.new_theme(None, window, cx)),
                        ),
                )
                .child(
                    Button::new("theme-import")
                        .small()
                        .label("Import…")
                        .tooltip("A theme file (.json) or an Obsidian theme (.css)")
                        .on_click(cx.listener(|this, _, window, cx| this.import_theme(window, cx))),
                )
                .child(
                    Button::new("theme-folder")
                        .small()
                        .ghost()
                        .label("Open themes folder")
                        .on_click(cx.listener(|this, _, _, cx| this.open_themes_folder(cx))),
                ),
        );
        if let Some((text, error)) = state.message.clone().filter(|(t, _)| !t.is_empty()) {
            right = right.child(
                div()
                    .text_sm()
                    .text_color(if error {
                        theme.danger
                    } else {
                        theme.muted_foreground
                    })
                    .child(text),
            );
        }
        match (&selected, &edited) {
            (Some(_), Some(user)) => {
                let palette = user.palette.clone().unwrap_or_else(|| {
                    Palette::built_in(theme::DEFAULT_THEME).expect("default palette")
                });
                let mode = palette.mode;
                let mode_button = |m: Mode, label: &'static str, cx: &mut Context<Self>| {
                    let b = Button::new(SharedString::from(format!("theme-mode-{label}")))
                        .small()
                        .label(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.change_palette(|p| p.mode = m, cx)
                        }));
                    if mode == m { b.primary() } else { b.ghost() }
                };
                let confirm = state.confirm_delete;
                right =
                    right.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .pt_2()
                            .child(div().w(px(220.)).child(Input::new(&state.name).small()))
                            .child(mode_button(Mode::Light, "Light", cx))
                            .child(mode_button(Mode::Dark, "Dark", cx))
                            .child(div().flex_1())
                            .child({
                                let from = user.name.clone();
                                Button::new("theme-duplicate")
                                    .small()
                                    .ghost()
                                    .label("Duplicate")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.new_theme(Some(from.clone()), window, cx)
                                    }))
                            })
                            .child(
                                Button::new("theme-delete")
                                    .small()
                                    .danger()
                                    .label(if confirm {
                                        "Click again to delete"
                                    } else {
                                        "Delete"
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.delete_theme(window, cx)
                                    })),
                            ),
                    );
                right = right.child(div().text_xs().text_color(theme.muted_foreground).child(
                    format!(
                        "Press Enter to rename. Saved in the themes folder as {}",
                        user.file
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    ),
                ));
                for (group, rows) in GROUPS {
                    right = right.child(
                        div()
                            .pt_2()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(group.to_uppercase()),
                    );
                    for (key, what) in rows.iter() {
                        let Some((_, picker)) = state.pickers.iter().find(|(k, _)| k == key) else {
                            continue;
                        };
                        right = right.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_3()
                                .child(ColorPicker::new(picker).small())
                                .child(
                                    div()
                                        .w(px(90.))
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(palette.get(key).hex()),
                                )
                                .child(div().text_sm().child(*what)),
                        );
                    }
                }
            }
            (Some(name), None) => {
                let from = name.clone();
                right = right.child(
                    div()
                        .pt_3()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(name.clone()))
                        .child(
                            div()
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(
                                    "Built-in, vault and imported themes are not changed. \
                                     Duplicate this one to make your own copy and edit its colours.",
                                ),
                        )
                        .child(
                            div().flex().child(
                                Button::new("theme-duplicate")
                                    .small()
                                    .primary()
                                    .label("Duplicate to edit")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.new_theme(Some(from.clone()), window, cx)
                                    })),
                            ),
                        ),
                );
            }
            (None, _) => {
                right = right.child(
                    div()
                        .pt_3()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(format!("Current theme: {current}. Pick one on the left.")),
                );
            }
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .border_t_1()
            .border_color(theme.border)
            .child(left)
            .child(right)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .into_any_element()
    }
}
