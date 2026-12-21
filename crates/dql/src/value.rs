//! Values of the Dataview query language: Dataview's types (Help pages
//! "Types of Metadata" and "Expressions") plus lazily read pages, `file`
//! objects, list items and query rows.

use bases::value::{Date, Duration};
use jiff::civil::DateTime;
use std::cmp::Ordering;
use std::sync::Arc;

/// A link: `path` is the vault path when it resolves (`file`), else the
/// target as written.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub path: String,
    pub subpath: Option<String>,
    pub display: Option<String>,
    pub embed: bool,
    pub file: Option<u32>,
}

impl Link {
    /// What a link shows: its display text, else the file name without
    /// `.md` (and ` > heading` for a section).
    pub fn label(&self) -> String {
        if let Some(d) = &self.display {
            return d.clone();
        }
        let name = resolve::basename(&self.path);
        let name = name
            .strip_suffix(".md")
            .or_else(|| name.strip_suffix(".MD"))
            .unwrap_or(name);
        match &self.subpath {
            Some(s) => format!("{name} > {}", s.trim_start_matches('^')),
            None => name.to_string(),
        }
    }
}

/// A row of a query: the page, task or group it is about, plus the names
/// `FLATTEN … AS` and `GROUP BY … AS` gave it.
#[derive(Debug, Clone)]
pub struct Row {
    pub base: Value,
    pub extra: Vec<(String, Value)>,
}

#[derive(Debug, Clone)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    String(Arc<str>),
    Date(Date),
    Duration(Duration),
    Link(Arc<Link>),
    List(Arc<Vec<Value>>),
    Object(Arc<Vec<(String, Value)>>),
    /// A note: its fields, and `file`.
    Page(u32),
    /// A note's `file` object.
    File(u32),
    /// List item `item` of note `file` (`file.lists`, `file.tasks`).
    Item {
        file: u32,
        item: u32,
    },
    Row(Arc<Row>),
}

impl Value {
    pub fn str(s: impl Into<Arc<str>>) -> Value {
        Value::String(s.into())
    }

    pub fn list(items: Vec<Value>) -> Value {
        Value::List(Arc::new(items))
    }

    pub fn object(fields: Vec<(String, Value)>) -> Value {
        Value::Object(Arc::new(fields))
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// `typeof()`.
    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Date(_) => "date",
            Value::Duration(_) => "duration",
            Value::Link(_) => "link",
            Value::List(_) => "array",
            Value::Object(_) | Value::Page(_) | Value::File(_) | Value::Item { .. } => "object",
            Value::Row(r) => r.base.type_name(),
        }
    }

    /// Dataview's truthiness: null, false, 0, "", empty lists and objects
    /// and zero durations are false.
    pub fn truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => *n != 0.0 && !n.is_nan(),
            Value::String(s) => !s.is_empty(),
            Value::Duration(d) => d.months != 0 || d.ms != 0.0,
            Value::List(l) => !l.is_empty(),
            Value::Object(o) => !o.is_empty(),
            _ => true,
        }
    }

    pub fn as_list(&self) -> Option<&[Value]> {
        match self {
            Value::List(l) => Some(l),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }
}

/// The note a value is about (a page, its `file`, a link to it).
pub fn page_of(v: &Value) -> Option<u32> {
    match v {
        Value::Page(i) | Value::File(i) => Some(*i),
        Value::Link(l) => l.file,
        Value::Row(r) => page_of(&r.base),
        _ => None,
    }
}

/// Field names as Dataview simplifies them: formatting removed, lower
/// case, spaces as `-`, other punctuation dropped (`Basic Field` →
/// `basic-field`).
pub fn canonical(key: &str) -> String {
    let key = key.trim().trim_matches(['*', '_', '~', '`']).trim();
    let mut out = String::with_capacity(key.len());
    let mut space = false;
    for c in key.chars() {
        if c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if c.is_ascii_punctuation() && c != '-' && c != '_' {
            continue;
        }
        if space {
            out.push('-');
            space = false;
        }
        out.extend(c.to_lowercase());
    }
    out
}

