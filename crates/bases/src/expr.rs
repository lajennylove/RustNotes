//! The Bases expression language: lexer and parser. Precedence is
//! JavaScript's (`||` < `&&` < equality < comparison < `+ -` < `* / %` <
//! unary `! -` < member access, indexing and calls).

use crate::value::{Regex, Value};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Or,
    And,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

/// Which kind of property a column or sort key names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ns {
    Note,
    File,
    Formula,
}

#[derive(Debug, Clone)]
pub enum Expr {
    Lit(Value),
    Var(String),
    Member(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Not(Box<Expr>),
    Neg(Box<Expr>),
    Bin(Op, Box<Expr>, Box<Expr>),
    List(Vec<Expr>),
    /// A property of the current row by id, as columns name them
    /// (`note.status`, `file.name`, `formula.total`).
    Prop(Ns, String),
}

impl Expr {
    /// The expression for a property id as used in `order`, `sort`,
    /// `groupBy` and `properties` (`note.x`, `file.x`, `formula.x`, or a
    /// bare note property name, which may contain spaces).
    pub fn property(id: &str) -> Expr {
        let id = id.trim();
        if let Some(rest) = id.strip_prefix("note.") {
            Expr::Prop(Ns::Note, rest.to_string())
        } else if let Some(rest) = id.strip_prefix("file.") {
            Expr::Prop(Ns::File, rest.to_string())
        } else if let Some(rest) = id.strip_prefix("formula.") {
            Expr::Prop(Ns::Formula, rest.to_string())
        } else {
            Expr::Prop(Ns::Note, id.to_string())
        }
    }

