//! The Calendar pane (in the spirit of the Calendar plugin): a month of days,
//! the ones with a daily note marked; a click opens or creates that day's
//! note (`.obsidian/daily-notes.json` decides where).

use super::Shell;
use app_core::daily::DailySettings;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement, Styled,
    div, prelude::FluentBuilder as _, px,
};
use gpui_component::ActiveTheme as _;
use jiff::civil::Date;
use std::sync::Arc;

/// The month shown and which of its days have a daily note.
#[derive(Default)]
pub(super) struct CalendarState {
    /// First day of the month shown; `None` is this month.
    month: Option<Date>,
    /// (first day, note list it was computed from, has a note per day).
    days: Option<(Date, usize, Vec<bool>)>,
}

fn today() -> Date {
    jiff::Zoned::now().date()
}

impl Shell {
    fn calendar_month(&self) -> Date {
        self.right
            .calendar
            .month
            .unwrap_or_else(|| today().first_of_month())
    }

    fn shift_month(&mut self, months: i64, cx: &mut Context<Self>) {
        let m = self.calendar_month();
        self.right.calendar.month = if months == 0 {
            None
        } else {
            m.checked_add(jiff::Span::new().months(months)).ok()
        };
        cx.notify();
    }

    /// Which days of the month have a daily note (recomputed when the
    /// month or the note list changes).
    fn calendar_days(&mut self, first: Date) -> Vec<bool> {
        let list = Arc::as_ptr(&self.notes) as *const () as usize;
        if let Some((f, l, days)) = &self.right.calendar.days
            && *f == first
            && *l == list
        {
            return days.clone();
        }
        let settings = DailySettings::load(self.vault.root());
        let mut paths: Vec<&str> = self.notes.iter().map(|f| f.rel.as_str()).collect();
        paths.sort_unstable();
        let days: Vec<bool> = (0..first.days_in_month())
            .map(|d| {
                let date = first
                    .checked_add(jiff::Span::new().days(d as i64))
                    .unwrap_or(first);
                paths
                    .binary_search(&settings.path_for(date).as_str())
                    .is_ok()
            })
            .collect();
        self.right.calendar.days = Some((first, list, days.clone()));
        days
    }

    pub(super) fn render_calendar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let first = self.calendar_month();
        let has_note = self.calendar_days(first);
        let active_day = self
            .workspace
            .active_path()
            .and_then(|p| DailySettings::load(self.vault.root()).date_of(p));
        let today = today();
        let theme = cx.theme();
        let button = |id: &'static str, label: &'static str, months: i64| {
            div()
                .id(id)
                .px_2()
                .rounded_sm()
                .cursor_pointer()
                .hover(|d| d.bg(theme.secondary))
                .child(label)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                        this.shift_month(months, cx)
                    }),
                )
        };
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .py_2()
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(first.strftime("%B %Y").to_string()),
            )
            .child(
                div()
                    .flex()
                    .gap_1()
                    .text_sm()
                    .child(button("cal-prev", "‹", -1))
                    .child(button("cal-today", "Today", 0))
                    .child(button("cal-next", "›", 1)),
            );
        let mut grid = div().flex().flex_col().gap_1();
        let names = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
        grid = grid.child(div().flex().children(names.iter().map(|n| {
            div()
                .flex_1()
                .text_xs()
                .text_center()
                .text_color(theme.muted_foreground)
                .child(*n)
        })));
        let lead = first.weekday().to_monday_zero_offset() as i64;
        let count = first.days_in_month() as i64;
        let weeks = (lead + count + 6) / 7;
        for w in 0..weeks {
            let mut row = div().flex();
            for d in 0..7 {
                let n = w * 7 + d - lead;
                if n < 0 || n >= count {
                    row = row.child(div().flex_1().h(px(34.)));
                    continue;
                }
                let date = first
                    .checked_add(jiff::Span::new().days(n))
                    .unwrap_or(first);
                let marked = has_note.get(n as usize).copied().unwrap_or(false);
                let is_today = date == today;
                let is_active = active_day == Some(date);
                row = row.child(
                    div()
                        .id(("cal-day", n as usize))
                        .flex_1()
                        .h(px(34.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_sm()
                        .when(is_active, |e| e.bg(theme.secondary))
                        .when(is_today, |e| {
                            e.text_color(theme.primary)
                                .font_weight(gpui::FontWeight::BOLD)
                        })
                        .when(!marked && !is_today, |e| {
                            e.text_color(theme.muted_foreground)
                        })
                        .hover(|e| e.bg(theme.secondary))
                        .child(date.day().to_string())
                        .child(
                            div()
                                .size(px(4.))
                                .rounded_full()
                                .when(marked, |e| e.bg(theme.primary)),
                        )
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                                this.open_daily_date(date, window, cx);
                                this.right.calendar.days = None;
                            }),
                        ),
                );
            }
            grid = grid.child(row);
        }
        div()
            .flex()
            .flex_col()
            .child(header)
            .child(grid)
            .into_any_element()
    }
}
