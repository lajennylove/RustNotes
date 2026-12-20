//! Obsidian's search-query language, evaluated over note texts.
//!
//! Syntax follows the public Obsidian Help page "Search":
//! - words are ANDed; `OR` (upper case) binds loosest; `-x` excludes;
//!   `( … )` groups; `"exact phrase"` with `\"` escapes; `/regex/`;
//! - operators `file:` `path:` `content:` `tag:` `line:` `block:` `section:`
//!   `task:` `task-todo:` `task-done:` `match-case:` `ignore-case:`, each taking
//!   a word, phrase, regex or `( … )` sub-query;
//! - properties `[name]`, `[name:value]`, `[name:null]`, `[name:<5]`, with
//!   sub-queries in the value (`[status:Draft OR Published]`).
//!
//! Plain terms match a note's path or content; attachments are only found by
//! `file:` and `path:`. Matching is substring-based and case-insensitive
//! unless the query is case-sensitive or uses `match-case:`. Regexes use the
//! Rust `regex` syntax, which covers the JavaScript features notes commonly
//! use (classes, quantifiers, anchors, groups) but has no look-around or
//! backreferences: such a pattern is reported as a [`ParseError`].
//!
//! Like Obsidian, search reads note texts linearly; with texts in memory
//! (the `live` cache) a 50k-note vault is scanned in parallel in milliseconds.

use rayon::prelude::*;
use regex::{Regex, RegexBuilder};
use std::cell::OnceCell;
use std::ops::Range;
use std::time::SystemTime;

/// Highlight ranges kept per note.
const MAX_HIGHLIGHTS: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

// ---------------------------------------------------------------------------
// Syntax tree

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    File,
    Path,
    Content,
    Tag,
    Line,
    Block,
    Section,
    Task,
    TaskTodo,
    TaskDone,
    MatchCase,
    IgnoreCase,
}

const OPS: &[(&str, Op)] = &[
    ("file", Op::File),
    ("path", Op::Path),
    ("content", Op::Content),
    ("tag", Op::Tag),
    ("line", Op::Line),
    ("block", Op::Block),
    ("section", Op::Section),
    ("task-todo", Op::TaskTodo),
    ("task-done", Op::TaskDone),
    ("task", Op::Task),
    ("match-case", Op::MatchCase),
    ("ignore-case", Op::IgnoreCase),
];

