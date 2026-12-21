//! Queries of the Tasks plugin (```` ```tasks ```` blocks), from its public
//! documentation: one instruction per line — filters (`not done`,
//! `due before tomorrow`, `path includes Work`, `(a) AND NOT (b)`…),
//! `sort by`, `group by`, `limit`, and `hide`/`short mode` layout options.
//! Tasks come from [`Pages`]: any `- [ ]` item, with the emoji fields 📅 ⏳
//! 🛫 ✅ ➕, priorities 🔺 ⏫ 🔼 🔽 ⏬ and recurrence 🔁.

use crate::eval::Ctx;
use crate::pages::Item;
use crate::value::{Value, parse_date};
use jiff::civil::DateTime;
use std::cmp::Ordering;

/// One task with what the filters look at.
struct Task<'a> {
    item: &'a Item,
    path: &'a str,
    done: bool,
    cancelled: bool,
    in_progress: bool,
    description: String,
    due: Option<DateTime>,
    scheduled: Option<DateTime>,
    start: Option<DateTime>,
    done_date: Option<DateTime>,
    created: Option<DateTime>,
    /// 0 highest, 1 high, 2 medium, 3 none, 4 low, 5 lowest.
    priority: u8,
    recurring: bool,
}

const PRIORITIES: &[(&str, u8)] = &[("🔺", 0), ("⏫", 1), ("🔼", 2), ("🔽", 4), ("⏬", 5)];
const PRIORITY_NAMES: &[(&str, u8)] = &[
    ("highest", 0),
    ("high", 1),
    ("medium", 2),
    ("none", 3),
    ("normal", 3),
    ("low", 4),
    ("lowest", 5),
];
/// Emoji markers stripped from the description.
const MARKERS: &[&str] = &[
    "📅", "🗓️", "🗓", "⏳", "🛫", "✅", "➕", "❌", "🔁", "🔺", "⏫", "🔼", "🔽", "⏬", "🆔", "⛔",
];

fn field_date(item: &Item, name: &str) -> Option<DateTime> {
    item.fields.iter().find_map(|(k, v)| match v {
        Value::Date(d) if k == name => Some(d.dt),
        _ => None,
    })
}

/// The description: the text up to the first emoji marker.
fn description(text: &str) -> String {
    let cut = MARKERS
        .iter()
        .filter_map(|m| text.find(m))
        .min()
        .unwrap_or(text.len());
    text[..cut].trim().to_string()
}

fn tasks<'a>(cx: &'a Ctx) -> Vec<Task<'a>> {
    let mut out = Vec::new();
    for (file, page) in cx.pages.pages.iter().enumerate() {
        let Some(f) = cx.data.files.get(file) else {
            continue;
        };
        for item in &page.items {
            let Some(status) = item.status else {
                continue;
            };
            let priority = PRIORITIES
                .iter()
                .find(|(e, _)| item.text.contains(e))
                .map_or(3, |(_, p)| *p);
            out.push(Task {
                item,
                path: &f.path,
                done: matches!(status, 'x' | 'X'),
                cancelled: status == '-',
                in_progress: status == '/',
                description: description(&item.text),
                due: field_date(item, "due"),
                scheduled: field_date(item, "scheduled"),
                start: field_date(item, "start"),
                done_date: field_date(item, "completion"),
                created: field_date(item, "created"),
                priority,
                recurring: item.text.contains('🔁'),
            });
        }
    }
    out
}

/// Whether `s` is a boolean combination: `(…)`, `"…"` or `NOT (…)`.
fn is_boolean(s: &str) -> bool {
    let s = s.trim_start();
    s.starts_with(['(', '"'])
        || (s.len() > 3
            && s[..3].eq_ignore_ascii_case("not")
            && s[3..].trim_start().starts_with(['(', '"']))
}

/// A filter, after parsing.
enum Filter {
    Done(bool),
    /// (which date, comparison, range start, range end); `None` dates fail.
    Date(DateField, Cmp, DateTime, DateTime),
    HasDate(DateField, bool),
    Text(TextField, TextOp),
    Priority(Cmp, u8),
    Recurring(bool),
    Status(StatusType, bool),
    And(Box<Filter>, Box<Filter>),
    Or(Box<Filter>, Box<Filter>),
    Xor(Box<Filter>, Box<Filter>),
    Not(Box<Filter>),
}

#[derive(Clone, Copy)]
enum DateField {
    Due,
    Scheduled,
    Start,
    Done,
    Created,
    /// Due, scheduled or start.
    Happens,
}

