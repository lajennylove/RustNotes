//! Evaluating expressions for one row (file) of a base: properties, the
//! `file`, `note`, `formula` and `this` names, operators and every function
//! of Obsidian Help's "Functions" page.

use crate::data::Data;
use crate::expr::{Expr, Ns, Op};
use crate::value::{
    Date, Duration, Link, Value, compare, date_ms, display, parse_date, sort_order,
};
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

pub type Result<T> = std::result::Result<T, String>;

/// Compiled formulas of a base, by name.
pub type Formulas = HashMap<String, std::result::Result<Expr, String>>;

pub struct Eval<'a> {
    pub data: &'a Data,
    pub formulas: &'a Formulas,
    pub row: u32,
    pub this: Option<u32>,
    pub now: jiff::civil::DateTime,
    cache: RefCell<HashMap<String, Result<Value>>>,
    busy: RefCell<HashSet<String>>,
    locals: RefCell<Vec<(&'static str, Value)>>,
}

impl<'a> Eval<'a> {
    pub fn new(
        data: &'a Data,
        formulas: &'a Formulas,
        row: u32,
        this: Option<u32>,
        now: jiff::civil::DateTime,
    ) -> Self {
        Eval {
            data,
            formulas,
            row,
            this,
            now,
            cache: RefCell::default(),
            busy: RefCell::default(),
            locals: RefCell::default(),
        }
    }

    /// Evaluates with a local name bound (`values` in summaries).
    pub fn with_local(&self, name: &'static str, v: Value, e: &Expr) -> Result<Value> {
        self.locals.borrow_mut().push((name, v));
        let out = self.eval(e);
        self.locals.borrow_mut().pop();
        out
    }