/// Equality (`=`): same type and value; text is case-sensitive, links
/// are equal when they point at the same file.
pub fn equals(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Date(x), Value::Date(y)) => x.dt == y.dt,
        (Value::Duration(x), Value::Duration(y)) => x.approx_ms() == y.approx_ms(),
        (Value::Link(_) | Value::Page(_) | Value::File(_), Value::Link(_))
        | (Value::Link(_), Value::Page(_) | Value::File(_)) => link_key(a) == link_key(b),
        (Value::Page(x), Value::Page(y)) | (Value::File(x), Value::File(y)) => x == y,
        (Value::List(x), Value::List(y)) => {
            x.len() == y.len() && x.iter().zip(y.iter()).all(|(p, q)| equals(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.iter().any(|(k2, v2)| k == k2 && equals(v, v2)))
        }
        (Value::Item { file: f, item: i }, Value::Item { file: f2, item: i2 }) => {
            f == f2 && i == i2
        }
        (Value::Row(r), _) => equals(&r.base, b),
        (_, Value::Row(r)) => equals(a, &r.base),
        _ => false,
    }
}

/// (file or path, subpath) for comparing links.
fn link_key(v: &Value) -> (Result<u32, String>, Option<String>) {
    match v {
        Value::Link(l) => (
            l.file.ok_or_else(|| l.path.to_lowercase()),
            l.subpath.clone(),
        ),
        Value::Page(i) | Value::File(i) => (Ok(*i), None),
        _ => (Err(String::new()), None),
    }
}

fn rank(v: &Value) -> u8 {
    match v {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Number(_) => 2,
        Value::String(_) => 3,
        Value::Date(_) => 4,
        Value::Duration(_) => 5,
        Value::Link(_) | Value::Page(_) | Value::File(_) => 6,
        Value::List(_) => 7,
        Value::Object(_) => 8,
        Value::Item { .. } => 9,
        Value::Row(r) => rank(&r.base),
    }
}

