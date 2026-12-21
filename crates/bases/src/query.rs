//! Running one view of a base: filter the files, compute the columns,
//! sort, limit, group and summarise.

use crate::base::{Base, Filter};
use crate::data::Data;
use crate::eval::{Eval, Formulas, numbers_summary};
use crate::expr::{self, Expr};
use crate::value::{Date, Duration, Value, date_ms, display, number_text, sort_order};
use rayon::prelude::*;
use std::collections::HashSet;

pub type Cell = Result<Value, String>;

#[derive(Debug, Clone)]
pub struct Column {
    /// Property id (`file.name`, `note.status`, `formula.total`).
    pub id: String,
    /// Header text: the display name, else the id without `note.`.
    pub title: String,
    /// Width from the view's `columnSize`.
    pub width: Option<f32>,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub file: u32,
    pub cells: Vec<Cell>,
}

#[derive(Debug, Clone)]
pub struct Group {
    /// Empty without `groupBy`; "No value" for files without one.
    pub label: String,
    pub rows: Vec<Row>,
}

#[derive(Debug, Clone, Default)]
pub struct Output {
    pub columns: Vec<Column>,
    pub groups: Vec<Group>,
    /// Matching files before `limit`.
    pub matched: usize,
    /// Summary text per column (`None` where the view has none).
    pub summaries: Vec<Option<(String, String)>>,
    /// Problems with the base's own expressions (shown once, not per row).
    pub errors: Vec<String>,
    /// For cards: the picture property's value per file, in row order.
    pub images: Vec<Option<String>>,
}

impl Output {
    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.groups.iter().flat_map(|g| g.rows.iter())
    }
}

enum Compiled {
    Expr(Result<Expr, String>, String),
    And(Vec<Compiled>),
    Or(Vec<Compiled>),
    Not(Vec<Compiled>),
}

fn compile(f: &Filter) -> Compiled {
    match f {
        Filter::Expr(s) => Compiled::Expr(expr::parse(s), s.clone()),
        Filter::And(v) => Compiled::And(v.iter().map(compile).collect()),
        Filter::Or(v) => Compiled::Or(v.iter().map(compile).collect()),
        Filter::Not(v) => Compiled::Not(v.iter().map(compile).collect()),
    }
}

fn errors_of(c: &Compiled, out: &mut Vec<String>) {
    match c {
        Compiled::Expr(Err(e), src) => out.push(format!("Filter \"{src}\": {e}")),
        Compiled::Expr(..) => {}
        Compiled::And(v) | Compiled::Or(v) | Compiled::Not(v) => {
            v.iter().for_each(|c| errors_of(c, out))
        }
    }
}

fn passes(c: &Compiled, ev: &Eval) -> bool {
    match c {
        // An expression that fails for a file filters that file out.
        Compiled::Expr(e, _) => e
            .as_ref()
            .ok()
            .and_then(|e| ev.eval(e).ok())
            .is_some_and(|v| v.truthy()),
        Compiled::And(v) => v.iter().all(|c| passes(c, ev)),
        Compiled::Or(v) => v.is_empty() || v.iter().any(|c| passes(c, ev)),
        Compiled::Not(v) => !v.iter().any(|c| passes(c, ev)),
    }
}

/// Formulas of a base, parsed.
pub fn formulas(base: &Base) -> Formulas {
    base.formulas
        .iter()
        .map(|(k, v)| (k.clone(), expr::parse(v)))
        .collect()
}

/// The header for a property id.
pub fn title(base: &Base, id: &str) -> String {
    if let Some(n) = base.display_name(id) {
        return n.to_string();
    }
    let bare = id.strip_prefix("note.").unwrap_or(id);
    match bare {
        "file.name" => "file name".into(),
        "file.basename" => "file base name".into(),
        "file.ext" => "file extension".into(),
        "file.mtime" => "modified time".into(),
        "file.ctime" => "created time".into(),
        _ => bare.strip_prefix("formula.").unwrap_or(bare).to_string(),
    }
}

