//! Help ▸ About RustNotes (`rustnotes:about`): the logo, the version, links
//! to the repository, its README and releases, a check for updates, the
//! licence and who makes RustNotes. Shown as the Settings window's About
//! tab.

use super::Shell;
use gpui::{
    AnyElement, Context, ImageFormat, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement as _, Styled, div, img, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{ActiveTheme as _, Sizable as _};
use std::sync::{Arc, OnceLock};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The repository when the build does not name one (`RUSTNOTES_REPO`).
const DEFAULT_REPO: &str = "lajennylove/RustNotes";
const DEVELOPER: &str = "Jennifer Martinez";
const DEVELOPER_HANDLE: &str = "LaJennyLove";
const DEVELOPER_EMAIL: &str = "me@lajennylove.com";
const DEVELOPER_X: &str = "https://x.com/La_JennyLove";
const SITE: &str = "https://lajennylove.github.io/RustNotes/";

fn logo() -> Arc<gpui::Image> {
    static LOGO: OnceLock<Arc<gpui::Image>> = OnceLock::new();
    LOGO.get_or_init(|| {
        Arc::new(gpui::Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../../assets/icons/linux/hicolor/128x128/apps/rustnotes.png").to_vec(),
        ))
    })
    .clone()
}

fn repo() -> String {
    update::Source::built_in()
        .map(|s| s.repo)
        .unwrap_or_else(|| DEFAULT_REPO.to_string())
}

impl Shell {
    pub(super) fn render_about(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let repo = repo();
        let link = |id: &'static str, label: &'static str, url: String| {
            div()
                .id(id)
                .text_sm()
                .text_color(theme.primary)
                .cursor_pointer()
                .hover(|d| d.underline())
                .child(label)
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    cx.open_url(&url)
                })
        };
        let row = |label: &'static str, value: AnyElement| {
            div()
                .flex()
                .gap_3()
                .child(
                    div()
                        .w(px(110.))
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .child(value)
        };
        div()
            .id("about")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .items_center()
            .gap_4()
            .p_6()
            .child(img(logo()).size(px(96.)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("RustNotes"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child(format!("Version {VERSION}")),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .child("A fast, native notes app for your Obsidian vaults."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("about-updates")
                            .small()
                            .primary()
                            .label("Check for updates")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.run_command("rustnotes:check-for-updates", window, cx)
                            })),
                    )
                    .child(
                        Button::new("about-site")
                            .small()
                            .ghost()
                            .label("Website")
                            .on_click(|_, _, cx| cx.open_url(SITE)),
                    ),
            )
            .child(
                div()
                    .w(px(460.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(row(
                        "Source code",
                        link(
                            "about-repo",
                            "GitHub repository",
                            format!("https://github.com/{repo}"),
                        )
                        .into_any_element(),
                    ))
                    .child(row(
                        "Read me",
                        link(
                            "about-readme",
                            "README",
                            format!("https://github.com/{repo}#readme"),
                        )
                        .into_any_element(),
                    ))
                    .child(row(
                        "Updates",
                        link(
                            "about-releases",
                            "Releases and what's new",
                            format!("https://github.com/{repo}/releases"),
                        )
                        .into_any_element(),
                    ))
                    .child(row(
                        "Problems",
                        link(
                            "about-issues",
                            "Report an issue",
                            format!("https://github.com/{repo}/issues"),
                        )
                        .into_any_element(),
                    ))
                    .child(row(
                        "Licence",
                        link(
                            "about-license",
                            "MIT",
                            format!("https://github.com/{repo}/blob/main/LICENSE"),
                        )
                        .into_any_element(),
                    )),
            )
            .child(
                div()
                    .w(px(460.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(row(
                        "Developer",
                        div()
                            .text_sm()
                            .child(format!("{DEVELOPER} ({DEVELOPER_HANDLE})"))
                            .into_any_element(),
                    ))
                    .child(row(
                        "Contact",
                        link(
                            "about-email",
                            DEVELOPER_EMAIL,
                            format!("mailto:{DEVELOPER_EMAIL}"),
                        )
                        .into_any_element(),
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Made with Love and Rust from")
                    .child(link("about-x", DEVELOPER_HANDLE, DEVELOPER_X.to_string()))
                    .child("and Claude"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Not affiliated with or endorsed by Obsidian."),
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .into_any_element()
    }
}
