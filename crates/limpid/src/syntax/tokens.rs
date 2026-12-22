//! The token grammar: the lexer for markup and the parser tags read it with.

use std::fmt;

use super::expr::Expr;
use crate::error::{Error, nesting_too_deep};
use crate::value::{Str, inspect_str, is_space_byte};

/// How deep brackets and ranges may nest in one expression.
const MAX_NESTING: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Id,
    Number,
    String,
    Comparison,
    Pipe,
    Dot,
    DotDot,
    Colon,
    Comma,
    OpenSquare,
    CloseSquare,
    OpenRound,
    CloseRound,
    Question,
    Dash,
    EndOfString,
}

impl TokenKind {
    /// The name error messages use.
    pub fn name(self) -> &'static str {
        match self {
            TokenKind::Id => "id",
            TokenKind::Number => "number",
            TokenKind::String => "string",
            TokenKind::Comparison => "comparison",
            TokenKind::Pipe => "pipe",
            TokenKind::Dot => "dot",
            TokenKind::DotDot => "dotdot",
            TokenKind::Colon => "colon",
            TokenKind::Comma => "comma",
            TokenKind::OpenSquare => "open_square",
            TokenKind::CloseSquare => "close_square",
            TokenKind::OpenRound => "open_round",
            TokenKind::CloseRound => "close_round",
            TokenKind::Question => "question",
            TokenKind::Dash => "dash",
            TokenKind::EndOfString => "end_of_string",
        }
    }
}

impl fmt::Display for TokenKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    text: String,
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// Splits markup into tokens, ending with `EndOfString`.
fn lex(markup: &str) -> Result<Vec<Token>, Error> {
    let bytes = markup.as_bytes();
    let mut tokens: Vec<Token> = Vec::new();
    let mut at = 0usize;
    let byte_at = |index: usize| bytes.get(index).copied();
    let slice = |from: usize, to: usize| markup.get(from..to).unwrap_or_default().to_string();
    let unexpected = |index: usize| {
        let character = markup.get(index..).and_then(|rest| rest.chars().next());
        Error::syntax(format!("Unexpected character {}", character.unwrap_or('\u{fffd}')))
    };
    // The end of a number that starts at `from`: digits, then a point only when digits follow.
    let number_end = |from: usize| {
        let mut end = from;
        if byte_at(end) == Some(b'-') {
            end = end.saturating_add(1);
        }
        while byte_at(end).is_some_and(|b| b.is_ascii_digit()) {
            end = end.saturating_add(1);
        }
        let after_point = end.saturating_add(1);
        if byte_at(end) == Some(b'.') && byte_at(after_point).is_some_and(|b| b.is_ascii_digit()) {
            end = after_point;
            while byte_at(end).is_some_and(|b| b.is_ascii_digit()) {
                end = end.saturating_add(1);
            }
        }
        end
    };
    loop {
        while byte_at(at).is_some_and(is_space_byte) {
            at = at.saturating_add(1);
        }
        let Some(byte) = byte_at(at) else { break };
        let next = byte_at(at.saturating_add(1));
        let simple = |kind: TokenKind| (kind, at.saturating_add(1));
        let (kind, end) = match byte {
            b'|' => simple(TokenKind::Pipe),
            b'.' if next == Some(b'.') => (TokenKind::DotDot, at.saturating_add(2)),
            b'.' => simple(TokenKind::Dot),
            b':' => simple(TokenKind::Colon),
            b',' => simple(TokenKind::Comma),
            b'[' => simple(TokenKind::OpenSquare),
            b']' => simple(TokenKind::CloseSquare),
            b'(' => simple(TokenKind::OpenRound),
            b')' => simple(TokenKind::CloseRound),
            b'?' => simple(TokenKind::Question),
            b'-' if next.is_some_and(|b| b.is_ascii_digit()) => (TokenKind::Number, number_end(at)),
            b'-' => simple(TokenKind::Dash),
            b'=' | b'!' if next == Some(b'=') => (TokenKind::Comparison, at.saturating_add(2)),
            b'=' | b'!' => return Err(unexpected(at)),
            b'<' if matches!(next, Some(b'=' | b'>')) => {
                (TokenKind::Comparison, at.saturating_add(2))
            }
            b'>' if next == Some(b'=') => (TokenKind::Comparison, at.saturating_add(2)),
            b'<' | b'>' => simple(TokenKind::Comparison),
            b'0'..=b'9' => (TokenKind::Number, number_end(at)),
            b'\'' | b'"' => {
                let rest = bytes.get(at.saturating_add(1)..).unwrap_or_default();
                match rest.iter().position(|&b| b == byte) {
                    Some(close) => (TokenKind::String, at.saturating_add(close).saturating_add(2)),
                    None => return Err(unexpected(at)),
                }
            }
            b if b.is_ascii_alphabetic() || b == b'_' => {
                let mut end = at.saturating_add(1);
                while byte_at(end).is_some_and(|b| is_word(b) || b == b'-') {
                    end = end.saturating_add(1);
                }
                if byte_at(end) == Some(b'?') {
                    end = end.saturating_add(1);
                }
                (TokenKind::Id, end)
            }
            _ => return Err(unexpected(at)),
        };
        let text = slice(at, end);
        let after_dot = tokens.last().is_some_and(|last| last.kind == TokenKind::Dot);
        let kind = if kind == TokenKind::Id && text == "contains" && !after_dot {
            TokenKind::Comparison
        } else {
            kind
        };
        tokens.push(Token { kind, text });
        at = end;
    }
    tokens.push(Token { kind: TokenKind::EndOfString, text: String::new() });
    Ok(tokens)
}

