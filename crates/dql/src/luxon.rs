//! Luxon-style format strings (the tokens of Luxon's public "Formatting"
//! table, English names), as used by Dataview's `dateformat`, `date(text,
//! format)` and display settings; and `durationformat`.

use crate::value::ms_of;
use bases::value::{Date, Duration};
use jiff::civil::{DateTime, Weekday};

/// Dataview's default date and date-time display formats.
pub const DATE_FORMAT: &str = "MMMM dd, yyyy";
pub const DATE_TIME_FORMAT: &str = "h:mm a - MMMM dd, yyyy";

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
const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// A format string split into tokens: runs of one letter, or literal text
/// (`'quoted'` text and anything that is not a letter).
fn tokens(fmt: &str) -> Vec<(bool, String)> {
    let mut out: Vec<(bool, String)> = Vec::new();
    let mut chars = fmt.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            let mut lit = String::new();
            loop {
                match chars.next() {
                    None => break,
                    Some('\'') if chars.peek() == Some(&'\'') => {
                        chars.next();
                        lit.push('\'');
                    }
                    Some('\'') => break,
                    Some(ch) => lit.push(ch),
                }
            }
            if lit.is_empty() {
                lit.push('\'');
            }
            out.push((false, lit));
        } else if c.is_ascii_alphabetic() {
            let mut run = c.to_string();
            while chars.peek() == Some(&c) {
                run.push(c);
                chars.next();
            }
            out.push((true, run));
        } else {
            match out.last_mut() {
                Some((false, s)) => s.push(c),
                _ => out.push((false, c.to_string())),
            }
        }
    }
    out
}

fn weekday_index(w: Weekday) -> usize {
    w.to_monday_zero_offset() as usize
}

fn pad(n: i64, width: usize) -> String {
    if n < 0 {
        format!("-{:0width$}", -n, width = width)
    } else {
        format!("{n:0width$}")
    }
}

fn hour12(h: i8) -> i8 {
    match h % 12 {
        0 => 12,
        x => x,
    }
}

/// Formats a date with a Luxon format string.
pub fn format(d: &Date, fmt: &str) -> String {
    let dt = d.dt;
    let mut out = String::new();
    for (token, text) in tokens(fmt) {
        if !token {
            out.push_str(&text);
            continue;
        }
        out.push_str(&format_token(dt, &text).unwrap_or(text));
    }
    out
}

