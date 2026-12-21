//! Values of the Bases expression language. Their behaviour follows
//! JavaScript where Obsidian's docs say so ("Bases functions follow
//! JavaScript behavior"): truthiness, `&&`/`||` returning an operand,
//! string concatenation with `+`.

use jiff::civil::DateTime;
use std::cmp::Ordering;
use std::sync::Arc;

/// A point in time, in local civil time (as Obsidian shows it). `time` is
/// false for plain dates (`2024-05-01`, `today()`, `date.date()`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Date {
    pub dt: DateTime,
    pub time: bool,
}

/// A length of time: calendar months (years count 12) and milliseconds
/// (weeks, days, hours… are exact), so `"1M"` adds a calendar month.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Duration {
    pub months: i64,
    pub ms: f64,
}

impl Duration {
    /// Approximate milliseconds (a month counts 30.44 days), for comparing
    /// and for `number()`.
    pub fn approx_ms(&self) -> f64 {
        self.months as f64 * 30.436_875 * 86_400_000.0 + self.ms
    }

    pub fn scale(&self, k: f64) -> Duration {
        Duration {
            months: (self.months as f64 * k).round() as i64,
            ms: self.ms * k,
        }
    }

    /// Parses `"1d"`, `"2 days"`, `"1M 4h"`, `"-3w"`: numbers followed by a
    /// unit (y, M, w, d, h, m, s, ms and their long forms).
    pub fn parse(text: &str) -> Option<Duration> {
        let mut out = Duration::default();
        let mut rest = text.trim();
        if rest.is_empty() {
            return None;
        }
        let mut sign = 1.0;
        if let Some(r) = rest.strip_prefix('-') {
            sign = -1.0;
            rest = r.trim_start();
        } else if let Some(r) = rest.strip_prefix('+') {
            rest = r.trim_start();
        }
        while !rest.is_empty() {
            let num_len = rest
                .find(|c: char| !(c.is_ascii_digit() || c == '.'))
                .unwrap_or(rest.len());
            let n: f64 = if num_len == 0 {
                1.0
            } else {
                rest[..num_len].parse().ok()?
            };
            rest = rest[num_len..].trim_start();
            let unit_len = rest
                .find(|c: char| !c.is_ascii_alphabetic())
                .unwrap_or(rest.len());
            let unit = &rest[..unit_len];
            rest = rest[unit_len..].trim_start_matches([' ', ',']);
            let n = n * sign;
            match unit {
                "y" | "yr" | "yrs" | "year" | "years" => out.months += (n * 12.0).round() as i64,
                "M" | "mo" | "month" | "months" => out.months += n.round() as i64,
                "w" | "week" | "weeks" => out.ms += n * 7.0 * 86_400_000.0,
                "d" | "day" | "days" => out.ms += n * 86_400_000.0,
                "h" | "hr" | "hrs" | "hour" | "hours" => out.ms += n * 3_600_000.0,
                "m" | "min" | "mins" | "minute" | "minutes" => out.ms += n * 60_000.0,
                "s" | "sec" | "secs" | "second" | "seconds" => out.ms += n * 1000.0,
                "ms" | "millisecond" | "milliseconds" => out.ms += n,
                _ => return None,
            }
        }
        Some(out)
    }
}

/// A link: to a file of the base's list when it resolves (`file`), else
/// the target text as written.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub target: String,
    pub display: Option<String>,
    pub file: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct Regex {
    pub re: regex::Regex,
    pub source: String,
    pub global: bool,
}

#[derive(Debug, Clone)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    String(Arc<str>),
    Date(Date),
    Duration(Duration),
    List(Arc<Vec<Value>>),
    Object(Arc<Vec<(String, Value)>>),
    Link(Arc<Link>),
    /// A file of the base's list, by index.
    File(u32),
    Regex(Arc<Regex>),
    /// `html()`, `image()` and `icon()` results: shown specially by views.
    Html(Arc<str>),
    Image(Arc<str>),
    Icon(Arc<str>),
}

impl Value {
    pub fn str(s: impl Into<Arc<str>>) -> Value {
        Value::String(s.into())
    }

