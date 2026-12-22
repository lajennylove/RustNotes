//! CSV and TSV files (RFC 4180): parsed with the byte span of every cell,
//! so an edit rewrites only the bytes it changes. Quoting, line endings,
//! a byte-order mark and every untouched cell stay exactly as found.
//!
//! The delimiter is a tab for `.tsv`; otherwise whichever of `,` `;` and tab
//! is most common in the first record outside quotes (`,` when none).

use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    /// The value, unquoted.
    pub value: String,
    /// Its bytes in the file, quotes included.
    pub span: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub cells: Vec<Cell>,
    /// From the first cell to the end of the last (no line ending).
    pub span: Range<usize>,
    /// Where the next row starts (after this row's line ending, if any).
    pub next: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub delimiter: char,
    pub rows: Vec<Row>,
    /// The file's line ending (the first one found; `\n` when none).
    pub line_ending: &'static str,
    /// Whether the last row ends with a line ending.
    pub ends_with_newline: bool,
    /// Bytes before the first row (a UTF-8 byte-order mark).
    pub start: usize,
}

pub fn is_csv(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".csv") || lower.ends_with(".tsv")
}

/// The delimiter for a file: tab for `.tsv`, else guessed from `text`.
pub fn delimiter_for(path: &str, text: &str) -> char {
    if path.to_ascii_lowercase().ends_with(".tsv") {
        return '\t';
    }
    let mut counts = [0usize; 3];
    let mut quoted = false;
    for c in text.trim_start_matches('\u{feff}').chars() {
        match c {
            '"' => quoted = !quoted,
            '\n' | '\r' if !quoted => break,
            ',' if !quoted => counts[0] += 1,
            ';' if !quoted => counts[1] += 1,
            '\t' if !quoted => counts[2] += 1,
            _ => {}
        }
    }
    let best = (0..3)
        .max_by_key(|&i| (counts[i], std::cmp::Reverse(i)))
        .unwrap_or(0);
    if counts[best] == 0 {
        ','
    } else {
        [',', ';', '\t'][best]
    }
}

impl Table {
    pub fn parse(text: &str, delimiter: char) -> Table {
        let start = if text.starts_with('\u{feff}') { 3 } else { 0 };
        let bytes = text.as_bytes();
        let delim = delimiter as u8;
        let mut rows = Vec::new();
        let mut line_ending = None;
        let mut i = start;
        let mut ends_with_newline = false;
        while i < bytes.len() {
            let row_start = i;
            let mut cells = Vec::new();
            loop {
                let (cell, end) = parse_cell(text, i, delim);
                cells.push(cell);
                i = end;
                if i < bytes.len() && bytes[i] == delim {
                    i += 1;
                    continue;
                }
                break;
            }
            let row_end = i;
            ends_with_newline = false;
            if i < bytes.len() {
                let eol = if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                    "\r\n"
                } else if bytes[i] == b'\r' {
                    "\r"
                } else {
                    "\n"
                };
                line_ending.get_or_insert(eol);
                i += eol.len();
                ends_with_newline = true;
            }
            rows.push(Row {
                cells,
                span: row_start..row_end,
                next: i,
            });
        }
        Table {
            delimiter,
            rows,
            line_ending: line_ending.unwrap_or("\n"),
            ends_with_newline,
            start,
        }
    }

    /// The number of columns: the longest row's.
    pub fn columns(&self) -> usize {
        self.rows.iter().map(|r| r.cells.len()).max().unwrap_or(0)
    }

    pub fn value(&self, row: usize, column: usize) -> &str {
        self.rows
            .get(row)
            .and_then(|r| r.cells.get(column))
            .map_or("", |c| c.value.as_str())
    }

    /// `text` with one cell set to `value`. Missing cells and rows are added.
    /// None when nothing changes.
    pub fn set(&self, text: &str, row: usize, column: usize, value: &str) -> Option<String> {
        if self.value(row, column) == value
            && self.rows.get(row).is_some_and(|r| column < r.cells.len())
        {
            return None;
        }
        let quoted = quote(value, self.delimiter);
        let d = self.delimiter;
        let mut out = text.to_string();
        match self.rows.get(row) {
            Some(r) => match r.cells.get(column) {
                Some(c) => out.replace_range(c.span.clone(), &quoted),
                None => {
                    let pad: String = std::iter::repeat_n(d, column + 1 - r.cells.len()).collect();
                    out.insert_str(r.span.end, &format!("{pad}{quoted}"));
                }
            },
            None => {
                let mut add = String::new();
                if !self.ends_with_newline && !self.rows.is_empty() {
                    add.push_str(self.line_ending);
                }
                for _ in self.rows.len()..row {
                    add.push_str(self.line_ending);
                }
                add.extend(std::iter::repeat_n(d, column));
                add.push_str(&quoted);
                if self.ends_with_newline {
                    add.push_str(self.line_ending);
                }
                out.push_str(&add);
            }
        }
        Some(out)
    }

    /// `text` with an empty row inserted before `at` (at the end when past
    /// the last row).
    pub fn insert_row(&self, text: &str, at: usize) -> String {
        let empty: String =
            std::iter::repeat_n(self.delimiter, self.columns().saturating_sub(1)).collect();
        let mut out = text.to_string();
        match self.rows.get(at) {
            Some(r) => out.insert_str(r.span.start, &format!("{empty}{}", self.line_ending)),
            None if self.rows.is_empty() => out.push_str(&format!("{empty}{}", self.line_ending)),
            None if self.ends_with_newline => out.push_str(&format!("{empty}{}", self.line_ending)),
            None => out.push_str(&format!("{}{empty}", self.line_ending)),
        }
        out
    }

    /// `text` without row `at`.
    pub fn remove_row(&self, text: &str, at: usize) -> Option<String> {
        let r = self.rows.get(at)?;
        let mut out = text.to_string();
        if r.next == r.span.end && at > 0 {
            // The last row, with no line ending: take the one before it.
            let prev = &self.rows[at - 1];
            out.replace_range(prev.span.end..r.span.end, "");
        } else {
            out.replace_range(r.span.start..r.next, "");
        }
        Some(out)
    }

    /// `text` with an empty column inserted before `at` in every row (rows
    /// shorter than `at` are left alone).
    pub fn insert_column(&self, text: &str, at: usize) -> String {
        let d = self.delimiter.to_string();
        let mut out = text.to_string();
        // From the end, so earlier offsets stay valid.
        for r in self.rows.iter().rev() {
            match r.cells.get(at) {
                Some(c) => out.insert_str(c.span.start, &d),
                None if r.cells.len() == at => out.insert_str(r.span.end, &d),
                None => {}
            }
        }
        out
    }

    /// `text` without column `at`.
    pub fn remove_column(&self, text: &str, at: usize) -> String {
        let mut out = text.to_string();
        for r in self.rows.iter().rev() {
            let Some(c) = r.cells.get(at) else { continue };
            let range = if at + 1 < r.cells.len() {
                c.span.start..r.cells[at + 1].span.start
            } else if at > 0 {
                r.cells[at - 1].span.end..c.span.end
            } else {
                c.span.clone()
            };
            out.replace_range(range, "");
        }
        out
    }
}