/// What the reference says where an expression should start and the markup ends.
fn no_expression() -> Error {
    Error::syntax("[:end_of_string] is not a valid expression")
}

/// The token parser a tag reads its markup with. It mirrors the reference's: an expression
/// comes back as normalised text, which `Expr` then parses.
#[derive(Clone, Debug)]
pub struct Tokens {
    tokens: Vec<Token>,
    at: usize,
    reject_bare_brackets: bool,
}

impl Tokens {
    pub(crate) fn new(markup: &str, reject_bare_brackets: bool) -> Result<Tokens, Error> {
        Ok(Tokens { tokens: lex(markup)?, at: 0, reject_bare_brackets })
    }

    fn peek(&self, ahead: usize) -> Option<&Token> {
        self.tokens.get(self.at.saturating_add(ahead))
    }

    fn advance(&mut self) -> String {
        let text = self.peek(0).map(|token| token.text.clone()).unwrap_or_default();
        self.at = self.at.saturating_add(1);
        text
    }

    /// Whether the next token is of `kind`.
    pub fn look(&self, kind: TokenKind) -> bool {
        self.look_ahead(kind, 0)
    }

    /// Whether the token `ahead` places on is of `kind`.
    pub fn look_ahead(&self, kind: TokenKind, ahead: usize) -> bool {
        self.peek(ahead).is_some_and(|token| token.kind == kind)
    }

    /// Takes the next token, which must be of `kind`.
    pub fn consume(&mut self, kind: TokenKind) -> Result<String, Error> {
        let found = self.peek(0).map_or(TokenKind::EndOfString, |token| token.kind);
        if found != kind {
            return Err(Error::syntax(format!("Expected {kind} but found {found}")));
        }
        Ok(self.advance())
    }

    /// Takes the next token whatever it is.
    pub fn consume_any(&mut self) -> String {
        self.advance()
    }

    /// Takes the next token only when it is of `kind`.
    pub fn accept(&mut self, kind: TokenKind) -> Option<String> {
        self.look(kind).then(|| self.advance())
    }

    /// Takes the next token only when it is the identifier `name`.
    pub fn accept_id(&mut self, name: &str) -> bool {
        let matches =
            self.peek(0).is_some_and(|token| token.kind == TokenKind::Id && token.text == name);
        if matches {
            self.at = self.at.saturating_add(1);
        }
        matches
    }

    /// Fails unless every token has been taken.
    pub fn finish(&mut self) -> Result<(), Error> {
        self.consume(TokenKind::EndOfString).map(drop)
    }

    /// Reads one expression and parses it.
    pub fn expr(&mut self) -> Result<Expr, Error> {
        Expr::parse(&self.expression()?)
    }