    fn local(&self, name: &str) -> Option<Value> {
        self.locals
            .borrow()
            .iter()
            .rev()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.clone())
    }

    fn names(&self) -> impl Fn(u32) -> String + '_ {
        |i| self.data.files[i as usize].basename.clone()
    }

    pub fn text(&self, v: &Value) -> String {
        display(v, &self.names())
    }

    pub fn formula(&self, name: &str) -> Result<Value> {
        if let Some(v) = self.cache.borrow().get(name) {
            return v.clone();
        }
        let Some(expr) = self.formulas.get(name) else {
            return Ok(Value::Null);
        };
        let expr = expr.as_ref().map_err(|e| format!("formula {name}: {e}"))?;
        if !self.busy.borrow_mut().insert(name.to_string()) {
            return Err(format!("formula {name} refers to itself"));
        }
        let v = self.eval(expr);
        self.busy.borrow_mut().remove(name);
        self.cache.borrow_mut().insert(name.to_string(), v.clone());
        v
    }

    fn prop(&self, row: u32, name: &str) -> Value {
        self.data.files[row as usize]
            .props
            .iter()
            .find(|(k, _)| k == name)
            .or_else(|| {
                self.data.files[row as usize]
                    .props
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(name))
            })
            .map(|(_, v)| v.clone())
            .unwrap_or(Value::Null)
    }

    pub fn eval(&self, e: &Expr) -> Result<Value> {
        match e {
            Expr::Lit(v) => Ok(v.clone()),
            Expr::Var(name) => Ok(self.var(name)),
            Expr::Prop(ns, name) => match ns {
                Ns::Note => Ok(self.prop(self.row, name)),
                Ns::File => self.member(Value::File(self.row), name),
                Ns::Formula => self.formula(name),
            },
            Expr::Member(obj, name) => {
                if let Expr::Var(v) = &**obj
                    && self.local(v).is_none()
                {
                    match v.as_str() {
                        "formula" => return self.formula(name),
                        "note" => return Ok(self.prop(self.row, name)),
                        _ => {}
                    }
                }
                let o = self.eval(obj)?;
                self.member(o, name)
            }
            Expr::Index(obj, index) => {
                let i = self.eval(index)?;
                if let Expr::Var(v) = &**obj
                    && self.local(v).is_none()
                    && let Value::String(key) = &i
                {
                    match v.as_str() {
                        "formula" => return self.formula(key),
                        "note" => return Ok(self.prop(self.row, key)),
                        _ => {}
                    }
                }
                let o = self.eval(obj)?;
                Ok(match (&o, &i) {
                    (Value::List(l), Value::Number(n)) => {
                        let n = *n as i64;
                        let idx = if n < 0 { l.len() as i64 + n } else { n };
                        l.get(idx as usize).cloned().unwrap_or(Value::Null)
                    }
                    (Value::String(s), Value::Number(n)) => s
                        .chars()
                        .nth(*n as usize)
                        .map(|c| Value::str(c.to_string()))
                        .unwrap_or(Value::Null),
                    (_, Value::String(key)) => self.member(o.clone(), key)?,
                    _ => Value::Null,
                })
            }
            Expr::List(items) => Ok(Value::list(
                items.iter().map(|i| self.eval(i)).collect::<Result<_>>()?,
            )),
            Expr::Not(e) => Ok(Value::Bool(!self.eval(e)?.truthy())),
            Expr::Neg(e) => match self.eval(e)? {
                Value::Number(n) => Ok(Value::Number(-n)),
                Value::Duration(d) => Ok(Value::Duration(d.scale(-1.0))),
                Value::Null => Ok(Value::Null),
                other => Err(format!("cannot negate a {}", other.type_name())),
            },
            Expr::Bin(op, a, b) => self.binary(*op, a, b),
            Expr::Call(callee, args) => self.call(callee, args),
        }
    }

    fn var(&self, name: &str) -> Value {
        if let Some(v) = self.local(name) {
            return v;
        }
        match name {
            "file" => Value::File(self.row),
            "this" => self.this.map_or(Value::Null, Value::File),
            "note" => Value::Object(Arc::new(self.data.files[self.row as usize].props.clone())),
            _ => self.prop(self.row, name),
        }
    }

    // -- Operators ---------------------------------------------------------

    fn binary(&self, op: Op, a: &Expr, b: &Expr) -> Result<Value> {
        // `&&` and `||` short-circuit and return an operand, as in JS.
        match op {
            Op::And => {
                let x = self.eval(a)?;
                return if x.truthy() { self.eval(b) } else { Ok(x) };
            }
            Op::Or => {
                let x = self.eval(a)?;
                return if x.truthy() { Ok(x) } else { self.eval(b) };
            }
            _ => {}
        }
        let (x, y) = (self.eval(a)?, self.eval(b)?);
        Ok(match op {
            Op::Eq => Value::Bool(self.equals(&x, &y)),
            Op::Ne => Value::Bool(!self.equals(&x, &y)),
            Op::Lt | Op::Gt | Op::Le | Op::Ge => {
                let Some(o) = compare(&x, &y) else {
                    return Ok(Value::Bool(false));
                };
                Value::Bool(match op {
                    Op::Lt => o == Ordering::Less,
                    Op::Gt => o == Ordering::Greater,
                    Op::Le => o != Ordering::Greater,
                    _ => o != Ordering::Less,
                })
            }
            Op::Add => self.add(x, y)?,
            Op::Sub => self.sub(x, y)?,
            Op::Mul | Op::Div | Op::Rem => match (&x, &y) {
                (Value::Duration(d), Value::Number(n)) => match op {
                    Op::Mul => Value::Duration(d.scale(*n)),
                    Op::Div => Value::Duration(d.scale(1.0 / n)),
                    _ => Value::Null,
                },
                (Value::Null, _) | (_, Value::Null) => Value::Null,
                _ => {
                    let (Some(p), Some(q)) = (x.as_number(), y.as_number()) else {
                        return Err(format!(
                            "cannot do arithmetic on {} and {}",
                            x.type_name(),
                            y.type_name()
                        ));
                    };
                    Value::Number(match op {
                        Op::Mul => p * q,
                        Op::Div => p / q,
                        _ => p % q,
                    })
                }
            },
            Op::And | Op::Or => unreachable!(),
        })
    }

    fn add(&self, x: Value, y: Value) -> Result<Value> {
        Ok(match (&x, &y) {
            (Value::Number(p), Value::Number(q)) => Value::Number(p + q),
            (Value::Date(d), _) => match duration_of(&y) {
                Some(dur) => Value::Date(add_duration(*d, dur)),
                None => Value::str(format!("{}{}", self.text(&x), self.text(&y))),
            },
            (_, Value::Date(d)) if matches!(x, Value::Duration(_)) => {
                Value::Date(add_duration(*d, duration_of(&x).unwrap_or_default()))
            }
            (Value::Duration(p), _) if duration_of(&y).is_some() => {
                let q = duration_of(&y).unwrap_or_default();
                Value::Duration(Duration {
                    months: p.months + q.months,
                    ms: p.ms + q.ms,
                })
            }
            (Value::List(a), Value::List(b)) => {
                Value::list(a.iter().chain(b.iter()).cloned().collect())
            }
            (Value::Number(_), Value::Null) => x,
            (Value::Null, Value::Number(_)) => y,
            (Value::String(_), _) | (_, Value::String(_)) => {
                Value::str(format!("{}{}", self.text(&x), self.text(&y)))
            }
            (Value::Null, _) | (_, Value::Null) => Value::Null,
            _ => match (x.as_number(), y.as_number()) {
                (Some(p), Some(q)) => Value::Number(p + q),
                _ => Value::str(format!("{}{}", self.text(&x), self.text(&y))),
            },
        })
    }

    fn sub(&self, x: Value, y: Value) -> Result<Value> {
        Ok(match (&x, &y) {
            (Value::Number(p), Value::Number(q)) => Value::Number(p - q),
            (Value::Date(a), _) if y.as_date().is_some() && !matches!(y, Value::Duration(_)) => {
                let b = y.as_date().unwrap_or(*a);
                Value::Duration(Duration {
                    months: 0,
                    ms: date_ms(a) - date_ms(&b),
                })
            }
            (Value::Date(d), _) => match duration_of(&y) {
                Some(dur) => Value::Date(add_duration(*d, dur.scale(-1.0))),
                None => return Err(format!("cannot subtract a {} from a date", y.type_name())),
            },
            (Value::Duration(p), Value::Duration(q)) => Value::Duration(Duration {
                months: p.months - q.months,
                ms: p.ms - q.ms,
            }),
            (Value::Number(_), Value::Null) => x,
            (Value::Null, Value::Number(n)) => Value::Number(-n),
            (Value::Null, _) | (_, Value::Null) => Value::Null,
            _ => match (x.as_number(), y.as_number()) {
                (Some(p), Some(q)) => Value::Number(p - q),
                _ => {
                    return Err(format!(
                        "cannot subtract {} from {}",
                        y.type_name(),
                        x.type_name()
                    ));
                }
            },
        })
    }

    /// The file a value points to: a file, a resolved link, or a path or
    /// link text resolved from the current row.
    pub fn file_of(&self, v: &Value) -> Option<u32> {
        match v {
            Value::File(i) => Some(*i),
            Value::Link(l) => l.file,
            Value::String(s) => {
                let s = s.trim();
                let s = s
                    .strip_prefix("[[")
                    .and_then(|x| x.strip_suffix("]]"))
                    .map(|x| x.split('|').next().unwrap_or(x))
                    .unwrap_or(s);
                self.data.find(s, self.row)
            }
            _ => None,
        }
    }

    /// `==`: values of any kind; a link equals the file it resolves to, an
    /// unresolved link only the same text.
    pub fn equals(&self, a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Null, Value::Null) => true,
            (Value::Null, _) | (_, Value::Null) => false,
            (Value::Bool(x), Value::Bool(y)) => x == y,
            (Value::Number(x), Value::Number(y)) => x == y,
            (Value::String(x), Value::String(y)) => x == y,
            (Value::Number(_), Value::String(_)) | (Value::String(_), Value::Number(_)) => {
                a.as_number().is_some() && a.as_number() == b.as_number()
            }
            (Value::Date(x), _) | (_, Value::Date(x)) => {
                let other = if matches!(a, Value::Date(_)) { b } else { a };
                other.as_date().is_some_and(|y| y.dt == x.dt)
            }
            (Value::Duration(x), Value::Duration(y)) => x == y,
            (Value::List(x), Value::List(y)) => {
                x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| self.equals(p, q))
            }
            (Value::Link(x), Value::Link(y)) => match (x.file, y.file) {
                (Some(p), Some(q)) => p == q,
                (None, None) => x.target.eq_ignore_ascii_case(&y.target),
                _ => false,
            },
            (Value::Link(_) | Value::File(_), _) | (_, Value::Link(_) | Value::File(_)) => {
                match (self.file_of(a), self.file_of(b)) {
                    (Some(p), Some(q)) => p == q,
                    _ => {
                        let text = |v: &Value| match v {
                            Value::Link(l) => l.target.clone(),
                            other => self.text(other),
                        };
                        text(a).eq_ignore_ascii_case(&text(b))
                    }
                }
            }
            (Value::Object(_), Value::Object(_)) => self.text(a) == self.text(b),
            _ => false,
        }
    }

    // -- Members -----------------------------------------------------------

    fn member(&self, v: Value, name: &str) -> Result<Value> {
        Ok(match &v {
            Value::File(i) => self.file_member(*i, name),
            Value::Link(l) => match (name, l.file) {
                ("display", _) => l.display.clone().map_or(Value::Null, Value::str),
                (_, Some(f)) => self.file_member(f, name),
                _ => Value::Null,
            },
            Value::Object(o) => o
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .unwrap_or(Value::Null),
            Value::String(s) if name == "length" => Value::Number(s.chars().count() as f64),
            Value::List(l) if name == "length" => Value::Number(l.len() as f64),
            Value::Date(d) => date_field(d, name),
            Value::String(_) => match v.as_date() {
                Some(d) => date_field(&d, name),
                None => Value::Null,
            },
            _ => Value::Null,
        })
    }

    fn file_member(&self, i: u32, name: &str) -> Value {
        let f = &self.data.files[i as usize];
        match name {
            "name" => Value::str(f.name.as_str()),
            "basename" => Value::str(f.basename.as_str()),
            "path" => Value::str(f.path.as_str()),
            "folder" => Value::str(f.folder.as_str()),
            "ext" => Value::str(f.ext.as_str()),
            "size" => Value::Number(f.size as f64),
            "ctime" => f.ctime.map_or(Value::Null, Value::Date),
            "mtime" => f.mtime.map_or(Value::Null, Value::Date),
            "tags" => Value::list(f.tags.iter().map(|t| Value::str(t.as_str())).collect()),
            "links" => Value::list(f.links.iter().map(|l| Value::Link(l.clone())).collect()),
            "embeds" => Value::list(f.embeds.iter().map(|l| Value::Link(l.clone())).collect()),
            "backlinks" => Value::list(
                self.data
                    .backlinks(i)
                    .iter()
                    .map(|&j| Value::File(j))
                    .collect(),
            ),
            "properties" => Value::Object(Arc::new(f.props.clone())),
            "file" => Value::File(i),
            // `this.status`: a property of that note.
            other => self.prop(i, other),
        }
    }

    // -- Calls -------------------------------------------------------------

    fn args(&self, args: &[Expr]) -> Result<Vec<Value>> {
        args.iter().map(|a| self.eval(a)).collect()
    }

    fn call(&self, callee: &Expr, args: &[Expr]) -> Result<Value> {
        match callee {
            Expr::Var(name) if self.local(name).is_none() => self.global(name, args),
            Expr::Member(obj, method) => {
                let o = self.eval(obj)?;
                self.method(o, method, args)
            }
            _ => Err("not a function".into()),
        }
    }

    fn global(&self, name: &str, args: &[Expr]) -> Result<Value> {
        if name == "if" {
            let cond = args.first().ok_or("if() needs a condition")?;
            return if self.eval(cond)?.truthy() {
                args.get(1).map_or(Ok(Value::Null), |e| self.eval(e))
            } else {
                args.get(2).map_or(Ok(Value::Null), |e| self.eval(e))
            };
        }
        let a = self.args(args)?;
        let first = a.first().cloned().unwrap_or(Value::Null);
        Ok(match name {
            "now" => Value::Date(Date {
                dt: self.now,
                time: true,
            }),
            "today" => Value::Date(Date {
                dt: self.now.date().to_datetime(jiff::civil::Time::midnight()),
                time: false,
            }),
            "date" => match &first {
                Value::Date(d) => Value::Date(*d),
                other => match parse_date(&self.text(other)) {
                    Some(d) => Value::Date(d),
                    None => return Err(format!("date(): cannot read \"{}\"", self.text(other))),
                },
            },
            "duration" => match duration_of(&first) {
                Some(d) => Value::Duration(d),
                None => return Err(format!("duration(): cannot read \"{}\"", self.text(&first))),
            },
            "number" => match &first {
                Value::Null => Value::Null,
                v => match v.as_number() {
                    Some(n) => Value::Number(n),
                    None => return Err(format!("number(): cannot read \"{}\"", self.text(v))),
                },
            },
            "list" => match first {
                Value::List(_) => first,
                Value::Null => Value::list(Vec::new()),
                other => Value::list(vec![other]),
            },
            "link" => {
                let display = a.get(1).map(|d| self.text(d));
                match &first {
                    Value::File(i) => Value::Link(Arc::new(Link {
                        target: self.data.files[*i as usize].path.clone(),
                        display,
                        file: Some(*i),
                    })),
                    other => {
                        let target = self.text(other);
                        if target.contains("://") {
                            Value::str(target)
                        } else {
                            let target = target
                                .trim()
                                .trim_start_matches("[[")
                                .trim_end_matches("]]")
                                .to_string();
                            let file = self.data.find(&target, self.row);
                            Value::Link(Arc::new(Link {
                                target,
                                display,
                                file,
                            }))
                        }
                    }
                }
            }
            "file" => self.file_of(&first).map_or(Value::Null, Value::File),
            "max" | "min" => {
                let nums: Vec<f64> = flatten(&a).iter().filter_map(Value::as_number).collect();
                if nums.is_empty() {
                    Value::Null
                } else if name == "max" {
                    Value::Number(nums.iter().copied().fold(f64::MIN, f64::max))
                } else {
                    Value::Number(nums.iter().copied().fold(f64::MAX, f64::min))
                }
            }
            "random" => Value::Number(pseudo_random(self.row)),
            "escapeHTML" => Value::str(escape_html(&self.text(&first))),
            "html" => Value::Html(self.text(&first).into()),
            "image" => match &first {
                Value::File(i) => Value::Image(self.data.files[*i as usize].path.as_str().into()),
                Value::Link(l) => Value::Image(
                    l.file
                        .map(|i| self.data.files[i as usize].path.clone())
                        .unwrap_or_else(|| l.target.clone())
                        .into(),
                ),
                other => Value::Image(self.text(other).into()),
            },
            "icon" => Value::Icon(self.text(&first).into()),
            _ => return Err(format!("unknown function {name}()")),
        })
    }

    /// `list.filter(...)`, `map`, `reduce`: the argument is evaluated per
    /// item with `value`, `index` (and `acc`) bound.
    fn per_item(&self, items: &[Value], body: &Expr, acc: Option<Value>) -> Result<Vec<Value>> {
        let mut out = Vec::with_capacity(items.len());
        let mut acc = acc;
        for (i, item) in items.iter().enumerate() {
            let mut locals = self.locals.borrow_mut();
            locals.push(("value", item.clone()));
            locals.push(("index", Value::Number(i as f64)));
            if let Some(a) = &acc {
                locals.push(("acc", a.clone()));
            }
            drop(locals);
            let r = self.eval(body);
            let n = if acc.is_some() { 3 } else { 2 };
            let mut locals = self.locals.borrow_mut();
            let len = locals.len();
            locals.truncate(len - n);
            drop(locals);
            let r = r?;
            if acc.is_some() {
                acc = Some(r);
            } else {
                out.push(r);
            }
        }
        if let Some(a) = acc {
            out = vec![a];
        }
        Ok(out)
    }

    fn method(&self, v: Value, name: &str, args: &[Expr]) -> Result<Value> {
        // Methods that take an expression to run per item.
        if let Value::List(items) = &v {
            match name {
                "filter" | "map" => {
                    let body = args
                        .first()
                        .ok_or_else(|| format!("{name}() needs an expression"))?;
                    let results = self.per_item(items, body, None)?;
                    return Ok(Value::list(if name == "map" {
                        results
                    } else {
                        items
                            .iter()
                            .zip(results)
                            .filter(|(_, r)| r.truthy())
                            .map(|(i, _)| i.clone())
                            .collect()
                    }));
                }
                "reduce" => {
                    let body = args.first().ok_or("reduce() needs an expression")?;
                    let init = match args.get(1) {
                        Some(e) => self.eval(e)?,
                        None => Value::Null,
                    };
                    let r = self.per_item(items, body, Some(init))?;
                    return Ok(r.into_iter().next().unwrap_or(Value::Null));
                }
                _ => {}
            }
        }
        let a = self.args(args)?;
        let arg = |i: usize| a.get(i).cloned().unwrap_or(Value::Null);
        let num = |i: usize| a.get(i).and_then(Value::as_number);
        // Any value.
        match name {
            "isTruthy" => return Ok(Value::Bool(v.truthy())),
            "isType" => {
                let t = self.text(&arg(0)).to_lowercase();
                let actual = v.type_name();
                return Ok(Value::Bool(
                    t == actual
                        || (t == "bool" && actual == "boolean")
                        || (t == "array" && actual == "list"),
                ));
            }
            "toString" => return Ok(Value::str(self.text(&v))),
            "isEmpty" => return Ok(Value::Bool(v.is_empty())),
            _ => {}
        }
        Ok(match &v {
            Value::Null => match name {
                "contains" | "containsAll" | "containsAny" | "startsWith" | "endsWith"
                | "hasTag" | "hasLink" | "hasProperty" | "inFolder" | "matches" | "linksTo" => {
                    Value::Bool(false)
                }
                _ => Value::Null,
            },
            Value::String(s) => {
                if let Some(d) = v.as_date().filter(|_| is_date_method(name)) {
                    return self.date_method(d, name, &a);
                }
                string_method(s, name, &a, &|x| self.text(x))?
            }
            Value::Html(s) | Value::Image(s) | Value::Icon(s) => {
                string_method(s, name, &a, &|x| self.text(x))?
            }
            Value::Number(n) => match name {
                "abs" => Value::Number(n.abs()),
                "ceil" => Value::Number(n.ceil()),
                "floor" => Value::Number(n.floor()),
                "round" => {
                    let p = 10f64.powi(num(0).unwrap_or(0.0) as i32);
                    Value::Number((n * p).round() / p)
                }
                "toFixed" => {
                    Value::str(format!("{:.*}", num(0).unwrap_or(0.0).max(0.0) as usize, n))
                }
                _ => return Err(format!("numbers have no method {name}()")),
            },
            Value::Date(d) => self.date_method(*d, name, &a)?,
            Value::List(items) => self.list_method(items, name, &a)?,
            Value::Object(o) => match name {
                "keys" => Value::list(o.iter().map(|(k, _)| Value::str(k.as_str())).collect()),
                "values" => Value::list(o.iter().map(|(_, v)| v.clone()).collect()),
                _ => return Err(format!("objects have no method {name}()")),
            },
            Value::Regex(r) => match name {
                "matches" => Value::Bool(r.re.is_match(&self.text(&arg(0)))),
                _ => return Err(format!("regular expressions have no method {name}()")),
            },
            Value::Link(l) => match name {
                "asFile" => l.file.map_or(Value::Null, Value::File),
                "linksTo" => Value::Bool(l.file.is_some() && l.file == self.file_of(&arg(0))),
                _ => match l.file {
                    // Other methods act on the linked file.
                    Some(f) => self.method(Value::File(f), name, args)?,
                    None => string_method(&l.target, name, &a, &|x| self.text(x))?,
                },
            },
            Value::File(i) => self.file_method(*i, name, &a)?,
            Value::Bool(_) | Value::Duration(_) => {
                return Err(format!("{} values have no method {name}()", v.type_name()));
            }
        })
    }

    fn file_method(&self, i: u32, name: &str, a: &[Value]) -> Result<Value> {
        let f = &self.data.files[i as usize];
        Ok(match name {
            "asLink" => Value::Link(Arc::new(Link {
                target: f.path.clone(),
                display: a.first().map(|d| self.text(d)),
                file: Some(i),
            })),
            "hasLink" => {
                let Some(other) = a.first() else {
                    return Ok(Value::Bool(false));
                };
                let target = match other {
                    Value::String(s) => self.data.find(s, i),
                    v => self.file_of(v),
                };
                Value::Bool(match target {
                    Some(t) => f.links.iter().chain(&f.embeds).any(|l| l.file == Some(t)),
                    None => {
                        let text = self.text(other);
                        f.links.iter().any(|l| l.target.eq_ignore_ascii_case(&text))
                    }
                })
            }
            "hasProperty" => {
                let key = a.first().map(|k| self.text(k)).unwrap_or_default();
                Value::Bool(f.props.iter().any(|(k, _)| *k == key))
            }
            "hasTag" => Value::Bool(flatten(a).iter().any(|t| {
                let want = self.text(t);
                let want = want.trim_start_matches('#').to_lowercase();
                f.tags.iter().any(|have| {
                    let have = have.trim_start_matches('#').to_lowercase();
                    have == want || have.starts_with(&format!("{want}/"))
                })
            })),
            "inFolder" => {
                let folder = a.first().map(|d| self.text(d)).unwrap_or_default();
                let folder = folder.trim_matches('/');
                Value::Bool(
                    folder.is_empty()
                        || f.folder.eq_ignore_ascii_case(folder)
                        || f.folder
                            .to_lowercase()
                            .starts_with(&format!("{}/", folder.to_lowercase())),
                )
            }
            _ => return Err(format!("files have no method {name}()")),
        })
    }

    fn date_method(&self, d: Date, name: &str, a: &[Value]) -> Result<Value> {
        Ok(match name {
            "date" => Value::Date(Date {
                dt: d.dt.date().to_datetime(jiff::civil::Time::midnight()),
                time: false,
            }),
            "format" => {
                let fmt = a.first().map(|f| self.text(f)).unwrap_or_default();
                Value::str(app_core::moment::format(&fmt, d.dt))
            }
            "time" => Value::str(d.dt.strftime("%H:%M:%S").to_string()),
            "relative" => Value::str(relative(d, self.now)),
            _ => return Err(format!("dates have no method {name}()")),
        })
    }

    fn list_method(&self, items: &[Value], name: &str, a: &[Value]) -> Result<Value> {
        let contains = |x: &Value| items.iter().any(|i| self.equals(i, x));
        let names = self.names();
        Ok(match name {
            "contains" => Value::Bool(a.first().is_some_and(contains)),
            "containsAll" => Value::Bool(flatten(a).iter().all(contains)),
            "containsAny" => Value::Bool(flatten(a).iter().any(contains)),
            "flat" => Value::list(flatten(items)),
            "join" => {
                let sep = a
                    .first()
                    .map(|s| self.text(s))
                    .unwrap_or_else(|| ",".into());
                Value::str(
                    items
                        .iter()
                        .map(|i| self.text(i))
                        .collect::<Vec<_>>()
                        .join(&sep),
                )
            }
            "reverse" => Value::list(items.iter().rev().cloned().collect()),
            "slice" => {
                let len = items.len() as i64;
                let idx = |v: Option<&Value>, default: i64| {
                    let n = v.and_then(Value::as_number).map_or(default, |n| n as i64);
                    (if n < 0 { len + n } else { n }).clamp(0, len) as usize
                };
                let (s, e) = (idx(a.first(), 0), idx(a.get(1), len));
                Value::list(items.get(s..e.max(s)).unwrap_or(&[]).to_vec())
            }
            "sort" => {
                let mut v = items.to_vec();
                v.sort_by(|x, y| sort_order(x, y, &names));
                Value::list(v)
            }
            "unique" => {
                let mut out: Vec<Value> = Vec::new();
                for i in items {
                    if !out.iter().any(|o| self.equals(o, i)) {
                        out.push(i.clone());
                    }
                }
                Value::list(out)
            }
            // Not on the Functions page, but used by its custom summary
            // example (`values.mean()`).
            "mean" | "average" | "sum" | "min" | "max" | "median" => {
                let nums: Vec<f64> = items.iter().filter_map(Value::as_number).collect();
                numbers_summary(name, &nums)
            }
            "first" => items.first().cloned().unwrap_or(Value::Null),
            "last" => items.last().cloned().unwrap_or(Value::Null),
            _ => return Err(format!("lists have no method {name}()")),
        })
    }
}