/// Whether running `base` needs file times (`file.ctime`/`file.mtime`),
/// which cost a file-system call per file.
pub fn needs_times(base: &Base) -> bool {
    let mut texts: Vec<&str> = base.formulas.iter().map(|(_, v)| v.as_str()).collect();
    fn walk<'a>(f: &'a Filter, out: &mut Vec<&'a str>) {
        match f {
            Filter::Expr(s) => out.push(s),
            Filter::And(v) | Filter::Or(v) | Filter::Not(v) => v.iter().for_each(|f| walk(f, out)),
        }
    }
    if let Some(f) = &base.filters {
        walk(f, &mut texts);
    }
    for v in &base.views {
        if let Some(f) = &v.filters {
            walk(f, &mut texts);
        }
        texts.extend(v.order.iter().map(String::as_str));
        texts.extend(v.sort.iter().map(|s| s.property.as_str()));
        texts.extend(v.group_by.iter().map(|s| s.property.as_str()));
    }
    texts
        .iter()
        .any(|t| t.contains("ctime") || t.contains("mtime"))
}

/// Runs view `view` (the first when out of range; a plain file list when
/// the base has no views). `this` is the file `this` refers to.
pub fn run(
    base: &Base,
    view: usize,
    data: &Data,
    this: Option<u32>,
    now: jiff::civil::DateTime,
) -> Output {
    let default = crate::base::View {
        kind: "table".into(),
        name: "Table".into(),
        ..Default::default()
    };
    let v = base
        .views
        .get(view)
        .or(base.views.first())
        .unwrap_or(&default);
    let formulas = formulas(base);
    let mut out = Output::default();
    for (name, f) in &formulas {
        if let Err(e) = f {
            out.errors.push(format!("Formula {name}: {e}"));
        }
    }
    let global = base.filters.as_ref().map(compile);
    let local = v.filters.as_ref().map(compile);
    for c in global.iter().chain(local.iter()) {
        errors_of(c, &mut out.errors);
    }
    let ids: Vec<String> = if v.order.is_empty() {
        vec!["file.name".to_string()]
    } else {
        v.order.clone()
    };
    let col_exprs: Vec<Expr> = ids.iter().map(|id| Expr::property(id)).collect();
    let sort_exprs: Vec<(Expr, bool)> = v
        .sort
        .iter()
        .map(|s| (Expr::property(&s.property), s.descending))
        .collect();
    let group_expr = v.group_by.as_ref().map(|g| Expr::property(&g.property));
    let image_expr = v.image.as_ref().map(|p| Expr::property(p));
    out.columns = ids
        .iter()
        .map(|id| Column {
            id: id.clone(),
            title: title(base, id),
            width: v.column_size.iter().find(|(k, _)| k == id).map(|(_, w)| *w),
        })
        .collect();

    struct Found {
        row: Row,
        keys: Vec<Value>,
        group: Value,
        image: Option<String>,
    }
    let names = |i: u32| data.files[i as usize].basename.clone();
    let mut found: Vec<Found> = (0..data.files.len() as u32)
        .into_par_iter()
        .filter_map(|i| {
            let ev = Eval::new(data, &formulas, i, this, now);
            if !global.iter().chain(local.iter()).all(|c| passes(c, &ev)) {
                return None;
            }
            let cells = col_exprs.iter().map(|e| ev.eval(e)).collect();
            let keys = sort_exprs
                .iter()
                .map(|(e, _)| ev.eval(e).unwrap_or(Value::Null))
                .collect();
            let group = group_expr
                .as_ref()
                .map_or(Value::Null, |e| ev.eval(e).unwrap_or(Value::Null));
            let image = image_expr.as_ref().and_then(|e| {
                let v = ev.eval(e).ok()?;
                image_path(&v, data)
            });
            Some(Found {
                row: Row { file: i, cells },
                keys,
                group,
                image,
            })
        })
        .collect();
    found.par_sort_by(|a, b| {
        for (k, (_, desc)) in sort_exprs.iter().enumerate() {
            let mut o = sort_order(&a.keys[k], &b.keys[k], &names);
            if *desc && !(a.keys[k].is_empty() || b.keys[k].is_empty()) {
                o = o.reverse();
            }
            if o.is_ne() {
                return o;
            }
        }
        crate::value::natural(
            &data.files[a.row.file as usize].path,
            &data.files[b.row.file as usize].path,
        )
    });
    out.matched = found.len();
    if let Some(limit) = v.limit {
        found.truncate(limit);
    }

    // Summaries over every shown row.
    out.summaries = out
        .columns
        .iter()
        .enumerate()
        .map(|(c, col)| {
            let (_, name) = v.summaries.iter().find(|(k, _)| *k == col.id)?;
            let values: Vec<Value> = found
                .iter()
                .filter_map(|f| f.row.cells[c].as_ref().ok().cloned())
                .collect();
            let text = summary(base, name, values, data, &formulas, this, now);
            Some((name.clone(), text))
        })
        .collect();

    // Groups, in key order (or `groupOrder`), rows keep their sort order.
    let Some(g) = &v.group_by else {
        out.images = found.iter().map(|f| f.image.clone()).collect();
        out.groups = vec![Group {
            label: String::new(),
            rows: found.into_iter().map(|f| f.row).collect(),
        }];
        return out;
    };
    let labels: Vec<String> = found.iter().map(|f| display(&f.group, &names)).collect();
    let mut keys: Vec<(Value, String)> = Vec::new();
    let mut seen = HashSet::new();
    for (f, label) in found.iter().zip(&labels) {
        if seen.insert(label.as_str()) {
            keys.push((f.group.clone(), label.clone()));
        }
    }
    keys.sort_by(|a, b| {
        let o = sort_order(&a.0, &b.0, &names);
        if g.descending && !(a.0.is_empty() || b.0.is_empty()) {
            o.reverse()
        } else {
            o
        }
    });
    if let Some(order) = &v.group_order {
        keys = order
            .iter()
            .filter_map(|want| {
                keys.iter()
                    .find(|(k, label)| match want {
                        Some(w) => label == w,
                        None => k.is_empty(),
                    })
                    .cloned()
            })
            .collect();
    }
    let mut groups: Vec<Group> = keys
        .iter()
        .map(|(k, label)| Group {
            label: if k.is_empty() {
                "No value".into()
            } else {
                label.clone()
            },
            rows: Vec::new(),
        })
        .collect();
    let index: std::collections::HashMap<&str, usize> = keys
        .iter()
        .enumerate()
        .map(|(i, (_, l))| (l.as_str(), i))
        .collect();
    let mut images = vec![Vec::new(); groups.len()];
    for (f, label) in found.into_iter().zip(&labels) {
        if let Some(&i) = index.get(label.as_str()) {
            groups[i].rows.push(f.row);
            images[i].push(f.image);
        }
    }
    out.images = images.into_iter().flatten().collect();
    out.groups = groups;
    out
}