    pub fn list(items: Vec<Value>) -> Value {
        Value::List(Arc::new(items))
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Date(_) => "date",
            Value::Duration(_) => "duration",
            Value::List(_) => "list",
            Value::Object(_) => "object",
            Value::Link(_) => "link",
            Value::File(_) => "file",
            Value::Regex(_) => "regexp",
            Value::Html(_) => "html",
            Value::Image(_) => "image",
            Value::Icon(_) => "icon",
        }
    }

    /// JavaScript truthiness: null, false, 0, NaN and "" are false.
    pub fn truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Number(n) => *n != 0.0 && !n.is_nan(),
            Value::String(s) => !s.is_empty(),
            _ => true,
        }
    }

    /// Obsidian's "empty": null, "", an empty list or object.
    pub fn is_empty(&self) -> bool {
        match self {
            Value::Null => true,
            Value::String(s) => s.is_empty(),
            Value::List(l) => l.is_empty(),
            Value::Object(o) => o.is_empty(),
            Value::Number(n) => n.is_nan(),
            _ => false,
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::String(s) => s.trim().parse().ok(),
            Value::Duration(d) => Some(d.approx_ms()),
            Value::Date(d) => Some(date_ms(d)),
            _ => None,
        }
    }

    /// A date from a date value or a date-looking string.
    pub fn as_date(&self) -> Option<Date> {
        match self {
            Value::Date(d) => Some(*d),
            Value::String(s) => parse_date(s),
            _ => None,
        }
    }
}

/// Milliseconds since the Unix epoch, reading the civil time as UTC (only
/// differences matter).
pub fn date_ms(d: &Date) -> f64 {
    d.dt.to_zoned(jiff::tz::TimeZone::UTC)
        .map(|z| z.timestamp().as_millisecond() as f64)
        .unwrap_or(0.0)
}

/// `YYYY-MM-DD`, with an optional time (`T` or a space, `HH:mm[:ss[.SSS]]`)
/// and an ignored zone suffix.
pub fn parse_date(s: &str) -> Option<Date> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| -> Option<i32> {
        let t = s.get(r)?;
        t.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| t.parse().ok())?
    };
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let date = jiff::civil::Date::new(y as i16, mo as i8, d as i8).ok()?;
    let rest = &s[10..];
    if rest.is_empty() {
        return Some(Date {
            dt: date.to_datetime(jiff::civil::Time::midnight()),
            time: false,
        });
    }
    let rest = rest.strip_prefix(['T', ' '])?;
    let rb = rest.as_bytes();
    if rb.len() < 5 || rb[2] != b':' {
        return None;
    }
    let part = |r: std::ops::Range<usize>| -> Option<i8> {
        let t = rest.get(r)?;
        t.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| t.parse().ok())?
    };
    let h = part(0..2)?;
    let mi = part(3..5)?;
    let sec = if rb.len() >= 8 && rb[5] == b':' {
        part(6..8)?
    } else {
        0
    };
    let time = jiff::civil::Time::new(h, mi, sec, 0).ok()?;
    Some(Date {
        dt: date.to_datetime(time),
        time: true,
    })
}

