use std::sync::Arc;

use crate::legacy::filters::{self, Filter};
use crate::legacy::lexer::{self, Piece, Token};
use crate::legacy::{Error, Kind, Template, Value};

/// How deep blocks and index expressions may nest in one template.
const MAX_NESTING: u32 = 24;

#[derive(Debug)]
pub(crate) struct Node {
    pub line: u32,
    pub kind: NodeKind,
}

#[derive(Debug)]
pub(crate) enum NodeKind {
    Text(Box<str>),
    Output(Piped),
    Assign(Arc<str>, Piped),
    Capture(Arc<str>, Vec<Node>),
    /// Branches in order; `None` is `else`.
    If(Vec<(Option<Cond>, Vec<Node>)>),
    Case(Expr, Vec<(Vec<Expr>, Vec<Node>)>, Vec<Node>),
    For(Box<For>),
    Break,
    Continue,
    Render(Arc<str>, Args),
    ContentFor(Arc<str>, Args),
}

pub(crate) type Args = Vec<(Arc<str>, Expr)>;

#[derive(Debug)]
pub(crate) struct For {
    pub var: Arc<str>,
    pub over: Expr,
    pub limit: Option<Expr>,
    pub offset: Option<Expr>,
    pub reversed: bool,
    pub body: Vec<Node>,
    pub otherwise: Vec<Node>,
}

#[derive(Debug)]
pub(crate) struct Piped {
    pub base: Expr,
    pub filters: Vec<(Filter, Vec<Expr>)>,
}

#[derive(Debug)]
pub(crate) enum Expr {
    Lit(Value),
    Empty,
    Blank,
    Var(Arc<str>, Vec<Seg>),
    Range(Box<(Expr, Expr)>),
}

#[derive(Debug)]
pub(crate) enum Seg {
    Key(Arc<str>),
    Index(Expr),
}

#[derive(Debug)]
pub(crate) enum Cond {
    Is(Expr),
    Not(Box<Cond>),
    Cmp(Expr, Op, Expr),
    And(Box<(Cond, Cond)>),
    Or(Box<(Cond, Cond)>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Op {
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    Contains,
}

pub(crate) fn parse(name: &str, src: &str) -> Result<Template, Error> {
    let name: Arc<str> = name.into();
    let fail = |e: Error| e.at(&name, 1).named(&name);
    let tokens = lexer::split(src).map_err(fail)?;
    let mut p = Parser { tokens: tokens.into_iter(), schema: None, depth: 0 };
    let (nodes, _) = p.nodes(&[]).map_err(fail)?;
    Ok(Template { name: name.clone(), nodes, schema: p.schema })
}

impl Error {
    fn named(mut self, name: &Arc<str>) -> Self {
        self.template = name.clone();
        self
    }
}

fn syntax(line: u32, message: impl Into<String>) -> Error {
    let mut e = Error::new(Kind::Syntax, message);
    e.line = line;
    e
}

struct Parser<'a> {
    tokens: std::vec::IntoIter<Token<'a>>,
    schema: Option<String>,
    depth: u32,
}

type End<'a> = Option<(&'a str, &'a str, u32)>;

impl<'a> Parser<'a> {
    /// Parses until one of `ends`, and returns the tag that ended the run.
    fn nodes(&mut self, ends: &[&str]) -> Result<(Vec<Node>, End<'a>), Error> {
        let mut out = Vec::new();
        while let Some(Token { piece, line }) = self.tokens.next() {
            let kind = match piece {
                Piece::Text(t) | Piece::Verbatim("raw", t) => NodeKind::Text(t.into()),
                Piece::Verbatim("schema", body) => {
                    if self.schema.replace(body.to_string()).is_some() {
                        return Err(syntax(line, "a template can have one schema"));
                    }
                    continue;
                }
                Piece::Verbatim(..) => continue,
                Piece::Output(body) => {
                    let mut x = Exprs::new(body, line)?;
                    let piped = x.piped()?;
                    x.done()?;
                    NodeKind::Output(piped)
                }
                Piece::Tag(name, args) if ends.contains(&name) => {
                    return Ok((out, Some((name, args, line))));
                }
                Piece::Tag(name, args) => self.tag(name, args, line)?,
            };
            out.push(Node { line, kind });
        }
        match ends.last() {
            Some(end) => Err(syntax(0, format!("missing `{{% {end} %}}`"))),
            None => Ok((out, None)),
        }
    }

