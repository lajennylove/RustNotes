//! Templater-lite: the commonly used part of the Templater plugin's syntax
//! (from its public documentation), without JavaScript.
//!
//! `<% expression %>` is replaced by its value. Supported: string literals
//! joined with `+`, `tp.date.now(format, offset, reference, reference_format)`,
//! `tp.date.tomorrow(format)`, `tp.date.yesterday(format)`,
//! `tp.date.weekday(format, weekday, reference, reference_format)`,
//! `tp.file.title`, `tp.file.path(relative)`, `tp.file.folder(relative)`,
//! `tp.file.creation_date(format)`, `tp.file.last_modified_date(format)`,
//! `tp.file.cursor(n)` (where the cursor goes), `tp.file.selection()`,
//! `tp.frontmatter.key` / `tp.frontmatter["key"]`. Offsets are days or ISO
//! 8601 durations (`"P1W"`, `"P-1M"`). `<%-`/`-%>` trim one newline before
//! or after the tag, `<%_`/`_%>` all whitespace. `<%* … %>` blocks run
//! JavaScript in Templater; here they are dropped with a warning, and an
//! expression that is not understood stays as written, with a warning.

use crate::moment;
use jiff::civil::DateTime;

/// What `tp.file.*` and `tp.frontmatter` read.
pub struct FileInfo<'a> {
    /// Vault-relative path with its extension.
    pub path: &'a str,
    /// The vault folder on disk, for `tp.file.path()` without `true`.
    pub vault_root: &'a str,
    pub created: Option<DateTime>,
    pub modified: Option<DateTime>,
    /// A frontmatter property's text.
    pub frontmatter: &'a dyn Fn(&str) -> Option<String>,
    pub selection: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    pub text: String,
    /// Byte offset of the first `tp.file.cursor()`.
    pub cursor: Option<usize>,
    pub warnings: Vec<String>,
}

/// Whether `text` has Templater tags.
pub fn has_tags(text: &str) -> bool {
    text.contains("<%")
}

pub fn render(template: &str, file: &FileInfo, now: DateTime) -> Rendered {
    let mut out = String::with_capacity(template.len());
    let mut cursors: Vec<(u32, usize)> = Vec::new();
    let mut warnings = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find("<%") {
        let mut before = &rest[..open];
        let after = &rest[open + 2..];
        let Some(close) = after.find("%>") else {
            break;
        };
        let mut inner = &after[..close];
        let mut tail = &after[close + 2..];
        // Whitespace control on the opening side.
        if let Some(i) = inner.strip_prefix('-') {
            inner = i;
            before = before
                .strip_suffix("\r\n")
                .or_else(|| before.strip_suffix('\n'))
                .unwrap_or(before);
        } else if let Some(i) = inner.strip_prefix('_') {
            inner = i;
            before = before.trim_end();
        }
        out.push_str(before);
        let js = inner.starts_with('*');
        // And on the closing side.
        if let Some(i) = inner.strip_suffix('-') {
            inner = i;
            tail = tail
                .strip_prefix("\r\n")
                .or_else(|| tail.strip_prefix('\n'))
                .unwrap_or(tail);
        } else if let Some(i) = inner.strip_suffix('_') {
            inner = i;
            tail = tail.trim_start();
        }
        if js {
            warnings.push("JavaScript blocks (<%* %>) are not run.".to_string());
        } else {
            match eval(inner.trim(), file, now) {
                Ok(Output::Text(t)) => out.push_str(&t),
                Ok(Output::Cursor(n)) => cursors.push((n, out.len())),
                Err(e) => {
                    warnings.push(e);
                    out.push_str(&rest[open..open + 2 + close + 2]);
                }
            }
        }
        rest = tail;
    }
    out.push_str(rest);
    cursors.sort();
    Rendered {
        text: out,
        cursor: cursors.first().map(|c| c.1),
        warnings,
    }
}

enum Output {
    Text(String),
    Cursor(u32),
}

#[derive(Debug, Clone, PartialEq)]
enum Arg {
    Str(String),
    Num(f64),
    Bool(bool),
}

impl Arg {
    fn text(&self) -> String {
        match self {
            Arg::Str(s) => s.clone(),
            Arg::Num(n) => n.to_string(),
            Arg::Bool(b) => b.to_string(),
        }
    }
}