#[derive(Clone, Copy, PartialEq)]
enum Cmp {
    On,
    Before,
    After,
    OnOrBefore,
    OnOrAfter,
}

#[derive(Clone, Copy)]
enum TextField {
    Description,
    Path,
    Filename,
    Folder,
    Heading,
    Tags,
}

enum TextOp {
    Includes(String, bool),
    Regex(regex::Regex, bool),
}

#[derive(Clone, Copy, PartialEq)]
enum StatusType {
    Todo,
    Done,
    InProgress,
    Cancelled,
}

#[derive(Clone, Copy)]
enum Key {
    Status,
    Due,
    Scheduled,
    Start,
    Done,
    Created,
    Happens,
    Priority,
    Path,
    Filename,
    Folder,
    Heading,
    Description,
    Tags,
    Urgency,
}

struct Query {
    filters: Vec<Filter>,
    sorts: Vec<(Key, bool)>,
    groups: Vec<(Key, bool)>,
    limit: Option<usize>,
    hide_backlink: bool,
    hide_count: bool,
    short: bool,
    hide: Vec<&'static str>,
}

fn day(d: DateTime) -> DateTime {
    d.date().to_datetime(jiff::civil::Time::midnight())
}

fn add_days(d: DateTime, n: i64) -> DateTime {
    d.checked_add(jiff::Span::new().days(n)).unwrap_or(d)
}

/// A date or a range of days: `2024-05-01`, `today`, `this week`,
/// `2024-05-01 2024-05-31`, `in 3 days`, `3 days ago`.
fn date_range(text: &str, now: DateTime) -> Option<(DateTime, DateTime)> {
    let t = text.trim().to_lowercase();
    let today = day(now);
    let single = |d: DateTime| Some((d, d));
    match t.as_str() {
        "today" => return single(today),
        "tomorrow" => return single(add_days(today, 1)),
        "yesterday" => return single(add_days(today, -1)),
        _ => {}
    }
    let words: Vec<&str> = t.split_whitespace().collect();
    if let [
        which @ ("this" | "next" | "last"),
        unit @ ("week" | "month" | "quarter" | "year"),
    ] = words[..]
    {
        let shift = match which {
            "next" => 1,
            "last" => -1,
            _ => 0,
        };
        let date = today.date();
        let (start, end) = match unit {
            "week" => {
                let monday = add_days(today, -(date.weekday().to_monday_zero_offset() as i64));
                let s = add_days(monday, 7 * shift);
                (s, add_days(s, 6))
            }
            "month" | "quarter" => {
                let months = if unit == "month" { 1 } else { 3 };
                let first = date.first_of_month();
                let first = if unit == "quarter" {
                    first
                        .checked_sub(jiff::Span::new().months((date.month() as i64 - 1) % 3))
                        .ok()?
                } else {
                    first
                };
                let s = first
                    .checked_add(jiff::Span::new().months(months * shift))
                    .ok()?;
                let e = s
                    .checked_add(jiff::Span::new().months(months))
                    .ok()?
                    .checked_sub(jiff::Span::new().days(1))
                    .ok()?;
                (
                    s.to_datetime(jiff::civil::Time::midnight()),
                    e.to_datetime(jiff::civil::Time::midnight()),
                )
            }
            _ => {
                let y = date.year() + shift as i16;
                (
                    jiff::civil::date(y, 1, 1).to_datetime(jiff::civil::Time::midnight()),
                    jiff::civil::date(y, 12, 31).to_datetime(jiff::civil::Time::midnight()),
                )
            }
        };
        return Some((start, end));
    }
    if let ["in", n, unit] = words[..]
        && let Ok(n) = n.parse::<i64>()
    {
        return single(add_days(today, n * unit_days(unit)?));
    }
    if let [n, unit, "ago"] = words[..]
        && let Ok(n) = n.parse::<i64>()
    {
        return single(add_days(today, -n * unit_days(unit)?));
    }
    if let [a, b] = words[..] {
        return Some((day(parse_date(a)?.dt), day(parse_date(b)?.dt)));
    }
    single(day(parse_date(&t)?.dt))
}

fn unit_days(unit: &str) -> Option<i64> {
    Some(match unit.trim_end_matches('s') {
        "day" => 1,
        "week" => 7,
        "month" => 30,
        "year" => 365,
        _ => return None,
    })
}

fn date_field(word: &str) -> Option<DateField> {
    Some(match word {
        "due" => DateField::Due,
        "scheduled" => DateField::Scheduled,
        "starts" | "start" => DateField::Start,
        "done" => DateField::Done,
        "created" => DateField::Created,
        "happens" => DateField::Happens,
        _ => return None,
    })
}

