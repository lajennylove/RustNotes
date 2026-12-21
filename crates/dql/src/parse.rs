//! DQL text to syntax: the lexer, expressions (Help page "Expressions":
//! literals, fields, `a.b`, `a[b]`, calls, lambdas, operators) and queries
//! (page "Structure of a Query": a query type, an optional `FROM`, then data
//! commands in order).
//!
//! Operator precedence (lowest first): `or` / `|`, `and` / `&`,
//! comparisons, `+ -`, `* / %`, unary `-` and `!`, then `.`, `[]` and
//! calls. Keywords are case-insensitive.

use crate::value::{Value, parse_date, parse_duration};

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    /// `[[target|display]]`, `![[…]]` when `embed`.
    Link(String, bool),
    Tag(String),
    Punct(&'static str),
}

#[derive(Debug, Clone)]
struct Token {
    tok: Tok,
    start: usize,
    end: usize,
}

const PUNCT: &[&str] = &[
    "=>", "!=", "<=", ">=", "==", "(", ")", "[", "]", "{", "}", ",", ".", ":", "+", "-", "*", "/",
    "%", "=", "<", ">", "!", "&", "|",
];

fn ident_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || (!c.is_ascii() && !c.is_whitespace())
}

fn ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-' || (!c.is_ascii() && !c.is_whitespace())
}

fn lex(src: &str) -> Result<Vec<Token>, String> {
    let mut out = Vec::new();
    let b = src.as_bytes();
    let mut i = 0;
    while i < src.len() {
        let c = src[i..].chars().next().unwrap_or(' ');
        if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        }
        let start = i;
        let tok = if c.is_ascii_digit() {
            let mut j = i;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            if j + 1 < b.len() && b[j] == b'.' && b[j + 1].is_ascii_digit() {
                j += 1;
                while j < b.len() && b[j].is_ascii_digit() {
                    j += 1;
                }
            }
            let n = src[i..j].parse().map_err(|_| "bad number".to_string())?;
            i = j;
            Tok::Num(n)
        } else if c == '"' {
            let mut s = String::new();
            let mut j = i + 1;
            loop {
                let Some(ch) = src[j..].chars().next() else {
                    return Err("unterminated string".into());
                };
                j += ch.len_utf8();
                match ch {
                    '"' => break,
                    '\\' => {
                        let next = src[j..].chars().next().unwrap_or('\\');
                        match next {
                            '"' | '\\' => {
                                s.push(next);
                                j += 1;
                            }
                            _ => s.push('\\'),
                        }
                    }
                    _ => s.push(ch),
                }
            }
            i = j;
            Tok::Str(s)
        } else if (src[i..].starts_with("[[") || src[i..].starts_with("![["))
            && let Some(link) = link_at(src, i)
        {
            i = link.1;
            link.0
        } else if c == '#' {
            let mut j = i + 1;
            while let Some(ch) = src[j..].chars().next() {
                if ofm::is_tag_char(ch) || ch == '/' {
                    j += ch.len_utf8();
                } else {
                    break;
                }
            }
            if j == i + 1 {
                return Err("expected a tag after #".into());
            }
            let tag = src[i + 1..j].to_string();
            i = j;
            Tok::Tag(tag)
        } else if ident_start(c) {
            let mut j = i;
            while let Some(ch) = src[j..].chars().next() {
                // `-` only inside a name (`working-hours`), not at its end.
                if ident_char(ch)
                    && !(ch == '-'
                        && !src[j + 1..]
                            .chars()
                            .next()
                            .is_some_and(|n| n.is_alphanumeric() || n == '_'))
                {
                    j += ch.len_utf8();
                } else {
                    break;
                }
            }
            let id = src[i..j].to_string();
            i = j;
            Tok::Ident(id)
        } else if let Some(p) = PUNCT.iter().find(|p| src[i..].starts_with(**p)) {
            i += p.len();
            Tok::Punct(p)
        } else {
            return Err(format!("unexpected character '{c}'"));
        };
        out.push(Token { tok, start, end: i });
    }
    Ok(out)
}