/// Rows shown when a table is embedded in a note.
pub const EMBED_ROWS: usize = 100;

/// The first `max` rows of a file as shown in a note: every row padded to
/// the same number of columns, line breaks shown as ` ⏎ `; and the total
/// number of rows.
pub fn preview(path: &str, text: &str, max: usize) -> (Vec<Vec<String>>, usize) {
    let table = Table::parse(text, delimiter_for(path, text));
    let columns = table.columns();
    let rows = table
        .rows
        .iter()
        .take(max)
        .map(|r| {
            (0..columns)
                .map(|c| {
                    let v = r.cells.get(c).map_or("", |c| c.value.as_str());
                    v.replace("\r\n", " ⏎ ").replace(['\n', '\r'], " ⏎ ")
                })
                .collect()
        })
        .collect();
    (rows, table.rows.len())
}

/// A file as a Markdown table (the first row as its header), for embeds in
/// the reading view. `escape` makes a value safe as Markdown text.
pub fn markdown(path: &str, text: &str, escape: impl Fn(&str) -> String) -> String {
    let (rows, total) = preview(path, text, EMBED_ROWS + 1);
    let Some((header, body)) = rows.split_first() else {
        return String::new();
    };
    let line = |r: &[String]| {
        let cells: Vec<String> = r.iter().map(|v| escape(v)).collect();
        format!("| {} |", cells.join(" | "))
    };
    let mut out = line(header);
    out.push('\n');
    out.push_str(&format!("|{}", " --- |".repeat(header.len().max(1))));
    for r in body {
        out.push('\n');
        out.push_str(&line(r));
    }
    if total > rows.len() {
        out.push_str(&format!("\n\n*{} more rows*", total - rows.len()));
    }
    out
}

/// One cell starting at `i`: its value and where it ends.
fn parse_cell(text: &str, i: usize, delim: u8) -> (Cell, usize) {
    let bytes = text.as_bytes();
    if bytes.get(i) == Some(&b'"') {
        let mut value = String::new();
        let mut j = i + 1;
        let mut from = j;
        while j < bytes.len() {
            if bytes[j] == b'"' {
                value.push_str(&text[from..j]);
                if bytes.get(j + 1) == Some(&b'"') {
                    value.push('"');
                    j += 2;
                    from = j;
                    continue;
                }
                j += 1;
                // Text after the closing quote (not RFC 4180): kept as is.
                let rest = j;
                while j < bytes.len() && !matches!(bytes[j], b'\n' | b'\r') && bytes[j] != delim {
                    j += 1;
                }
                value.push_str(&text[rest..j]);
                return (Cell { value, span: i..j }, j);
            }
            j += 1;
        }
        // No closing quote: the rest of the file.
        value.push_str(&text[from..]);
        return (
            Cell {
                value,
                span: i..bytes.len(),
            },
            bytes.len(),
        );
    }
    let mut j = i;
    while j < bytes.len() && !matches!(bytes[j], b'\n' | b'\r') && bytes[j] != delim {
        j += 1;
    }
    (
        Cell {
            value: text[i..j].to_string(),
            span: i..j,
        },
        j,
    )
}