fn image_path(v: &Value, data: &Data) -> Option<String> {
    match v {
        Value::Image(s) | Value::String(s) if !s.is_empty() => Some(s.to_string()),
        Value::Link(l) => Some(
            l.file
                .map(|i| data.files[i as usize].path.clone())
                .unwrap_or_else(|| l.target.clone()),
        ),
        Value::File(i) => Some(data.files[*i as usize].path.clone()),
        Value::List(l) => l.first().and_then(|x| image_path(x, data)),
        _ => None,
    }
}

/// A summary's text: a built-in name (Average, Sum, Earliest, Checked, …)
/// or a custom summary of the base, evaluated with `values` bound.
pub fn summary(
    base: &Base,
    name: &str,
    values: Vec<Value>,
    data: &Data,
    formulas: &Formulas,
    this: Option<u32>,
    now: jiff::civil::DateTime,
) -> String {
    let names = |i: u32| data.files[i as usize].basename.clone();
    if let Some((_, src)) = base.summaries.iter().find(|(k, _)| k == name) {
        let Some(row) = this.or((!data.files.is_empty()).then_some(0)) else {
            return String::new();
        };
        let ev = Eval::new(data, formulas, row, this, now);
        return match expr::parse(src) {
            Ok(e) => match ev.with_local("values", Value::list(values), &e) {
                Ok(v) => display(&v, &names),
                Err(e) => format!("Error: {e}"),
            },
            Err(e) => format!("Error: {e}"),
        };
    }
    let nums: Vec<f64> = values
        .iter()
        .filter(|v| matches!(v, Value::Number(_)))
        .filter_map(Value::as_number)
        .collect();
    let dates: Vec<Date> = values.iter().filter_map(Value::as_date).collect();
    let num = |v: Value| match v {
        Value::Number(n) => {
            let r = (n * 1000.0).round() / 1000.0;
            number_text(r)
        }
        _ => String::new(),
    };
    match name.to_ascii_lowercase().as_str() {
        "average" => num(numbers_summary("mean", &nums)),
        "sum" => num(numbers_summary("sum", &nums)),
        "median" => num(numbers_summary("median", &nums)),
        "stddev" => {
            if nums.is_empty() {
                return String::new();
            }
            let mean = nums.iter().sum::<f64>() / nums.len() as f64;
            let var = nums.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / nums.len() as f64;
            num(Value::Number(var.sqrt()))
        }
        "min" if !nums.is_empty() => num(numbers_summary("min", &nums)),
        "max" if !nums.is_empty() => num(numbers_summary("max", &nums)),
        "range" if !nums.is_empty() => {
            let lo = nums.iter().copied().fold(f64::MAX, f64::min);
            let hi = nums.iter().copied().fold(f64::MIN, f64::max);
            num(Value::Number(hi - lo))
        }
        "earliest" | "min" => dates
            .iter()
            .min()
            .map(|d| display(&Value::Date(*d), &names))
            .unwrap_or_default(),
        "latest" | "max" => dates
            .iter()
            .max()
            .map(|d| display(&Value::Date(*d), &names))
            .unwrap_or_default(),
        "range" => match (dates.iter().min(), dates.iter().max()) {
            (Some(a), Some(b)) => crate::value::duration_text(&Duration {
                months: 0,
                ms: date_ms(b) - date_ms(a),
            }),
            _ => String::new(),
        },
        "checked" => values
            .iter()
            .filter(|v| matches!(v, Value::Bool(true)))
            .count()
            .to_string(),
        "unchecked" => values
            .iter()
            .filter(|v| matches!(v, Value::Bool(false)))
            .count()
            .to_string(),
        "empty" => values.iter().filter(|v| v.is_empty()).count().to_string(),
        "filled" => values.iter().filter(|v| !v.is_empty()).count().to_string(),
        "unique" => values
            .iter()
            .filter(|v| !v.is_empty())
            .map(|v| display(v, &names))
            .collect::<HashSet<_>>()
            .len()
            .to_string(),
        _ => String::new(),
    }
}