fn format_token(dt: DateTime, t: &str) -> Option<String> {
    let date = dt.date();
    let iso = date.iso_week_date();
    let month = dt.month() as usize - 1;
    let weekday = weekday_index(dt.weekday());
    let offset = jiff::tz::TimeZone::system()
        .to_offset(dt.to_zoned(jiff::tz::TimeZone::system()).ok()?.timestamp())
        .seconds();
    let zone = |sep: bool| {
        let sign = if offset < 0 { '-' } else { '+' };
        let (h, m) = (offset.abs() / 3600, offset.abs() % 3600 / 60);
        if sep {
            format!("{sign}{h:02}:{m:02}")
        } else {
            format!("{sign}{h:02}{m:02}")
        }
    };
    let epoch_ms = || {
        dt.to_zoned(jiff::tz::TimeZone::system())
            .map(|z| z.timestamp().as_millisecond())
            .unwrap_or_else(|_| ms_of(dt) as i64)
    };
    let time = |seconds: bool| {
        let mut s = format!("{}:{:02}", hour12(dt.hour()), dt.minute());
        if seconds {
            s.push_str(&format!(":{:02}", dt.second()));
        }
        s.push_str(if dt.hour() < 12 { " AM" } else { " PM" });
        s
    };
    Some(match t {
        "y" => dt.year().to_string(),
        "yy" => pad(dt.year() as i64 % 100, 2),
        "yyyy" => pad(dt.year() as i64, 4),
        "yyyyyy" => pad(dt.year() as i64, 6),
        "k" => iso.year().to_string(),
        "kk" => pad(iso.year() as i64 % 100, 2),
        "kkkk" => pad(iso.year() as i64, 4),
        "W" => iso.week().to_string(),
        "WW" => pad(iso.week() as i64, 2),
        "M" | "L" => dt.month().to_string(),
        "MM" | "LL" => pad(dt.month() as i64, 2),
        "MMM" | "LLL" => MONTHS[month][..3].to_string(),
        "MMMM" | "LLLL" => MONTHS[month].to_string(),
        "MMMMM" | "LLLLL" => MONTHS[month][..1].to_string(),
        "q" => ((month / 3) + 1).to_string(),
        "qq" => pad((month / 3) as i64 + 1, 2),
        "d" => dt.day().to_string(),
        "dd" => pad(dt.day() as i64, 2),
        "o" => date.day_of_year().to_string(),
        "ooo" => pad(date.day_of_year() as i64, 3),
        "E" | "c" => (weekday + 1).to_string(),
        "EEE" | "ccc" => DAYS[weekday][..3].to_string(),
        "EEEE" | "cccc" => DAYS[weekday].to_string(),
        "EEEEE" | "ccccc" => DAYS[weekday][..1].to_string(),
        "H" => dt.hour().to_string(),
        "HH" => pad(dt.hour() as i64, 2),
        "h" => hour12(dt.hour()).to_string(),
        "hh" => pad(hour12(dt.hour()) as i64, 2),
        "m" => dt.minute().to_string(),
        "mm" => pad(dt.minute() as i64, 2),
        "s" => dt.second().to_string(),
        "ss" => pad(dt.second() as i64, 2),
        "S" => (dt.subsec_nanosecond() / 1_000_000).to_string(),
        "SSS" => pad((dt.subsec_nanosecond() / 1_000_000) as i64, 3),
        "u" => pad((dt.subsec_nanosecond() / 1_000_000) as i64, 3),
        "a" => (if dt.hour() < 12 { "AM" } else { "PM" }).to_string(),
        "G" => "AD".into(),
        "GG" => "Anno Domini".into(),
        "x" => epoch_ms().to_string(),
        "X" => (epoch_ms().div_euclid(1000)).to_string(),
        "Z" => {
            let h = offset / 3600;
            if offset % 3600 == 0 {
                format!("{}{}", if offset < 0 { '-' } else { '+' }, h.abs())
            } else {
                zone(true)
            }
        }
        "ZZ" => zone(true),
        "ZZZ" => zone(false),
        "z" | "ZZZZ" | "ZZZZZ" => jiff::tz::TimeZone::system()
            .iana_name()
            .unwrap_or("Local")
            .to_string(),
        "D" => format!("{}/{}/{}", dt.month(), dt.day(), dt.year()),
        "DD" => format!("{} {}, {}", &MONTHS[month][..3], dt.day(), dt.year()),
        "DDD" => format!("{} {}, {}", MONTHS[month], dt.day(), dt.year()),
        "DDDD" => format!(
            "{}, {} {}, {}",
            DAYS[weekday],
            MONTHS[month],
            dt.day(),
            dt.year()
        ),
        "t" => time(false),
        "tt" | "ttt" | "tttt" => time(true),
        "T" => format!("{:02}:{:02}", dt.hour(), dt.minute()),
        "TT" | "TTT" | "TTTT" => format!("{:02}:{:02}:{:02}", dt.hour(), dt.minute(), dt.second()),
        "f" => format!("{}/{}/{}, {}", dt.month(), dt.day(), dt.year(), time(false)),
        "ff" => format!(
            "{} {}, {}, {}",
            &MONTHS[month][..3],
            dt.day(),
            dt.year(),
            time(false)
        ),
        "fff" => format!(
            "{} {}, {} at {}",
            MONTHS[month],
            dt.day(),
            dt.year(),
            time(false)
        ),
        "ffff" => format!(
            "{}, {} {}, {} at {}",
            DAYS[weekday],
            MONTHS[month],
            dt.day(),
            dt.year(),
            time(false)
        ),
        "F" => format!("{}/{}/{}, {}", dt.month(), dt.day(), dt.year(), time(true)),
        "FF" => format!(
            "{} {}, {}, {}",
            &MONTHS[month][..3],
            dt.day(),
            dt.year(),
            time(true)
        ),
        "FFF" => format!(
            "{} {}, {} at {}",
            MONTHS[month],
            dt.day(),
            dt.year(),
            time(true)
        ),
        "FFFF" => format!(
            "{}, {} {}, {} at {}",
            DAYS[weekday],
            MONTHS[month],
            dt.day(),
            dt.year(),
            time(true)
        ),
        _ => return None,
    })
}

