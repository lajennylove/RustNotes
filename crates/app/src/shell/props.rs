//! The properties panel above the reading view: one row per frontmatter
//! property, edited in place. Every change goes through
//! `app_core::properties`, which rewrites only that property's lines.

use super::Shell;
use app_core::properties::{self, Kind, Types};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement, SharedString, Styled, Subscription, Window, div, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::checkbox::Checkbox;
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme as _, Sizable as _};

pub(super) struct PropsPanel {
    /// The properties it was built from, to see when the note changed.
    shown: Vec<(String, Vec<String>)>,
    rows: Vec<Row>,
    add: Entity<InputState>,
    /// Shown even without properties (after "Add file property").
    pub(super) open: bool,
    _subscriptions: Vec<Subscription>,
}

struct Row {
    key: String,
    /// `None` for checkboxes.
    input: Option<Entity<InputState>>,
    checked: bool,
}

/// How a property's values read in its text box.
fn as_text(kind: Kind, values: &[String]) -> String {
    match kind {
        Kind::List => values.join(", "),
        _ => values.first().cloned().unwrap_or_default(),
    }
}

impl Shell {
    /// Builds or refreshes the panel of a note shown in the reading view.
    /// It is left alone while one of its boxes has focus, so a change made
    /// elsewhere never replaces what is being typed.
    pub(super) fn prepare_props(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.build_props(path, false, window, cx);
    }