fn eval(expr: &str, file: &FileInfo, now: DateTime) -> Result<Output, String> {
    let fail = || format!("Templater expression not supported: {expr}");
    // `a + b + …` joins texts.
    let parts = split_top(expr, '+');
    if parts.len() > 1 {
        let mut s = String::new();
        for p in parts {
            match eval(p.trim(), file, now)? {
                Output::Text(t) => s.push_str(&t),
                Output::Cursor(_) => return Err(fail()),
            }
        }
        return Ok(Output::Text(s));
    }
    if let Some(a) = literal(expr) {
        return Ok(Output::Text(a.text()));
    }
    if let Some(key) = expr.strip_prefix("tp.frontmatter.") {
        return Ok(Output::Text(
            (file.frontmatter)(key.trim()).unwrap_or_default(),
        ));
    }
    if let Some(rest) = expr.strip_prefix("tp.frontmatter[") {
        let key = rest.strip_suffix(']').and_then(literal).ok_or_else(fail)?;
        return Ok(Output::Text(
            (file.frontmatter)(&key.text()).unwrap_or_default(),
        ));
    }
    let (name, args) = match expr.find('(') {
        Some(i) if expr.ends_with(')') => {
            let args = split_top(&expr[i + 1..expr.len() - 1], ',')
                .into_iter()
                .filter(|a| !a.trim().is_empty())
                .map(|a| literal(a.trim()).ok_or_else(fail))
                .collect::<Result<Vec<_>, _>>()?;
            (expr[..i].trim(), args)
        }
        _ => (expr, Vec::new()),
    };
    let arg = |i: usize| args.get(i);
    let text_arg = |i: usize, def: &str| arg(i).map_or(def.to_string(), Arg::text);
    let title = resolve::strip_md(resolve::basename(file.path)).to_string();
    let date = |d: DateTime, fmt: &str| Ok(Output::Text(moment::format(fmt, d)));
    match name {
        "tp.file.title" => Ok(Output::Text(title)),
        "tp.file.cursor" => {
            let n = match arg(0) {
                Some(Arg::Num(n)) => *n as u32,
                _ => 0,
            };
            Ok(Output::Cursor(n))
        }
        "tp.file.selection" => Ok(Output::Text(file.selection.to_string())),
        "tp.file.path" => {
            let relative = matches!(arg(0), Some(Arg::Bool(true)));
            Ok(Output::Text(if relative {
                file.path.to_string()
            } else {
                format!(
                    "{}/{}",
                    file.vault_root.trim_end_matches(['/', '\\']),
                    file.path
                )
            }))
        }
        "tp.file.folder" => {
            let relative = matches!(arg(0), Some(Arg::Bool(true)));
            let dir = resolve::dirname(file.path);
            Ok(Output::Text(if relative {
                dir.to_string()
            } else {
                resolve::basename(dir).to_string()
            }))
        }
        "tp.file.creation_date" => date(
            file.created.unwrap_or(now),
            &text_arg(0, "YYYY-MM-DD HH:mm"),
        ),
        "tp.file.last_modified_date" => date(
            file.modified.unwrap_or(now),
            &text_arg(0, "YYYY-MM-DD HH:mm"),
        ),
        "tp.date.now" => {
            let base = reference(arg(2), arg(3), now).ok_or_else(fail)?;
            let d = match arg(1) {
                None => base,
                Some(Arg::Num(n)) => shift_days(base, *n as i64),
                Some(Arg::Str(s)) if s.is_empty() => base,
                Some(Arg::Str(s)) => {
                    // Moment also takes `P-1M`; ISO 8601 puts the sign first.
                    let iso = match s.strip_prefix('P').filter(|r| r.contains('-')) {
                        Some(r) => format!("-P{}", r.replace('-', "")),
                        None => s.clone(),
                    };
                    let span: jiff::Span = iso.parse().map_err(|_| fail())?;
                    base.checked_add(span).map_err(|_| fail())?
                }
                Some(Arg::Bool(_)) => return Err(fail()),
            };
            date(d, &text_arg(0, "YYYY-MM-DD"))
        }
        "tp.date.tomorrow" => date(shift_days(now, 1), &text_arg(0, "YYYY-MM-DD")),
        "tp.date.yesterday" => date(shift_days(now, -1), &text_arg(0, "YYYY-MM-DD")),
        "tp.date.weekday" => {
            let base = reference(arg(2), arg(3), now).ok_or_else(fail)?;
            let weekday = match arg(1) {
                Some(Arg::Num(n)) => *n as i64,
                _ => return Err(fail()),
            };
            // 0 is the Monday of the reference week, as with a Monday
            // week start; 7 is the next Monday, -7 the previous one.
            let monday = shift_days(base, -(base.weekday().to_monday_zero_offset() as i64));
            date(shift_days(monday, weekday), &text_arg(0, "YYYY-MM-DD"))
        }
        _ => Err(fail()),
    }
}

