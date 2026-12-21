//! Evaluating DQL expressions against a row: fields of pages, `file`
//! objects, list items and query rows; operators; every function of the
//! Help page "Functions" (most map over a list given as first argument).

use crate::luxon;
use crate::pages::{Item, Page, Pages};
use crate::parse::{Expr, Op};
use crate::value::{
    Link, Row, Value, add_duration, canonical, compare, date_diff, duration_text, equals,
    parse_date, parse_duration,
};
use bases::value::{Date, number_text};
use jiff::civil::DateTime;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

/// What a query runs against.
pub struct Ctx<'a> {
    pub data: &'a bases::Data,
    pub pages: &'a Pages,
    /// The note showing the query (`this`, `[[]]`).
    pub this: Option<u32>,
    pub now: DateTime,
}

type Res = Result<Value, String>;

thread_local! {
    static REGEXES: RefCell<HashMap<String, Result<regex::Regex, String>>> = RefCell::new(HashMap::new());
}

/// A compiled regular expression (Rust `regex` syntax), cached per thread.
fn regex(pattern: &str) -> Result<regex::Regex, String> {
    REGEXES.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() > 256 {
            cache.clear();
        }
        cache
            .entry(pattern.to_string())
            .or_insert_with(|| {
                regex::Regex::new(pattern).map_err(|e| format!("invalid regex '{pattern}': {e}"))
            })
            .clone()
    })
}

fn day_start(dt: DateTime) -> DateTime {
    dt.date().to_datetime(jiff::civil::Time::midnight())
}

fn day_end(dt: DateTime) -> DateTime {
    dt.date()
        .to_datetime(jiff::civil::Time::new(23, 59, 59, 999_000_000).unwrap_or_default())
}

impl<'a> Ctx<'a> {
    fn page(&self, i: u32) -> Option<&Page> {
        self.pages.get(i)
    }

    fn path(&self, i: u32) -> String {
        self.data
            .files
            .get(i as usize)
            .map_or_else(String::new, |f| f.path.clone())
    }

    /// `date(today)`, `date(sow)`…
    pub fn date_word(&self, word: &str) -> Option<Date> {
        let now = self.now;
        let date = |dt: DateTime| Date { dt, time: false };
        let time = |dt: DateTime| Date { dt, time: true };
        let today = day_start(now);
        let weekday = now.weekday().to_monday_zero_offset() as i64;
        let first_of_month = now.date().first_of_month();
        let first_of_year = jiff::civil::Date::new(now.year(), 1, 1).ok()?;
        Some(match word {
            "today" => date(today),
            "now" => time(now),
            "tomorrow" => date(today.checked_add(jiff::Span::new().days(1)).ok()?),
            "yesterday" => date(today.checked_sub(jiff::Span::new().days(1)).ok()?),
            "sow" => date(today.checked_sub(jiff::Span::new().days(weekday)).ok()?),
            "eow" => time(day_end(
                today
                    .checked_add(jiff::Span::new().days(6 - weekday))
                    .ok()?,
            )),
            "som" => date(first_of_month.to_datetime(jiff::civil::Time::midnight())),
            "eom" => time(day_end(
                now.date()
                    .last_of_month()
                    .to_datetime(jiff::civil::Time::midnight()),
            )),
            "soy" => date(first_of_year.to_datetime(jiff::civil::Time::midnight())),
            "eoy" => time(day_end(
                jiff::civil::Date::new(now.year(), 12, 31)
                    .ok()?
                    .to_datetime(jiff::civil::Time::midnight()),
            )),
            _ => return None,
        })
    }

    /// A link written in a query, seen from the note showing it.
    pub fn link(&self, text: &str, embed: bool) -> Link {
        let (target, display) = match text.split_once('|') {
            Some((t, d)) => (t, Some(d.to_string())),
            None => (text, None),
        };
        let (path_part, sub) = match target.split_once('#') {
            Some((p, s)) => (p, Some(s.to_string()).filter(|s| !s.is_empty())),
            None => (target, None),
        };
        let file = if path_part.trim().is_empty() {
            self.this
        } else {
            self.data.find(path_part, self.this.unwrap_or(u32::MAX))
        };
        Link {
            path: file.map_or_else(|| path_part.trim().to_string(), |f| self.path(f)),
            subpath: sub,
            display,
            embed,
            file,
        }
    }

    fn file_link(&self, i: u32, subpath: Option<String>) -> Value {
        Value::Link(Arc::new(Link {
            path: self.path(i),
            subpath,
            display: None,
            embed: false,
            file: Some(i),
        }))
    }