    /// Whether the expression (or a formula it is part of) mentions `word`
    /// anywhere: a cheap check for costly properties (`backlinks`, times).
    pub fn mentions(&self, word: &str) -> bool {
        match self {
            Expr::Lit(_) => false,
            Expr::Var(v) => v == word,
            Expr::Member(e, m) => m == word || e.mentions(word),
            Expr::Index(a, b) => a.mentions(word) || b.mentions(word),
            Expr::Call(f, args) => f.mentions(word) || args.iter().any(|a| a.mentions(word)),
            Expr::Not(e) | Expr::Neg(e) => e.mentions(word),
            Expr::Bin(_, a, b) => a.mentions(word) || b.mentions(word),
            Expr::List(items) => items.iter().any(|a| a.mentions(word)),
            Expr::Prop(_, name) => name == word,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Ident(String),
    Regex(String, String),
    Punct(&'static str),
}

const PUNCT: &[&str] = &[
    "==", "!=", "<=", ">=", "&&", "||", "(", ")", "[", "]", ",", ".", "!", "+", "-", "*", "/", "%",
    "<", ">",
];

fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let mut out: Vec<Tok> = Vec::new();
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '"' || c == '\'' {
            let mut s = String::new();
            i += 1;
            loop {
                let Some(&d) = chars.get(i) else {
                    return Err("unterminated string".into());
                };
                i += 1;
                match d {
                    _ if d == c => break,
                    '\\' => {
                        let e = chars.get(i).copied().unwrap_or('\\');
                        i += 1;
                        s.push(match e {
                            'n' => '\n',
                            't' => '\t',
                            other => other,
                        });
                    }
                    _ => s.push(d),
                }
            }
            out.push(Tok::Str(s));
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                // `1.round()`: a dot followed by a letter is member access.
                if chars[i] == '.' && !chars.get(i + 1).is_some_and(char::is_ascii_digit) {
                    break;
                }
                i += 1;
            }
            let text: String = chars[start..i].iter().collect();
            out.push(Tok::Num(
                text.parse().map_err(|_| format!("bad number {text}"))?,
            ));
            continue;
        }
        if c.is_alphabetic() || c == '_' || c == '$' {
            let start = i;
            while i < chars.len()
                && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$')
            {
                i += 1;
            }
            out.push(Tok::Ident(chars[start..i].iter().collect()));
            continue;
        }
        // A `/` where a value may start begins a regular expression.
        let value_before = matches!(
            out.last(),
            Some(
                Tok::Num(_) | Tok::Str(_) | Tok::Ident(_) | Tok::Regex(..) | Tok::Punct(")" | "]")
            )
        );
        if c == '/' && !value_before {
            let mut pat = String::new();
            i += 1;
            let mut class = false;
            loop {
                let Some(&d) = chars.get(i) else {
                    return Err("unterminated regular expression".into());
                };
                i += 1;
                match d {
                    '\\' => {
                        pat.push('\\');
                        if let Some(&e) = chars.get(i) {
                            pat.push(e);
                            i += 1;
                        }
                    }
                    '[' => {
                        class = true;
                        pat.push(d);
                    }
                    ']' => {
                        class = false;
                        pat.push(d);
                    }
                    '/' if !class => break,
                    _ => pat.push(d),
                }
            }
            let mut flags = String::new();
            while i < chars.len() && chars[i].is_ascii_alphabetic() {
                flags.push(chars[i]);
                i += 1;
            }
            out.push(Tok::Regex(pat, flags));
            continue;
        }
        let rest: String = chars[i..chars.len().min(i + 2)].iter().collect();
        let Some(p) = PUNCT.iter().find(|p| rest.starts_with(**p)) else {
            return Err(format!("unexpected character '{c}'"));
        };
        out.push(Tok::Punct(p));
        i += p.chars().count();
    }
    Ok(out)
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

/// Parses one expression.
pub fn parse(src: &str) -> Result<Expr, String> {
    let mut p = Parser {
        toks: lex(src)?,
        pos: 0,
    };
    if p.toks.is_empty() {
        return Err("empty expression".into());
    }
    let e = p.expr(0)?;
    if p.pos < p.toks.len() {
        return Err(format!("unexpected {:?}", p.toks[p.pos]));
    }
    Ok(e)
}

fn binary(t: &Tok) -> Option<(Op, u8)> {
    let Tok::Punct(p) = t else { return None };
    Some(match *p {
        "||" => (Op::Or, 1),
        "&&" => (Op::And, 2),
        "==" => (Op::Eq, 3),
        "!=" => (Op::Ne, 3),
        "<" => (Op::Lt, 4),
        ">" => (Op::Gt, 4),
        "<=" => (Op::Le, 4),
        ">=" => (Op::Ge, 4),
        "+" => (Op::Add, 5),
        "-" => (Op::Sub, 5),
        "*" => (Op::Mul, 6),
        "/" => (Op::Div, 6),
        "%" => (Op::Rem, 6),
        _ => return None,
    })
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn eat(&mut self, p: &str) -> bool {
        if matches!(self.peek(), Some(Tok::Punct(q)) if *q == p) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, p: &str) -> Result<(), String> {
        if self.eat(p) {
            Ok(())
        } else {
            Err(format!("expected '{p}'"))
        }
    }

    fn expr(&mut self, min: u8) -> Result<Expr, String> {
        let mut left = self.unary()?;
        while let Some((op, prec)) = self.peek().and_then(binary) {
            if prec <= min {
                break;
            }
            self.pos += 1;
            let right = self.expr(prec)?;
            left = Expr::Bin(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.eat("!") {
            return Ok(Expr::Not(Box::new(self.unary()?)));
        }
        if self.eat("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        if self.eat("+") {
            return self.unary();
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr, String> {
        let mut e = self.primary()?;
        loop {
            if self.eat(".") {
                match self.toks.get(self.pos).cloned() {
                    Some(Tok::Ident(name)) => {
                        self.pos += 1;
                        e = Expr::Member(Box::new(e), name);
                    }
                    other => return Err(format!("expected a name after '.', found {other:?}")),
                }
            } else if self.eat("[") {
                let index = self.expr(0)?;
                self.expect("]")?;
                e = Expr::Index(Box::new(e), Box::new(index));
            } else if self.eat("(") {
                let mut args = Vec::new();
                if !self.eat(")") {
                    loop {
                        args.push(self.expr(0)?);
                        if self.eat(")") {
                            break;
                        }
                        self.expect(",")?;
                    }
                }
                e = Expr::Call(Box::new(e), args);
            } else {
                return Ok(e);
            }
        }
    }

    fn primary(&mut self) -> Result<Expr, String> {
        let Some(t) = self.toks.get(self.pos).cloned() else {
            return Err("unexpected end of expression".into());
        };
        self.pos += 1;
        Ok(match t {
            Tok::Num(n) => Expr::Lit(Value::Number(n)),
            Tok::Str(s) => Expr::Lit(Value::str(s)),
            Tok::Regex(pat, flags) => {
                let mut builder = regex::RegexBuilder::new(&pat);
                builder.case_insensitive(flags.contains('i'));
                builder.multi_line(flags.contains('m'));
                builder.dot_matches_new_line(flags.contains('s'));
                let re = builder
                    .build()
                    .map_err(|e| format!("bad regular expression: {e}"))?;
                Expr::Lit(Value::Regex(Arc::new(Regex {
                    re,
                    source: pat,
                    global: flags.contains('g'),
                })))
            }
            Tok::Ident(name) => match name.as_str() {
                "true" => Expr::Lit(Value::Bool(true)),
                "false" => Expr::Lit(Value::Bool(false)),
                "null" | "undefined" => Expr::Lit(Value::Null),
                _ => Expr::Var(name),
            },
            Tok::Punct("(") => {
                let e = self.expr(0)?;
                self.expect(")")?;
                e
            }
            Tok::Punct("[") => {
                let mut items = Vec::new();
                if !self.eat("]") {
                    loop {
                        items.push(self.expr(0)?);
                        if self.eat("]") {
                            break;
                        }
                        self.expect(",")?;
                    }
                }
                Expr::List(items)
            }
            other => return Err(format!("unexpected {other:?}")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(e: &Expr) -> String {
        match e {
            Expr::Lit(Value::Number(n)) => n.to_string(),
            Expr::Lit(Value::String(s)) => format!("{s:?}"),
            Expr::Lit(Value::Regex(r)) => format!("/{}/", r.source),
            Expr::Lit(v) => v.type_name().into(),
            Expr::Var(v) => v.clone(),
            Expr::Member(e, m) => format!("{}.{m}", show(e)),
            Expr::Index(a, b) => format!("{}[{}]", show(a), show(b)),
            Expr::Call(f, a) => format!(
                "{}({})",
                show(f),
                a.iter().map(show).collect::<Vec<_>>().join(",")
            ),
            Expr::Not(e) => format!("!{}", show(e)),
            Expr::Neg(e) => format!("-{}", show(e)),
            Expr::Bin(op, a, b) => format!("({} {op:?} {})", show(a), show(b)),
            Expr::List(items) => {
                format!("[{}]", items.iter().map(show).collect::<Vec<_>>().join(","))
            }
            Expr::Prop(ns, n) => format!("{ns:?}:{n}"),
        }
    }

    #[test]
    fn precedence_members_calls_and_regex() {
        let e = parse("a + b * 2 > 3 && !file.hasTag(\"x\") || c").unwrap();
        assert_eq!(
            show(&e),
            "((((a Add (b Mul 2)) Gt 3) And !file.hasTag(\"x\")) Or c)"
        );
        assert_eq!(
            show(&parse("note[\"my prop\"].length").unwrap()),
            "note[\"my prop\"].length"
        );
        assert_eq!(
            show(&parse("[1,2,3].map(value + 1)").unwrap()),
            "[1,2,3].map((value Add 1))"
        );
        assert_eq!(
            show(&parse("/ab+c/g.matches(x)").unwrap()),
            "/ab+c/.matches(x)"
        );
        assert_eq!(show(&parse("price / 2").unwrap()), "(price Div 2)");
        assert_eq!(show(&parse("(2.5).round()").unwrap()), "2.5.round()");
        assert!(parse("a +").is_err());
        assert!(parse("\"open").is_err());
        assert_eq!(show(&Expr::property("note.my prop")), "Note:my prop");
        assert_eq!(show(&Expr::property("status")), "Note:status");
    }
}
