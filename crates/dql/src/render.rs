//! Query results as Markdown for the reading view, laid out as Dataview
//! shows them: a table with "File (N)", a bullet list, tasks under their
//! file, a month grid for calendars.

use crate::eval::{Ctx, date_text};
use crate::run::{Output, Ran};
use crate::value::{Link, Value, duration_text};
use app_core::reading::{escape, file_url, new_url};
use bases::value::number_text;

pub(crate) fn link_md(l: &Link) -> String {
    let url = match l.file {
        Some(_) => file_url(&l.path, l.subpath.as_deref()),
        None => new_url(&l.path),
    };
    format!("[{}](<{url}>)", escape(&l.label()))
}

/// Text that may hold Markdown: `[[wikilinks]]` become links.
pub(crate) fn string_md(cx: &Ctx, s: &str) -> String {
    let doc = ofm::parse(s);
    let mut out = String::new();
    let mut at = 0;
    for l in &doc.links {
        if l.kind != ofm::LinkKind::Wiki {
            continue;
        }
        out.push_str(&s[at..l.range.start]);
        let target = match &l.subpath {
            Some(sub) => format!("{}#{sub}", l.target),
            None => l.target.clone(),
        };
        let mut link = cx.link(&target, l.embed);
        link.display = l.alias.clone();
        out.push_str(&link_md(&link));
        at = l.range.end;
    }
    out.push_str(&s[at..]);
    out
}

/// A value as inline Markdown.
pub fn value_md(cx: &Ctx, v: &Value) -> String {
    match v {
        Value::Null => "\\-".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number_text(*n),
        Value::String(s) => string_md(cx, s),
        Value::Date(d) => date_text(d),
        Value::Duration(d) => duration_text(d),
        Value::Link(l) => link_md(l),
        Value::List(l) => l
            .iter()
            .map(|x| value_md(cx, x))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(o) => o
            .iter()
            .map(|(k, x)| format!("{}: {}", escape(k), value_md(cx, x)))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Page(_) | Value::File(_) => match crate::value::page_of(v) {
            Some(i) => value_md(cx, &cx.get(&Value::File(i), "link")),
            None => String::new(),
        },
        Value::Item { .. } => string_md(cx, &cx.text(v)),
        Value::Row(r) => value_md(cx, &r.base),
    }
}

fn cell(cx: &Ctx, v: &Result<Value, String>) -> String {
    let text = match v {
        Ok(v) => value_md(cx, v),
        Err(e) => format!("*{}*", escape(e)),
    };
    text.replace("\r\n", " ")
        .replace('\n', " ")
        .replace('|', "\\|")
}