/// Text for display and for string conversion.
pub fn display(v: &Value, names: &dyn Fn(u32) -> String) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number_text(*n),
        Value::String(s) | Value::Html(s) | Value::Image(s) | Value::Icon(s) => s.to_string(),
        Value::Date(d) => date_text(d),
        Value::Duration(d) => duration_text(d),
        Value::List(l) => l
            .iter()
            .map(|x| display(x, names))
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(o) => {
            let inner: Vec<String> = o
                .iter()
                .map(|(k, x)| format!("{k}: {}", display(x, names)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
        Value::Link(l) => match (&l.display, l.file) {
            (Some(d), _) => d.clone(),
            (None, Some(f)) => names(f),
            (None, None) => l.target.clone(),
        },
        Value::File(f) => names(*f),
        Value::Regex(r) => format!("/{}/{}", r.source, if r.global { "g" } else { "" }),
    }
}

pub fn number_text(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.fract() == 0.0 && n.abs() < 1e15 {
        format!("{}", n as i64)
    } else {
        let s = format!("{n}");
        s
    }
}

pub fn date_text(d: &Date) -> String {
    if d.time {
        d.dt.strftime("%Y-%m-%d %H:%M").to_string()
    } else {
        d.dt.date().strftime("%Y-%m-%d").to_string()
    }
}

/// `3 days`, `2 hours`, `1 year`: the largest whole unit (calendar
/// months only when the duration was written in months).
pub fn duration_text(d: &Duration) -> String {
    let unit = |n: i64, one: &str| {
        if n.abs() == 1 {
            format!("{n} {one}")
        } else {
            format!("{n} {one}s")
        }
    };
    if d.months != 0 && d.ms.abs() < 86_400_000.0 {
        return if d.months % 12 == 0 {
            unit(d.months / 12, "year")
        } else {
            unit(d.months, "month")
        };
    }
    let ms = d.approx_ms();
    let abs = ms.abs();
    let (n, name) = if abs >= 365.0 * 86_400_000.0 {
        (ms / (365.25 * 86_400_000.0), "year")
    } else if abs >= 86_400_000.0 {
        (ms / 86_400_000.0, "day")
    } else if abs >= 3_600_000.0 {
        (ms / 3_600_000.0, "hour")
    } else if abs >= 60_000.0 {
        (ms / 60_000.0, "minute")
    } else {
        (ms / 1000.0, "second")
    };
    unit(n.trunc() as i64, name)
}

/// Ordering for comparisons and sorting; `None` when the two cannot be
/// compared (different kinds).
pub fn compare(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.partial_cmp(y),
        (Value::Bool(x), Value::Bool(y)) => Some(x.cmp(y)),
        (Value::Date(x), Value::Date(y)) => Some(x.dt.cmp(&y.dt)),
        (Value::Date(x), Value::String(_)) => b.as_date().map(|y| x.dt.cmp(&y.dt)),
        (Value::String(_), Value::Date(y)) => a.as_date().map(|x| x.dt.cmp(&y.dt)),
        (Value::Duration(x), Value::Duration(y)) => x.approx_ms().partial_cmp(&y.approx_ms()),
        (Value::String(x), Value::String(y)) => Some(x.cmp(y)),
        (Value::Number(x), Value::String(s)) => s
            .trim()
            .parse::<f64>()
            .ok()?
            .partial_cmp(x)
            .map(Ordering::reverse),
        (Value::String(s), Value::Number(y)) => s.trim().parse::<f64>().ok()?.partial_cmp(y),
        _ => None,
    }
}

/// The order used for sorting rows and groups: comparable values by
/// [`compare`], strings case-insensitively with numbers in them compared
/// as numbers, and empty values last.
pub fn sort_order(a: &Value, b: &Value, names: &dyn Fn(u32) -> String) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        _ => {}
    }
    if let (Value::String(x), Value::String(y)) = (a, b) {
        return natural(x, y);
    }
    if let Some(o) = compare(a, b) {
        return o;
    }
    natural(&display(a, names), &display(b, names))
}

/// Case-insensitive comparison that orders `Note 2` before `Note 10`.
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let mut n = String::new();
                while let Some(c) = x.peek().copied().filter(char::is_ascii_digit) {
                    n.push(c);
                    x.next();
                }
                let mut m = String::new();
                while let Some(d) = y.peek().copied().filter(char::is_ascii_digit) {
                    m.push(d);
                    y.next();
                }
                let (n, m) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let o = n.len().cmp(&m.len()).then_with(|| n.cmp(m));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_dates_parse() {
        let d = Duration::parse("1M 4h 3m").unwrap();
        assert_eq!(d.months, 1);
        assert_eq!(d.ms, 4.0 * 3_600_000.0 + 3.0 * 60_000.0);
        assert_eq!(Duration::parse("2 days").unwrap().ms, 2.0 * 86_400_000.0);
        assert_eq!(Duration::parse("1y").unwrap().months, 12);
        assert!(Duration::parse("3 parsecs").is_none());
        let t = parse_date("2024-12-01 13:05:09").unwrap();
        assert!(t.time);
        assert_eq!(date_text(&t), "2024-12-01 13:05");
        assert!(!parse_date("2024-12-01").unwrap().time);
        assert!(parse_date("2024-13-01").is_none());
        assert!(parse_date("hello").is_none());
    }

    #[test]
    fn natural_order() {
        assert_eq!(natural("Note 2", "note 10"), Ordering::Less);
        assert_eq!(natural("b", "A"), Ordering::Greater);
    }
}