    /// Text of a value, for `string()`, `+` with text and `join()`.
    pub fn text(&self, v: &Value) -> String {
        match v {
            Value::Null => "null".into(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => number_text(*n),
            Value::String(s) => s.to_string(),
            Value::Date(d) => date_text(d),
            Value::Duration(d) => duration_text(d),
            Value::Link(l) => link_markdown(l),
            Value::List(l) => l
                .iter()
                .map(|x| self.text(x))
                .collect::<Vec<_>>()
                .join(", "),
            Value::Object(o) => o
                .iter()
                .map(|(k, x)| format!("{k}: {}", self.text(x)))
                .collect::<Vec<_>>()
                .join(", "),
            Value::Page(i) | Value::File(i) => format!("[[{}]]", self.path(*i)),
            Value::Item { file, item } => self
                .item(*file, *item)
                .map_or_else(String::new, |it| it.text.clone()),
            Value::Row(r) => self.text(&r.base),
        }
    }

    fn item(&self, file: u32, item: u32) -> Option<&Item> {
        self.page(file)?.items.get(item as usize)
    }

    /// Field `name` of a value (`a.name`, a bare name on a row).
    pub fn get(&self, v: &Value, name: &str) -> Value {
        match v {
            Value::Row(r) => lookup(&r.extra, name).unwrap_or_else(|| self.get(&r.base, name)),
            Value::Page(i) => {
                if name == "file" {
                    return Value::File(*i);
                }
                self.page(*i)
                    .and_then(|p| lookup(&p.fields, name))
                    .unwrap_or(Value::Null)
            }
            Value::File(i) => self.file_field(*i, name),
            Value::Item { file, item } => self.item_field(*file, *item, name),
            Value::Object(o) => lookup(o, name).unwrap_or(Value::Null),
            Value::Link(l) => match l.file {
                Some(f) => self.get(&Value::Page(f), name),
                None => Value::Null,
            },
            Value::Date(d) => date_field(d, name),
            Value::Duration(d) => {
                let p = crate::value::duration_parts(d);
                let n = match name {
                    "years" => p[0],
                    "months" => p[1],
                    "weeks" => p[2],
                    "days" => p[3],
                    "hours" => p[4],
                    "minutes" => p[5],
                    "seconds" => p[6],
                    "milliseconds" => p[7],
                    _ => return Value::Null,
                };
                Value::Number(n as f64)
            }
            Value::List(l) => Value::list(l.iter().map(|x| self.get(x, name)).collect()),
            _ => Value::Null,
        }
    }

    fn file_field(&self, i: u32, name: &str) -> Value {
        let Some(f) = self.data.files.get(i as usize) else {
            return Value::Null;
        };
        let page = self.page(i);
        let tag = |t: &str| Value::str(format!("#{t}"));
        match name {
            "name" => Value::str(if f.ext.eq_ignore_ascii_case("md") {
                f.basename.clone()
            } else {
                f.name.clone()
            }),
            "folder" => Value::str(f.folder.clone()),
            "path" => Value::str(f.path.clone()),
            "ext" => Value::str(f.ext.clone()),
            "link" => self.file_link(i, None),
            "size" => Value::Number(f.size as f64),
            "ctime" => f.ctime.map_or(Value::Null, Value::Date),
            "mtime" => f.mtime.map_or(Value::Null, Value::Date),
            "cday" => f.ctime.map_or(Value::Null, |d| Value::Date(strip_time(d))),
            "mday" => f.mtime.map_or(Value::Null, |d| Value::Date(strip_time(d))),
            "etags" => Value::list(f.tags.iter().map(|t| tag(t)).collect()),
            "tags" => {
                let mut out: Vec<String> = Vec::new();
                for t in &f.tags {
                    let mut prefix = String::new();
                    for part in t.split('/') {
                        if !prefix.is_empty() {
                            prefix.push('/');
                        }
                        prefix.push_str(part);
                        if !out.iter().any(|o| o.eq_ignore_ascii_case(&prefix)) {
                            out.push(prefix.clone());
                        }
                    }
                }
                Value::list(out.iter().map(|t| tag(t)).collect())
            }
            "inlinks" => Value::list(
                self.data
                    .backlinks(i)
                    .iter()
                    .map(|&from| self.file_link(from, None))
                    .collect(),
            ),
            "outlinks" => Value::list(page.map_or_else(Vec::new, |p| {
                p.outlinks.iter().map(|l| Value::Link(l.clone())).collect()
            })),
            "aliases" => Value::list(page.map_or_else(Vec::new, |p| {
                p.aliases.iter().map(|a| Value::str(a.as_str())).collect()
            })),
            "tasks" | "lists" => {
                let tasks = name == "tasks";
                Value::list(page.map_or_else(Vec::new, |p| {
                    p.items
                        .iter()
                        .enumerate()
                        .filter(|(_, it)| !tasks || it.status.is_some())
                        .map(|(k, _)| Value::Item {
                            file: i,
                            item: k as u32,
                        })
                        .collect()
                }))
            }
            "frontmatter" => Value::object(
                f.props
                    .iter()
                    .filter_map(|(k, _)| {
                        page.and_then(|p| lookup(&p.fields, k))
                            .map(|v| (k.clone(), v))
                    })
                    .collect(),
            ),
            "day" => page.and_then(|p| p.day).map_or(Value::Null, Value::Date),
            "starred" => Value::Bool(false),
            _ => Value::Null,
        }
    }

    fn item_field(&self, file: u32, index: u32, name: &str) -> Value {
        let Some(item) = self.item(file, index) else {
            return Value::Null;
        };
        let section = || self.file_link(file, item.section.clone());
        match name {
            "status" => item
                .status
                .map_or(Value::Null, |c| Value::str(c.to_string())),
            "checked" => Value::Bool(item.status.is_some_and(|c| c != ' ')),
            "completed" => Value::Bool(completed(item)),
            "fullyCompleted" | "fullycompleted" => Value::Bool(self.fully_completed(file, index)),
            "text" | "visual" => Value::str(item.text.as_str()),
            "line" => Value::Number(item.line as f64),
            "lineCount" | "linecount" => Value::Number(item.line_count as f64),
            "path" => Value::str(self.path(file)),
            "section" => section(),
            "tags" => Value::list(item.tags.iter().map(|t| Value::str(t.as_str())).collect()),
            "outlinks" => Value::list(
                item.outlinks
                    .iter()
                    .map(|l| Value::Link(l.clone()))
                    .collect(),
            ),
            "link" => match &item.block_id {
                Some(id) => self.file_link(file, Some(format!("^{id}"))),
                None => section(),
            },
            "children" => Value::list(
                item.children
                    .iter()
                    .map(|&c| Value::Item { file, item: c })
                    .collect(),
            ),
            "task" => Value::Bool(item.status.is_some()),
            "annotated" => Value::Bool(!item.fields.is_empty()),
            "parent" => item
                .parent
                .and_then(|p| self.item(file, p))
                .map_or(Value::Null, |p| Value::Number(p.line as f64)),
            "blockId" | "blockid" => item
                .block_id
                .as_ref()
                .map_or(Value::Null, |b| Value::str(b.as_str())),
            _ => lookup(&item.fields, name).unwrap_or_else(|| self.get(&Value::Page(file), name)),
        }
    }

    fn fully_completed(&self, file: u32, index: u32) -> bool {
        let Some(item) = self.item(file, index) else {
            return true;
        };
        (item.status.is_none() || completed(item))
            && item.children.iter().all(|&c| self.fully_completed(file, c))
    }

    /// Evaluates `e` for `row`.
    pub fn eval(&self, e: &Expr, row: &Value) -> Res {
        let mut locals = Vec::new();
        self.ev(e, row, &mut locals)
    }

    fn ev(&self, e: &Expr, row: &Value, locals: &mut Vec<(String, Value)>) -> Res {
        Ok(match e {
            Expr::Lit(v) => v.clone(),
            Expr::DateWord(w) => self.date_word(w).map_or(Value::Null, Value::Date),
            Expr::Link { target, embed } => Value::Link(Arc::new(self.link(target, *embed))),
            Expr::Var(name) => {
                if let Some((_, v)) = locals.iter().rev().find(|(k, _)| k == name) {
                    return Ok(v.clone());
                }
                match name.as_str() {
                    "this" => self.this.map_or(Value::Null, Value::Page),
                    "row" => row.clone(),
                    _ => self.get(row, name),
                }
            }
            Expr::Field(base, name) => {
                let b = self.ev(base, row, locals)?;
                self.get(&b, name)
            }
            Expr::Index(base, idx) => {
                let b = self.ev(base, row, locals)?;
                let i = self.ev(idx, row, locals)?;
                match (&b, &i) {
                    (Value::List(l), Value::Number(n)) => {
                        if *n < 0.0 {
                            Value::Null
                        } else {
                            l.get(*n as usize).cloned().unwrap_or(Value::Null)
                        }
                    }
                    (Value::String(s), Value::Number(n)) => s
                        .chars()
                        .nth(*n as usize)
                        .map_or(Value::Null, |c| Value::str(c.to_string())),
                    (_, Value::String(k)) => self.get(&b, k),
                    (_, Value::Null) | (Value::Null, _) => Value::Null,
                    _ => {
                        return Err(format!(
                            "cannot index {} with {}",
                            b.type_name(),
                            i.type_name()
                        ));
                    }
                }
            }
            Expr::Call(name, args) => self.call(name, args, row, locals)?,
            Expr::Lambda(..) => return Err("a lambda can only be a function argument".into()),
            Expr::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for x in items {
                    out.push(self.ev(x, row, locals)?);
                }
                Value::list(out)
            }
            Expr::Object(fields) => {
                let mut out = Vec::with_capacity(fields.len());
                for (k, x) in fields {
                    out.push((k.clone(), self.ev(x, row, locals)?));
                }
                Value::object(out)
            }
            Expr::Neg(x) => match self.ev(x, row, locals)? {
                Value::Number(n) => Value::Number(-n),
                Value::Duration(d) => Value::Duration(d.scale(-1.0)),
                Value::Null => Value::Null,
                v => return Err(format!("cannot negate {}", v.type_name())),
            },
            Expr::Not(x) => Value::Bool(!self.ev(x, row, locals)?.truthy()),
            Expr::Bin(Op::And, a, b) => {
                Value::Bool(self.ev(a, row, locals)?.truthy() && self.ev(b, row, locals)?.truthy())
            }
            Expr::Bin(Op::Or, a, b) => {
                Value::Bool(self.ev(a, row, locals)?.truthy() || self.ev(b, row, locals)?.truthy())
            }
            Expr::Bin(op, a, b) => {
                let a = self.ev(a, row, locals)?;
                let b = self.ev(b, row, locals)?;
                self.binary(*op, &a, &b)?
            }
        })
    }