fn text_field(word: &str) -> Option<TextField> {
    Some(match word {
        "description" => TextField::Description,
        "path" => TextField::Path,
        "filename" => TextField::Filename,
        "folder" => TextField::Folder,
        "heading" => TextField::Heading,
        "tag" | "tags" => TextField::Tags,
        _ => return None,
    })
}

fn key(word: &str) -> Option<Key> {
    Some(match word {
        "status" | "status.type" | "status.name" => Key::Status,
        "due" => Key::Due,
        "scheduled" => Key::Scheduled,
        "start" => Key::Start,
        "done" => Key::Done,
        "created" => Key::Created,
        "happens" => Key::Happens,
        "priority" => Key::Priority,
        "path" => Key::Path,
        "filename" => Key::Filename,
        "folder" => Key::Folder,
        "heading" => Key::Heading,
        "description" => Key::Description,
        "tag" | "tags" => Key::Tags,
        "urgency" => Key::Urgency,
        _ => return None,
    })
}

/// `/pattern/flags` as a regex (`i` for case-insensitive).
fn regex_literal(s: &str) -> Option<regex::Regex> {
    let s = s.trim().strip_prefix('/')?;
    let end = s.rfind('/')?;
    let (pattern, flags) = (&s[..end], &s[end + 1..]);
    regex::RegexBuilder::new(pattern)
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .build()
        .ok()
}

/// Splits `s` at the top-level boolean operators: operands and operators.
fn split_boolean(s: &str) -> Option<(Vec<String>, Vec<String>)> {
    let mut operands = Vec::new();
    let mut ops = Vec::new();
    let mut rest = s.trim();
    loop {
        let (operand, after) = take_operand(rest)?;
        operands.push(operand);
        rest = after.trim_start();
        if rest.is_empty() {
            break;
        }
        let word: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphabetic())
            .collect();
        let upper = word.to_uppercase();
        if !matches!(upper.as_str(), "AND" | "OR" | "XOR") {
            return None;
        }
        rest = rest[word.len()..].trim_start();
        // `AND NOT (x)`
        if rest.to_uppercase().starts_with("NOT") && rest[3..].trim_start().starts_with(['(', '"'])
        {
            ops.push(format!("{upper} NOT"));
            rest = rest[3..].trim_start();
        } else {
            ops.push(upper);
        }
    }
    Some((operands, ops))
}

/// One parenthesised (or quoted) operand, possibly after `NOT`.
fn take_operand(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    if s.to_uppercase().starts_with("NOT") && s[3..].trim_start().starts_with(['(', '"']) {
        let (inner, rest) = take_operand(&s[3..])?;
        return Some((format!("NOT {inner}"), rest));
    }
    let open = s.chars().next()?;
    let close = match open {
        '(' => ')',
        '"' => '"',
        _ => return None,
    };
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        if open == '(' {
            if c == '(' {
                depth += 1;
            } else if c == ')' {
                depth -= 1;
                if depth == 0 {
                    return Some((s[..=i].to_string(), &s[i + 1..]));
                }
            }
        } else if i > 0 && c == close {
            return Some((s[..=i].to_string(), &s[i + 1..]));
        }
    }
    None
}