/// A `[[link]]` or `![[link]]` starting at `i` (its text cannot hold
/// brackets, which tells it from a nested list).
fn link_at(src: &str, i: usize) -> Option<(Tok, usize)> {
    let embed = src[i..].starts_with('!');
    let open = i + if embed { 3 } else { 2 };
    let close = src[open..].find("]]")? + open;
    let inner = &src[open..close];
    if inner.contains(['[', ']', '\n']) {
        return None;
    }
    Some((Tok::Link(inner.to_string(), embed), close + 2))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Debug, Clone)]
pub enum Expr {
    Lit(Value),
    /// `date(today)` and friends, read when the query runs.
    DateWord(String),
    /// `[[target]]`, resolved against the page showing the query.
    Link {
        target: String,
        embed: bool,
    },
    Var(String),
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    Lambda(Vec<String>, Box<Expr>),
    List(Vec<Expr>),
    Object(Vec<(String, Expr)>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
}

const DATE_WORDS: &[&str] = &[
    "today",
    "now",
    "tomorrow",
    "yesterday",
    "sow",
    "eow",
    "som",
    "eom",
    "soy",
    "eoy",
];

/// `FROM` sources (Help page "Sources").
#[derive(Debug, Clone)]
pub enum Source {
    Tag(String),
    /// A folder, or a file (a folder of that path wins).
    Path(String),
    /// Pages linking to the target (`[[x]]`), or linked from it
    /// (`outgoing([[x]])`). An empty target is the current page.
    Link {
        target: String,
        outgoing: bool,
    },
    And(Box<Source>, Box<Source>),
    Or(Box<Source>, Box<Source>),
    Not(Box<Source>),
}

#[derive(Debug, Clone)]
pub enum Kind {
    Table {
        without_id: bool,
        /// (expression, header)
        columns: Vec<(Expr, String)>,
    },
    List {
        without_id: bool,
        expr: Option<Expr>,
    },
    Task,
    Calendar(Expr),
}

#[derive(Debug, Clone)]
pub enum Command {
    Where(Expr),
    /// (key, descending)
    Sort(Vec<(Expr, bool)>),
    GroupBy(Expr, Option<String>),
    Flatten(Expr, String),
    Limit(usize),
}

#[derive(Debug, Clone)]
pub struct Query {
    pub kind: Kind,
    pub from: Option<Source>,
    pub commands: Vec<Command>,
}

const COMMANDS: &[&str] = &["from", "where", "sort", "group", "flatten", "limit"];

struct Parser<'a> {
    src: &'a str,
    toks: Vec<Token>,
    at: usize,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Result<Self, String> {
        Ok(Parser {
            src,
            toks: lex(src)?,
            at: 0,
        })
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at).map(|t| &t.tok)
    }

    fn peek_at(&self, n: usize) -> Option<&Tok> {
        self.toks.get(self.at + n).map(|t| &t.tok)
    }

    fn is_punct(&self, p: &str) -> bool {
        matches!(self.peek(), Some(Tok::Punct(q)) if *q == p)
    }

    fn is_word(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok::Ident(id)) if id.eq_ignore_ascii_case(w))
    }

    fn eat_punct(&mut self, p: &str) -> bool {
        let yes = self.is_punct(p);
        if yes {
            self.at += 1;
        }
        yes
    }

    fn eat_word(&mut self, w: &str) -> bool {
        let yes = self.is_word(w);
        if yes {
            self.at += 1;
        }
        yes
    }

    fn expect_punct(&mut self, p: &str) -> Result<(), String> {
        if self.eat_punct(p) {
            Ok(())
        } else {
            Err(format!("expected '{p}' {}", self.here()))
        }
    }

    fn here(&self) -> String {
        match self.toks.get(self.at) {
            Some(t) => format!("at '{}'", &self.src[t.start..t.end]),
            None => "at the end".into(),
        }
    }

    fn done(&self) -> bool {
        self.at >= self.toks.len()
    }

    fn at_command(&self) -> bool {
        COMMANDS.iter().any(|c| self.is_word(c))
    }

    fn expr(&mut self) -> Result<Expr, String> {
        self.binary(0)
    }

    fn op(&self) -> Option<(Op, u8)> {
        Some(match self.peek()? {
            Tok::Ident(w) if w.eq_ignore_ascii_case("or") => (Op::Or, 0),
            Tok::Ident(w) if w.eq_ignore_ascii_case("and") => (Op::And, 1),
            Tok::Punct(p) => match *p {
                "|" => (Op::Or, 0),
                "&" => (Op::And, 1),
                "=" | "==" => (Op::Eq, 2),
                "!=" => (Op::Ne, 2),
                "<" => (Op::Lt, 2),
                "<=" => (Op::Le, 2),
                ">" => (Op::Gt, 2),
                ">=" => (Op::Ge, 2),
                "+" => (Op::Add, 3),
                "-" => (Op::Sub, 3),
                "*" => (Op::Mul, 4),
                "/" => (Op::Div, 4),
                "%" => (Op::Mod, 4),
                _ => return None,
            },
            _ => return None,
        })
    }

    fn binary(&mut self, min: u8) -> Result<Expr, String> {
        let mut left = self.unary()?;
        while let Some((op, prec)) = self.op() {
            if prec < min {
                break;
            }
            self.at += 1;
            let right = self.binary(prec + 1)?;
            left = Expr::Bin(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.eat_punct("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        if self.eat_punct("!") {
            return Ok(Expr::Not(Box::new(self.unary()?)));
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr, String> {
        let mut e = self.atom()?;
        loop {
            if self.eat_punct(".") {
                match self.peek().cloned() {
                    Some(Tok::Ident(name)) => {
                        self.at += 1;
                        e = Expr::Field(Box::new(e), name);
                    }
                    _ => return Err(format!("expected a field name {}", self.here())),
                }
            } else if self.is_punct("[") {
                self.at += 1;
                let idx = self.expr()?;
                self.expect_punct("]")?;
                e = Expr::Index(Box::new(e), Box::new(idx));
            } else {
                return Ok(e);
            }
        }
    }

    /// `(a, b) => …` starting here?
    fn lambda_ahead(&self) -> bool {
        let mut n = 1;
        loop {
            match self.peek_at(n) {
                Some(Tok::Ident(_)) => n += 1,
                _ => return false,
            }
            match self.peek_at(n) {
                Some(Tok::Punct(",")) => n += 1,
                Some(Tok::Punct(")")) => {
                    return matches!(self.peek_at(n + 1), Some(Tok::Punct("=>")));
                }
                _ => return false,
            }
        }
    }

    fn atom(&mut self) -> Result<Expr, String> {
        let Some(t) = self.toks.get(self.at).cloned() else {
            return Err("expected an expression at the end".into());
        };
        match t.tok {
            Tok::Num(n) => {
                self.at += 1;
                Ok(Expr::Lit(Value::Number(n)))
            }
            Tok::Str(s) => {
                self.at += 1;
                Ok(Expr::Lit(Value::str(s)))
            }
            Tok::Link(target, embed) => {
                self.at += 1;
                Ok(Expr::Link { target, embed })
            }
            Tok::Tag(_) => Err(format!("unexpected tag {}", self.here())),
            Tok::Punct("(") => {
                if self.lambda_ahead() {
                    self.at += 1;
                    let mut params = Vec::new();
                    while let Some(Tok::Ident(p)) = self.peek().cloned() {
                        params.push(p);
                        self.at += 1;
                        if !self.eat_punct(",") {
                            break;
                        }
                    }
                    self.expect_punct(")")?;
                    self.expect_punct("=>")?;
                    let body = self.expr()?;
                    return Ok(Expr::Lambda(params, Box::new(body)));
                }
                self.at += 1;
                let e = self.expr()?;
                self.expect_punct(")")?;
                Ok(e)
            }
            Tok::Punct("[") => {
                self.at += 1;
                let mut items = Vec::new();
                if !self.eat_punct("]") {
                    loop {
                        items.push(self.expr()?);
                        if self.eat_punct("]") {
                            break;
                        }
                        self.expect_punct(",")?;
                    }
                }
                Ok(Expr::List(items))
            }
            Tok::Punct("{") => {
                self.at += 1;
                let mut fields = Vec::new();
                if !self.eat_punct("}") {
                    loop {
                        let key = match self.peek().cloned() {
                            Some(Tok::Ident(k)) | Some(Tok::Str(k)) => k,
                            _ => return Err(format!("expected a key {}", self.here())),
                        };
                        self.at += 1;
                        self.expect_punct(":")?;
                        fields.push((key, self.expr()?));
                        if self.eat_punct("}") {
                            break;
                        }
                        self.expect_punct(",")?;
                    }
                }
                Ok(Expr::Object(fields))
            }
            Tok::Ident(name) => {
                self.at += 1;
                let lower = name.to_ascii_lowercase();
                match lower.as_str() {
                    "true" => return Ok(Expr::Lit(Value::Bool(true))),
                    "false" => return Ok(Expr::Lit(Value::Bool(false))),
                    "null" => return Ok(Expr::Lit(Value::Null)),
                    _ => {}
                }
                if !self.is_punct("(") {
                    return Ok(Expr::Var(name));
                }
                if (lower == "date" || lower == "dur")
                    && let Some(lit) = self.raw_literal(&lower, t.end)
                {
                    return Ok(lit);
                }
                self.at += 1;
                let mut args = Vec::new();
                if !self.eat_punct(")") {
                    loop {
                        args.push(self.expr()?);
                        if self.eat_punct(")") {
                            break;
                        }
                        self.expect_punct(",")?;
                    }
                }
                Ok(Expr::Call(lower, args))
            }
            Tok::Punct(_) => Err(format!("unexpected {}", self.here())),
        }
    }

    /// `date(2021-01-01)`, `date(today)`, `dur(1 day)`: literals written
    /// without quotes. `None` when the text is a normal argument list.
    fn raw_literal(&mut self, func: &str, open_at: usize) -> Option<Expr> {
        let rest = &self.src[open_at..];
        let rest_trim = rest.trim_start();
        let open = open_at + (rest.len() - rest_trim.len());
        let close = open + self.src[open..].find(')')?;
        let inner = self.src[open + 1..close].trim();
        let lit = if func == "date" {
            if DATE_WORDS.contains(&inner.to_ascii_lowercase().as_str()) {
                Expr::DateWord(inner.to_ascii_lowercase())
            } else {
                Expr::Lit(Value::Date(parse_date(inner)?))
            }
        } else {
            Expr::Lit(Value::Duration(parse_duration(inner)?))
        };
        // Skip the tokens up to the closing parenthesis.
        while let Some(t) = self.toks.get(self.at) {
            self.at += 1;
            if t.start >= close {
                break;
            }
        }
        Some(lit)
    }

    fn source(&mut self) -> Result<Source, String> {
        let mut left = self.source_and()?;
        while self.eat_word("or") || self.eat_punct("|") {
            let right = self.source_and()?;
            left = Source::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn source_and(&mut self) -> Result<Source, String> {
        let mut left = self.source_atom()?;
        while self.eat_word("and") || self.eat_punct("&") {
            let right = self.source_atom()?;
            left = Source::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn source_atom(&mut self) -> Result<Source, String> {
        if self.eat_punct("-") || self.eat_punct("!") {
            return Ok(Source::Not(Box::new(self.source_atom()?)));
        }
        if self.eat_punct("(") {
            let s = self.source()?;
            self.expect_punct(")")?;
            return Ok(s);
        }
        match self.peek().cloned() {
            Some(Tok::Tag(t)) => {
                self.at += 1;
                Ok(Source::Tag(t))
            }
            Some(Tok::Str(s)) => {
                self.at += 1;
                Ok(Source::Path(s))
            }
            Some(Tok::Link(target, _)) => {
                self.at += 1;
                Ok(Source::Link {
                    target,
                    outgoing: false,
                })
            }
            Some(Tok::Ident(w)) if w.eq_ignore_ascii_case("outgoing") => {
                self.at += 1;
                self.expect_punct("(")?;
                let target = match self.peek().cloned() {
                    Some(Tok::Link(t, _)) => t,
                    _ => return Err(format!("expected a link {}", self.here())),
                };
                self.at += 1;
                self.expect_punct(")")?;
                Ok(Source::Link {
                    target,
                    outgoing: true,
                })
            }
            _ => Err(format!("expected a source {}", self.here())),
        }
    }

    /// The source text of tokens `from..self.at`.
    fn text(&self, from: usize) -> String {
        match (self.toks.get(from), self.toks.get(self.at.wrapping_sub(1))) {
            (Some(a), Some(b)) if from < self.at => self.src[a.start..b.end].to_string(),
            _ => String::new(),
        }
    }

    /// A name after `AS`: a word or a quoted string.
    fn name(&mut self) -> Result<String, String> {
        match self.peek().cloned() {
            Some(Tok::Ident(n)) | Some(Tok::Str(n)) => {
                self.at += 1;
                Ok(n)
            }
            _ => Err(format!("expected a name {}", self.here())),
        }
    }

    fn query(&mut self) -> Result<Query, String> {
        let kind = if self.eat_word("table") {
            let without_id = self.without_id()?;
            let mut columns = Vec::new();
            if !self.done() && !self.at_command() {
                loop {
                    let from = self.at;
                    let e = self.expr()?;
                    let mut header = self.text(from);
                    if self.eat_word("as") {
                        header = self.name()?;
                    }
                    columns.push((e, header));
                    if !self.eat_punct(",") {
                        break;
                    }
                }
            }
            Kind::Table {
                without_id,
                columns,
            }
        } else if self.eat_word("list") {
            let without_id = self.without_id()?;
            let expr = if !self.done() && !self.at_command() {
                Some(self.expr()?)
            } else {
                None
            };
            Kind::List { without_id, expr }
        } else if self.eat_word("task") {
            Kind::Task
        } else if self.eat_word("calendar") {
            Kind::Calendar(self.expr()?)
        } else {
            return Err(format!(
                "a query starts with TABLE, LIST, TASK or CALENDAR, not {}",
                self.here()
            ));
        };
        let mut from = None;
        if self.eat_word("from") {
            from = Some(self.source()?);
        }
        let mut commands = Vec::new();
        while !self.done() {
            if self.eat_word("where") {
                commands.push(Command::Where(self.expr()?));
            } else if self.eat_word("sort") {
                let mut keys = Vec::new();
                loop {
                    let e = self.expr()?;
                    let desc = if self.eat_word("desc") || self.eat_word("descending") {
                        true
                    } else {
                        let _ = self.eat_word("asc") || self.eat_word("ascending");
                        false
                    };
                    keys.push((e, desc));
                    if !self.eat_punct(",") {
                        break;
                    }
                }
                commands.push(Command::Sort(keys));
            } else if self.eat_word("group") {
                if !self.eat_word("by") {
                    return Err(format!("expected BY {}", self.here()));
                }
                let e = self.expr()?;
                let name = if self.eat_word("as") {
                    Some(self.name()?)
                } else {
                    None
                };
                commands.push(Command::GroupBy(e, name));
            } else if self.eat_word("flatten") {
                let from = self.at;
                let e = self.expr()?;
                let mut name = self.text(from);
                if self.eat_word("as") {
                    name = self.name()?;
                }
                commands.push(Command::Flatten(e, name));
            } else if self.eat_word("limit") {
                match self.peek().cloned() {
                    Some(Tok::Num(n)) if n >= 0.0 => {
                        self.at += 1;
                        commands.push(Command::Limit(n as usize));
                    }
                    _ => return Err(format!("expected a number {}", self.here())),
                }
            } else if self.is_word("from") {
                return Err("FROM must come right after the query type".into());
            } else {
                return Err(format!("unexpected {}", self.here()));
            }
        }
        Ok(Query {
            kind,
            from,
            commands,
        })
    }

    fn without_id(&mut self) -> Result<bool, String> {
        if self.is_word("without")
            && matches!(self.peek_at(1), Some(Tok::Ident(w)) if w.eq_ignore_ascii_case("id"))
        {
            self.at += 2;
            return Ok(true);
        }
        Ok(false)
    }
}

/// Parses a whole query.
pub fn query(src: &str) -> Result<Query, String> {
    Parser::new(src)?.query()
}

/// Parses one expression (inline `= …` queries).
pub fn expr(src: &str) -> Result<Expr, String> {
    let mut p = Parser::new(src)?;
    let e = p.expr()?;
    if !p.done() {
        return Err(format!("unexpected {}", p.here()));
    }
    Ok(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_queries() {
        let q = query(
            "TABLE WITHOUT ID file.link AS \"Game\", default(finished, date(today)) - started AS Played\nFROM #games and -\"Archive\"\nWHERE rating >= 8 and !completed\nSORT rating DESC, file.name\nGROUP BY genre AS g\nLIMIT 5",
        )
        .unwrap();
        match &q.kind {
            Kind::Table {
                without_id,
                columns,
            } => {
                assert!(without_id);
                assert_eq!(columns[0].1, "Game");
                assert_eq!(columns[1].1, "Played");
            }
            _ => panic!(),
        }
        assert!(matches!(q.from, Some(Source::And(_, _))));
        assert_eq!(q.commands.len(), 4);
        let q = query("table file.ctime, working-hours from \"Projects/Active\"").unwrap();
        match &q.kind {
            Kind::Table { columns, .. } => {
                assert_eq!(columns[0].1, "file.ctime");
                assert!(matches!(&columns[1].0, Expr::Var(v) if v == "working-hours"));
            }
            _ => panic!(),
        }
        let q = query("LIST WITHOUT ID length(rows) + \" pages\" GROUP BY type").unwrap();
        assert!(matches!(
            q.kind,
            Kind::List {
                without_id: true,
                expr: Some(_)
            }
        ));
        assert!(query("TASK WHERE !completed").is_ok());
        assert!(query("LIST FROM [[]] or outgoing([[Home]])").is_ok());
        assert!(query("WHERE x").is_err());
        assert!(query("LIST WHERE x FROM #a").is_err());
        let e = expr("map([1, 2, 3], (x) => x * 2)[0] + dur(2 days 4 hours).hours").unwrap();
        assert!(matches!(e, Expr::Bin(Op::Add, _, _)));
        assert!(matches!(
            expr("date(2021-11-11)").unwrap(),
            Expr::Lit(Value::Date(_))
        ));
        assert!(matches!(expr("date(today)").unwrap(), Expr::DateWord(_)));
        assert!(matches!(expr("date(due)").unwrap(), Expr::Call(_, _)));
        assert!(matches!(expr("[[1, 2],[3, 4]]").unwrap(), Expr::List(_)));
        assert!(matches!(
            expr("[[Some Page|x]].rating").unwrap(),
            Expr::Field(_, _)
        ));
        assert!(expr("1 +").is_err());
    }
}