    fn cmp(&self, a: &Value, b: &Value) -> Ordering {
        compare(a, b, &|i| self.path(i))
    }

    /// `a op b`.
    pub fn binary(&self, op: Op, a: &Value, b: &Value) -> Res {
        use Value::*;
        let ord = || self.cmp(a, b);
        Ok(match op {
            Op::Eq => Bool(equals(a, b)),
            Op::Ne => Bool(!equals(a, b)),
            Op::Lt => Bool(ord() == Ordering::Less),
            Op::Le => Bool(ord() != Ordering::Greater),
            Op::Gt => Bool(ord() == Ordering::Greater),
            Op::Ge => Bool(ord() != Ordering::Less),
            Op::And => Bool(a.truthy() && b.truthy()),
            Op::Or => Bool(a.truthy() || b.truthy()),
            Op::Add => match (a, b) {
                (Number(x), Number(y)) => Number(x + y),
                (String(x), _) => Value::str(format!("{x}{}", self.text(b))),
                (_, String(y)) => Value::str(format!("{}{y}", self.text(a))),
                (Null, _) | (_, Null) => Null,
                (Date(d), Duration(u)) | (Duration(u), Date(d)) => {
                    add_duration(*d, *u, 1).map_or(Null, Date)
                }
                (Duration(x), Duration(y)) => Duration(bases::value::Duration {
                    months: x.months + y.months,
                    ms: x.ms + y.ms,
                }),
                (List(x), List(y)) => Value::list(x.iter().chain(y.iter()).cloned().collect()),
                (Object(x), Object(y)) => {
                    let mut out = (**x).clone();
                    for (k, v) in y.iter() {
                        match out.iter_mut().find(|(k2, _)| k2 == k) {
                            Some(slot) => slot.1 = v.clone(),
                            None => out.push((k.clone(), v.clone())),
                        }
                    }
                    Value::object(out)
                }
                _ => return Err(no_op("+", a, b)),
            },
            Op::Sub => match (a, b) {
                (Number(x), Number(y)) => Number(x - y),
                (Null, _) | (_, Null) => Null,
                (Date(d), Duration(u)) => add_duration(*d, *u, -1).map_or(Null, Date),
                (Date(x), Date(y)) => Duration(date_diff(*x, *y)),
                (Duration(x), Duration(y)) => Duration(bases::value::Duration {
                    months: x.months - y.months,
                    ms: x.ms - y.ms,
                }),
                _ => return Err(no_op("-", a, b)),
            },
            Op::Mul => match (a, b) {
                (Number(x), Number(y)) => Number(x * y),
                (Null, _) | (_, Null) => Null,
                (Duration(d), Number(n)) | (Number(n), Duration(d)) => Duration(d.scale(*n)),
                (String(s), Number(n)) | (Number(n), String(s)) => {
                    Value::str(s.repeat(n.max(0.0) as usize))
                }
                _ => return Err(no_op("*", a, b)),
            },
            Op::Div => match (a, b) {
                (Number(x), Number(y)) => Number(x / y),
                (Null, _) | (_, Null) => Null,
                (Duration(d), Number(n)) => Duration(d.scale(1.0 / n)),
                _ => return Err(no_op("/", a, b)),
            },
            Op::Mod => match (a, b) {
                (Number(x), Number(y)) => Number(x % y),
                (Null, _) | (_, Null) => Null,
                _ => return Err(no_op("%", a, b)),
            },
        })
    }