/// Dataview's ordering, for `<`, `>`, `SORT`, `sort()`, `min()`…: null
/// before everything, values of different types by type, text
/// case-insensitively first.
pub fn compare(a: &Value, b: &Value, path: &dyn Fn(u32) -> String) -> Ordering {
    if let Value::Row(r) = a {
        return compare(&r.base, b, path);
    }
    if let Value::Row(r) = b {
        return compare(a, &r.base, path);
    }
    match (a, b) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        (Value::Number(x), Value::Number(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (Value::String(x), Value::String(y)) => text_order(x, y),
        (Value::Date(x), Value::Date(y)) => x.dt.cmp(&y.dt),
        (Value::Duration(x), Value::Duration(y)) => x
            .approx_ms()
            .partial_cmp(&y.approx_ms())
            .unwrap_or(Ordering::Equal),
        (
            Value::Link(_) | Value::Page(_) | Value::File(_),
            Value::Link(_) | Value::Page(_) | Value::File(_),
        ) => {
            let p = |v: &Value| match v {
                Value::Link(l) => l.file.map_or_else(|| l.path.clone(), path),
                Value::Page(i) | Value::File(i) => path(*i),
                _ => String::new(),
            };
            text_order(&p(a), &p(b))
        }
        (Value::List(x), Value::List(y)) => {
            for (p, q) in x.iter().zip(y.iter()) {
                let o = compare(p, q, path);
                if o != Ordering::Equal {
                    return o;
                }
            }
            x.len().cmp(&y.len())
        }
        (Value::Object(x), Value::Object(y)) => x.len().cmp(&y.len()),
        (Value::Item { file: f, item: i }, Value::Item { file: f2, item: i2 }) => {
            (f, i).cmp(&(f2, i2))
        }
        _ => rank(a).cmp(&rank(b)),
    }
}

/// Text order: case-insensitive, then case-sensitive to break ties.
pub fn text_order(a: &str, b: &str) -> Ordering {
    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
        .then_with(|| a.cmp(b))
}

/// Milliseconds of a civil date-time, read as UTC (only differences
/// matter).
pub fn ms_of(dt: DateTime) -> f64 {
    bases::value::date_ms(&Date { dt, time: true })
}

/// `YYYY-MM[-DD[THH:mm[:ss[.SSS]]][Z|±HH:MM]]`, Dataview's dates (a space
/// before the time makes it text). The zone is ignored.
pub fn parse_date(s: &str) -> Option<Date> {
    let s = s.trim();
    let b = s.as_bytes();
    let digits = |r: std::ops::Range<usize>| -> Option<i32> {
        let t = s.get(r)?;
        (!t.is_empty() && t.bytes().all(|c| c.is_ascii_digit()))
            .then(|| t.parse().ok())
            .flatten()
    };
    if b.len() < 7 || b[4] != b'-' {
        return None;
    }
    let y = digits(0..4)?;
    let mo = digits(5..7)?;
    if b.len() == 7 {
        let date = jiff::civil::Date::new(y as i16, mo as i8, 1).ok()?;
        return Some(Date {
            dt: date.to_datetime(jiff::civil::Time::midnight()),
            time: false,
        });
    }
    if b.len() < 10 || b[7] != b'-' {
        return None;
    }
    let d = digits(8..10)?;
    let date = jiff::civil::Date::new(y as i16, mo as i8, d as i8).ok()?;
    let rest = &s[10..];
    if rest.is_empty() {
        return Some(Date {
            dt: date.to_datetime(jiff::civil::Time::midnight()),
            time: false,
        });
    }
    let rest = rest.strip_prefix('T')?;
    // Drop a zone suffix.
    let rest = rest.strip_suffix('Z').unwrap_or(rest);
    let rest = match rest.rfind(['+', '-']) {
        Some(i) if i >= 2 => &rest[..i],
        _ => rest,
    };
    let rd = |r: std::ops::Range<usize>| -> Option<i32> {
        let t = rest.get(r)?;
        (!t.is_empty() && t.bytes().all(|c| c.is_ascii_digit()))
            .then(|| t.parse().ok())
            .flatten()
    };
    let rb = rest.as_bytes();
    let h = rd(0..2)?;
    let (mi, sec, ms) = if rb.len() >= 5 && rb[2] == b':' {
        let mi = rd(3..5)?;
        let (sec, ms) = if rb.len() >= 8 && rb[5] == b':' {
            let sec = rd(6..8)?;
            let ms = if rb.len() > 9 && rb[8] == b'.' {
                let frac = &rest[9..];
                let frac: String = frac.chars().take(3).collect();
                let n: i32 = frac.parse().ok()?;
                n * 10i32.pow(3 - frac.len() as u32)
            } else if rb.len() == 8 {
                0
            } else {
                return None;
            };
            (sec, ms)
        } else if rb.len() == 5 {
            (0, 0)
        } else {
            return None;
        };
        (mi, sec, ms)
    } else if rb.len() == 2 {
        (0, 0, 0)
    } else {
        return None;
    };
    let time = jiff::civil::Time::new(h as i8, mi as i8, sec as i8, ms * 1_000_000).ok()?;
    Some(Date {
        dt: date.to_datetime(time),
        time: true,
    })
}

const DAY: f64 = 86_400_000.0;

/// Dataview's duration text: numbers with units (`3 hours`, `6hr7min`,
/// `9 years, 8 months`), units from the "Literals" page.
pub fn parse_duration(text: &str) -> Option<Duration> {
    let mut out = Duration::default();
    let mut rest = text.trim();
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let (sign, r) = match rest.strip_prefix('-') {
            Some(r) => (-1.0, r.trim_start()),
            None => (1.0, rest.strip_prefix('+').unwrap_or(rest).trim_start()),
        };
        let num_len = r
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(r.len());
        if num_len == 0 {
            return None;
        }
        let n: f64 = r[..num_len].parse::<f64>().ok()? * sign;
        let r = r[num_len..].trim_start();
        let unit_len = r.find(|c: char| !c.is_alphabetic()).unwrap_or(r.len());
        let unit = r[..unit_len].to_lowercase();
        rest = r[unit_len..].trim_start_matches([' ', ',', '\t']);
        match unit.as_str() {
            "yr" | "yrs" | "year" | "years" | "y" => out.months += (n * 12.0).round() as i64,
            "mo" | "month" | "months" => out.months += n.round() as i64,
            "w" | "wk" | "wks" | "week" | "weeks" => out.ms += n * 7.0 * DAY,
            "d" | "day" | "days" => out.ms += n * DAY,
            "h" | "hr" | "hrs" | "hour" | "hours" => out.ms += n * 3_600_000.0,
            "m" | "min" | "mins" | "minute" | "minutes" => out.ms += n * 60_000.0,
            "s" | "sec" | "secs" | "second" | "seconds" => out.ms += n * 1000.0,
            "ms" | "millisecond" | "milliseconds" => out.ms += n,
            _ => return None,
        }
    }
    Some(out)
}