#[derive(Debug, Clone, PartialEq)]
enum Ast {
    And(Vec<Ast>),
    Or(Vec<Ast>),
    Not(Box<Ast>),
    Text(String),
    Regex(String),
    Op(Op, Box<Ast>),
    Prop {
        name: String,
        value: Option<Box<Ast>>,
    },
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.pos += 1;
        }
    }

    fn at_keyword_or(&self) -> bool {
        self.chars[self.pos..].starts_with(&['O', 'R'])
            && self
                .chars
                .get(self.pos + 2)
                .is_none_or(|c| c.is_whitespace())
    }

    fn at_close(&self, close: Option<char>) -> bool {
        match self.peek() {
            None => true,
            Some(c) => Some(c) == close || c == ')',
        }
    }

    fn or(&mut self, close: Option<char>) -> Ast {
        let mut terms = vec![self.and(close)];
        loop {
            self.skip_ws();
            if self.at_close(close) || !self.at_keyword_or() {
                break;
            }
            self.pos += 2;
            terms.push(self.and(close));
        }
        if terms.len() == 1 {
            terms.pop().unwrap()
        } else {
            Ast::Or(terms)
        }
    }

    fn and(&mut self, close: Option<char>) -> Ast {
        let mut terms = Vec::new();
        loop {
            self.skip_ws();
            if self.at_close(close) || self.at_keyword_or() {
                break;
            }
            let before = self.pos;
            terms.push(self.unary(close));
            if self.pos == before {
                self.pos += 1; // never loop on an unexpected character
            }
        }
        if terms.len() == 1 {
            terms.pop().unwrap()
        } else {
            Ast::And(terms)
        }
    }

    fn unary(&mut self, close: Option<char>) -> Ast {
        let next_is_term = self
            .chars
            .get(self.pos + 1)
            .is_some_and(|c| !c.is_whitespace());
        if self.peek() == Some('-') && next_is_term {
            self.pos += 1;
            return Ast::Not(Box::new(self.unary(close)));
        }
        self.primary(close)
    }

    fn primary(&mut self, close: Option<char>) -> Ast {
        match self.peek() {
            Some('(') => {
                self.pos += 1;
                let inner = self.or(Some(')'));
                if self.peek() == Some(')') {
                    self.pos += 1;
                }
                inner
            }
            Some('"') => Ast::Text(self.phrase()),
            Some('[') => self.property(),
            Some('/') => match self.regex() {
                Some(r) => Ast::Regex(r),
                None => Ast::Text(self.word(close)),
            },
            _ => {
                if let Some(op) = self.operator() {
                    let operand = match self.peek() {
                        None => Ast::Text(String::new()),
                        Some(c) if c.is_whitespace() => Ast::Text(String::new()),
                        _ => self.primary(close),
                    };
                    return Ast::Op(op, Box::new(operand));
                }
                Ast::Text(self.word(close))
            }
        }
    }

    /// `name:` at the cursor, for a known operator name (any case).
    fn operator(&mut self) -> Option<Op> {
        for (name, op) in OPS {
            let n = name.chars().count();
            let candidate: String = self.chars.iter().skip(self.pos).take(n).collect();
            if candidate.eq_ignore_ascii_case(name) && self.chars.get(self.pos + n) == Some(&':') {
                self.pos += n + 1;
                return Some(*op);
            }
        }
        None
    }

    fn word(&mut self, close: Option<char>) -> String {
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c.is_whitespace() || c == '(' || c == ')' || Some(c) == close {
                break;
            }
            out.push(c);
            self.pos += 1;
        }
        out
    }

    fn phrase(&mut self) -> String {
        self.pos += 1; // opening quote
        let mut out = String::new();
        while let Some(c) = self.peek() {
            self.pos += 1;
            match c {
                '\\' if self.peek() == Some('"') => {
                    out.push('"');
                    self.pos += 1;
                }
                '"' => break,
                _ => out.push(c),
            }
        }
        out
    }

    /// `/pattern/` (a `\/` inside stays escaped); `None` if there is no
    /// closing slash or the pattern is empty.
    fn regex(&mut self) -> Option<String> {
        let mut i = self.pos + 1;
        while i < self.chars.len() {
            match self.chars[i] {
                '\\' => i += 2,
                '/' => {
                    let body: String = self.chars[self.pos + 1..i].iter().collect();
                    if body.is_empty() {
                        return None;
                    }
                    self.pos = i + 1;
                    return Some(body);
                }
                _ => i += 1,
            }
        }
        None
    }

    fn property(&mut self) -> Ast {
        self.pos += 1; // [
        let mut name = String::new();
        while let Some(c) = self.peek() {
            if c == ':' || c == ']' {
                break;
            }
            name.push(c);
            self.pos += 1;
        }
        let name = name.trim().trim_matches('"').to_string();
        let value = if self.peek() == Some(':') {
            self.pos += 1;
            Some(Box::new(self.or(Some(']'))))
        } else {
            None
        };
        while self.peek().is_some_and(|c| c != ']') {
            self.pos += 1;
        }
        if self.peek() == Some(']') {
            self.pos += 1;
        }
        Ast::Prop { name, value }
    }
}

// ---------------------------------------------------------------------------
// Compiled query

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    /// Plain term: path or content (or the current line/block/…).
    Any,
    File,
    Path,
    Content,
    /// A property value (inside `[name:…]`).
    PropValue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Line,
    Block,
    Section,
    Task,
    TaskTodo,
    TaskDone,
}

#[derive(Debug, Clone)]
enum TagMatch {
    /// Lowercase tag without `#`: matches it and its children (`a` ⊃ `a/b`).
    Name(String),
    Pattern(Regex),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Cmp {
    Less,
    Greater,
}

#[derive(Debug, Clone)]
enum PropValue {
    Null,
    Compare(Cmp, f64),
    Query(Box<Node>),
}

#[derive(Debug, Clone)]
enum Node {
    True,
    And(Vec<Node>),
    Or(Vec<Node>),
    Not(Box<Node>),
    /// `bool`: the pattern is an escaped literal without a line break, so a
    /// match never spans two lines.
    Term(Field, Regex, bool),
    Tag(TagMatch),
    Unit(Unit, Box<Node>),
    Prop {
        name: String,
        value: Option<PropValue>,
    },
}

fn build_regex(pattern: &str, case_sensitive: bool) -> Result<Regex, ParseError> {
    RegexBuilder::new(pattern)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|e| ParseError(format!("invalid regular expression /{pattern}/: {e}")))
}