    fn apply(
        &self,
        lambda: &Expr,
        args: Vec<Value>,
        row: &Value,
        locals: &mut Vec<(String, Value)>,
    ) -> Res {
        let Expr::Lambda(params, body) = lambda else {
            // A function name works as a one-argument function.
            if let Expr::Var(name) = lambda {
                let call = Expr::Call(
                    name.to_ascii_lowercase(),
                    args.into_iter().map(Expr::Lit).collect(),
                );
                return self.ev(&call, row, locals);
            }
            return Err("expected a function like (x) => …".into());
        };
        let before = locals.len();
        for (p, v) in params.iter().zip(args) {
            locals.push((p.clone(), v));
        }
        let out = self.ev(body, row, locals);
        locals.truncate(before);
        out
    }

    fn call(
        &self,
        name: &str,
        args: &[Expr],
        row: &Value,
        locals: &mut Vec<(String, Value)>,
    ) -> Res {
        // Functions that take a function.
        let lambda_fn = matches!(
            name,
            "map" | "filter" | "all" | "any" | "none" | "minby" | "maxby" | "sort" | "reduce"
        );
        if lambda_fn && args.len() == 2 && matches!(args[1], Expr::Lambda(..)) {
            let list = self.ev(&args[0], row, locals)?;
            let items: Vec<Value> = match list {
                Value::List(l) => (*l).clone(),
                Value::Null => Vec::new(),
                v => vec![v],
            };
            let f = &args[1];
            return Ok(match name {
                "map" => {
                    let mut out = Vec::with_capacity(items.len());
                    for x in items {
                        out.push(self.apply(f, vec![x], row, locals)?);
                    }
                    Value::list(out)
                }
                "filter" => {
                    let mut out = Vec::new();
                    for x in items {
                        if self.apply(f, vec![x.clone()], row, locals)?.truthy() {
                            out.push(x);
                        }
                    }
                    Value::list(out)
                }
                "all" | "any" | "none" => {
                    let mut hits = 0;
                    let n = items.len();
                    for x in items {
                        if self.apply(f, vec![x], row, locals)?.truthy() {
                            hits += 1;
                        }
                    }
                    Value::Bool(match name {
                        "all" => hits == n,
                        "any" => hits > 0,
                        _ => hits == 0,
                    })
                }
                "minby" | "maxby" | "sort" => {
                    let mut keyed = Vec::with_capacity(items.len());
                    for x in items {
                        let k = self.apply(f, vec![x.clone()], row, locals)?;
                        keyed.push((k, x));
                    }
                    keyed.sort_by(|a, b| self.cmp(&a.0, &b.0));
                    match name {
                        "minby" => keyed.into_iter().next().map_or(Value::Null, |(_, x)| x),
                        "maxby" => keyed
                            .into_iter()
                            .next_back()
                            .map_or(Value::Null, |(_, x)| x),
                        _ => Value::list(keyed.into_iter().map(|(_, x)| x).collect()),
                    }
                }
                _ => {
                    // reduce(list, (acc, x) => …)
                    let mut it = items.into_iter();
                    let Some(mut acc) = it.next() else {
                        return Ok(Value::Null);
                    };
                    for x in it {
                        acc = self.apply(f, vec![acc, x], row, locals)?;
                    }
                    acc
                }
            });
        }
        let mut vals = Vec::with_capacity(args.len());
        for a in args {
            vals.push(self.ev(a, row, locals)?);
        }
        self.function(name, &vals)
    }