fn parse_filter(line: &str, now: DateTime) -> Result<Filter, String> {
    let line = line.trim();
    if is_boolean(line) {
        return parse_boolean(line, now);
    }
    let lower = line.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    let fail = || Err(format!("do not understand query: {line}"));
    match words[..] {
        ["done"] => return Ok(Filter::Done(true)),
        ["not", "done"] => return Ok(Filter::Done(false)),
        ["is", "recurring"] => return Ok(Filter::Recurring(true)),
        ["is", "not", "recurring"] => return Ok(Filter::Recurring(false)),
        ["has", f, "date"] => {
            return date_field(f)
                .map(|f| Filter::HasDate(f, true))
                .map_or_else(fail, Ok);
        }
        ["no", f, "date"] => {
            return date_field(f)
                .map(|f| Filter::HasDate(f, false))
                .map_or_else(fail, Ok);
        }
        ["status.type", "is", t] | ["status.type", "is", "not", t] => {
            let ty = match t {
                "todo" => StatusType::Todo,
                "done" => StatusType::Done,
                "in_progress" => StatusType::InProgress,
                "cancelled" => StatusType::Cancelled,
                _ => return fail(),
            };
            return Ok(Filter::Status(ty, words.len() == 3));
        }
        _ => {}
    }
    if let Some(rest) = lower.strip_prefix("priority is") {
        let rest = rest.trim();
        let (cmp, name) = if let Some(n) = rest.strip_prefix("above ") {
            (Cmp::Before, n)
        } else if let Some(n) = rest.strip_prefix("below ") {
            (Cmp::After, n)
        } else if let Some(n) = rest.strip_prefix("not ") {
            let p = PRIORITY_NAMES
                .iter()
                .find(|(w, _)| *w == n.trim())
                .map(|x| x.1);
            return p
                .map(|p| Filter::Not(Box::new(Filter::Priority(Cmp::On, p))))
                .map_or_else(fail, Ok);
        } else {
            (Cmp::On, rest)
        };
        let p = PRIORITY_NAMES
            .iter()
            .find(|(w, _)| *w == name.trim())
            .map(|x| x.1);
        return p.map(|p| Filter::Priority(cmp, p)).map_or_else(fail, Ok);
    }
    let Some((first, rest)) = line.split_once(char::is_whitespace) else {
        return fail();
    };
    let first = first.to_lowercase();
    if let Some(field) = date_field(&first) {
        let rest_l = rest.trim().to_lowercase();
        let (cmp, date) = [
            ("on or before ", Cmp::OnOrBefore),
            ("on or after ", Cmp::OnOrAfter),
            ("before ", Cmp::Before),
            ("after ", Cmp::After),
            ("on ", Cmp::On),
            ("in ", Cmp::On),
        ]
        .iter()
        .find_map(|(w, c)| rest_l.strip_prefix(w).map(|d| (*c, d.to_string())))
        .unwrap_or((Cmp::On, rest_l.clone()));
        // `in 3 days` is a date, not "in" + date.
        let range = date_range(&date, now).or_else(|| date_range(&rest_l, now));
        return match range {
            Some((a, b)) => Ok(Filter::Date(field, cmp, a, b)),
            None => Err(format!("cannot read the date in: {line}")),
        };
    }
    if let Some(field) = text_field(&first) {
        let rest = rest.trim();
        let rl = rest.to_lowercase();
        for (op, yes) in [
            ("includes ", true),
            ("include ", true),
            ("does not include ", false),
            ("do not include ", false),
        ] {
            if rl.starts_with(op) {
                return Ok(Filter::Text(
                    field,
                    TextOp::Includes(rest[op.len()..].trim().to_lowercase(), yes),
                ));
            }
        }
        for (op, yes) in [("regex matches ", true), ("regex does not match ", false)] {
            if rl.starts_with(op) {
                return regex_literal(&rest[op.len()..])
                    .map(|r| Filter::Text(field, TextOp::Regex(r, yes)))
                    .ok_or_else(|| format!("cannot read the regular expression in: {line}"));
            }
        }
    }
    fail()
}

fn parse_boolean(line: &str, now: DateTime) -> Result<Filter, String> {
    let bad = || format!("cannot read the boolean combination: {line}");
    let (operands, ops) = split_boolean(line).ok_or_else(bad)?;
    let operand = |s: &str| -> Result<Filter, String> {
        let (not, s) = match s.strip_prefix("NOT ") {
            Some(r) => (true, r),
            None => (false, s),
        };
        let inner = &s[1..s.len() - 1];
        let f = if is_boolean(inner) {
            parse_boolean(inner, now)?
        } else {
            parse_filter(inner, now)?
        };
        Ok(if not { Filter::Not(Box::new(f)) } else { f })
    };
    let mut acc = operand(&operands[0])?;
    for (op, next) in ops.iter().zip(&operands[1..]) {
        let mut rhs = operand(next)?;
        let op = match op.strip_suffix(" NOT") {
            Some(o) => {
                rhs = Filter::Not(Box::new(rhs));
                o
            }
            None => op,
        };
        acc = match op {
            "AND" => Filter::And(Box::new(acc), Box::new(rhs)),
            "OR" => Filter::Or(Box::new(acc), Box::new(rhs)),
            _ => Filter::Xor(Box::new(acc), Box::new(rhs)),
        };
    }
    Ok(acc)
}