fn is_date_method(name: &str) -> bool {
    matches!(name, "date" | "format" | "time" | "relative")
}

fn date_field(d: &Date, name: &str) -> Value {
    let dt = d.dt;
    Value::Number(match name {
        "year" => dt.year() as f64,
        "month" => dt.month() as f64,
        "day" => dt.day() as f64,
        "hour" => dt.hour() as f64,
        "minute" => dt.minute() as f64,
        "second" => dt.second() as f64,
        "millisecond" => (dt.subsec_nanosecond() / 1_000_000) as f64,
        _ => return Value::Null,
    })
}

fn duration_of(v: &Value) -> Option<Duration> {
    match v {
        Value::Duration(d) => Some(*d),
        Value::String(s) => Duration::parse(s),
        Value::Number(n) => Some(Duration { months: 0, ms: *n }),
        _ => None,
    }
}

fn add_duration(d: Date, dur: Duration) -> Date {
    let mut dt = d.dt;
    if dur.months != 0 {
        dt = dt
            .checked_add(jiff::Span::new().months(dur.months))
            .unwrap_or(dt);
    }
    if dur.ms != 0.0 {
        dt = dt
            .checked_add(jiff::Span::new().milliseconds(dur.ms.round() as i64))
            .unwrap_or(dt);
    }
    // Adding hours or minutes to a plain date gives a date with a time.
    let time = d.time || dur.ms % 86_400_000.0 != 0.0;
    Date { dt, time }
}