    /// Calls function `name` with evaluated arguments.
    pub fn function(&self, name: &str, args: &[Value]) -> Res {
        const VECTOR: &[&str] = &[
            "lower",
            "upper",
            "replace",
            "regexreplace",
            "round",
            "trunc",
            "floor",
            "ceil",
            "number",
            "string",
            "startswith",
            "endswith",
            "padleft",
            "padright",
            "substring",
            "truncate",
            "containsword",
            "dateformat",
            "durationformat",
            "striptime",
            "date",
            "dur",
            "link",
            "embed",
            "elink",
            "meta",
            "localtime",
            "currencyformat",
        ];
        if let Some(Value::List(items)) = args.first()
            && VECTOR.contains(&name)
        {
            let mut out = Vec::with_capacity(items.len());
            for x in items.iter() {
                let mut a = args.to_vec();
                a[0] = x.clone();
                out.push(self.function(name, &a)?);
            }
            return Ok(Value::list(out));
        }
        use Value::*;
        let arg = |i: usize| args.get(i).cloned().unwrap_or(Null);
        let num = |i: usize| args.get(i).and_then(Value::as_number);
        let s = |i: usize| -> Option<std::string::String> {
            match args.get(i)? {
                String(s) => Some(s.to_string()),
                Null => None,
                v => Some(self.text(v)),
            }
        };
        let bad = || {
            Err(format!(
                "no implementation of '{name}' for ({})",
                args.iter()
                    .map(Value::type_name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        };
        let list_of = |v: &Value| -> Vec<Value> {
            match v {
                List(l) => (**l).clone(),
                Null => Vec::new(),
                v => vec![v.clone()],
            }
        };
        // Functions taking several values or one list.
        let spread = || -> Vec<Value> {
            if args.len() == 1 {
                list_of(&args[0])
            } else {
                args.to_vec()
            }
        };
        Ok(match name {
            "object" => {
                let mut out = Vec::new();
                for pair in args.chunks(2) {
                    let k = match &pair[0] {
                        String(k) => k.to_string(),
                        v => self.text(v),
                    };
                    out.push((k, pair.get(1).cloned().unwrap_or(Null)));
                }
                Value::object(out)
            }
            "list" | "array" => Value::list(args.to_vec()),
            "date" => match (arg(0), args.get(1)) {
                (String(t), Some(String(fmt))) => luxon::parse(&t, fmt).map_or(Null, Date),
                (Date(d), _) => Date(d),
                (String(t), None) => {
                    let w = t.trim().to_ascii_lowercase();
                    self.date_word(&w)
                        .or_else(|| parse_date(&t))
                        .map_or(Null, Date)
                }
                (Link(l), _) => l
                    .file
                    .and_then(|f| self.page(f))
                    .and_then(|p| p.day)
                    .map_or(Null, Date),
                (Page(i), _) | (File(i), _) => self.page(i).and_then(|p| p.day).map_or(Null, Date),
                (Null, _) => Null,
                _ => return bad(),
            },
            "dur" => match arg(0) {
                Duration(d) => Duration(d),
                String(t) => parse_duration(&t).map_or(Null, Duration),
                Null => Null,
                _ => return bad(),
            },
            "number" => match arg(0) {
                Number(n) => Number(n),
                String(t) => {
                    let re = regex(r"-?[0-9]+(\.[0-9]+)?")?;
                    re.find(&t)
                        .and_then(|m| m.as_str().parse().ok())
                        .map_or(Null, Number)
                }
                Bool(b) => Number(if b { 1.0 } else { 0.0 }),
                _ => Null,
            },
            "string" => Value::str(self.text(&arg(0))),
            "link" => match arg(0) {
                Null => Null,
                Link(l) => {
                    let mut l = (*l).clone();
                    if let Some(d) = s(1) {
                        l.display = Some(d);
                    }
                    Link(Arc::new(l))
                }
                Page(i) | File(i) => match self.file_link(i, None) {
                    Link(l) => {
                        let mut l = (*l).clone();
                        l.display = s(1);
                        Link(Arc::new(l))
                    }
                    v => v,
                },
                v => {
                    let mut l = self.link(&self.text(&v), false);
                    if let Some(d) = s(1) {
                        l.display = Some(d);
                    }
                    Link(Arc::new(l))
                }
            },
            "embed" => match arg(0) {
                Link(l) => {
                    let mut l = (*l).clone();
                    l.embed = args.get(1).is_none_or(Value::truthy);
                    Link(Arc::new(l))
                }
                Null => Null,
                _ => return bad(),
            },
            "elink" => match s(0) {
                Some(url) => {
                    let label = s(1).unwrap_or_else(|| url.clone());
                    let url = if url.contains("://") || url.starts_with("mailto:") {
                        url
                    } else {
                        format!("https://{url}")
                    };
                    Value::str(format!("[{}](<{url}>)", app_core::reading::escape(&label)))
                }
                None => Null,
            },
            "typeof" => Value::str(arg(0).type_name()),
            "round" => match (arg(0), num(1)) {
                (Number(n), d) => {
                    let p = 10f64.powi(d.unwrap_or(0.0) as i32);
                    Number((n * p + 0.5).floor() / p)
                }
                (Null, _) => Null,
                _ => return bad(),
            },
            "trunc" | "floor" | "ceil" => match arg(0) {
                Number(n) => Number(match name {
                    "trunc" => n.trunc() + 0.0,
                    "floor" => n.floor(),
                    _ => n.ceil() + 0.0,
                }),
                Null => Null,
                _ => return bad(),
            },
            "min" | "max" => {
                let items = spread();
                let best = items.into_iter().reduce(|a, b| {
                    let o = self.cmp(&a, &b);
                    if (name == "min") == (o != Ordering::Greater) {
                        a
                    } else {
                        b
                    }
                });
                best.unwrap_or(Null)
            }
            "sum" | "product" => {
                let items = list_of(&arg(0));
                let op = if name == "sum" { Op::Add } else { Op::Mul };
                let mut it = items.into_iter();
                let Some(mut acc) = it.next() else {
                    return Ok(Null);
                };
                for x in it {
                    acc = self.binary(op, &acc, &x)?;
                }
                acc
            }
            "average" => {
                let items = list_of(&arg(0));
                let n = items.len();
                let mut it = items.into_iter();
                let Some(mut acc) = it.next() else {
                    return Ok(Null);
                };
                for x in it {
                    acc = self.binary(Op::Add, &acc, &x)?;
                }
                self.binary(Op::Div, &acc, &Number(n as f64))?
            }
            "reduce" => {
                let items = list_of(&arg(0));
                let op = match s(1).as_deref() {
                    Some("+") => Op::Add,
                    Some("-") => Op::Sub,
                    Some("*") => Op::Mul,
                    Some("/") => Op::Div,
                    Some("&") => Op::And,
                    Some("|") => Op::Or,
                    _ => return bad(),
                };
                let mut it = items.into_iter();
                let Some(mut acc) = it.next() else {
                    return Ok(Null);
                };
                for x in it {
                    acc = self.binary(op, &acc, &x)?;
                }
                acc
            }
            "contains" | "icontains" | "econtains" => Bool(self.contains(&arg(0), &arg(1), name)),
            "containsword" => match (arg(0), s(1)) {
                (String(t), Some(w)) => Bool(contains_word(&t, &w)),
                (Null, _) => Null,
                _ => return bad(),
            },
            "extract" => {
                let obj = arg(0);
                let mut out = Vec::new();
                for k in args.iter().skip(1) {
                    let k = self.text(k);
                    let v = self.get(&obj, &k);
                    out.push((k, v));
                }
                Value::object(out)
            }
            "sort" => {
                let mut items = list_of(&arg(0));
                items.sort_by(|a, b| self.cmp(a, b));
                Value::list(items)
            }
            "reverse" => {
                let mut items = list_of(&arg(0));
                items.reverse();
                Value::list(items)
            }
            "length" => match arg(0) {
                List(l) => Number(l.len() as f64),
                Object(o) => Number(o.len() as f64),
                String(t) => Number(t.chars().count() as f64),
                Null => Number(0.0),
                Page(i) => Number(self.page(i).map_or(0, |p| p.fields.len()) as f64 + 1.0),
                _ => return bad(),
            },
            "nonnull" => Value::list(
                list_of(&arg(0))
                    .into_iter()
                    .filter(|v| !v.is_null())
                    .collect(),
            ),
            "firstvalue" => list_of(&arg(0))
                .into_iter()
                .find(|v| !v.is_null())
                .unwrap_or(Null),
            "all" => Bool(spread().iter().all(Value::truthy)),
            "any" => Bool(spread().iter().any(Value::truthy)),
            "none" => Bool(!spread().iter().any(Value::truthy)),
            "join" => {
                let sep = s(1).unwrap_or_else(|| ", ".into());
                match arg(0) {
                    List(l) => Value::str(
                        l.iter()
                            .map(|x| self.text(x))
                            .collect::<Vec<_>>()
                            .join(&sep),
                    ),
                    Null => Value::str(""),
                    v => Value::str(self.text(&v)),
                }
            }
            "unique" => {
                let mut out: Vec<Value> = Vec::new();
                for x in list_of(&arg(0)) {
                    if !out.iter().any(|y| equals(y, &x)) {
                        out.push(x);
                    }
                }
                Value::list(out)
            }
            "flat" => {
                let depth = num(1).unwrap_or(1.0) as usize;
                let mut out = Vec::new();
                flatten(&list_of(&arg(0)), depth, &mut out);
                Value::list(out)
            }
            "slice" => {
                let items = list_of(&arg(0));
                let len = items.len() as i64;
                let at = |n: Option<f64>, default: i64| -> usize {
                    let n = n.map_or(default, |n| n as i64);
                    let n = if n < 0 { len + n } else { n };
                    n.clamp(0, len) as usize
                };
                let (a, b) = (at(num(1), 0), at(num(2), len));
                Value::list(if a < b {
                    items[a..b].to_vec()
                } else {
                    Vec::new()
                })
            }
            "map" | "filter" | "minby" | "maxby" => {
                return Err(format!("'{name}' needs a function like (x) => …"));
            }
            "regextest" | "regexmatch" => match (s(0), s(1)) {
                (Some(p), Some(t)) => {
                    let p = if name == "regexmatch" {
                        format!("^(?:{p})$")
                    } else {
                        p
                    };
                    Bool(regex(&p)?.is_match(&t))
                }
                _ => Bool(false),
            },
            "regexreplace" => match (arg(0), s(1), s(2)) {
                (String(t), Some(p), Some(r)) => Value::str(
                    regex(&p)?
                        .replace_all(&t, js_replacement(&r).as_str())
                        .into_owned(),
                ),
                (Null, _, _) => Null,
                _ => return bad(),
            },
            "replace" => match (arg(0), s(1), s(2)) {
                (String(t), Some(p), Some(r)) => Value::str(t.replace(&p, &r)),
                (Null, _, _) => Null,
                _ => return bad(),
            },
            "lower" | "upper" => match arg(0) {
                String(t) => Value::str(if name == "lower" {
                    t.to_lowercase()
                } else {
                    t.to_uppercase()
                }),
                Null => Null,
                _ => return bad(),
            },
            "split" => match (arg(0), s(1)) {
                (String(t), Some(p)) => {
                    let mut out = split(&t, &regex(&p)?);
                    if let Some(n) = num(2) {
                        out.truncate(n.max(0.0) as usize);
                    }
                    Value::list(out.into_iter().map(Value::str).collect())
                }
                (Null, _) => Null,
                _ => return bad(),
            },
            "startswith" | "endswith" => match (arg(0), s(1)) {
                (String(t), Some(p)) => Bool(if name == "startswith" {
                    t.starts_with(p.as_str())
                } else {
                    t.ends_with(p.as_str())
                }),
                (Null, _) => Bool(false),
                _ => return bad(),
            },
            "padleft" | "padright" => match (s(0), num(1)) {
                (Some(t), Some(n)) => {
                    let pad = s(2).unwrap_or_else(|| " ".into());
                    let missing = (n as usize).saturating_sub(t.chars().count());
                    let fill: std::string::String = pad.chars().cycle().take(missing).collect();
                    Value::str(if name == "padleft" {
                        format!("{fill}{t}")
                    } else {
                        format!("{t}{fill}")
                    })
                }
                (None, _) => Null,
                _ => return bad(),
            },
            "substring" => match (arg(0), num(1)) {
                (String(t), Some(a)) => {
                    let chars: Vec<char> = t.chars().collect();
                    let len = chars.len();
                    let a = (a.max(0.0) as usize).min(len);
                    let b = num(2).map_or(len, |b| (b.max(0.0) as usize).min(len));
                    let (a, b) = if a <= b { (a, b) } else { (b, a) };
                    Value::str(chars[a..b].iter().collect::<std::string::String>())
                }
                (Null, _) => Null,
                _ => return bad(),
            },
            "truncate" => match (arg(0), num(1)) {
                (String(t), Some(n)) => {
                    let suffix = s(2).unwrap_or_else(|| "...".into());
                    let n = n.max(0.0) as usize;
                    if t.chars().count() <= n {
                        String(t)
                    } else {
                        let keep = n.saturating_sub(suffix.chars().count());
                        Value::str(format!(
                            "{}{suffix}",
                            t.chars().take(keep).collect::<std::string::String>()
                        ))
                    }
                }
                (Null, _) => Null,
                _ => return bad(),
            },
            "default" => match (arg(0), arg(1)) {
                (List(l), d) => Value::list(
                    l.iter()
                        .map(|x| if x.is_null() { d.clone() } else { x.clone() })
                        .collect(),
                ),
                (Null, d) => d,
                (v, _) => v,
            },
            "ldefault" => match arg(0) {
                Null => arg(1),
                v => v,
            },
            "display" => Value::str(self.display(&arg(0))),
            "choice" => {
                if arg(0).truthy() {
                    arg(1)
                } else {
                    arg(2)
                }
            }
            "hash" => {
                let mut h: u32 = 0x811c_9dc5;
                for v in args {
                    for b in self.text(v).bytes().chain([0]) {
                        h ^= b as u32;
                        h = h.wrapping_mul(0x0100_0193);
                    }
                }
                Number(h as f64)
            }
            "striptime" => match arg(0) {
                Date(d) => Date(strip_time(d)),
                Null => Null,
                _ => return bad(),
            },
            "dateformat" => match (arg(0), s(1)) {
                (Date(d), Some(f)) => Value::str(luxon::format(&d, &f)),
                (Null, _) => Null,
                _ => return bad(),
            },
            "durationformat" => match (arg(0), s(1)) {
                (Duration(d), Some(f)) => Value::str(luxon::format_duration(&d, &f)),
                (Null, _) => Null,
                _ => return bad(),
            },
            "currencyformat" => match arg(0) {
                Number(n) => Value::str(currency(n, s(1).as_deref().unwrap_or("USD"))),
                Null => Null,
                _ => return bad(),
            },
            "localtime" => match arg(0) {
                Date(d) => Date(d),
                Null => Null,
                _ => return bad(),
            },
            "meta" => match arg(0) {
                Link(l) => {
                    let (sub, kind) = match &l.subpath {
                        Some(s) if s.starts_with('^') => {
                            (Value::str(s.trim_start_matches('^')), "block")
                        }
                        Some(s) => (Value::str(s.as_str()), "header"),
                        None => (Null, "file"),
                    };
                    let path = l.path.strip_suffix(".md").unwrap_or(&l.path).to_string();
                    Value::object(vec![
                        (
                            "display".into(),
                            l.display.as_ref().map_or(Null, |d| Value::str(d.as_str())),
                        ),
                        ("embed".into(), Bool(l.embed)),
                        ("path".into(), Value::str(path)),
                        ("subpath".into(), sub),
                        ("type".into(), Value::str(kind)),
                    ])
                }
                Null => Null,
                _ => return bad(),
            },
            _ => return Err(format!("unknown function '{name}'")),
        })
    }

    fn contains(&self, hay: &Value, needle: &Value, how: &str) -> bool {
        match hay {
            Value::List(l) => l.iter().any(|x| {
                if how == "econtains" {
                    equals(x, needle)
                } else {
                    match x {
                        Value::String(_) | Value::List(_) => self.contains(x, needle, how),
                        _ => equals(x, needle),
                    }
                }
            }),
            Value::String(t) => match needle {
                Value::String(n) => {
                    if how == "icontains" {
                        t.to_lowercase().contains(&n.to_lowercase())
                    } else {
                        t.contains(&**n)
                    }
                }
                _ => false,
            },
            Value::Object(_) | Value::Page(_) | Value::File(_) | Value::Item { .. } => {
                let key = self.text(needle);
                match hay {
                    Value::Object(o) => o.iter().any(|(k, _)| {
                        if how == "icontains" {
                            k.eq_ignore_ascii_case(&key)
                        } else {
                            *k == key
                        }
                    }),
                    _ => !self.get(hay, &key).is_null(),
                }
            }
            Value::Link(_) => equals(hay, needle),
            Value::Row(r) => self.contains(&r.base, needle, how),
            _ => false,
        }
    }

    /// `display()`: text without Markdown formatting.
    pub fn display(&self, v: &Value) -> String {
        match v {
            Value::Null => String::new(),
            Value::String(s) => strip_markdown(s),
            Value::Link(l) => l.label(),
            Value::Page(i) | Value::File(i) => self
                .data
                .files
                .get(*i as usize)
                .map_or_else(String::new, |f| f.basename.clone()),
            Value::List(l) => l
                .iter()
                .map(|x| self.display(x))
                .collect::<Vec<_>>()
                .join(", "),
            Value::Item { .. } => strip_markdown(&self.text(v)),
            Value::Row(r) => self.display(&r.base),
            _ => self.text(v),
        }
    }
}

fn lookup(fields: &[(String, Value)], name: &str) -> Option<Value> {
    if let Some((_, v)) = fields.iter().find(|(k, _)| k == name) {
        return Some(v.clone());
    }
    let want = canonical(name);
    fields
        .iter()
        .find(|(k, _)| canonical(k) == want)
        .map(|(_, v)| v.clone())
}

fn completed(item: &Item) -> bool {
    matches!(item.status, Some('x' | 'X'))
}

fn strip_time(d: Date) -> Date {
    Date {
        dt: day_start(d.dt),
        time: false,
    }
}

pub fn date_text(d: &Date) -> String {
    luxon::format(
        d,
        if d.time {
            luxon::DATE_TIME_FORMAT
        } else {
            luxon::DATE_FORMAT
        },
    )
}

/// A link as Obsidian Markdown (`[[path#sub|display]]`).
pub fn link_markdown(l: &Link) -> String {
    let mut s = String::from(if l.embed { "![[" } else { "[[" });
    s.push_str(&l.path);
    if let Some(sub) = &l.subpath {
        s.push('#');
        s.push_str(sub);
    }
    if let Some(d) = &l.display {
        s.push('|');
        s.push_str(d);
    }
    s.push_str("]]");
    s
}

fn date_field(d: &Date, name: &str) -> Value {
    let dt = d.dt;
    let iso = dt.date().iso_week_date();
    let n = match name {
        "year" => dt.year() as f64,
        "month" => dt.month() as f64,
        "day" => dt.day() as f64,
        "hour" => dt.hour() as f64,
        "minute" => dt.minute() as f64,
        "second" => dt.second() as f64,
        "millisecond" => (dt.subsec_nanosecond() / 1_000_000) as f64,
        "week" | "weekNumber" | "weeknumber" => iso.week() as f64,
        "weekyear" | "weekYear" => iso.year() as f64,
        "weekday" => (dt.weekday().to_monday_zero_offset() + 1) as f64,
        "quarter" => ((dt.month() - 1) / 3 + 1) as f64,
        "ordinal" => dt.date().day_of_year() as f64,
        _ => return Value::Null,
    };
    Value::Number(n)
}

fn no_op(op: &str, a: &Value, b: &Value) -> String {
    format!(
        "cannot apply '{op}' to {} and {}",
        a.type_name(),
        b.type_name()
    )
}

fn flatten(items: &[Value], depth: usize, out: &mut Vec<Value>) {
    for x in items {
        match x {
            Value::List(l) if depth > 0 => flatten(l, depth - 1, out),
            _ => out.push(x.clone()),
        }
    }
}

/// JavaScript's `split` with a regex: captures are spliced in, captures
/// that did not take part give "".
fn split(text: &str, re: &regex::Regex) -> Vec<String> {
    let mut out = Vec::new();
    let mut last = 0;
    for caps in re.captures_iter(text) {
        let Some(m) = caps.get(0) else { continue };
        if m.start() == m.end() && (m.start() == 0 || m.start() == text.len()) {
            continue;
        }
        out.push(text[last..m.start()].to_string());
        for i in 1..caps.len() {
            out.push(
                caps.get(i)
                    .map_or(String::new(), |c| c.as_str().to_string()),
            );
        }
        last = m.end();
    }
    out.push(text[last..].to_string());
    out
}

/// A JavaScript replacement string (`$1`, `$&`, `$$`) for Rust's regex.
fn js_replacement(r: &str) -> String {
    let mut out = String::new();
    let mut chars = r.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '$' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('$') => {
                chars.next();
                out.push_str("$$");
            }
            Some('&') => {
                chars.next();
                out.push_str("${0}");
            }
            Some(d) if d.is_ascii_digit() => {
                let mut n = String::new();
                while let Some(d) = chars.peek().copied().filter(char::is_ascii_digit) {
                    n.push(d);
                    chars.next();
                }
                out.push_str(&format!("${{{n}}}"));
            }
            _ => out.push_str("$$"),
        }
    }
    out
}

fn contains_word(text: &str, word: &str) -> bool {
    let word = word.to_lowercase();
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w == word)
}