/// `value` as a cell: quoted when it holds the delimiter, a quote or a line
/// break, or starts or ends with a space.
pub fn quote(value: &str, delimiter: char) -> String {
    let needs = value.contains(delimiter)
        || value.contains(['"', '\n', '\r'])
        || value.starts_with(' ')
        || value.ends_with(' ');
    if needs {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(t: &Table) -> Vec<Vec<&str>> {
        t.rows
            .iter()
            .map(|r| r.cells.iter().map(|c| c.value.as_str()).collect())
            .collect()
    }

    #[test]
    fn parses_quotes_and_line_endings() {
        let text = "\u{feff}name,notes\r\n\"Smith, J\",\"said \"\"hi\"\"\nthen left\"\r\nlast,\r\n";
        let t = Table::parse(text, ',');
        assert_eq!(t.line_ending, "\r\n");
        assert!(t.ends_with_newline);
        assert_eq!(
            values(&t),
            vec![
                vec!["name", "notes"],
                vec!["Smith, J", "said \"hi\"\nthen left"],
                vec!["last", ""],
            ]
        );
        assert_eq!(t.columns(), 2);
    }

    #[test]
    fn guesses_the_delimiter() {
        assert_eq!(delimiter_for("a.csv", "a;b;c\n1,5;2;3"), ';');
        assert_eq!(delimiter_for("a.csv", "\"x;y\",b\n"), ',');
        assert_eq!(delimiter_for("a.csv", "a\tb\n"), '\t');
        assert_eq!(delimiter_for("a.tsv", "a,b\n"), '\t');
        assert_eq!(delimiter_for("a.csv", "single\n"), ',');
    }

    #[test]
    fn edits_touch_only_their_bytes() {
        let text = "a,\"b\" ,c\r\n1,2,3\r\n";
        let t = Table::parse(text, ',');
        assert_eq!(
            t.set(text, 1, 1, "x, y").unwrap(),
            "a,\"b\" ,c\r\n1,\"x, y\",3\r\n"
        );
        assert_eq!(t.set(text, 1, 1, "2"), None);
        assert_eq!(
            t.set(text, 1, 4, "e").unwrap(),
            "a,\"b\" ,c\r\n1,2,3,,e\r\n"
        );
        assert_eq!(
            t.set(text, 3, 1, "n").unwrap(),
            "a,\"b\" ,c\r\n1,2,3\r\n\r\n,n\r\n"
        );
        assert_eq!(t.insert_row(text, 1), "a,\"b\" ,c\r\n,,\r\n1,2,3\r\n");
        assert_eq!(t.insert_row(text, 9), "a,\"b\" ,c\r\n1,2,3\r\n,,\r\n");
        assert_eq!(t.remove_row(text, 0).unwrap(), "1,2,3\r\n");
        assert_eq!(t.insert_column(text, 1), "a,,\"b\" ,c\r\n1,,2,3\r\n");
        assert_eq!(t.insert_column(text, 3), "a,\"b\" ,c,\r\n1,2,3,\r\n");
        assert_eq!(t.remove_column(text, 1), "a,c\r\n1,3\r\n");
        assert_eq!(t.remove_column(text, 2), "a,\"b\" \r\n1,2\r\n");
    }

    #[test]
    fn files_without_a_final_newline() {
        let text = "a;b\n1;2";
        let t = Table::parse(text, ';');
        assert!(!t.ends_with_newline);
        assert_eq!(t.set(text, 2, 0, "z").unwrap(), "a;b\n1;2\nz");
        assert_eq!(t.insert_row(text, 5), "a;b\n1;2\n;");
        assert_eq!(t.remove_row(text, 1).unwrap(), "a;b");
        let empty = Table::parse("", ',');
        assert!(empty.rows.is_empty());
        assert_eq!(empty.set("", 0, 1, "v").unwrap(), ",v");
    }

    #[test]
    fn previews_and_markdown() {
        let text = "a,b\n1,\"x\ny\"\n2\n";
        let (rows, total) = preview("t.csv", text, 2);
        assert_eq!(total, 3);
        assert_eq!(rows, vec![vec!["a", "b"], vec!["1", "x ⏎ y"]]);
        let md = markdown("t.csv", text, |v| v.replace('|', "\\|"));
        assert_eq!(md, "| a | b |\n| --- | --- |\n| 1 | x ⏎ y |\n| 2 |  |");
        assert_eq!(markdown("t.csv", "", |v| v.to_string()), "");
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("plain", ','), "plain");
        assert_eq!(quote("a,b", ','), "\"a,b\"");
        assert_eq!(quote("a,b", ';'), "a,b");
        assert_eq!(quote("say \"x\"", ','), "\"say \"\"x\"\"\"");
        assert_eq!(quote(" pad", ','), "\" pad\"");
    }
}
