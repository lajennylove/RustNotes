//! Running a query: `FROM` picks pages (or their tasks for `TASK`), then
//! the data commands run in the order written (page "Data Commands").

use crate::eval::{Ctx, row_value};
use crate::parse::{Command, Kind, Query, Source};
use crate::value::{Row, Value, compare, equals, page_of};
use bases::value::Date;
use rayon::prelude::*;
use std::cmp::Ordering;

/// The result of a query.
pub enum Output {
    Table {
        /// The first column's name ("File" / "Group"), or none (`WITHOUT ID`).
        id: Option<&'static str>,
        headers: Vec<String>,
        rows: Vec<(Value, Vec<Result<Value, String>>)>,
    },
    List {
        without_id: bool,
        grouped: bool,
        /// (id, value of the expression)
        items: Vec<(Value, Option<Result<Value, String>>)>,
    },
    Task {
        /// (heading: a file link or a group key, matched tasks as
        /// (file, item) roots)
        groups: Vec<(Value, Vec<(u32, u32)>)>,
    },
    Calendar {
        entries: Vec<(Date, Value)>,
    },
}

pub struct Ran {
    pub output: Output,
    /// The first error a row gave (rows that fail a `WHERE` are dropped).
    pub warning: Option<String>,
}

/// Pages `source` selects (a mask over the vault's files).
fn select(cx: &Ctx, source: &Source) -> Result<Vec<bool>, String> {
    let n = cx.data.files.len();
    let notes = |i: usize| cx.pages.pages.get(i).is_some_and(|p| p.is_note);
    Ok(match source {
        Source::Tag(t) => {
            let t = t.to_lowercase();
            let sub = format!("{t}/");
            (0..n)
                .map(|i| {
                    notes(i)
                        && cx.data.files[i].tags.iter().any(|x| {
                            let x = x.to_lowercase();
                            x == t || x.starts_with(&sub)
                        })
                })
                .collect()
        }
        Source::Path(p) => {
            let p = p.trim_matches('/');
            let prefix = format!("{p}/");
            let folder = p.is_empty() || cx.data.files.iter().any(|f| f.path.starts_with(&prefix));
            if folder {
                (0..n)
                    .map(|i| {
                        notes(i) && (p.is_empty() || cx.data.files[i].path.starts_with(&prefix))
                    })
                    .collect()
            } else {
                let with_md = format!("{p}.md");
                (0..n)
                    .map(|i| {
                        let path = &cx.data.files[i].path;
                        notes(i) && (path == p || *path == with_md)
                    })
                    .collect()
            }
        }
        Source::Link { target, outgoing } => {
            let target = target.split('|').next().unwrap_or("");
            let file = if target.trim().is_empty() || target.trim() == "#" {
                cx.this
            } else {
                cx.data.find(target, cx.this.unwrap_or(u32::MAX))
            };
            let mut mask = vec![false; n];
            if let Some(f) = file {
                if *outgoing {
                    if let Some(p) = cx.pages.get(f) {
                        for l in &p.outlinks {
                            if let Some(t) = l.file
                                && notes(t as usize)
                            {
                                mask[t as usize] = true;
                            }
                        }
                    }
                } else {
                    for &from in cx.data.backlinks(f) {
                        if notes(from as usize) {
                            mask[from as usize] = true;
                        }
                    }
                }
            }
            mask
        }
        Source::And(a, b) => {
            let (a, b) = (select(cx, a)?, select(cx, b)?);
            a.iter().zip(b).map(|(x, y)| *x && y).collect()
        }
        Source::Or(a, b) => {
            let (a, b) = (select(cx, a)?, select(cx, b)?);
            a.iter().zip(b).map(|(x, y)| *x || y).collect()
        }
        Source::Not(a) => {
            let a = select(cx, a)?;
            a.iter().enumerate().map(|(i, x)| !x && notes(i)).collect()
        }
    })
}

fn group_label(cx: &Ctx, v: &Value) -> String {
    format!("{}:{}", v.type_name(), cx.text(v))
}