fn parse(src: &str, now: DateTime) -> Result<Query, String> {
    let mut q = Query {
        filters: Vec::new(),
        sorts: Vec::new(),
        groups: Vec::new(),
        limit: None,
        hide_backlink: false,
        hide_count: false,
        short: false,
        hide: Vec::new(),
    };
    for line in src.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let lower = line.to_lowercase();
        let words: Vec<&str> = lower.split_whitespace().collect();
        match words[..] {
            ["explain"] | ["ignore", "global", "query"] => continue,
            ["short", "mode"] | ["short"] => q.short = true,
            ["full", "mode"] | ["full"] => q.short = false,
            ["limit", n] | ["limit", "to", n, "tasks" | "task"] => {
                q.limit = Some(n.parse().map_err(|_| format!("bad limit: {line}"))?);
            }
            ["limit", "groups", ..] => continue,
            ["sort", "by", k, ref rest @ ..] => {
                q.sorts.push((
                    key(k).ok_or_else(|| format!("cannot sort by {k}"))?,
                    rest.contains(&"reverse"),
                ));
            }
            ["group", "by", k, ref rest @ ..] => {
                q.groups.push((
                    key(k).ok_or_else(|| format!("cannot group by {k}"))?,
                    rest.contains(&"reverse"),
                ));
            }
            ["hide" | "show", ..] => {
                let hide = words[0] == "hide";
                let what = words[1..].join(" ");
                match what.as_str() {
                    "backlink" | "backlinks" => q.hide_backlink = hide,
                    "task count" => q.hide_count = hide,
                    _ => {
                        if hide {
                            for (name, marker) in [
                                ("due date", "📅"),
                                ("scheduled date", "⏳"),
                                ("start date", "🛫"),
                                ("done date", "✅"),
                                ("created date", "➕"),
                                ("priority", "priority"),
                                ("recurrence rule", "🔁"),
                            ] {
                                if what == name {
                                    q.hide.push(marker);
                                }
                            }
                        }
                    }
                }
            }
            _ => q.filters.push(parse_filter(line, now)?),
        }
    }
    Ok(q)
}