    fn tag(&mut self, name: &str, args: &str, line: u32) -> Result<NodeKind, Error> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err(syntax(line, "tags are nested too deeply"));
        }
        let mut x = Exprs::new(args, line)?;
        // Errors from a nested run that hit the end of the file belong to the tag that opened it.
        let at = |mut e: Error| {
            if e.line == 0 {
                e.line = line;
            }
            e
        };
        let kind = match name {
            "assign" => {
                let var = x.ident()?;
                x.expect(Tok::Assign)?;
                NodeKind::Assign(var, x.piped()?)
            }
            "capture" => {
                let var = x.ident()?;
                NodeKind::Capture(var, self.nodes(&["endcapture"]).map_err(at)?.0)
            }
            "if" | "unless" => {
                let end = if name == "if" { "endif" } else { "endunless" };
                let mut first = x.cond()?;
                if name == "unless" {
                    first = Cond::Not(Box::new(first));
                }
                let mut branches = Vec::new();
                let mut cond = Some(first);
                loop {
                    let ends: &[&str] = if cond.is_some() { &["elsif", "else", end] } else { &[end] };
                    let (body, stop) = self.nodes(ends).map_err(at)?;
                    branches.push((cond.take(), body));
                    match stop {
                        Some(("elsif", args, line)) => {
                            let mut x = Exprs::new(args, line)?;
                            cond = Some(x.cond()?);
                            x.done()?;
                        }
                        Some(("else", ..)) => {}
                        _ => break,
                    }
                }
                NodeKind::If(branches)
            }
            "case" => {
                let subject = x.expr()?;
                let mut whens: Vec<(Vec<Expr>, Vec<Node>)> = Vec::new();
                let mut otherwise = Vec::new();
                let (_, mut stop) = self.nodes(&["when", "else", "endcase"]).map_err(at)?;
                loop {
                    match stop {
                        Some(("when", args, line)) => {
                            let mut x = Exprs::new(args, line)?;
                            let mut values = vec![x.expr()?];
                            while x.eat(&Tok::Comma) || x.eat_word("or") {
                                values.push(x.expr()?);
                            }
                            x.done()?;
                            let (body, next) =
                                self.nodes(&["when", "else", "endcase"]).map_err(at)?;
                            whens.push((values, body));
                            stop = next;
                        }
                        Some(("else", ..)) => {
                            let (body, next) = self.nodes(&["endcase"]).map_err(at)?;
                            otherwise = body;
                            stop = next;
                        }
                        _ => break,
                    }
                }
                NodeKind::Case(subject, whens, otherwise)
            }
            "for" => {
                let var = x.ident()?;
                if !x.eat_word("in") {
                    return Err(syntax(line, "expected `in`"));
                }
                let over = x.expr()?;
                let (mut limit, mut offset, mut reversed) = (None, None, false);
                loop {
                    x.eat(&Tok::Comma);
                    if x.eat_word("reversed") {
                        reversed = true;
                    } else if x.eat_word("limit") {
                        x.expect(Tok::Colon)?;
                        limit = Some(x.expr()?);
                    } else if x.eat_word("offset") {
                        x.expect(Tok::Colon)?;
                        offset = Some(x.expr()?);
                    } else {
                        break;
                    }
                }
                let (body, stop) = self.nodes(&["else", "endfor"]).map_err(at)?;
                let otherwise = match stop {
                    Some(("else", ..)) => self.nodes(&["endfor"]).map_err(at)?.0,
                    _ => Vec::new(),
                };
                NodeKind::For(Box::new(For { var, over, limit, offset, reversed, body, otherwise }))
            }
            "break" => NodeKind::Break,
            "continue" => NodeKind::Continue,
            "render" => {
                let name = x.string()?;
                NodeKind::Render(name, x.args()?)
            }
            "content_for" => {
                let name = x.string()?;
                NodeKind::ContentFor(name, x.args()?)
            }
            other => return Err(syntax(line, format!("unknown or misplaced tag `{other}`"))),
        };
        x.done()?;
        self.depth -= 1;
        Ok(kind)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(Arc<str>),
    Str(Arc<str>),
    Int(i64),
    Float(f64),
    Cmp(Op),
    Assign,
    Dot,
    DotDot,
    OpenSquare,
    CloseSquare,
    OpenParen,
    CloseParen,
    Pipe,
    Colon,
    Comma,
}