    fn build_props(
        &mut self,
        path: &str,
        force: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.docs.get(path) else {
            return;
        };
        let props = properties::list(open.doc.text());
        let shown: Vec<(String, Vec<String>)> = props
            .iter()
            .map(|p| (p.key.clone(), p.values.clone()))
            .collect();
        if let Some(panel) = &open.props {
            if panel.shown == shown {
                return;
            }
            let focused = panel
                .rows
                .iter()
                .filter_map(|r| r.input.as_ref())
                .chain([&panel.add])
                .any(|i| i.focus_handle(cx).is_focused(window));
            if focused && !force {
                return;
            }
        }
        let types = Types::load(self.vault.root());
        let mut subscriptions = Vec::new();
        let mut rows = Vec::new();
        for p in &props {
            let kind = types.kind(&p.key, Some(p));
            let input = (kind != Kind::Checkbox).then(|| {
                let value = as_text(kind, &p.values);
                let input = cx.new(|cx| {
                    let mut state = InputState::new(window, cx).placeholder(match kind {
                        Kind::List => "Comma-separated values",
                        Kind::Date => "YYYY-MM-DD",
                        Kind::DateTime => "YYYY-MM-DDTHH:mm",
                        _ => "Empty",
                    });
                    state.set_value(value, window, cx);
                    state
                });
                let (path, key) = (path.to_string(), p.key.clone());
                subscriptions.push(cx.subscribe_in(
                    &input,
                    window,
                    move |this, input, event: &InputEvent, window, cx| {
                        if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                            let value = input.read(cx).value().to_string();
                            this.commit_property(&path, &key, kind, &value, window, cx);
                        }
                    },
                ));
                input
            });
            rows.push(Row {
                key: p.key.clone(),
                input,
                checked: p.values.first().is_some_and(|v| v == "true"),
            });
        }
        let add = cx.new(|cx| InputState::new(window, cx).placeholder("+ Add property"));
        let add_path = path.to_string();
        subscriptions.push(cx.subscribe_in(
            &add,
            window,
            move |this, input, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let key = input.read(cx).value().trim().to_string();
                    this.add_property(&add_path, &key, window, cx);
                }
            },
        ));
        let was_open = open.props.as_ref().is_some_and(|p| p.open);
        let open = self.docs.get_mut(path).expect("checked above");
        open.props = Some(PropsPanel {
            shown,
            rows,
            add,
            open: was_open,
            _subscriptions: subscriptions,
        });
    }

    /// Saves a property's text box into the note.
    fn commit_property(
        &mut self,
        path: &str,
        key: &str,
        kind: Kind,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.docs.get(path) else {
            return;
        };
        let value = value.trim();
        let values: Vec<String> = match kind {
            Kind::List => value
                .split(',')
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .collect(),
            _ if value.is_empty() => Vec::new(),
            _ => vec![value.to_string()],
        };
        if kind == Kind::Number && values.first().is_some_and(|v| v.parse::<f64>().is_err()) {
            self.status = Some(format!("{key} takes a number.").into());
            cx.notify();
            return;
        }
        let new = properties::set(open.doc.text(), key, &values, kind == Kind::List);
        self.replace_text(path, new, window, cx);
    }

    fn set_checkbox(
        &mut self,
        path: &str,
        key: &str,
        checked: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.docs.get(path) else {
            return;
        };
        let value = if checked { "true" } else { "false" };
        let new = properties::set(open.doc.text(), key, &[value.to_string()], false);
        self.replace_text(path, new, window, cx);
        self.build_props(path, true, window, cx);
    }

    fn add_property(&mut self, path: &str, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if key.is_empty() {
            return;
        }
        let Some(open) = self.docs.get(path) else {
            return;
        };
        let text = open.doc.text();
        if properties::list(text)
            .iter()
            .any(|p| p.key.eq_ignore_ascii_case(key))
        {
            // Already there: go to it instead.
            if let Some(panel) = self.docs.get(path).and_then(|o| o.props.as_ref()) {
                panel.add.update(cx, |i, cx| i.set_value("", window, cx));
                let row = panel.rows.iter().find(|r| r.key.eq_ignore_ascii_case(key));
                if let Some(input) = row.and_then(|r| r.input.as_ref()) {
                    input.update(cx, |i, cx| i.focus(window, cx));
                }
            }
            self.status = Some(format!("This note already has {key}.").into());
            cx.notify();
            return;
        }
        let kind = Types::load(self.vault.root()).kind(key, None);
        let values: Vec<String> = match kind {
            Kind::Checkbox => vec!["false".into()],
            _ => Vec::new(),
        };
        let new = properties::set(text, key, &values, kind == Kind::List);
        self.replace_text(path, new, window, cx);
        // Show the new row now and put the cursor in its value.
        self.build_props(path, true, window, cx);
        if let Some(panel) = self.docs.get(path).and_then(|o| o.props.as_ref()) {
            let row = panel.rows.iter().find(|r| r.key.eq_ignore_ascii_case(key));
            match row.and_then(|r| r.input.as_ref()) {
                Some(input) => input.update(cx, |i, cx| i.focus(window, cx)),
                None => self.focus.focus(window, cx),
            }
        }
    }

    fn remove_property(
        &mut self,
        path: &str,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.docs.get(path) else {
            return;
        };
        let new = properties::remove(open.doc.text(), key);
        self.replace_text(path, new, window, cx);
        self.build_props(path, true, window, cx);
    }

    /// "Add file property": shows the panel and puts the cursor in its
    /// add box. Properties are edited in the reading view, so it switches
    /// the tab there first.
    pub(super) fn open_add_property(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.workspace.active_path().map(str::to_string) else {
            return;
        };
        if !self
            .workspace
            .pane()
            .active_tab()
            .is_some_and(|t| t.reading)
        {
            self.workspace.toggle_reading();
        }
        self.prepare_props(&path, window, cx);
        if let Some(panel) = self.docs.get_mut(&path).and_then(|o| o.props.as_mut()) {
            panel.open = true;
            panel.add.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
    }

    /// The panel, or `None` when the note has no properties.
    pub(super) fn render_props(&self, path: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let panel = self.docs.get(path)?.props.as_ref()?;
        if panel.rows.is_empty() && !panel.open {
            return None;
        }
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let weak = cx.entity().downgrade();
        let mut list = div().flex().flex_col().gap_1();
        for (i, row) in panel.rows.iter().enumerate() {
            let key: SharedString = row.key.clone().into();
            let value: AnyElement = match &row.input {
                Some(input) => Input::new(input).small().into_any_element(),
                None => {
                    let (weak, path, key) = (weak.clone(), path.to_string(), row.key.clone());
                    Checkbox::new(SharedString::from(format!("prop-check-{i}")))
                        .checked(row.checked)
                        .on_click(move |checked, window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.set_checkbox(&path, &key, *checked, window, cx)
                            });
                        })
                        .into_any_element()
                }
            };
            let (remove_path, remove_key) = (path.to_string(), row.key.clone());
            list = list.child(
                div()
                    .id(SharedString::from(format!("prop-row-{i}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .w(px(180.))
                            .flex_none()
                            .truncate()
                            .text_color(muted)
                            .child(key.clone()),
                    )
                    .child(div().flex_1().min_w_0().child(value))
                    .child(
                        Button::new(SharedString::from(format!("prop-remove-{i}")))
                            .ghost()
                            .xsmall()
                            .label("×")
                            .tooltip(format!("Remove {key}"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.remove_property(&remove_path, &remove_key, window, cx)
                            })),
                    ),
            );
        }
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(180.)).flex_none())
                .child(div().flex_1().child(Input::new(&panel.add).small())),
        );
        Some(
            div()
                .flex_none()
                .px_6()
                .pt_4()
                .pb_3()
                .border_b_1()
                .border_color(border)
                .child(div().text_sm().text_color(muted).pb_2().child("Properties"))
                .child(list)
                .into_any_element(),
        )
    }
}