impl Task<'_> {
    fn date(&self, f: DateField) -> Vec<DateTime> {
        let one = |d: Option<DateTime>| d.into_iter().map(day).collect();
        match f {
            DateField::Due => one(self.due),
            DateField::Scheduled => one(self.scheduled),
            DateField::Start => one(self.start),
            DateField::Done => one(self.done_date),
            DateField::Created => one(self.created),
            DateField::Happens => [self.due, self.scheduled, self.start]
                .into_iter()
                .flatten()
                .map(day)
                .collect(),
        }
    }

    fn status(&self) -> StatusType {
        if self.cancelled {
            StatusType::Cancelled
        } else if self.done {
            StatusType::Done
        } else if self.in_progress {
            StatusType::InProgress
        } else {
            StatusType::Todo
        }
    }

    fn filename(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(self.path)
    }

    fn folder(&self) -> String {
        match self.path.rfind('/') {
            Some(i) => format!("{}/", &self.path[..i]),
            None => "/".into(),
        }
    }

    fn text(&self, f: TextField) -> Vec<String> {
        match f {
            TextField::Description => vec![self.description.clone()],
            TextField::Path => vec![self.path.to_string()],
            TextField::Filename => vec![self.filename().to_string()],
            TextField::Folder => vec![self.folder()],
            TextField::Heading => self.item.section.iter().cloned().collect(),
            TextField::Tags => self.item.tags.clone(),
        }
    }

    fn matches(&self, f: &Filter) -> bool {
        match f {
            Filter::Done(d) => (self.done || self.cancelled) == *d,
            Filter::HasDate(field, has) => !self.date(*field).is_empty() == *has,
            Filter::Date(field, cmp, a, b) => self.date(*field).iter().any(|d| match cmp {
                Cmp::On => d >= a && d <= b,
                Cmp::Before => d < a,
                Cmp::After => d > b,
                Cmp::OnOrBefore => d <= b,
                Cmp::OnOrAfter => d >= a,
            }),
            Filter::Text(field, op) => {
                let values = self.text(*field);
                match op {
                    TextOp::Includes(s, yes) => {
                        values.iter().any(|v| v.to_lowercase().contains(s.as_str())) == *yes
                    }
                    TextOp::Regex(r, yes) => values.iter().any(|v| r.is_match(v)) == *yes,
                }
            }
            Filter::Priority(cmp, p) => match cmp {
                Cmp::Before => self.priority < *p,
                Cmp::After => self.priority > *p,
                _ => self.priority == *p,
            },
            Filter::Recurring(r) => self.recurring == *r,
            Filter::Status(t, is) => (self.status() == *t) == *is,
            Filter::And(a, b) => self.matches(a) && self.matches(b),
            Filter::Or(a, b) => self.matches(a) || self.matches(b),
            Filter::Xor(a, b) => self.matches(a) != self.matches(b),
            Filter::Not(a) => !self.matches(a),
        }
    }

    /// A simplified urgency score (higher is more urgent): due date, then
    /// priority, then scheduled and start dates, as Tasks weighs them.
    fn urgency(&self, today: DateTime) -> f64 {
        let days = |d: DateTime| (day(d) - today).get_days() as f64;
        let mut u = match self.due {
            Some(d) => {
                let n = days(d);
                if n <= -7.0 {
                    12.0
                } else if n >= 14.0 {
                    2.4
                } else {
                    // 12 at a week overdue down to 2.4 two weeks out.
                    12.0 - (n + 7.0) * (9.6 / 21.0)
                }
            }
            None => 0.0,
        };
        u += [9.0, 6.0, 3.9, 1.95, 0.0, -1.8][self.priority as usize];
        if self.scheduled.is_some_and(|d| days(d) <= 0.0) {
            u += 5.0;
        }
        if self.start.is_some_and(|d| days(d) > 0.0) {
            u -= 3.0;
        }
        u
    }

    fn compare(&self, other: &Self, k: Key, today: DateTime) -> Ordering {
        // Missing dates sort last.
        let date = |a: Option<DateTime>, b: Option<DateTime>| match (a, b) {
            (Some(a), Some(b)) => a.cmp(&b),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        };
        let happens = |t: &Self| [t.due, t.scheduled, t.start].into_iter().flatten().min();
        match k {
            Key::Status => (self.done || self.cancelled).cmp(&(other.done || other.cancelled)),
            Key::Due => date(self.due, other.due),
            Key::Scheduled => date(self.scheduled, other.scheduled),
            Key::Start => date(self.start, other.start),
            Key::Done => date(self.done_date, other.done_date),
            Key::Created => date(self.created, other.created),
            Key::Happens => date(happens(self), happens(other)),
            Key::Priority => self.priority.cmp(&other.priority),
            Key::Path => self.path.cmp(other.path),
            Key::Filename => self.filename().cmp(other.filename()),
            Key::Folder => self.folder().cmp(&other.folder()),
            Key::Heading => self.item.section.cmp(&other.item.section),
            Key::Description => self
                .description
                .to_lowercase()
                .cmp(&other.description.to_lowercase()),
            Key::Tags => self.item.tags.first().cmp(&other.item.tags.first()),
            Key::Urgency => other
                .urgency(today)
                .partial_cmp(&self.urgency(today))
                .unwrap_or(Ordering::Equal),
        }
    }

    fn group(&self, k: Key, cx: &Ctx) -> Vec<String> {
        let date = |d: Option<DateTime>, what: &str| {
            vec![d.map_or_else(
                || format!("No {what} date"),
                |d| d.strftime("%Y-%m-%d %A").to_string(),
            )]
        };
        match k {
            Key::Status => vec![
                if self.done || self.cancelled {
                    "Done"
                } else {
                    "Todo"
                }
                .into(),
            ],
            Key::Due => date(self.due, "due"),
            Key::Scheduled => date(self.scheduled, "scheduled"),
            Key::Start => date(self.start, "start"),
            Key::Done => date(self.done_date, "done"),
            Key::Created => date(self.created, "created"),
            Key::Happens => date(
                [self.due, self.scheduled, self.start]
                    .into_iter()
                    .flatten()
                    .min(),
                "happens",
            ),
            Key::Priority => vec![format!(
                "Priority {}: {}",
                self.priority + 1,
                ["Highest", "High", "Medium", "Normal", "Low", "Lowest"][self.priority as usize]
            )],
            Key::Path => vec![self.path.trim_end_matches(".md").to_string()],
            Key::Filename => {
                let mut l = cx.link(self.path, false);
                l.display = Some(crate::value::Link::label(&l));
                vec![crate::render::link_md(&l)]
            }
            Key::Folder => vec![self.folder()],
            Key::Heading => vec![
                self.item
                    .section
                    .clone()
                    .unwrap_or_else(|| "(No heading)".into()),
            ],
            Key::Description => vec![self.description.clone()],
            Key::Tags => {
                if self.item.tags.is_empty() {
                    vec!["(No tags)".into()]
                } else {
                    self.item.tags.clone()
                }
            }
            Key::Urgency => vec![format!("{:.2}", self.urgency(day(cx.now)))],
        }
    }
}