fn compile(ast: &Ast, field: Field, tag: bool, case: bool) -> Result<Node, ParseError> {
    Ok(match ast {
        Ast::And(v) if v.is_empty() => Node::True,
        Ast::And(v) => Node::And(
            v.iter()
                .map(|a| compile(a, field, tag, case))
                .collect::<Result<_, _>>()?,
        ),
        Ast::Or(v) => Node::Or(
            v.iter()
                .map(|a| compile(a, field, tag, case))
                .collect::<Result<_, _>>()?,
        ),
        Ast::Not(a) => Node::Not(Box::new(compile(a, field, tag, case)?)),
        Ast::Text(t) if t.is_empty() => Node::True,
        Ast::Text(t) if tag => Node::Tag(TagMatch::Name(t.trim_start_matches('#').to_lowercase())),
        Ast::Text(t) => Node::Term(
            field,
            build_regex(&regex::escape(t), case)?,
            !t.contains('\n'),
        ),
        Ast::Regex(r) if tag => Node::Tag(TagMatch::Pattern(build_regex(r, case)?)),
        Ast::Regex(r) => Node::Term(field, build_regex(r, case)?, false),
        Ast::Op(op, inner) => {
            let unit = |u: Unit| -> Result<Node, ParseError> {
                Ok(Node::Unit(
                    u,
                    Box::new(compile(inner, Field::Any, false, case)?),
                ))
            };
            match op {
                Op::File => compile(inner, Field::File, false, case)?,
                Op::Path => compile(inner, Field::Path, false, case)?,
                Op::Content => compile(inner, Field::Content, false, case)?,
                Op::Tag => compile(inner, field, true, case)?,
                Op::MatchCase => compile(inner, field, tag, true)?,
                Op::IgnoreCase => compile(inner, field, tag, false)?,
                Op::Line => unit(Unit::Line)?,
                Op::Block => unit(Unit::Block)?,
                Op::Section => unit(Unit::Section)?,
                Op::Task => unit(Unit::Task)?,
                Op::TaskTodo => unit(Unit::TaskTodo)?,
                Op::TaskDone => unit(Unit::TaskDone)?,
            }
        }
        Ast::Prop { name, value } => {
            let value = match value.as_deref() {
                None => None,
                Some(Ast::Text(t)) if t.eq_ignore_ascii_case("null") => Some(PropValue::Null),
                Some(Ast::Text(t)) if compare(t).is_some() => {
                    let (c, n) = compare(t).unwrap();
                    Some(PropValue::Compare(c, n))
                }
                Some(a) => Some(PropValue::Query(Box::new(compile(
                    a,
                    Field::PropValue,
                    false,
                    case,
                )?))),
            };
            Node::Prop {
                name: name.to_lowercase(),
                value,
            }
        }
    })
}

fn compare(t: &str) -> Option<(Cmp, f64)> {
    let (c, rest) = if let Some(r) = t.strip_prefix('<') {
        (Cmp::Less, r)
    } else {
        (Cmp::Greater, t.strip_prefix('>')?)
    };
    rest.trim().parse().ok().map(|n| (c, n))
}

/// A note or other file to search. `text` is `None` for attachments.
#[derive(Debug, Clone, Copy)]
pub struct Note<'a> {
    pub path: &'a str,
    pub text: Option<&'a str>,
    /// Parsed document if already known (otherwise parsed on demand for
    /// `tag:`, `section:` and properties).
    pub doc: Option<&'a ofm::Document>,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
}

impl<'a> Note<'a> {
    pub fn new(path: &'a str, text: Option<&'a str>) -> Self {
        Note {
            path,
            text,
            doc: None,
            modified: None,
            created: None,
        }
    }
}

/// A file that matched. Highlights are computed on demand
/// ([`Query::highlights`]) for the results actually shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    /// Position in the `notes` slice given to [`Query::search`].
    pub index: usize,
    pub path: String,
}

/// Result order, as in Obsidian's sort menu.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    NameAsc,
    NameDesc,
    ModifiedNewest,
    ModifiedOldest,
    CreatedNewest,
    CreatedOldest,
}

