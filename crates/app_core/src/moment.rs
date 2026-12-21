//! Moment.js date formats (`YYYY-MM-DD`, `dddd, MMMM Do`), as Obsidian's
//! Daily notes and Templates settings write them. English names only, like
//! Obsidian's default locale.
//!
//! Supported tokens: `YYYY YY Q MMMM MMM MM M DDDD DDD DD Do D dddd ddd dd d
//! E e GGGG GG WW W gggg gg ww w HH H hh h kk k mm m ss s SSS A a`, and
//! `[literal text]`.

use jiff::civil::{Date, DateTime, Weekday};

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

/// Longest first, so `MMMM` wins over `MM`.
const TOKENS: &[&str] = &[
    "YYYY", "GGGG", "gggg", "MMMM", "DDDD", "dddd", "SSS", "MMM", "DDD", "ddd", "YY", "GG", "gg",
    "MM", "DD", "Do", "dd", "WW", "ww", "HH", "hh", "kk", "mm", "ss", "Q", "M", "D", "d", "E", "e",
    "W", "w", "H", "h", "k", "m", "s", "A", "a",
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part<'a> {
    Token(&'static str),
    Literal(&'a str),
}

fn parts(format: &str) -> Vec<Part<'_>> {
    let mut out = Vec::new();
    let mut rest = format;
    while !rest.is_empty() {
        if let Some(inner) = rest.strip_prefix('[') {
            let end = inner.find(']').unwrap_or(inner.len());
            out.push(Part::Literal(&inner[..end]));
            rest = inner.get(end + 1..).unwrap_or("");
        } else if let Some(t) = TOKENS.iter().find(|t| rest.starts_with(**t)) {
            out.push(Part::Token(t));
            rest = &rest[t.len()..];
        } else {
            let n = rest.chars().next().map_or(1, char::len_utf8);
            out.push(Part::Literal(&rest[..n]));
            rest = &rest[n..];
        }
    }
    out
}

fn sunday_zero(w: Weekday) -> i32 {
    i32::from(w.to_sunday_zero_offset())
}

/// Moment's English locale week: weeks start on Sunday and week 1 holds
/// January 1st. Returns (week-year, week).
fn locale_week(date: Date) -> (i32, i32) {
    let year = i32::from(date.year());
    let week_of = |y: i32| -> Option<i32> {
        let jan1 = Date::new(y as i16, 1, 1).ok()?;
        // Start of week 1: the Sunday on or before January 1st.
        let start = jan1
            .checked_sub(jiff::Span::new().days(sunday_zero(jan1.weekday())))
            .ok()?;
        let days = (date - start).get_days();
        (days >= 0).then_some(days / 7 + 1)
    };
    // The last days of December can be in week 1 of the next year.
    if let Some(w) = week_of(year + 1) {
        return (year + 1, w);
    }
    (year, week_of(year).unwrap_or(1))
}

fn ordinal(n: i32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// `dt` written in `format`.
pub fn format(format: &str, dt: DateTime) -> String {
    let d = dt.date();
    let mut out = String::new();
    for part in parts(format) {
        let t = match part {
            Part::Literal(s) => {
                out.push_str(s);
                continue;
            }
            Part::Token(t) => t,
        };
        let month = usize::try_from(d.month() - 1).unwrap_or(0);
        let wd = sunday_zero(d.weekday());
        let iso = d.iso_week_date();
        let hour = i32::from(dt.hour());
        let h12 = if hour % 12 == 0 { 12 } else { hour % 12 };
        let s = match t {
            "YYYY" => format!("{:04}", d.year()),
            "YY" => format!("{:02}", d.year().rem_euclid(100)),
            "Q" => ((month / 3) + 1).to_string(),
            "MMMM" => MONTHS[month].to_string(),
            "MMM" => MONTHS[month][..3].to_string(),
            "MM" => format!("{:02}", d.month()),
            "M" => d.month().to_string(),
            "DDDD" => format!("{:03}", d.day_of_year()),
            "DDD" => d.day_of_year().to_string(),
            "DD" => format!("{:02}", d.day()),
            "Do" => ordinal(i32::from(d.day())),
            "D" => d.day().to_string(),
            "dddd" => WEEKDAYS[wd as usize].to_string(),
            "ddd" => WEEKDAYS[wd as usize][..3].to_string(),
            "dd" => WEEKDAYS[wd as usize][..2].to_string(),
            "d" | "e" => wd.to_string(),
            "E" => d.weekday().to_monday_one_offset().to_string(),
            "GGGG" => format!("{:04}", iso.year()),
            "GG" => format!("{:02}", iso.year().rem_euclid(100)),
            "WW" => format!("{:02}", iso.week()),
            "W" => iso.week().to_string(),
            "gggg" => format!("{:04}", locale_week(d).0),
            "gg" => format!("{:02}", locale_week(d).0.rem_euclid(100)),
            "ww" => format!("{:02}", locale_week(d).1),
            "w" => locale_week(d).1.to_string(),
            "HH" => format!("{hour:02}"),
            "H" => hour.to_string(),
            "hh" => format!("{h12:02}"),
            "h" => h12.to_string(),
            "kk" => format!("{:02}", if hour == 0 { 24 } else { hour }),
            "k" => (if hour == 0 { 24 } else { hour }).to_string(),
            "mm" => format!("{:02}", dt.minute()),
            "m" => dt.minute().to_string(),
            "ss" => format!("{:02}", dt.second()),
            "s" => dt.second().to_string(),
            "SSS" => format!("{:03}", dt.subsec_nanosecond() / 1_000_000),
            "A" => (if hour < 12 { "AM" } else { "PM" }).to_string(),
            "a" => (if hour < 12 { "am" } else { "pm" }).to_string(),
            _ => String::new(),
        };
        out.push_str(&s);
    }
    out
}

/// The date `text` names in `format`, if it is one (the whole text must
/// match, and the format must give year, month and day).
pub fn parse_date(format: &str, text: &str) -> Option<Date> {
    let mut pattern = String::from("^");
    let mut fields: Vec<&str> = Vec::new();
    let names = |list: &[&str], short: Option<usize>| {
        list.iter()
            .map(|n| short.map_or(*n, |k| &n[..k]))
            .collect::<Vec<_>>()
            .join("|")
    };
    for part in parts(format) {
        match part {
            Part::Literal(s) => pattern.push_str(&regex::escape(s)),
            Part::Token(t) => {
                let (re, field) = match t {
                    "YYYY" => (r"(\d{4})".to_string(), Some("Y")),
                    "YY" => (r"(\d{2})".to_string(), Some("YY")),
                    "MMMM" => (format!("({})", names(&MONTHS, None)), Some("MMMM")),
                    "MMM" => (format!("({})", names(&MONTHS, Some(3))), Some("MMM")),
                    "MM" => (r"(\d{2})".to_string(), Some("M")),
                    "M" => (r"(\d{1,2})".to_string(), Some("M")),
                    "DD" => (r"(\d{2})".to_string(), Some("D")),
                    "D" => (r"(\d{1,2})".to_string(), Some("D")),
                    "Do" => (r"(\d{1,2})(?:st|nd|rd|th)".to_string(), Some("D")),
                    "dddd" => (format!("(?:{})", names(&WEEKDAYS, None)), None),
                    "ddd" => (format!("(?:{})", names(&WEEKDAYS, Some(3))), None),
                    "dd" => (format!("(?:{})", names(&WEEKDAYS, Some(2))), None),
                    "A" | "a" => ("(?:[AaPp][Mm])".to_string(), None),
                    _ => (r"(?:\d+)".to_string(), None),
                };
                pattern.push_str(&re);
                if let Some(f) = field {
                    fields.push(f);
                }
            }
        }
    }
    pattern.push('$');
    let re = regex::RegexBuilder::new(&pattern)
        .case_insensitive(true)
        .build()
        .ok()?;
    let caps = re.captures(text)?;
    let (mut year, mut month, mut day) = (None, None, None);
    for (i, field) in fields.iter().enumerate() {
        let v = caps.get(i + 1)?.as_str();
        match *field {
            "Y" => year = v.parse::<i16>().ok(),
            "YY" => {
                let y: i16 = v.parse().ok()?;
                year = Some(if y > 68 { 1900 + y } else { 2000 + y });
            }
            "M" => month = v.parse::<i8>().ok(),
            "MMMM" | "MMM" => {
                let k = v.len();
                month = MONTHS
                    .iter()
                    .position(|m| m[..k.min(m.len())].eq_ignore_ascii_case(v))
                    .map(|i| i as i8 + 1);
            }
            "D" => day = v.parse::<i8>().ok(),
            _ => {}
        }
    }
    Date::new(year?, month?, day?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    #[test]
    fn formats_like_moment() {
        let dt = date(2026, 3, 1).at(9, 5, 7, 0);
        assert_eq!(format("YYYY-MM-DD", dt), "2026-03-01");
        assert_eq!(format("dddd, MMMM Do YYYY", dt), "Sunday, March 1st 2026");
        assert_eq!(format("ddd D MMM YY", dt), "Sun 1 Mar 26");
        assert_eq!(format("HH:mm:ss h A", dt), "09:05:07 9 AM");
        assert_eq!(format("[Week] W, GGGG", dt), "Week 9, 2026");
        assert_eq!(
            format("YYYY/MM/[Daily] YYYY-MM-DD", dt),
            "2026/03/Daily 2026-03-01"
        );
        assert_eq!(format("Do", date(2026, 3, 12).at(0, 0, 0, 0)), "12th");
        assert_eq!(format("Do", date(2026, 3, 22).at(0, 0, 0, 0)), "22nd");
        // English locale weeks start on Sunday; Dec 31 2025 is in 2026's week 1.
        let nye = date(2025, 12, 31).at(0, 0, 0, 0);
        assert_eq!(format("gggg-[w]ww", nye), "2026-w01");
        assert_eq!(format("GGGG-[W]WW", nye), "2026-W01");
    }

    #[test]
    fn parses_names_back() {
        assert_eq!(
            parse_date("YYYY-MM-DD", "2026-03-01"),
            Some(date(2026, 3, 1))
        );
        assert_eq!(
            parse_date("dddd, MMMM Do YYYY", "Sunday, March 1st 2026"),
            Some(date(2026, 3, 1))
        );
        assert_eq!(parse_date("DD.MM.YY", "01.03.26"), Some(date(2026, 3, 1)));
        assert_eq!(parse_date("YYYY-MM-DD", "2026-03-01 copy"), None);
        assert_eq!(parse_date("YYYY-MM-DD", "2026-02-30"), None);
        assert_eq!(parse_date("GGGG-[W]WW", "2026-W09"), None);
    }
}