/// The task line as shown: its text, without hidden fields, links as
/// Markdown links.
fn shown(cx: &Ctx, t: &Task, q: &Query) -> String {
    let mut text = t.item.text.clone();
    if q.short {
        // Short mode keeps the description and the emoji, not the values.
        for m in MARKERS {
            if let Some(p) = text.find(m) {
                let end = p + m.len();
                let rest = text[end..].trim_start_matches(['\u{fe0f}', ' ']);
                let skip = if rest.len() >= 10 && parse_date(&rest[..10]).is_some() {
                    text.len() - rest.len() + 10
                } else {
                    end
                };
                text = format!("{}{}", &text[..end], &text[skip..]);
            }
        }
    }
    for h in &q.hide {
        if *h == "priority" {
            for (e, _) in PRIORITIES {
                text = text.replace(e, "");
            }
        } else if let Some(p) = text.find(h) {
            let end = p + h.len();
            let rest = text[end..].trim_start_matches(['\u{fe0f}', ' ']);
            let value_len = if *h == "🔁" {
                // The rule runs to the next marker.
                MARKERS
                    .iter()
                    .filter_map(|m| rest.find(m))
                    .min()
                    .unwrap_or(rest.len())
            } else {
                rest.len().min(10)
            };
            let skip = text.len() - rest.len() + value_len;
            text = format!("{} {}", text[..p].trim_end(), text[skip..].trim_start())
                .trim()
                .to_string();
        }
    }
    crate::render::string_md(cx, text.trim())
}

/// Runs a ```` ```tasks ```` query and renders it as Markdown.
pub fn markdown(src: &str, cx: &Ctx) -> String {
    let q = match parse(src, cx.now) {
        Ok(q) => q,
        Err(e) => return format!("*Tasks query: {}*", app_core::reading::escape(&e)),
    };
    let today = day(cx.now);
    let mut found: Vec<Task> = tasks(cx)
        .into_iter()
        .filter(|t| q.filters.iter().all(|f| t.matches(f)))
        .collect();
    let sorts: Vec<(Key, bool)> = if q.sorts.is_empty() {
        vec![
            (Key::Status, false),
            (Key::Urgency, false),
            (Key::Due, false),
            (Key::Priority, false),
            (Key::Path, false),
        ]
    } else {
        q.sorts.clone()
    };
    found.sort_by(|a, b| {
        sorts
            .iter()
            .map(|(k, rev)| {
                let o = a.compare(b, *k, today);
                if *rev { o.reverse() } else { o }
            })
            .find(|o| o.is_ne())
            .unwrap_or_else(|| (a.path, a.item.line).cmp(&(b.path, b.item.line)))
    });
    if let Some(n) = q.limit {
        found.truncate(n);
    }
    let count = found.len();
    let mut out = String::new();
    let line = |t: &Task| -> String {
        let mark = match t.item.status {
            Some('x' | 'X' | '-') => "[x]",
            _ => "[ ]",
        };
        crate::record_task(t.path, t.item.line);
        let mut s = format!("- {mark} {}", shown(cx, t, &q));
        if !q.hide_backlink {
            let mut link = cx.link(t.path, false);
            let name = crate::value::Link::label(&link);
            link.display = Some(match &t.item.section {
                Some(h) => {
                    link.subpath = Some(h.clone());
                    format!("{name} > {h}")
                }
                None => name,
            });
            if q.short {
                link.display = Some("🔗".into());
            }
            s.push_str(&format!(" ({})", crate::render::link_md(&link)));
        }
        s
    };
    if q.groups.is_empty() {
        for t in &found {
            out.push_str(&line(t));
            out.push('\n');
        }
    } else {
        // Group keys per task (a task with two tags is in both groups).
        let mut keyed: Vec<(Vec<String>, &Task)> = Vec::new();
        for t in &found {
            let mut keys: Vec<Vec<String>> = vec![Vec::new()];
            for (k, _) in &q.groups {
                let values = t.group(*k, cx);
                keys = keys
                    .into_iter()
                    .flat_map(|p| {
                        values.iter().map(move |v| {
                            let mut p = p.clone();
                            p.push(v.clone());
                            p
                        })
                    })
                    .collect();
            }
            keyed.extend(keys.into_iter().map(|k| (k, t)));
        }
        keyed.sort_by(|(a, _), (b, _)| {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                let o = x.to_lowercase().cmp(&y.to_lowercase());
                let o = if q.groups[i].1 { o.reverse() } else { o };
                if o.is_ne() {
                    return o;
                }
            }
            Ordering::Equal
        });
        let mut last: Vec<String> = Vec::new();
        for (keys, t) in keyed {
            for (level, k) in keys.iter().enumerate() {
                if last.get(level) != Some(k) || last[..level] != keys[..level] {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(&format!("{} {k}\n\n", "#".repeat((level + 4).min(6))));
                }
            }
            out.push_str(&line(t));
            out.push('\n');
            last = keys;
        }
    }
    if !q.hide_count {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!(
            "*{count} task{}*\n",
            if count == 1 { "" } else { "s" }
        ));
    }
    out
}