#[derive(Debug, Clone)]
pub struct Query {
    root: Node,
    /// Positive content terms, for highlighting.
    highlight: Vec<Regex>,
    empty: bool,
}

impl Query {
    /// Parses `query`; `match_case` is the search bar's "Match case" toggle.
    pub fn parse(query: &str, match_case: bool) -> Result<Self, ParseError> {
        let mut parser = Parser {
            chars: query.chars().collect(),
            pos: 0,
        };
        let mut ast = parser.or(None);
        // Stray closing parentheses: keep parsing what follows.
        while parser.pos < parser.chars.len() {
            parser.pos += 1;
            let more = parser.or(None);
            ast = Ast::And(vec![ast, more]);
        }
        let root = compile(&ast, Field::Any, false, match_case)?;
        let mut highlight = Vec::new();
        collect_highlights(&root, false, &mut highlight);
        Ok(Query {
            empty: matches!(root, Node::True),
            root,
            highlight,
        })
    }

    /// True for a query with no terms (which matches nothing).
    pub fn is_empty(&self) -> bool {
        self.empty
    }

    pub fn matches(&self, note: &Note) -> bool {
        !self.empty && Ctx::new(note).eval(&self.root, None, None)
    }

    /// Byte ranges of the query's (non-excluded) text terms in the note.
    pub fn highlights(&self, note: &Note) -> Vec<Range<usize>> {
        let Some(text) = note.text else {
            return Vec::new();
        };
        let mut out: Vec<Range<usize>> = Vec::new();
        for re in &self.highlight {
            out.extend(re.find_iter(text).take(MAX_HIGHLIGHTS).map(|m| m.range()));
        }
        out.sort_by_key(|r| (r.start, std::cmp::Reverse(r.end)));
        let mut merged: Vec<Range<usize>> = Vec::with_capacity(out.len());
        for r in out {
            match merged.last_mut() {
                Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
                _ if r.is_empty() => {}
                _ => merged.push(r),
            }
        }
        merged.truncate(MAX_HIGHLIGHTS);
        merged
    }

    /// Searches `notes` in parallel and returns the matches in `sort` order.
    pub fn search(&self, notes: &[Note], sort: Sort) -> Vec<Hit> {
        if self.empty {
            return Vec::new();
        }
        let mut hits: Vec<usize> = notes
            .par_iter()
            .enumerate()
            .filter(|(_, n)| self.matches(n))
            .map(|(i, _)| i)
            .collect();
        let name_key = |i: usize| {
            let p = notes[i].path;
            (basename(p).to_lowercase(), p)
        };
        match sort {
            Sort::NameAsc => hits.par_sort_by_cached_key(|&i| name_key(i)),
            Sort::NameDesc => hits.par_sort_by_cached_key(|&i| std::cmp::Reverse(name_key(i))),
            Sort::ModifiedNewest => hits.sort_by_key(|&i| std::cmp::Reverse(notes[i].modified)),
            Sort::ModifiedOldest => hits.sort_by_key(|&i| notes[i].modified),
            Sort::CreatedNewest => hits.sort_by_key(|&i| std::cmp::Reverse(notes[i].created)),
            Sort::CreatedOldest => hits.sort_by_key(|&i| notes[i].created),
        }
        hits.into_iter()
            .map(|index| Hit {
                index,
                path: notes[index].path.to_string(),
            })
            .collect()
    }
}

fn collect_highlights(node: &Node, negated: bool, out: &mut Vec<Regex>) {
    match node {
        Node::And(v) | Node::Or(v) => v.iter().for_each(|n| collect_highlights(n, negated, out)),
        Node::Not(n) => collect_highlights(n, !negated, out),
        Node::Unit(_, n) => collect_highlights(n, negated, out),
        Node::Term(Field::Any | Field::Content, re, _) if !negated => out.push(re.clone()),
        _ => {}
    }
}