/// Moment.js's `fromNow()`: "a few seconds ago", "3 days ago", "in a month".
fn relative(d: Date, now: jiff::civil::DateTime) -> String {
    let ms = date_ms(&d)
        - date_ms(&Date {
            dt: now,
            time: true,
        });
    let secs = ms.abs() / 1000.0;
    let (mins, hours, days) = (secs / 60.0, secs / 3600.0, secs / 86400.0);
    let unit = |n: f64, one: &str, a: &str| {
        let n = n.round().max(1.0) as i64;
        if n == 1 {
            format!("{a} {one}")
        } else {
            format!("{n} {one}s")
        }
    };
    let text = if secs < 45.0 {
        "a few seconds".to_string()
    } else if mins < 45.0 {
        unit(mins, "minute", "a")
    } else if hours < 22.0 {
        unit(hours, "hour", "an")
    } else if days < 26.0 {
        unit(days, "day", "a")
    } else if days < 320.0 {
        unit(days / 30.436_875, "month", "a")
    } else {
        unit(days / 365.25, "year", "a")
    };
    if ms < 0.0 {
        format!("{text} ago")
    } else {
        format!("in {text}")
    }
}

/// Lists in an argument list are spread (`containsAny(["a", "b"])`).
fn flatten(a: &[Value]) -> Vec<Value> {
    let mut out = Vec::new();
    for v in a {
        match v {
            Value::List(l) => out.extend(flatten(l)),
            other => out.push(other.clone()),
        }
    }
    out
}