/// Dates with open tasks due, for a calendar: (date, tasks due that day).
pub fn due_dates(cx: &Ctx) -> Vec<(jiff::civil::Date, usize)> {
    let mut days: std::collections::BTreeMap<jiff::civil::Date, usize> = Default::default();
    for t in tasks(cx) {
        if let Some(d) = t.due
            && !t.done
            && !t.cancelled
        {
            *days.entry(d.date()).or_default() += 1;
        }
    }
    days.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::Pages;
    use bases::{Data, FileInput};

    const FILES: &[(&str, &str)] = &[
        (
            "Work/Plan.md",
            "# Sprint\n- [ ] ship the release 📅 2024-05-14 ⏫\n- [ ] write notes #docs 📅 2024-05-20\n- [x] old task ✅ 2024-05-01\n## Later\n- [ ] someday 🔽\n- [/] review 🛫 2024-05-15 ⏳ 2024-05-15\n",
        ),
        (
            "Home.md",
            "- [ ] water plants 🔁 every week 📅 2024-05-15\n- [-] cancelled thing\n",
        ),
    ];

    fn run(src: &str) -> String {
        let inputs: Vec<FileInput> = FILES
            .iter()
            .map(|(path, text)| FileInput {
                path,
                size: text.len() as u64,
                text: Some(*text),
                doc: None,
                created: None,
                modified: None,
            })
            .collect();
        let data = Data::build(&inputs);
        let pages = Pages::build(&data, &inputs);
        let cx = Ctx {
            data: &data,
            pages: &pages,
            this: None,
            now: jiff::civil::date(2024, 5, 15).at(9, 0, 0, 0),
        };
        markdown(src, &cx)
    }

    fn descriptions(md: &str) -> Vec<String> {
        md.lines()
            .filter_map(|l| l.strip_prefix("- ["))
            .map(|l| description(&l[3..]).split(" (").next().unwrap().to_string())
            .collect()
    }

    #[test]
    fn filters() {
        assert_eq!(
            descriptions(&run("not done\ndue before tomorrow\nsort by due")),
            ["ship the release", "water plants"]
        );
        assert_eq!(descriptions(&run("done")), ["cancelled thing", "old task"]);
        assert_eq!(
            descriptions(&run("not done\nno due date\nsort by description")),
            ["review", "someday"]
        );
        assert_eq!(
            descriptions(&run("tags include docs")),
            ["write notes #docs"]
        );
        assert_eq!(
            descriptions(&run("priority is above none")),
            ["ship the release"]
        );
        assert_eq!(descriptions(&run("is recurring")), ["water plants"]);
        assert_eq!(
            descriptions(&run(
                "(path includes Work) AND NOT (done)\nheading includes later\nsort by description"
            )),
            ["review", "someday"]
        );
        assert_eq!(
            descriptions(&run("happens on today\nsort by description")),
            ["review", "water plants"]
        );
        assert_eq!(
            descriptions(&run("due this week\nsort by due reverse")),
            ["water plants", "ship the release"]
        );
        assert_eq!(
            descriptions(&run("description regex matches /^s/i\nsort by description")),
            ["ship the release", "someday"]
        );
        assert!(run("frobnicate").starts_with("*Tasks query: do not understand"));
    }

    #[test]
    fn layout() {
        let md =
            run("not done\npath includes Plan\ngroup by heading\nsort by description\nlimit 3");
        assert_eq!(
            md,
            "#### Later\n\n- [ ] review 🛫 2024-05-15 ⏳ 2024-05-15 ([Plan \\> Later](<rn:file/Work/Plan.md#Later>))\n- [ ] someday 🔽 ([Plan \\> Later](<rn:file/Work/Plan.md#Later>))\n\n#### Sprint\n\n- [ ] ship the release 📅 2024-05-14 ⏫ ([Plan \\> Sprint](<rn:file/Work/Plan.md#Sprint>))\n\n*3 tasks*\n"
        );
        let md =
            run("not done\nis recurring\nhide backlink\nhide task count\nhide recurrence rule");
        assert_eq!(md, "- [ ] water plants 📅 2024-05-15\n");
        // Default order: urgency (overdue and high priority first).
        assert_eq!(
            descriptions(&run("not done\nhide backlink"))
                .first()
                .map(String::as_str),
            Some("ship the release")
        );
    }
}