/// A cell's text: notes' names without `.md` (as links show them),
/// checkboxes for booleans.
pub fn cell_text(column: &str, row_file: u32, v: &Value, data: &Data) -> String {
    let names = |i: u32| data.files[i as usize].basename.clone();
    match v {
        Value::Bool(true) => "☑".to_string(),
        Value::Bool(false) => "☐".to_string(),
        Value::Number(n) => number_text((n * 1e6).round() / 1e6),
        Value::String(_) if column == "file.name" && data.files[row_file as usize].ext == "md" => {
            data.files[row_file as usize].basename.clone()
        }
        v => display(v, &names),
    }
}

/// Rows shown in a base embedded in a note's reading view.
pub const EMBED_ROWS: usize = 200;

/// A view as Markdown for the reading view: a table (or a list for list
/// views), group headings in bold, file names and links as `rn:file/`
/// links, summaries in a last row.
pub fn markdown(base: &Base, view: usize, out: &Output, data: &Data) -> String {
    use app_core::reading::{escape, file_url};
    let link = |file: u32, label: &str| {
        format!(
            "[{}](<{}>)",
            escape(label),
            file_url(&data.files[file as usize].path, None)
        )
    };
    let cell = |row: &Row, c: usize| -> String {
        let id = out.columns[c].id.as_str();
        match &row.cells[c] {
            Err(e) => format!("*Error: {}*", escape(e)),
            Ok(v) => {
                let text = cell_text(id, row.file, v, data);
                let target = match v {
                    _ if matches!(id, "file.name" | "file.basename" | "file.path" | "file") => {
                        Some(row.file)
                    }
                    Value::File(i) => Some(*i),
                    Value::Link(l) => l.file,
                    _ => None,
                };
                let text = text.replace(['\n', '\r'], " ");
                match target {
                    Some(f) => link(f, &text),
                    None => escape(&text).replace('|', "\\|"),
                }
            }
        }
    };
    let kind = base.views.get(view).map_or("table", |v| v.kind.as_str());
    let mut md = String::new();
    if out.matched == 0 {
        md.push_str("*No files match this view.*\n");
    }
    for e in &out.errors {
        md.push_str(&format!("*{}*\n\n", escape(e)));
    }
    let mut shown = 0;
    for group in &out.groups {
        if shown >= EMBED_ROWS {
            break;
        }
        if !group.label.is_empty() {
            md.push_str(&format!("**{}**\n\n", escape(&group.label)));
        }
        if kind == "list" {
            for row in group.rows.iter().take(EMBED_ROWS - shown) {
                let parts: Vec<String> = (0..out.columns.len())
                    .filter(|&c| c == 0 || !matches!(&row.cells[c], Ok(v) if v.is_empty()))
                    .map(|c| cell(row, c))
                    .collect();
                md.push_str(&format!("- {}\n", parts.join(" · ")));
                shown += 1;
            }
            md.push('\n');
            continue;
        }
        let titles: Vec<String> = out
            .columns
            .iter()
            .map(|c| escape(&c.title).replace('|', "\\|"))
            .collect();
        md.push_str(&format!("| {} |\n", titles.join(" | ")));
        md.push_str(&format!("|{}\n", " --- |".repeat(titles.len())));
        for row in group.rows.iter().take(EMBED_ROWS - shown) {
            let cells: Vec<String> = (0..out.columns.len()).map(|c| cell(row, c)).collect();
            md.push_str(&format!("| {} |\n", cells.join(" | ")));
            shown += 1;
        }
        md.push('\n');
    }
    if out.summaries.iter().any(Option::is_some) && kind != "list" {
        let cells: Vec<String> = out
            .summaries
            .iter()
            .map(|s| {
                s.as_ref()
                    .map(|(n, v)| format!("*{}* {}", escape(n), escape(v)))
                    .unwrap_or_default()
            })
            .collect();
        let row = format!("| {} |\n\n", cells.join(" | "));
        if out.groups.len() == 1 && md.ends_with("|\n\n") {
            // Under the only table.
            md.pop();
            md.push_str(&row);
        } else {
            let blank = vec![""; cells.len()].join("|");
            let rule = " --- |".repeat(cells.len());
            md.push_str(&format!("|{blank}|\n|{rule}\n{row}"));
        }
    }
    let total = out.rows().count();
    if total > shown {
        md.push_str(&format!("*{} more not shown.*\n", total - shown));
    }
    md
}