fn shift_days(d: DateTime, n: i64) -> DateTime {
    d.checked_add(jiff::Span::new().days(n)).unwrap_or(d)
}

/// `reference` read in `reference_format` (or as ISO), else `now`.
fn reference(r: Option<&Arg>, f: Option<&Arg>, now: DateTime) -> Option<DateTime> {
    match r {
        None => Some(now),
        Some(Arg::Str(s)) if s.is_empty() => Some(now),
        Some(r) => {
            let text = r.text();
            let date = match f {
                Some(f) => moment::parse_date(&f.text(), &text)?,
                None => text.get(..10)?.parse().ok()?,
            };
            Some(date.to_datetime(now.time()))
        }
    }
}

/// A string, number or boolean literal.
fn literal(s: &str) -> Option<Arg> {
    let s = s.trim();
    for q in ['"', '\'', '`'] {
        if s.len() >= 2 && s.starts_with(q) && s.ends_with(q) {
            let body = &s[1..s.len() - 1];
            let mut out = String::new();
            let mut chars = body.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    match chars.next() {
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some(o) => out.push(o),
                        None => {}
                    }
                } else if c == q {
                    return None;
                } else {
                    out.push(c);
                }
            }
            return Some(Arg::Str(out));
        }
    }
    match s {
        "true" => Some(Arg::Bool(true)),
        "false" => Some(Arg::Bool(false)),
        _ => s.parse().ok().map(Arg::Num),
    }
}

/// Splits at `sep` outside quotes and brackets.
fn split_top(s: &str, sep: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut start = 0;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' | '`' => quote = Some(c),
            '(' | '[' => depth += 1,
            ')' | ']' => depth -= 1,
            c if c == sep && depth == 0 => {
                parts.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(&s[start..]);
    parts
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn run(t: &str) -> Rendered {
        let fm = |k: &str| (k == "status").then(|| "draft".to_string());
        let file = FileInfo {
            path: "Projects/Plan A.md",
            vault_root: "/v",
            created: Some(date(2024, 1, 2).at(8, 0, 0, 0)),
            modified: None,
            frontmatter: &fm,
            selection: "picked",
        };
        render(t, &file, date(2024, 5, 15).at(9, 30, 0, 0))
    }

    #[test]
    fn expressions() {
        let r = run(
            "# <% tp.file.title %>\nCreated <% tp.file.creation_date(\"YYYY-MM-DD\") %>, today <% tp.date.now() %>\nNext week <% tp.date.now(\"ddd D MMM\", 7) %>, last month <% tp.date.now(\"YYYY-MM\", \"P-1M\") %>\n<% tp.date.yesterday() %> / <% tp.date.tomorrow(\"DD\") %> / Monday <% tp.date.weekday(\"YYYY-MM-DD\", 0) %>\nIn <% tp.file.folder() %> (<% tp.file.folder(true) %>), <% tp.file.path(true) %>, <% tp.file.path() %>\nStatus: <% tp.frontmatter.status %> <% tp.frontmatter[\"status\"] %>; <% \"a\" + 'b' %>; <% tp.file.selection() %>",
        );
        assert_eq!(
            r.text,
            "# Plan A\nCreated 2024-01-02, today 2024-05-15\nNext week Wed 22 May, last month 2024-04\n2024-05-14 / 16 / Monday 2024-05-13\nIn Projects (Projects), Projects/Plan A.md, /v/Projects/Plan A.md\nStatus: draft draft; ab; picked"
        );
        assert!(r.warnings.is_empty());
        assert_eq!(
            run("<% tp.date.now(\"YYYY-MM-DD\", 1, \"2024-02-28\", \"YYYY-MM-DD\") %>").text,
            "2024-02-29"
        );
    }

    #[test]
    fn cursor_whitespace_and_unsupported() {
        let r = run("Title\n<%- tp.file.cursor() -%>\nBody <% tp.user.x() %><%* tR += 1 %>");
        assert_eq!(r.text, "TitleBody <% tp.user.x() %>");
        assert_eq!(r.cursor, Some(5));
        assert_eq!(r.warnings.len(), 2);
        assert_eq!(run("a  <%_ \"b\" _%>  c").text, "abc");
        assert!(!has_tags("{{date}}"));
    }
}