/// Parses text with a Luxon format string (numeric tokens, month and
/// weekday names, `a`, `x`, `X`, literals).
pub fn parse(text: &str, fmt: &str) -> Option<Date> {
    let mut rest = text;
    let (mut y, mut mo, mut d) = (1970i32, 1i32, 1i32);
    let (mut h, mut mi, mut s, mut ms) = (0i32, 0i32, 0i32, 0i32);
    let mut pm: Option<bool> = None;
    let mut time = false;
    let mut epoch: Option<i64> = None;
    let number = |rest: &mut &str, max: usize| -> Option<i64> {
        let neg = rest.starts_with('-');
        let body: &str = if neg { &rest[1..] } else { rest };
        let n = body
            .bytes()
            .take(max)
            .take_while(u8::is_ascii_digit)
            .count();
        if n == 0 {
            return None;
        }
        let v: i64 = body[..n].parse().ok()?;
        *rest = &body[n..];
        Some(if neg { -v } else { v })
    };
    let name = |rest: &mut &str, names: &[&str], short: bool| -> Option<usize> {
        let lower = rest.to_lowercase();
        for (i, n) in names.iter().enumerate() {
            let n = if short { &n[..3] } else { n };
            if lower.starts_with(&n.to_lowercase()) {
                *rest = &rest[n.len()..];
                return Some(i);
            }
        }
        None
    };
    for (token, t) in tokens(fmt) {
        if !token {
            rest = rest.strip_prefix(t.as_str())?;
            continue;
        }
        match t.as_str() {
            "yyyy" | "y" | "yyyyy" | "yyyyyy" => y = number(&mut rest, 6)? as i32,
            "yy" => y = 2000 + number(&mut rest, 2)? as i32,
            "M" | "L" => mo = number(&mut rest, 2)? as i32,
            "MM" | "LL" => mo = number(&mut rest, 2)? as i32,
            "MMM" | "LLL" => mo = name(&mut rest, &MONTHS, true)? as i32 + 1,
            "MMMM" | "LLLL" => mo = name(&mut rest, &MONTHS, false)? as i32 + 1,
            "d" | "dd" => d = number(&mut rest, 2)? as i32,
            "EEE" | "ccc" => {
                name(&mut rest, &DAYS, true)?;
            }
            "EEEE" | "cccc" => {
                name(&mut rest, &DAYS, false)?;
            }
            "H" | "HH" | "h" | "hh" => {
                h = number(&mut rest, 2)? as i32;
                time = true;
            }
            "m" | "mm" => mi = number(&mut rest, 2)? as i32,
            "s" | "ss" => s = number(&mut rest, 2)? as i32,
            "S" | "SSS" | "u" => ms = number(&mut rest, 3)? as i32,
            "a" => {
                let lower = rest.to_lowercase();
                if lower.starts_with("am") {
                    pm = Some(false);
                } else if lower.starts_with("pm") {
                    pm = Some(true);
                } else {
                    return None;
                }
                rest = &rest[2..];
            }
            "x" => epoch = Some(number(&mut rest, 16)?),
            "X" => epoch = Some(number(&mut rest, 13)? * 1000),
            _ => return None,
        }
    }
    if !rest.is_empty() {
        return None;
    }
    if let Some(e) = epoch {
        let ts = jiff::Timestamp::from_millisecond(e).ok()?;
        return Some(Date {
            dt: ts.to_zoned(jiff::tz::TimeZone::system()).datetime(),
            time: true,
        });
    }
    match pm {
        Some(true) if h < 12 => h += 12,
        Some(false) if h == 12 => h = 0,
        _ => {}
    }
    let date = jiff::civil::Date::new(y as i16, mo as i8, d as i8).ok()?;
    let t = jiff::civil::Time::new(h as i8, mi as i8, s as i8, ms * 1_000_000).ok()?;
    Some(Date {
        dt: date.to_datetime(t),
        time: time || mi != 0 || s != 0,
    })
}