pub(crate) fn numbers_summary(name: &str, nums: &[f64]) -> Value {
    if nums.is_empty() {
        return Value::Null;
    }
    let sum: f64 = nums.iter().sum();
    Value::Number(match name {
        "sum" => sum,
        "min" => nums.iter().copied().fold(f64::MAX, f64::min),
        "max" => nums.iter().copied().fold(f64::MIN, f64::max),
        "median" => {
            let mut v = nums.to_vec();
            v.sort_by(f64::total_cmp);
            let m = v.len() / 2;
            if v.len().is_multiple_of(2) {
                (v[m - 1] + v[m]) / 2.0
            } else {
                v[m]
            }
        }
        _ => sum / nums.len() as f64,
    })
}

fn string_method(
    s: &str,
    name: &str,
    a: &[Value],
    text: &dyn Fn(&Value) -> String,
) -> Result<Value> {
    let arg = |i: usize| a.get(i).map(text).unwrap_or_default();
    let num = |i: usize| a.get(i).and_then(Value::as_number);
    let chars: Vec<char> = s.chars().collect();
    let index = |v: Option<f64>, default: usize| -> usize {
        let len = chars.len() as i64;
        let n = v.map_or(default as i64, |n| n as i64);
        (if n < 0 { len + n } else { n }).clamp(0, len) as usize
    };
    Ok(match name {
        "contains" => Value::Bool(s.contains(&arg(0))),
        "containsAll" => Value::Bool(flatten(a).iter().all(|x| s.contains(&text(x)))),
        "containsAny" => Value::Bool(flatten(a).iter().any(|x| s.contains(&text(x)))),
        "startsWith" => Value::Bool(s.starts_with(&arg(0))),
        "endsWith" => Value::Bool(s.ends_with(&arg(0))),
        "lower" => Value::str(s.to_lowercase()),
        "upper" => Value::str(s.to_uppercase()),
        "title" => Value::str(
            s.split(' ')
                .map(|w| {
                    let mut c = w.chars();
                    c.next()
                        .map(|f| f.to_uppercase().collect::<String>() + &c.as_str().to_lowercase())
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join(" "),
        ),
        "trim" => Value::str(s.trim()),
        "repeat" => Value::str(s.repeat(num(0).unwrap_or(0.0).max(0.0) as usize)),
        "reverse" => Value::str(chars.iter().rev().collect::<String>()),
        "slice" => {
            let (b, e) = (index(num(0), 0), index(num(1), chars.len()));
            Value::str(chars[b..e.max(b)].iter().collect::<String>())
        }
        "replace" => {
            let with = arg(1);
            match a.first() {
                Some(Value::Regex(r)) => {
                    // JS `$1` references are Rust's `${1}`.
                    let with = js_replacement(&with);
                    if r.global {
                        Value::str(r.re.replace_all(s, with.as_str()).into_owned())
                    } else {
                        Value::str(r.re.replace(s, with.as_str()).into_owned())
                    }
                }
                _ => {
                    let pat = arg(0);
                    if pat.is_empty() {
                        Value::str(s)
                    } else {
                        Value::str(s.replace(&pat, &with))
                    }
                }
            }
        }
        "split" => {
            let parts: Vec<Value> = match a.first() {
                Some(Value::Regex(r)) => r.re.split(s).map(Value::str).collect(),
                _ => {
                    let sep = arg(0);
                    if sep.is_empty() {
                        chars.iter().map(|c| Value::str(c.to_string())).collect()
                    } else {
                        s.split(sep.as_str()).map(Value::str).collect()
                    }
                }
            };
            let parts = match num(1) {
                Some(n) => parts.into_iter().take(n.max(0.0) as usize).collect(),
                None => parts,
            };
            Value::list(parts)
        }
        _ => return Err(format!("strings have no method {name}()")),
    })
}

fn js_replacement(with: &str) -> String {
    let mut out = String::new();
    let mut chars = with.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '$' && chars.peek().is_some_and(char::is_ascii_digit) {
            out.push_str("${");
            while let Some(d) = chars.peek().copied().filter(char::is_ascii_digit) {
                out.push(d);
                chars.next();
            }
            out.push('}');
        } else if c == '$' {
            out.push_str("$$");
        } else {
            out.push(c);
        }
    }
    out
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

/// Stable per row and per run (Obsidian refreshes `random()` when a view
/// loads).
fn pseudo_random(row: u32) -> f64 {
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() / 60)
        .unwrap_or(0);
    let mut x = seed ^ ((row as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    (x >> 11) as f64 / (1u64 << 53) as f64
}