/// Markdown formatting removed: emphasis markers, and links shown as their
/// text.
fn strip_markdown(s: &str) -> String {
    let doc = ofm::parse(s);
    let mut out = String::new();
    let mut at = 0;
    for l in &doc.links {
        out.push_str(&s[at..l.range.start]);
        out.push_str(l.alias.as_deref().unwrap_or(l.target.as_str()));
        at = l.range.end;
    }
    out.push_str(&s[at..]);
    // `[text](url)` the scanner treats as a link with the URL as target;
    // show the text instead.
    let md = regex(r"\[([^\]]*)\]\([^)]*\)").ok();
    let out = match md {
        Some(re) => re.replace_all(&out, "$1").into_owned(),
        None => out,
    };
    out.replace("**", "")
        .replace("__", "")
        .replace("~~", "")
        .replace("==", "")
        .replace('*', "")
}

fn currency(n: f64, code: &str) -> String {
    let (symbol, decimals) = match code.to_ascii_uppercase().as_str() {
        "USD" => ("$", 2),
        "EUR" => ("€", 2),
        "GBP" => ("£", 2),
        "JPY" => ("¥", 0),
        "CNY" => ("CN¥", 2),
        "INR" => ("₹", 2),
        "CAD" => ("CA$", 2),
        "AUD" => ("A$", 2),
        "KRW" => ("₩", 0),
        "BRL" => ("R$", 2),
        "MXN" => ("MX$", 2),
        "CHF" => ("CHF ", 2),
        _ => ("", 2),
    };
    let fixed = format!("{:.*}", decimals, n.abs());
    let (int, frac) = match fixed.split_once('.') {
        Some((i, f)) => (i.to_string(), Some(f.to_string())),
        None => (fixed.clone(), None),
    };
    let mut grouped = String::new();
    for (k, c) in int.chars().enumerate() {
        if k > 0 && (int.len() - k) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let sign = if n < 0.0 { "-" } else { "" };
    let symbol = if symbol.is_empty() {
        format!("{} ", code.to_ascii_uppercase())
    } else {
        symbol.to_string()
    };
    match frac {
        Some(f) => format!("{sign}{symbol}{grouped}.{f}"),
        None => format!("{sign}{symbol}{grouped}"),
    }
}

/// Rows wrap pages and items; a row's value when it goes into `rows`.
pub fn row_value(r: Row) -> Value {
    if r.extra.is_empty() {
        r.base
    } else {
        Value::Row(Arc::new(r))
    }
}