/// Runs a parsed query.
pub fn run(q: &Query, cx: &Ctx) -> Result<Ran, String> {
    let mask = match &q.from {
        Some(s) => select(cx, s)?,
        None => cx.pages.pages.iter().map(|p| p.is_note).collect(),
    };
    let task = matches!(q.kind, Kind::Task);
    let mut rows: Vec<Row> = Vec::new();
    for (i, on) in mask.iter().enumerate() {
        if !on {
            continue;
        }
        if task {
            if let Some(p) = cx.pages.get(i as u32) {
                for (k, it) in p.items.iter().enumerate() {
                    if it.status.is_some() {
                        rows.push(Row {
                            base: Value::Item {
                                file: i as u32,
                                item: k as u32,
                            },
                            extra: Vec::new(),
                        });
                    }
                }
            }
        } else {
            rows.push(Row {
                base: Value::Page(i as u32),
                extra: Vec::new(),
            });
        }
    }
    let mut warning: Option<String> = None;
    let mut grouped = false;
    let view = |r: &Row| row_value(r.clone());
    for c in &q.commands {
        match c {
            Command::Where(e) => {
                let before = rows.len();
                let results: Vec<Result<bool, String>> = rows
                    .par_iter()
                    .map(|r| cx.eval(e, &view(r)).map(|v| v.truthy()))
                    .collect();
                let mut errors = 0;
                let mut kept = Vec::with_capacity(rows.len());
                for (r, ok) in rows.into_iter().zip(results) {
                    match ok {
                        Ok(true) => kept.push(r),
                        Ok(false) => {}
                        Err(e) => {
                            errors += 1;
                            warning.get_or_insert(e);
                        }
                    }
                }
                if before > 0 && errors == before {
                    return Err(format!(
                        "every row failed in WHERE: {}",
                        warning.unwrap_or_default()
                    ));
                }
                rows = kept;
            }
            Command::Sort(keys) => {
                let computed: Vec<Vec<Value>> = rows
                    .par_iter()
                    .map(|r| {
                        let v = view(r);
                        keys.iter()
                            .map(|(e, _)| cx.eval(e, &v).unwrap_or(Value::Null))
                            .collect()
                    })
                    .collect();
                let mut order: Vec<usize> = (0..rows.len()).collect();
                let path = |i: u32| {
                    cx.data
                        .files
                        .get(i as usize)
                        .map_or_else(String::new, |f| f.path.clone())
                };
                order.sort_by(|&a, &b| {
                    for (k, (_, desc)) in keys.iter().enumerate() {
                        let o = compare(&computed[a][k], &computed[b][k], &path);
                        let o = if *desc { o.reverse() } else { o };
                        if o != Ordering::Equal {
                            return o;
                        }
                    }
                    Ordering::Equal
                });
                let mut old: Vec<Option<Row>> = rows.into_iter().map(Some).collect();
                rows = order.into_iter().filter_map(|i| old[i].take()).collect();
            }
            Command::GroupBy(e, name) => {
                let keys: Vec<Value> = rows
                    .par_iter()
                    .map(|r| cx.eval(e, &view(r)).unwrap_or(Value::Null))
                    .collect();
                let mut index: std::collections::HashMap<String, usize> = Default::default();
                let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
                for (r, k) in rows.into_iter().zip(keys) {
                    let label = group_label(cx, &k);
                    let at = *index.entry(label).or_insert_with(|| {
                        groups.push((k.clone(), Vec::new()));
                        groups.len() - 1
                    });
                    // Distinct values with the same text stay apart.
                    let at = if equals(&groups[at].0, &k) {
                        at
                    } else {
                        groups
                            .iter()
                            .position(|(g, _)| equals(g, &k))
                            .unwrap_or_else(|| {
                                groups.push((k.clone(), Vec::new()));
                                groups.len() - 1
                            })
                    };
                    groups[at].1.push(row_value(r));
                }
                let path = |i: u32| {
                    cx.data
                        .files
                        .get(i as usize)
                        .map_or_else(String::new, |f| f.path.clone())
                };
                groups.sort_by(|a, b| compare(&a.0, &b.0, &path));
                rows = groups
                    .into_iter()
                    .map(|(key, members)| {
                        let mut fields = vec![
                            ("key".to_string(), key.clone()),
                            ("rows".to_string(), Value::list(members)),
                        ];
                        if let Some(n) = name {
                            fields.push((n.clone(), key));
                        }
                        Row {
                            base: Value::object(fields),
                            extra: Vec::new(),
                        }
                    })
                    .collect();
                grouped = true;
            }
            Command::Flatten(e, name) => {
                let values: Vec<Value> = rows
                    .par_iter()
                    .map(|r| cx.eval(e, &view(r)).unwrap_or(Value::Null))
                    .collect();
                let mut out = Vec::with_capacity(rows.len());
                for (r, v) in rows.into_iter().zip(values) {
                    let items = match v {
                        Value::List(l) => (*l).clone(),
                        v => vec![v],
                    };
                    for x in items {
                        let mut row = r.clone();
                        row.extra.retain(|(k, _)| k != name);
                        row.extra.push((name.clone(), x));
                        out.push(row);
                    }
                }
                rows = out;
            }
            Command::Limit(n) => rows.truncate(*n),
        }
    }

    let id_of = |r: &Row| -> Value {
        match &r.base {
            Value::Page(i) => cx.get(&Value::File(*i), "link"),
            Value::Object(_) if grouped => cx.get(&r.base, "key"),
            Value::Item { .. } => cx.get(&r.base, "link"),
            v => v.clone(),
        }
    };
    let output = match &q.kind {
        Kind::Table {
            without_id,
            columns,
        } => {
            let out: Vec<(Value, Vec<Result<Value, String>>)> = rows
                .par_iter()
                .map(|r| {
                    let v = view(r);
                    (
                        id_of(r),
                        columns.iter().map(|(e, _)| cx.eval(e, &v)).collect(),
                    )
                })
                .collect();
            Output::Table {
                id: (!without_id).then_some(if grouped { "Group" } else { "File" }),
                headers: columns.iter().map(|(_, h)| h.clone()).collect(),
                rows: out,
            }
        }
        Kind::List { without_id, expr } => Output::List {
            without_id: *without_id,
            grouped,
            items: rows
                .par_iter()
                .map(|r| (id_of(r), expr.as_ref().map(|e| cx.eval(e, &view(r)))))
                .collect(),
        },
        Kind::Task => Output::Task {
            groups: task_groups(cx, &rows, grouped),
        },
        Kind::Calendar(e) => {
            let mut entries = Vec::new();
            for r in &rows {
                if let Ok(Value::Date(d)) = cx.eval(e, &view(r)) {
                    entries.push((d, id_of(r)));
                }
            }
            entries.sort_by_key(|e| e.0.dt);
            Output::Calendar { entries }
        }
    };
    Ok(Ran { output, warning })
}