struct Exprs {
    toks: Vec<Tok>,
    at: usize,
    line: u32,
    depth: u32,
}

impl Exprs {
    fn new(src: &str, line: u32) -> Result<Exprs, Error> {
        let b = src.as_bytes();
        let mut toks = Vec::new();
        let mut i = 0;
        let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
        while i < b.len() {
            let two = b.get(i + 1).copied();
            let (tok, len) = match b[i] {
                c if c.is_ascii_whitespace() => {
                    i += 1;
                    continue;
                }
                b'.' if two == Some(b'.') => (Tok::DotDot, 2),
                b'=' if two == Some(b'=') => (Tok::Cmp(Op::Eq), 2),
                b'!' if two == Some(b'=') => (Tok::Cmp(Op::Ne), 2),
                b'<' if two == Some(b'=') => (Tok::Cmp(Op::Le), 2),
                b'>' if two == Some(b'=') => (Tok::Cmp(Op::Ge), 2),
                b'.' => (Tok::Dot, 1),
                b'=' => (Tok::Assign, 1),
                b'<' => (Tok::Cmp(Op::Lt), 1),
                b'>' => (Tok::Cmp(Op::Gt), 1),
                b'[' => (Tok::OpenSquare, 1),
                b']' => (Tok::CloseSquare, 1),
                b'(' => (Tok::OpenParen, 1),
                b')' => (Tok::CloseParen, 1),
                b'|' => (Tok::Pipe, 1),
                b':' => (Tok::Colon, 1),
                b',' => (Tok::Comma, 1),
                q @ (b'"' | b'\'') => {
                    let n = src[i + 1..]
                        .find(q as char)
                        .ok_or_else(|| syntax(line, "a string is not closed"))?;
                    (Tok::Str(src[i + 1..i + 1 + n].into()), n + 2)
                }
                c if c.is_ascii_digit() || (c == b'-' && digit(i + 1)) => {
                    let mut j = i + 1;
                    while digit(j) {
                        j += 1;
                    }
                    let float = b.get(j) == Some(&b'.') && digit(j + 1);
                    if float {
                        j += 1;
                        while digit(j) {
                            j += 1;
                        }
                    }
                    let text = &src[i..j];
                    let tok = if float {
                        text.parse().ok().map(Tok::Float)
                    } else {
                        text.parse().ok().map(Tok::Int)
                    };
                    (tok.ok_or_else(|| syntax(line, format!("bad number `{text}`")))?, j - i)
                }
                c if c.is_ascii_alphabetic() || c == b'_' => {
                    let n = src[i..]
                        .bytes()
                        .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                        .count();
                    let word = &src[i..i + n];
                    let tok = match word {
                        "contains" => Tok::Cmp(Op::Contains),
                        _ => Tok::Word(word.into()),
                    };
                    (tok, n)
                }
                _ => {
                    let c = src[i..].chars().next().unwrap_or(' ');
                    return Err(syntax(line, format!("unexpected `{c}`")));
                }
            };
            toks.push(tok);
            i += len;
        }
        Ok(Exprs { toks, at: 0, line, depth: 0 })
    }

    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.at)
    }
    fn next(&mut self) -> Option<Tok> {
        self.at += 1;
        self.toks.get(self.at - 1).cloned()
    }
    fn eat(&mut self, t: &Tok) -> bool {
        let hit = self.peek() == Some(t);
        self.at += hit as usize;
        hit
    }
    fn eat_word(&mut self, w: &str) -> bool {
        let hit = matches!(self.peek(), Some(Tok::Word(x)) if &**x == w);
        self.at += hit as usize;
        hit
    }
    fn fail<T>(&self, expected: &str) -> Result<T, Error> {
        Err(syntax(self.line, format!("expected {expected}")))
    }
    fn expect(&mut self, t: Tok) -> Result<(), Error> {
        if self.eat(&t) { Ok(()) } else { self.fail(&format!("{t:?}")) }
    }
    fn done(&self) -> Result<(), Error> {
        if self.at >= self.toks.len() { Ok(()) } else { self.fail("the end of the tag") }
    }
    fn ident(&mut self) -> Result<Arc<str>, Error> {
        match self.next() {
            Some(Tok::Word(w)) => Ok(w),
            _ => self.fail("a name"),
        }
    }
    fn string(&mut self) -> Result<Arc<str>, Error> {
        match self.next() {
            Some(Tok::Str(s)) => Ok(s),
            _ => self.fail("a quoted name"),
        }
    }

    /// `, name: value, ...` after a tag's own arguments.
    fn args(&mut self) -> Result<Args, Error> {
        let mut out = Vec::new();
        while self.eat(&Tok::Comma) {
            let name = self.ident()?;
            self.expect(Tok::Colon)?;
            out.push((name, self.expr()?));
        }
        Ok(out)
    }

    fn piped(&mut self) -> Result<Piped, Error> {
        let base = self.expr()?;
        let mut list = Vec::new();
        while self.eat(&Tok::Pipe) {
            let name = self.ident()?;
            let (filter, args) = filters::find(&name)
                .ok_or_else(|| syntax(self.line, format!("unknown filter `{name}`")))?;
            let mut given = Vec::new();
            if self.eat(&Tok::Colon) {
                given.push(self.expr()?);
                while self.eat(&Tok::Comma) {
                    given.push(self.expr()?);
                }
            }
            if !args.contains(&given.len()) {
                let message = format!("`{name}` does not take {} arguments", given.len());
                return Err(syntax(self.line, message));
            }
            list.push((filter, given));
        }
        Ok(Piped { base, filters: list })
    }

    /// Like Shopify, `and` and `or` have the same precedence and group to the right.
    fn cond(&mut self) -> Result<Cond, Error> {
        let left = self.expr()?;
        let first = match self.peek() {
            Some(Tok::Cmp(op)) => {
                let op = *op;
                self.at += 1;
                Cond::Cmp(left, op, self.expr()?)
            }
            _ => Cond::Is(left),
        };
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err(syntax(self.line, "the condition is too long"));
        }
        if self.eat_word("and") {
            Ok(Cond::And(Box::new((first, self.cond()?))))
        } else if self.eat_word("or") {
            Ok(Cond::Or(Box::new((first, self.cond()?))))
        } else {
            Ok(first)
        }
    }

    fn expr(&mut self) -> Result<Expr, Error> {
        self.depth += 1;
        if self.depth > MAX_NESTING {
            return Err(syntax(self.line, "the expression is too long"));
        }
        let e = self.expr_inner();
        self.depth -= 1;
        e
    }

    fn expr_inner(&mut self) -> Result<Expr, Error> {
        let name = match self.next() {
            Some(Tok::Str(s)) => return Ok(Expr::Lit(Value::Str(s))),
            Some(Tok::Int(n)) => return Ok(Expr::Lit(Value::Int(n))),
            Some(Tok::Float(n)) => return Ok(Expr::Lit(Value::Float(n))),
            Some(Tok::OpenParen) => {
                let from = self.expr()?;
                self.expect(Tok::DotDot)?;
                let to = self.expr()?;
                self.expect(Tok::CloseParen)?;
                return Ok(Expr::Range(Box::new((from, to))));
            }
            Some(Tok::Word(w)) => w,
            _ => return self.fail("a value"),
        };
        match &*name {
            "nil" | "null" => return Ok(Expr::Lit(Value::Nil)),
            "true" => return Ok(Expr::Lit(Value::Bool(true))),
            "false" => return Ok(Expr::Lit(Value::Bool(false))),
            "empty" => return Ok(Expr::Empty),
            "blank" => return Ok(Expr::Blank),
            _ => {}
        }
        let mut path = Vec::new();
        loop {
            if self.eat(&Tok::Dot) {
                path.push(Seg::Key(self.ident()?));
            } else if self.eat(&Tok::OpenSquare) {
                path.push(Seg::Index(self.expr()?));
                self.expect(Tok::CloseSquare)?;
            } else {
                return Ok(Expr::Var(name, path));
            }
        }
    }
}