    /// Reads one expression and gives it back as text: a literal, a variable with its lookups,
    /// or a range. A tag that needs the text, as `for` does for its loop's name, parses it
    /// with [`Expr::parse`] itself.
    pub fn expression(&mut self) -> Result<String, Error> {
        self.expression_at(0)
    }

    fn expression_at(&mut self, depth: usize) -> Result<String, Error> {
        if depth > MAX_NESTING {
            return Err(nesting_too_deep());
        }
        let deeper = depth.saturating_add(1);
        let Some(token) = self.peek(0).cloned() else {
            return Err(no_expression());
        };
        match token.kind {
            TokenKind::Id => {
                let mut text = self.advance();
                text.push_str(&self.variable_lookups(deeper)?);
                Ok(text)
            }
            TokenKind::OpenSquare => {
                if self.reject_bare_brackets {
                    return Err(Error::syntax(
                        "Bare bracket access is not allowed. Use self['...'] instead",
                    ));
                }
                let mut text = self.advance();
                text.push_str(&self.expression_at(deeper)?);
                text.push_str(&self.consume(TokenKind::CloseSquare)?);
                text.push_str(&self.variable_lookups(deeper)?);
                Ok(text)
            }
            TokenKind::String | TokenKind::Number => Ok(self.advance()),
            TokenKind::OpenRound => {
                self.advance();
                let first = self.expression_at(deeper)?;
                self.consume(TokenKind::DotDot)?;
                let last = self.expression_at(deeper)?;
                self.consume(TokenKind::CloseRound)?;
                Ok(format!("({first}..{last})"))
            }
            TokenKind::EndOfString => Err(no_expression()),
            kind => Err(Error::syntax(format!(
                "[:{kind}, {}] is not a valid expression",
                inspect_str(&Str::new(&token.text))
            ))),
        }
    }

    fn variable_lookups(&mut self, depth: usize) -> Result<String, Error> {
        let mut text = String::new();
        loop {
            if self.look(TokenKind::OpenSquare) {
                text.push_str(&self.advance());
                text.push_str(&self.expression_at(depth)?);
                text.push_str(&self.consume(TokenKind::CloseSquare)?);
            } else if self.look(TokenKind::Dot) {
                text.push_str(&self.advance());
                text.push_str(&self.consume(TokenKind::Id)?);
            } else {
                return Ok(text);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(markup: &str) -> Vec<&'static str> {
        lex(markup).unwrap().iter().map(|token| token.kind.name()).collect()
    }

    #[test]
    fn lexes_like_the_reference() {
        assert_eq!(
            kinds("a.b-c? | f: -1.5, 'x'"),
            [
                "id",
                "dot",
                "id",
                "pipe",
                "id",
                "colon",
                "number",
                "comma",
                "string",
                "end_of_string"
            ]
        );
        assert_eq!(
            kinds("(1..n) contains x.contains"),
            [
                "open_round",
                "number",
                "dotdot",
                "id",
                "close_round",
                "comparison",
                "id",
                "dot",
                "id",
                "end_of_string"
            ]
        );
        assert_eq!(
            kinds("1. - <> <= !="),
            ["number", "dot", "dash", "comparison", "comparison", "comparison", "end_of_string"]
        );
        assert_eq!(lex("a = b").unwrap_err().message(), "Unexpected character =");
        assert_eq!(lex("'open").unwrap_err().message(), "Unexpected character '");
        assert_eq!(lex("é").unwrap_err().message(), "Unexpected character é");
    }

    #[test]
    fn expressions_come_back_as_text() {
        let mut tokens = Tokens::new(" a [ 'b c' ] . d [ 1 ] | x", false).unwrap();
        assert_eq!(tokens.expression().unwrap(), "a['b c'].d[1]");
        assert!(tokens.look(TokenKind::Pipe));
        let mut range = Tokens::new("( 1 .. n.size )", false).unwrap();
        assert_eq!(range.expression().unwrap(), "(1..n.size)");
        let mut bad = Tokens::new("| x", false).unwrap();
        assert_eq!(
            bad.expression().unwrap_err().message(),
            "[:pipe, \"|\"] is not a valid expression"
        );
        let mut bare = Tokens::new("['a']", true).unwrap();
        assert!(bare.expression().unwrap_err().message().starts_with("Bare bracket access"));
    }
}