/// A plain word every match of `node` must contain (so it can be searched
/// for first).
fn required_literal(node: &Node) -> Option<&Regex> {
    match node {
        Node::Term(Field::Any | Field::Content, re, true) => Some(re),
        Node::And(v) => v.iter().find_map(required_literal),
        _ => None,
    }
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

// ---------------------------------------------------------------------------
// Evaluation

struct Ctx<'n, 'a> {
    note: &'n Note<'a>,
    parsed: OnceCell<ofm::Document>,
    props: OnceCell<Vec<ofm::Property>>,
    tags: OnceCell<Vec<String>>,
    units: [OnceCell<Vec<Range<usize>>>; 6],
}

impl<'n, 'a> Ctx<'n, 'a> {
    fn new(note: &'n Note<'a>) -> Self {
        Ctx {
            note,
            parsed: OnceCell::new(),
            props: OnceCell::new(),
            tags: OnceCell::new(),
            units: Default::default(),
        }
    }

    fn text(&self) -> &'a str {
        self.note.text.unwrap_or("")
    }

    fn doc(&self) -> &ofm::Document {
        match self.note.doc {
            Some(d) => d,
            None => self.parsed.get_or_init(|| ofm::parse(self.text())),
        }
    }

    fn eval(&self, node: &Node, unit: Option<&str>, prop: Option<&str>) -> bool {
        match node {
            Node::True => true,
            Node::And(v) => v.iter().all(|n| self.eval(n, unit, prop)),
            Node::Or(v) => v.iter().any(|n| self.eval(n, unit, prop)),
            Node::Not(n) => !self.eval(n, unit, prop),
            Node::Term(field, re, _) => match field {
                Field::File => re.is_match(basename(self.note.path)),
                Field::Path => re.is_match(self.note.path),
                Field::PropValue => prop.is_some_and(|v| re.is_match(v)),
                Field::Content => match unit {
                    Some(u) => re.is_match(u),
                    None => self.note.text.is_some_and(|t| re.is_match(t)),
                },
                Field::Any => match (unit, self.note.text) {
                    (Some(u), _) => re.is_match(u),
                    (None, Some(t)) => re.is_match(self.note.path) || re.is_match(t),
                    // Attachments are only found by `file:` and `path:`.
                    (None, None) => false,
                },
            },
            Node::Tag(m) => {
                if self.note.text.is_none() {
                    return false;
                }
                let tags = self.tags.get_or_init(|| {
                    self.doc()
                        .all_tags()
                        .into_iter()
                        .map(str::to_lowercase)
                        .collect()
                });
                match m {
                    TagMatch::Name(q) => tags.iter().any(|t| {
                        t == q
                            || (t.len() > q.len()
                                && t.starts_with(q.as_str())
                                && t.as_bytes()[q.len()] == b'/')
                    }),
                    TagMatch::Pattern(re) => tags.iter().any(|t| re.is_match(&format!("#{t}"))),
                }
            }
            Node::Unit(Unit::Line, inner) if required_literal(inner).is_some() => {
                // Lines need no list: take the line around each match.
                let text = self.text();
                let re = required_literal(inner).unwrap();
                let mut last_end = None;
                re.find_iter(text).any(|m| {
                    let start = text[..m.start()].rfind('\n').map_or(0, |i| i + 1);
                    if last_end.is_some_and(|e| start <= e) {
                        return false; // same line as the previous match
                    }
                    let end = text[m.start()..]
                        .find('\n')
                        .map_or(text.len(), |i| m.start() + i);
                    last_end = Some(end);
                    let line = text[start..end]
                        .strip_suffix('\r')
                        .unwrap_or(&text[start..end]);
                    self.eval(inner, Some(line), prop)
                })
            }
            Node::Unit(kind, inner) => {
                let text = self.text();
                let units = self.units(*kind);
                let test = |r: &Range<usize>| self.eval(inner, Some(&text[r.clone()]), prop);
                match required_literal(inner) {
                    // Only units holding a match of a required word can match:
                    // find those with one pass over the text.
                    Some(re) => {
                        let mut last = usize::MAX;
                        re.find_iter(text).any(|m| {
                            let i = units.partition_point(|u| u.start <= m.start());
                            if i == 0 || i - 1 == last {
                                return false;
                            }
                            last = i - 1;
                            let u = &units[i - 1];
                            m.start() < u.end.max(u.start + 1) && test(u)
                        })
                    }
                    None => units.iter().any(test),
                }
            }
            Node::Prop { name, value } => {
                if self.note.text.is_none() {
                    return false;
                }
                let props = self.props.get_or_init(|| {
                    self.doc()
                        .frontmatter
                        .as_ref()
                        .map(|f| ofm::properties(&f.raw))
                        .unwrap_or_default()
                });
                props
                    .iter()
                    .filter(|p| p.key.to_lowercase() == *name)
                    .any(|p| match value {
                        None => true,
                        Some(PropValue::Null) => p.null,
                        Some(PropValue::Compare(c, n)) => p.values.iter().any(|v| {
                            v.trim().parse::<f64>().is_ok_and(|x| match c {
                                Cmp::Less => x < *n,
                                Cmp::Greater => x > *n,
                            })
                        }),
                        Some(PropValue::Query(q)) => {
                            p.values.iter().any(|v| self.eval(q, unit, Some(v)))
                        }
                    })
            }
        }
    }

    fn units(&self, kind: Unit) -> &[Range<usize>] {
        let slot = match kind {
            Unit::Line => 0,
            Unit::Block => 1,
            Unit::Section => 2,
            Unit::Task => 3,
            Unit::TaskTodo => 4,
            Unit::TaskDone => 5,
        };
        self.units[slot].get_or_init(|| {
            let text = self.text();
            match kind {
                Unit::Line => lines(text).collect(),
                Unit::Block => blocks(text),
                Unit::Section => sections(text, self.doc()),
                Unit::Task => tasks(text, |_| true),
                Unit::TaskTodo => tasks(text, |done| !done),
                Unit::TaskDone => tasks(text, |done| done),
            }
        })
    }
}