/// The Markdown for a query's result.
pub fn markdown(ran: &Ran, cx: &Ctx) -> String {
    match &ran.output {
        Output::Table { id, headers, rows } => {
            if id.is_none() && headers.is_empty() {
                return String::new();
            }
            if rows.is_empty() {
                return "*No results to show for table query.*".into();
            }
            let mut head: Vec<String> = Vec::new();
            if let Some(name) = id {
                head.push(format!("{name} ({})", rows.len()));
            }
            head.extend(headers.iter().map(|h| escape(h).replace('|', "\\|")));
            let mut out = format!(
                "| {} |\n|{}\n",
                head.join(" | "),
                " --- |".repeat(head.len())
            );
            for (row_id, cells) in rows {
                let mut line: Vec<String> = Vec::new();
                if id.is_some() {
                    line.push(cell(cx, &Ok(row_id.clone())));
                }
                line.extend(cells.iter().map(|c| cell(cx, c)));
                out.push_str(&format!("| {} |\n", line.join(" | ")));
            }
            out
        }
        Output::List {
            without_id,
            grouped,
            items,
        } => {
            if items.is_empty() {
                return "*No results to show for list query.*".into();
            }
            let mut out = String::new();
            for (row_id, value) in items {
                let id = value_md(cx, row_id);
                let shown = value.as_ref().map(|v| match v {
                    Ok(v) => v.clone(),
                    Err(e) => Value::str(format!("Error: {e}")),
                });
                match (shown, *grouped, *without_id) {
                    (None, _, _) => out.push_str(&format!("- {id}\n")),
                    (Some(v), true, false) => {
                        out.push_str(&format!("- {id}\n"));
                        let items = match &v {
                            Value::List(l) => l.to_vec(),
                            v => vec![v.clone()],
                        };
                        for x in items {
                            out.push_str(&format!("    - {}\n", value_md(cx, &x)));
                        }
                    }
                    (Some(v), _, true) => out.push_str(&format!("- {}\n", value_md(cx, &v))),
                    (Some(v), false, false) => {
                        out.push_str(&format!("- {id}: {}\n", value_md(cx, &v)))
                    }
                }
            }
            out
        }
        Output::Task { groups } => {
            if groups.iter().all(|(_, g)| g.is_empty()) {
                return "*No results to show for task query.*".into();
            }
            let mut out = String::new();
            for (key, roots) in groups {
                if roots.is_empty() {
                    continue;
                }
                out.push_str(&format!("**{}** ({})\n\n", value_md(cx, key), roots.len()));
                for &(f, i) in roots {
                    task_md(cx, f, i, 0, &mut out);
                }
                out.push('\n');
            }
            out
        }
        Output::Calendar { entries } => calendar(entries),
    }
}

fn task_md(cx: &Ctx, file: u32, item: u32, depth: usize, out: &mut String) {
    let Some(it) = cx.pages.get(file).and_then(|p| p.items.get(item as usize)) else {
        return;
    };
    let indent = "    ".repeat(depth);
    let mark = match it.status {
        Some(' ') => "[ ] ",
        Some(_) => "[x] ",
        None => "",
    };
    let text = string_md(cx, &it.text);
    if it.status.is_some()
        && let Some(f) = cx.data.files.get(file as usize)
    {
        crate::record_task(&f.path, it.line);
    }
    out.push_str(&format!("{indent}- {mark}{text}\n"));
    for &c in &it.children {
        task_md(cx, file, c, depth + 1, out);
    }
}

fn calendar(entries: &[(bases::value::Date, Value)]) -> String {
    if entries.is_empty() {
        return "*No results to show for calendar query.*".into();
    }
    let mut out = String::new();
    let mut i = 0;
    while i < entries.len() {
        let first = entries[i].0.dt.date();
        let (y, m) = (first.year(), first.month());
        let mut j = i;
        while j < entries.len() && entries[j].0.dt.year() == y && entries[j].0.dt.month() == m {
            j += 1;
        }
        let month = &entries[i..j];
        let start = first.first_of_month();
        out.push_str(&format!(
            "**{}**\n\n| Mon | Tue | Wed | Thu | Fri | Sat | Sun |\n| --- | --- | --- | --- | --- | --- | --- |\n",
            crate::luxon::format(
                &bases::value::Date {
                    dt: start.to_datetime(jiff::civil::Time::midnight()),
                    time: false
                },
                "MMMM yyyy"
            )
        ));
        let lead = start.weekday().to_monday_zero_offset() as usize;
        let days = start.days_in_month() as usize;
        let mut cells: Vec<String> = vec![String::new(); lead];
        for d in 1..=days {
            let mut c = d.to_string();
            for (_, v) in month.iter().filter(|(date, _)| date.dt.day() as usize == d) {
                match v {
                    Value::Link(l) => {
                        let url = file_url(&l.path, None);
                        c.push_str(&format!(" [•](<{url}> \"{}\")", escape(&l.label())));
                    }
                    _ => c.push_str(" •"),
                }
            }
            cells.push(c);
        }
        while !cells.len().is_multiple_of(7) {
            cells.push(String::new());
        }
        for week in cells.chunks(7) {
            out.push_str(&format!("| {} |\n", week.join(" | ")));
        }
        out.push('\n');
        i = j;
    }
    out
}