/// A duration split into units, largest first: (years, months, weeks,
/// days, hours, minutes, seconds, milliseconds).
pub fn duration_parts(d: &Duration) -> [i64; 8] {
    let sign = if d.months < 0 || (d.months == 0 && d.ms < 0.0) {
        -1
    } else {
        1
    };
    let months = d.months.abs();
    let mut ms = (d.ms * sign as f64).round() as i64;
    let mut take = |unit: i64| {
        let n = ms.div_euclid(unit);
        ms = ms.rem_euclid(unit);
        n
    };
    let week = 7 * 86_400_000;
    let w = take(week);
    let days = take(86_400_000);
    let h = take(3_600_000);
    let m = take(60_000);
    let s = take(1000);
    [
        sign * (months / 12),
        sign * (months % 12),
        sign * w,
        sign * days,
        sign * h,
        sign * m,
        sign * s,
        sign * ms,
    ]
}

/// `1 years, 6 months, 1 weeks`: Dataview's duration text (units always
/// plural, as in its docs).
pub fn duration_text(d: &Duration) -> String {
    const NAMES: [&str; 8] = [
        "years",
        "months",
        "weeks",
        "days",
        "hours",
        "minutes",
        "seconds",
        "milliseconds",
    ];
    let parts = duration_parts(d);
    let text: Vec<String> = parts
        .iter()
        .zip(NAMES)
        .filter(|(n, _)| **n != 0)
        .map(|(n, name)| format!("{n} {name}"))
        .collect();
    if text.is_empty() {
        "0 seconds".into()
    } else {
        text.join(", ")
    }
}

/// Date plus a duration: calendar months first, then the exact part.
pub fn add_duration(d: Date, dur: Duration, sign: i64) -> Option<Date> {
    let dt =
        d.dt.checked_add(jiff::Span::new().months(dur.months * sign))
            .ok()?;
    let ms = (dur.ms * sign as f64).round() as i64;
    let dt = dt.checked_add(jiff::SignedDuration::from_millis(ms)).ok()?;
    Some(Date {
        dt,
        time: d.time || ms % 86_400_000 != 0,
    })
}

/// The duration from `b` to `a` (`a - b`), in calendar months and the rest.
pub fn date_diff(a: Date, b: Date) -> Duration {
    let (later, earlier, sign) = if a.dt >= b.dt {
        (a.dt, b.dt, 1)
    } else {
        (b.dt, a.dt, -1)
    };
    let mut months = (later.year() as i64 - earlier.year() as i64) * 12
        + (later.month() as i64 - earlier.month() as i64);
    let shifted = |m: i64| earlier.checked_add(jiff::Span::new().months(m)).ok();
    while months > 0 && shifted(months).is_none_or(|s| s > later) {
        months -= 1;
    }
    let base = shifted(months).unwrap_or(earlier);
    let ms = ms_of(later) - ms_of(base);
    Duration {
        months: months * sign,
        ms: ms * sign as f64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_durations_and_names() {
        assert!(parse_date("2021-04").is_some());
        assert!(parse_date("2021-04-18T04:19:35.000+06:30").unwrap().time);
        assert!(parse_date("2021-04-17 18:00").is_none());
        let d = parse_duration("9 years, 8 months, 4 days, 16 hours, 2 minutes").unwrap();
        assert_eq!(d.months, 9 * 12 + 8);
        assert_eq!(
            parse_duration("6hr7min").unwrap().ms,
            6.0 * 3.6e6 + 7.0 * 6e4
        );
        assert!(parse_duration("hello").is_none());
        assert_eq!(
            duration_text(&parse_duration("8 hours").unwrap()),
            "8 hours"
        );
        assert_eq!(
            duration_text(&parse_duration("1 year 6 months 7 days").unwrap()),
            "1 years, 6 months, 1 weeks"
        );
        assert_eq!(canonical("Basic Field"), "basic-field");
        assert_eq!(canonical("**Bold Field**"), "bold-field");
        assert_eq!(canonical("Hello!"), "hello");
        let a = parse_date("2022-03-15").unwrap();
        let b = parse_date("2021-01-10").unwrap();
        let diff = date_diff(a, b);
        assert_eq!(diff.months, 14);
        assert_eq!(diff.ms, 5.0 * DAY);
        assert_eq!(add_duration(b, diff, 1).unwrap().dt, a.dt);
    }
}
