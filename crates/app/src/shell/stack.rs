//! Stacked tabs (Obsidian's "Toggle stacked tabs"): every tab of a pane is
//! a column side by side, scrolled sideways. Columns scrolled past fold into
//! their title spine at the left edge, and those still to come wait as
//! spines at the right edge, so every tab stays one click away. The active
//! tab is scrolled fully into view when it changes.

use super::Shell;
use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, ScrollEvent, Styled, div, prelude::FluentBuilder as _, px,
};
use gpui_component::ActiveTheme as _;
use std::cell::Cell;
use std::rc::Rc;

/// Width of a column, title spine included, when the pane has room.
const COLUMN: f32 = 700.0;
/// Width of a folded column: its title spine.
pub(super) const SPINE: f32 = 36.0;
/// Narrowest a column gets in a small pane.
const MIN_COLUMN: f32 = 320.0;

#[derive(Default)]
pub(super) struct Stack {
    /// How far the columns are scrolled, in pixels.
    scroll: f32,
    /// The pane's width at the last paint.
    width: Rc<Cell<f32>>,
    /// (active tab, tab count) last scrolled into view.
    revealed: Option<(usize, usize)>,
}

/// Column width for `n` columns in a pane `width` wide (0: not measured).
fn column_width(n: usize, width: f32) -> f32 {
    if width <= 0.0 {
        return COLUMN;
    }
    let room = width - n.saturating_sub(1) as f32 * SPINE;
    COLUMN.min(room).max(MIN_COLUMN.min(width))
}

fn max_scroll(n: usize, width: f32, col: f32) -> f32 {
    (n as f32 * col - width).max(0.0)
}

/// Left edge of each column.
fn positions(n: usize, width: f32, col: f32, scroll: f32) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let mut x = i as f32 * col - scroll;
            // Folded at the left, after the spines before it.
            x = x.max(i as f32 * SPINE);
            // Waiting at the right, before the spines after it.
            if width > 0.0 {
                x = x.min(width - (n - i) as f32 * SPINE);
            }
            x.max(0.0)
        })
        .collect()
}

/// The scroll nearest `scroll` that shows column `i` whole.
fn reveal(i: usize, n: usize, width: f32, col: f32, scroll: f32) -> f32 {
    if width <= 0.0 {
        return scroll;
    }
    let after = n.saturating_sub(i + 1) as f32 * SPINE;
    let lo = (i as f32 + 1.0) * col - width + after;
    let hi = i as f32 * (col - SPINE);
    let s = if lo > hi { hi } else { scroll.clamp(lo, hi) };
    s.clamp(0.0, max_scroll(n, width, col))
}

impl Shell {
    /// Keeps stack state for the stacked panes and scrolls each one's
    /// active tab into view when it changed.
    pub(super) fn prepare_stacks(&mut self) {
        let panes = &self.workspace.panes;
        self.stacks
            .retain(|&i, _| panes.get(i).is_some_and(|p| p.stacked));
        for (i, pane) in panes.iter().enumerate() {
            if !pane.stacked {
                continue;
            }
            let stack = self.stacks.entry(i).or_default();
            let n = pane.tabs.len();
            let width = stack.width.get();
            let col = column_width(n, width);
            let now = (pane.active, n);
            if stack.revealed != Some(now) && width > 0.0 {
                stack.scroll = reveal(pane.active, n, width, col, stack.scroll);
                stack.revealed = Some(now);
            }
            stack.scroll = stack.scroll.clamp(0.0, max_scroll(n, width, col));
        }
    }

    fn scroll_stack(&mut self, index: usize, by: f32, cx: &mut Context<Self>) {
        let Some(pane) = self.workspace.panes.get(index) else {
            return;
        };
        let n = pane.tabs.len();
        if let Some(stack) = self.stacks.get_mut(&index) {
            let width = stack.width.get();
            let col = column_width(n, width);
            stack.scroll = (stack.scroll + by).clamp(0.0, max_scroll(n, width, col));
            cx.notify();
        }
    }