fn items_of(v: &Value, out: &mut Vec<(u32, u32)>) {
    match v {
        Value::Item { file, item } => out.push((*file, *item)),
        Value::Row(r) => items_of(&r.base, out),
        Value::List(l) => l.iter().for_each(|x| items_of(x, out)),
        _ => {}
    }
}

/// Matched tasks as trees: a task whose parent also matched is shown under
/// it, not again on its own.
fn roots(cx: &Ctx, matched: &[(u32, u32)]) -> Vec<(u32, u32)> {
    let set: std::collections::HashSet<(u32, u32)> = matched.iter().copied().collect();
    let mut out = Vec::new();
    for &(f, i) in matched {
        let mut covered = false;
        let mut at = cx
            .pages
            .get(f)
            .and_then(|p| p.items.get(i as usize)?.parent);
        while let Some(p) = at {
            if set.contains(&(f, p)) {
                covered = true;
                break;
            }
            at = cx
                .pages
                .get(f)
                .and_then(|pg| pg.items.get(p as usize)?.parent);
        }
        if !covered && !out.contains(&(f, i)) {
            out.push((f, i));
        }
    }
    out
}

fn task_groups(cx: &Ctx, rows: &[Row], grouped: bool) -> Vec<(Value, Vec<(u32, u32)>)> {
    if grouped {
        return rows
            .iter()
            .map(|r| {
                let mut items = Vec::new();
                items_of(&cx.get(&r.base, "rows"), &mut items);
                (cx.get(&r.base, "key"), roots(cx, &items))
            })
            .collect();
    }
    let mut items = Vec::new();
    for r in rows {
        items_of(&r.base, &mut items);
    }
    let roots = roots(cx, &items);
    // One group per file, in the order files first appear.
    let mut groups: Vec<(Value, Vec<(u32, u32)>)> = Vec::new();
    for (f, i) in roots {
        let key = cx.get(&Value::File(f), "link");
        match groups.iter_mut().find(|(k, _)| page_of(k) == Some(f)) {
            Some(g) => g.1.push((f, i)),
            None => groups.push((key, vec![(f, i)])),
        }
    }
    groups
}