/// Line ranges, without the line ending.
fn lines(text: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut start = 0;
    text.split_inclusive('\n').map(move |l| {
        let r = start..start + l.trim_end_matches(['\n', '\r']).len();
        start += l.len();
        r
    })
}

fn is_list_item(line: &str) -> bool {
    let t = line.trim_start();
    if let Some(rest) = t.strip_prefix(['-', '*', '+']) {
        return rest.starts_with(' ') || rest.is_empty();
    }
    let digits = t.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && t[digits..].starts_with(['.', ')']) && t[digits + 1..].starts_with(' ')
}

fn fence(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if t.starts_with("```") {
        Some("```")
    } else if t.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

fn is_heading(line: &str) -> bool {
    let t = line.trim_start();
    let level = t.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&level) && (t.len() == level || t[level..].starts_with([' ', '\t']))
}

/// Blocks: paragraphs separated by blank lines; every heading is a block and
/// every list item starts one; a fenced code block is one block.
fn blocks(text: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut current: Option<Range<usize>> = None;
    let mut in_fence: Option<&str> = None;
    for r in lines(text) {
        let line = &text[r.clone()];
        if let Some(f) = in_fence {
            if let Some(c) = current.as_mut() {
                c.end = r.end;
            }
            if line.trim_start().starts_with(f) {
                in_fence = None;
                out.extend(current.take());
            }
            continue;
        }
        if line.trim().is_empty() {
            out.extend(current.take());
        } else if is_heading(line) {
            out.extend(current.take());
            out.push(r);
        } else if let Some(f) = fence(line) {
            out.extend(current.take());
            current = Some(r);
            in_fence = Some(f);
        } else if is_list_item(line) {
            out.extend(current.take());
            current = Some(r);
        } else {
            match current.as_mut() {
                Some(c) => c.end = r.end,
                None => current = Some(r),
            }
        }
    }
    out.extend(current);
    out
}

/// Sections: text between headings (each heading starts one); the text before
/// the first heading is a section too.
fn sections(text: &str, doc: &ofm::Document) -> Vec<Range<usize>> {
    let mut starts: Vec<usize> = vec![0];
    starts.extend(
        doc.headings
            .iter()
            .map(|h| h.range.start)
            .filter(|&s| s > 0),
    );
    starts.push(text.len());
    starts
        .windows(2)
        .map(|w| w[0]..w[1])
        .filter(|r| !r.is_empty())
        .collect()
}

/// Task lines (`- [ ] …`, `1. [x] …`), filtered by completion.
fn tasks(text: &str, keep: impl Fn(bool) -> bool) -> Vec<Range<usize>> {
    lines(text)
        .filter(|r| {
            let line = &text[r.clone()];
            if !is_list_item(line) {
                return false;
            }
            let t = line.trim_start();
            let rest = t.trim_start_matches(|c: char| c.is_ascii_digit() || "-*+.)".contains(c));
            let rest = rest.trim_start();
            let mut chars = rest.chars();
            match (chars.next(), chars.next(), chars.next()) {
                (Some('['), Some(mark), Some(']')) => keep(mark != ' '),
                _ => false,
            }
        })
        .collect()
}