    /// The columns of stacked pane `index`, from its tabs' bodies.
    pub(super) fn render_stack(
        &self,
        index: usize,
        bodies: Vec<(usize, AnyElement)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pane = &self.workspace.panes[index];
        let n = pane.tabs.len();
        let (scroll, cell) = match self.stacks.get(&index) {
            Some(s) => (s.scroll, s.width.clone()),
            None => (0.0, Rc::new(Cell::new(0.0))),
        };
        let width = cell.get();
        let col = column_width(n, width);
        let xs = positions(n, width, col, scroll);
        let theme = cx.theme();
        // Measures the pane; a new width redraws with the right layout.
        let measure = gpui::canvas(
            move |bounds, window, _| {
                let w = f32::from(bounds.size.width);
                if (cell.get() - w).abs() > 0.5 {
                    cell.set(w);
                    window.refresh();
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let columns: Vec<AnyElement> = bodies
            .into_iter()
            .map(|(t, body)| {
                let tab = &pane.tabs[t];
                let active = t == pane.active;
                let title = match tab.path.as_deref() {
                    Some(p) => super::file_name(p).to_string(),
                    None if tab.graph => "Graph view".to_string(),
                    None => "New tab".to_string(),
                };
                let id = index * 10_000 + t;
                let spine = div()
                    .id(("spine", id))
                    .flex_none()
                    .w(px(SPINE))
                    .h_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .pt_2()
                    .gap_1()
                    .overflow_hidden()
                    .text_xs()
                    .border_r_1()
                    .border_color(theme.border)
                    .bg(if active {
                        theme.background
                    } else {
                        theme.tab_bar
                    })
                    .text_color(if active {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .hover(|d| d.text_color(theme.foreground))
                    .when(!tab.pinned, |d| {
                        d.child(
                            div()
                                .id(("spine-close", id))
                                .px_1()
                                .rounded_sm()
                                .hover(|d| d.bg(theme.secondary_hover))
                                .child("×")
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                        this.close_tab(index, t, window, cx);
                                        cx.stop_propagation();
                                    }),
                                ),
                        )
                    })
                    .when(tab.pinned, |d| d.child("📌"))
                    // The title, one character per line, top to bottom.
                    .children(title.chars().map(|c| {
                        if c == ' ' {
                            div().h(px(6.)).into_any_element()
                        } else {
                            div()
                                .line_height(px(13.))
                                .child(c.to_string())
                                .into_any_element()
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                            this.workspace.select_tab(index, t);
                            // Clicking the spine of the tab already shown
                            // still brings it back into view.
                            if let Some(s) = this.stacks.get_mut(&index) {
                                s.revealed = None;
                            }
                            this.focus_active_editor(window, cx);
                            cx.notify();
                        }),
                    )
                    // The wheel over a spine scrolls the stack.
                    .on_scroll(cx.listener(move |this, e: &ScrollEvent, _, cx| {
                        let d = e.delta.pixel_delta(px(20.));
                        let (dx, dy) = (f32::from(d.x), f32::from(d.y));
                        let by = if dx.abs() > dy.abs() { dx } else { dy };
                        this.scroll_stack(index, -by, cx);
                        cx.stop_propagation();
                    }));
                div()
                    .id(("column", id))
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(xs[t]))
                    .w(px(col))
                    .flex()
                    .bg(theme.background)
                    .when(t > 0, |d| d.border_l_1().border_color(theme.border))
                    // Columns overlap while folding: the one in front takes
                    // clicks and hover alone; scrolling still reaches the
                    // views behind it, as everywhere else.
                    .block_mouse_except_scroll()
                    .child(spine)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(body),
                    )
                    // A click in a column makes its tab the active one.
                    .on_mouse_down(
                        MouseButton::Left,
                        // Also focuses the pane: its own handler is behind.
                        cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                            this.workspace.select_tab(index, t);
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            })
            .collect();
        div()
            .id(("stack", index))
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .child(measure)
            .children(columns)
            // Sideways wheel (or Shift+wheel) that the columns did not use.
            .on_scroll(cx.listener(move |this, e: &ScrollEvent, _, cx| {
                let d = e.delta.pixel_delta(px(20.));
                let (dx, dy) = (f32::from(d.x), f32::from(d.y));
                let by = if e.modifiers.shift {
                    dy
                } else if dx.abs() > dy.abs() {
                    dx
                } else {
                    return;
                };
                this.scroll_stack(index, -by, cx);
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_fold_into_spines_at_both_edges() {
        // Three 700 px columns in 1000 px.
        let col = column_width(3, 1000.0);
        assert_eq!(col, 700.0);
        assert_eq!(max_scroll(3, 1000.0, col), 1100.0);
        // At the start: the first column whole, the second partly shown
        // after it, the third waiting at the right as a spine.
        assert_eq!(positions(3, 1000.0, col, 0.0), [0.0, 700.0, 964.0]);
        // At the end: the first two folded at the left.
        assert_eq!(positions(3, 1000.0, col, 1100.0), [0.0, 36.0, 300.0]);
        // Revealing the middle column scrolls just enough.
        let s = reveal(1, 3, 1000.0, col, 0.0);
        let xs = positions(3, 1000.0, col, s);
        assert!(xs[1] + col <= xs[2] + 0.01, "{xs:?}");
        assert!(xs[1] >= SPINE);
        // Already whole: no change.
        assert_eq!(reveal(0, 3, 1000.0, col, 0.0), 0.0);
        // A wide pane needs no scrolling at all.
        assert_eq!(max_scroll(2, 2000.0, column_width(2, 2000.0)), 0.0);
        assert_eq!(positions(2, 2000.0, 700.0, 0.0), [0.0, 700.0]);
        // A narrow pane shrinks the columns.
        assert_eq!(column_width(3, 600.0), 528.0);
        assert_eq!(column_width(10, 400.0), 320.0);
    }
}
