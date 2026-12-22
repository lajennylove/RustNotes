//! A vault window's content: a loading screen while the vault is prepared
//! off the UI thread (`shell::Prepared::load`), then the vault itself. A
//! vault on a network share that is asleep or reconnecting can take many
//! seconds to answer; the window shows at once and stays responsive.

use crate::{shell, windows};
use gpui::{
    Context, Entity, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::*, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use std::path::PathBuf;
use std::time::Instant;

/// Width of the progress track and of the sliding bar in it.
const TRACK: f32 = 320.;
const BAR: f32 = 96.;

enum Content {
    Loading { started: Instant },
    Ready(Entity<shell::Shell>),
}

pub struct VaultWindow {
    path: PathBuf,
    name: SharedString,
    content: Content,
}

impl VaultWindow {
    /// Starts preparing the vault at `path` (absolute) in the background.
    pub fn new(path: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name: SharedString = app_core::vaults::name(&path).into();
        let load_path = path.clone();
        let task = cx
            .background_executor()
            .spawn(async move { shell::Prepared::load(&load_path) });
        cx.spawn_in(window, async move |this, cx| {
            let prepared = task.await;
            // The window may have been closed meanwhile: then nothing to do.
            let _ = this.update_in(cx, |this, window, cx| match prepared {
                Ok(prepared) => {
                    let view = cx.new(|cx| shell::Shell::new(prepared, window, cx));
                    this.content = Content::Ready(view);
                    cx.notify();
                }
                Err(message) => this.give_up(Some(message), window, cx),
            });
        })
        .detach();
        VaultWindow {
            path,
            name,
            content: Content::Loading {
                started: Instant::now(),
            },
        }
    }

    /// Closes this window and shows the vault manager instead.
    fn give_up(&mut self, message: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let shown = windows::open_manager_task(message, cx);
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            shown.await;
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        })
        .detach();
    }

    fn render_loading(&self, started: Instant, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let seconds = started.elapsed().as_secs();
        // Where the sliding bar is: one sweep every 1.4 s.
        let t = (started.elapsed().as_millis() % 1400) as f32 / 1400.;
        let detail = if seconds >= 3 {
            format!("Waiting for the vault folder… {seconds} s")
        } else {
            "Opening…".to_string()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(gpui_component::TitleBar::new().child(div().text_sm().child(self.name.clone())))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(div().text_lg().child(self.name.clone()))
                    .child(
                        div()
                            .max_w(px(560.))
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(self.path.display().to_string()),
                    )
                    .child(
                        div()
                            .relative()
                            .w(px(TRACK))
                            .h(px(4.))
                            .rounded_full()
                            .overflow_hidden()
                            .bg(theme.muted)
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .h_full()
                                    .w(px(BAR))
                                    .rounded_full()
                                    .bg(theme.primary)
                                    .left(px(-BAR + t * (TRACK + BAR))),
                            ),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(detail),
                    )
                    .child(
                        Button::new("loading-cancel")
                            .ghost()
                            .label("Cancel")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.give_up(None, window, cx)),
                            ),
                    ),
            )
    }
}

impl Render for VaultWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match &self.content {
            Content::Ready(view) => view.clone().into_any_element(),
            Content::Loading { started } => {
                let started = *started;
                window.request_animation_frame();
                self.render_loading(started, cx).into_any_element()
            }
        }
    }
}