/// `durationformat`: tokens `y M w d h m s S` (repeated to pad) and
/// `'quoted'` text. The largest unit in the format takes everything
/// above it (a year is 365 days, a month 30, as in Luxon's casual
/// conversion); smaller units take the rest.
pub fn format_duration(d: &Duration, fmt: &str) -> String {
    let toks = tokens(fmt);
    let has = |c: char| toks.iter().any(|(t, s)| *t && s.starts_with(c));
    let neg = d.months < 0 || (d.months == 0 && d.ms < 0.0);
    let mut months = d.months.abs();
    let mut ms = d.ms.abs();
    const DAY: f64 = 86_400_000.0;
    let mut values = std::collections::HashMap::new();
    if has('y') {
        let y = months / 12 + (ms / (365.0 * DAY)).floor() as i64;
        months %= 12;
        ms %= 365.0 * DAY;
        values.insert('y', y);
    }
    if has('M') {
        let m = months + (ms / (30.0 * DAY)).floor() as i64;
        ms %= 30.0 * DAY;
        values.insert('M', m);
    } else {
        ms += months as f64 * 30.0 * DAY;
    }
    for (c, unit) in [
        ('w', 7.0 * DAY),
        ('d', DAY),
        ('h', 3_600_000.0),
        ('m', 60_000.0),
        ('s', 1000.0),
        ('S', 1.0),
    ] {
        if has(c) {
            values.insert(c, (ms / unit).floor() as i64);
            ms %= unit;
        }
    }
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    for (token, t) in toks {
        let c = t.chars().next().unwrap_or(' ');
        match values.get(&c) {
            Some(v) if token => out.push_str(&pad(*v, t.len())),
            _ => out.push_str(&t),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::{parse_date, parse_duration};

    #[test]
    fn formats_and_parses() {
        let d = parse_date("2022-01-05T12:18:04").unwrap();
        assert_eq!(format(&d, "yyyy-MM-dd"), "2022-01-05");
        assert_eq!(format(&d, "HH:mm:ss"), "12:18:04");
        assert_eq!(format(&d, DATE_FORMAT), "January 05, 2022");
        assert_eq!(format(&d, DATE_TIME_FORMAT), "12:18 PM - January 05, 2022");
        assert_eq!(format(&d, "'Week' W, EEEE"), "Week 1, Wednesday");
        let p = parse("12/31/2022", "MM/dd/yyyy").unwrap();
        assert_eq!(format(&p, "yyyy-MM-dd"), "2022-12-31");
        let p = parse("210313", "yyMMdd").unwrap();
        assert_eq!(format(&p, "yyyy-MM-dd"), "2021-03-13");
        assert!(parse("2021", "MM/dd").is_none());
    }

    #[test]
    fn duration_formats() {
        let f = |d: &str, fmt: &str| format_duration(&parse_duration(d).unwrap(), fmt);
        assert_eq!(
            f("3 days 7 hours 43 seconds", "ddd'd' hh'h' ss's'"),
            "003d 07h 43s"
        );
        assert_eq!(
            f("365 days 5 hours 49 minutes", "yyyy ddd hh mm ss"),
            "0001 000 05 49 00"
        );
        assert_eq!(f("2000 years", "M 'months'"), "24000 months");
        assert_eq!(f("14d", "s 'seconds'"), "1209600 seconds");
    }
}
