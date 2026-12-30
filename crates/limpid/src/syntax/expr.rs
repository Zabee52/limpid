//! The one expression parser, which both grammar families hand an expression's text to, and
//! the three handles a tag holds: `Expr`, `Variable` and `Condition`.

use std::collections::HashMap;
use std::sync::Arc;

use super::legacy;
use super::tokens::{TokenKind, Tokens};
use crate::Environment;
use crate::error::{
    Error, invalid_integer, memory_limits, nesting_too_deep, undefined_drop_method,
    undefined_filter, undefined_variable,
};
use crate::render::{Context, Output};
use crate::value::{
    self, Hash, Int, OrderOp, Range, Str, Value, is_space_byte, string_to_f64, to_liquid,
    to_liquid_value, truthy,
};

/// How deep brackets may nest in one expression.
const MAX_NESTING: usize = 100;

/// A parsed expression: a literal, a variable with its lookups, or a range. Evaluate it with
/// [`Context::evaluate`].
#[derive(Clone, Debug)]
pub struct Expr(Arc<Node>);

#[derive(Debug)]
enum Node {
    Literal(Value),
    Lookup { name: Name, lookups: Vec<Segment> },
    Range { start: Expr, end: Expr },
}

#[derive(Debug)]
enum Name {
    /// Markup with nothing in it to look up, such as `%`.
    Missing,
    Plain(Value),
    /// `[expression]` in first place: the variable whose name the expression gives.
    Dynamic(Expr),
}

#[derive(Debug)]
struct Segment {
    key: Expr,
    /// Written after a dot and named `size`, `first` or `last`.
    command: bool,
}

impl Expr {
    /// The expression that evaluates to `value`.
    pub fn literal(value: Value) -> Expr {
        Expr(Arc::new(Node::Literal(value)))
    }

    /// Parses an expression's text the way the reference's `Expression.parse` does. Text that
    /// is no literal and no range is a variable lookup, whatever it holds.
    pub fn parse(markup: &str) -> Result<Expr, Error> {
        parse_at(markup, 0)
    }

    /// The literal this expression is, when it is one.
    pub fn as_literal(&self) -> Option<&Value> {
        match &*self.0 {
            Node::Literal(value) => Some(value),
            _ => None,
        }
    }

    /// Whether this is a range with a bound that is looked up when it is evaluated. A range
    /// between two literals is a literal.
    pub fn is_range(&self) -> bool {
        matches!(&*self.0, Node::Range { .. })
    }

    pub(crate) fn evaluate(&self, cx: &mut Context) -> Result<Value, Error> {
        match &*self.0 {
            Node::Literal(value) => Ok(value.clone()),
            Node::Range { start, end } => {
                let begin = range_bound(&start.evaluate(cx)?, cx)?;
                let end = range_bound(&end.evaluate(cx)?, cx)?;
                Ok(Value::from(Range { begin, end: Some(end), exclusive: false }))
            }
            Node::Lookup { name, lookups } => {
                let mut object = match name {
                    Name::Missing => cx.find_variable(&Value::Nil)?,
                    Name::Plain(name) => cx.find_variable(name)?,
                    Name::Dynamic(expr) => {
                        let key = expr.evaluate(cx)?;
                        cx.find_variable(&key)?
                    }
                };
                for segment in lookups {
                    let evaluated;
                    let key = match segment.key.as_literal() {
                        Some(key @ Value::Str(_)) => key,
                        _ => {
                            evaluated = to_liquid_value(segment.key.evaluate(cx)?, cx)?;
                            &evaluated
                        }
                    };
                    match value::lookup(&object, key, segment.command, cx)? {
                        Some(found) => object = to_liquid(found, cx)?,
                        None if cx.strict_variables() => {
                            let key = value::to_s(key, cx)?;
                            let key = key.to_string_lossy();
                            // Only a drop has methods to miss: a time and a date have
                            // no `[]`, like the values that are no objects.
                            return Err(match object {
                                Value::Object(_) if value::has_subscript(&object) => {
                                    undefined_drop_method(&key)
                                }
                                _ => undefined_variable(&key),
                            });
                        }
                        None => return Ok(Value::Nil),
                    }
                }
                Ok(object)
            }
        }
    }
}

/// A bound of a range written with variables: an integer as it is, nil and text through Ruby's
/// `to_i`, and anything else through the strict conversion.
fn range_bound(value: &Value, cx: &mut Context) -> Result<Int, Error> {
    match value {
        Value::Int(n) => Ok(n.clone()),
        Value::Nil | Value::Str(_) => value::to_i(value)?.ok_or_else(invalid_integer),
        other => value::to_integer(other, cx),
    }
}

fn literal(value: Value) -> Expr {
    Expr::literal(value)
}

fn parse_at(markup: &str, depth: usize) -> Result<Expr, Error> {
    if depth > MAX_NESTING {
        return Err(nesting_too_deep());
    }
    let markup = markup.trim_matches(|c: char| c.is_ascii() && value::is_strip_byte(c as u8));
    let bytes = markup.as_bytes();
    let quoted = |quote: u8| bytes.first() == Some(&quote) && bytes.last() == Some(&quote);
    if quoted(b'"') || quoted(b'\'') {
        let end = bytes.len().saturating_sub(1).max(1);
        return Ok(literal(Value::str(markup.get(1..end).unwrap_or_default())));
    }
    match markup {
        "" | "nil" | "null" => return Ok(literal(Value::Nil)),
        "true" => return Ok(literal(Value::Bool(true))),
        "false" => return Ok(literal(Value::Bool(false))),
        "blank" | "empty" => return Ok(literal(Value::str(""))),
        _ => {}
    }
    if let Some((start, end)) = range_parts(markup) {
        return parse_range(start, end, depth);
    }
    if let Some(number) = parse_number(markup)? {
        return Ok(literal(number));
    }
    parse_lookup(markup, depth)
}

/// The reference's range pattern, `/\A\(\s*(?>(\S+)\s*\.\.)\s*(\S+)\s*\)\z/`: the texts of the
/// two bounds.
fn range_parts(markup: &str) -> Option<(&str, &str)> {
    let inner = markup.strip_prefix('(')?.strip_suffix(')')?;
    let inner = inner.trim_start_matches(|c: char| c.is_ascii() && is_space_byte(c as u8));
    let is_space = |c: char| c.is_ascii() && is_space_byte(c as u8);
    let run_end = inner.find(is_space).unwrap_or(inner.len());
    let run = inner.get(..run_end)?;
    let after_run = inner.get(run_end..)?.trim_start_matches(is_space);
    // The first bound is the longest stretch of the run that two dots follow.
    let (start, rest) = if !run.is_empty() && after_run.starts_with("..") {
        (run, after_run.get(2..)?)
    } else {
        let split = run
            .char_indices()
            .rev()
            .map(|(at, _)| at)
            .find(|&at| at > 0 && run.get(at..).is_some_and(|rest| rest.starts_with("..")))?;
        (run.get(..split)?, inner.get(split.saturating_add(2)..)?)
    };
    let end = rest.trim_matches(is_space);
    (!end.is_empty() && !end.contains(is_space)).then_some((start, end))
}

fn parse_range(start_markup: &str, end_markup: &str, depth: usize) -> Result<Expr, Error> {
    let deeper = depth.saturating_add(1);
    let start = parse_at(start_markup, deeper)?;
    let end = parse_at(end_markup, deeper)?;
    match (start.as_literal(), end.as_literal()) {
        (Some(start_value), Some(end_value)) => {
            let bound = |value: &Value, markup: &str| {
                value::to_i(value)?.ok_or_else(|| {
                    Error::syntax(format!("Invalid expression type '{markup}' in range expression"))
                })
            };
            let begin = bound(start_value, start_markup)?;
            let end = bound(end_value, end_markup)?;
            Ok(literal(Value::from(Range { begin, end: Some(end), exclusive: false })))
        }
        _ => Ok(Expr(Arc::new(Node::Range { start, end }))),
    }
}

/// A number the way the reference reads one: an integer, a float, or digits and dots that
/// Ruby's `to_f` makes a float of. An integer with more digits than the engine holds is the
/// error it is everywhere else, `Memory limits exceeded`, and not a float.
fn parse_number(markup: &str) -> Result<Option<Value>, Error> {
    let bytes = markup.as_bytes();
    let digits = markup.strip_prefix('-').unwrap_or(markup);
    let all_digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if all_digits(digits) {
        return Int::parse(markup).map(|n| Some(Value::Int(n))).ok_or_else(memory_limits);
    }
    if let Some((whole, fraction)) = digits.split_once('.')
        && all_digits(whole)
        && all_digits(fraction)
    {
        return Ok(Some(Value::Float(string_to_f64(bytes))));
    }
    let Some((first, rest)) = bytes.split_first() else {
        return Ok(None);
    };
    let starts_as_number = match first {
        b'-' => rest.first().is_some_and(u8::is_ascii_digit),
        other => other.is_ascii_digit(),
    };
    let only_digits_and_dots = rest.iter().all(|b| b.is_ascii_digit() || *b == b'.');
    Ok((starts_as_number && only_digits_and_dots).then(|| Value::Float(string_to_f64(bytes))))
}

/// Where the balanced bracket group that opens at each `[` ends, found in one pass, so that
/// markup full of brackets that never close is not read once for each of them. A `]` with
/// nothing open is skipped, and a `[` that never closes has no entry.
fn bracket_groups(bytes: &[u8]) -> HashMap<usize, usize> {
    let mut open = Vec::new();
    let mut groups = HashMap::new();
    for (at, byte) in bytes.iter().enumerate() {
        match byte {
            b'[' => open.push(at),
            b']' => {
                if let Some(start) = open.pop() {
                    groups.insert(start, at.saturating_add(1));
                }
            }
            _ => {}
        }
    }
    groups
}

/// The reference's `VariableParser` scanned over the markup: bracket groups and runs of word
/// characters and dashes, each run with an optional `?`. Everything between them is skipped.
fn lookup_pieces(markup: &str) -> Vec<&str> {
    let bytes = markup.as_bytes();
    let is_segment = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    let groups = bracket_groups(bytes);
    let mut pieces = Vec::new();
    let mut at = 0usize;
    while let Some(&byte) = bytes.get(at) {
        let end = if byte == b'[' {
            groups.get(&at).copied()
        } else if is_segment(byte) {
            let mut end = at.saturating_add(1);
            while bytes.get(end).copied().is_some_and(is_segment) {
                end = end.saturating_add(1);
            }
            if bytes.get(end) == Some(&b'?') {
                end = end.saturating_add(1);
            }
            Some(end)
        } else {
            None
        };
        match end {
            Some(end) => {
                pieces.extend(markup.get(at..end));
                at = end;
            }
            None => at = at.saturating_add(1),
        }
    }
    pieces
}

fn bracketed(piece: &str) -> Option<&str> {
    piece.strip_prefix('[')?.strip_suffix(']')
}

fn parse_lookup(markup: &str, depth: usize) -> Result<Expr, Error> {
    let deeper = depth.saturating_add(1);
    let mut pieces = lookup_pieces(markup).into_iter();
    let name = match pieces.next() {
        None => Name::Missing,
        Some(piece) => match bracketed(piece) {
            Some(inner) => Name::Dynamic(parse_at(inner, deeper)?),
            None => Name::Plain(Value::str(piece)),
        },
    };
    let lookups = pieces
        .map(|piece| {
            Ok(match bracketed(piece) {
                Some(inner) => Segment { key: parse_at(inner, deeper)?, command: false },
                None => Segment {
                    key: literal(Value::str(piece)),
                    command: matches!(piece, "size" | "first" | "last"),
                },
            })
        })
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(Expr(Arc::new(Node::Lookup { name, lookups })))
}

/// One filter in a chain: its name and its arguments.
#[derive(Clone, Debug)]
struct FilterCall {
    name: String,
    positional: Vec<Expr>,
    /// In the order first written, each key once: see [`keyword_pairs`].
    keywords: Vec<(String, Expr)>,
}

/// Folds `key: value` pairs as written into what a Ruby hash keeps of them: a key written
/// twice keeps its first place and its last value. A filter's keyword arguments and the
/// attributes of `include` and `render` go through it, in one pass however many there are.
pub fn keyword_pairs(written: Vec<(String, Expr)>) -> Vec<(String, Expr)> {
    let mut places: HashMap<String, usize> = HashMap::with_capacity(written.len());
    let mut pairs: Vec<(String, Expr)> = Vec::with_capacity(written.len());
    for (key, value) in written {
        match places.get(&key).and_then(|&place| pairs.get_mut(place)) {
            Some(pair) => pair.1 = value,
            None => {
                places.insert(key.clone(), pairs.len());
                pairs.push((key, value));
            }
        }
    }
    pairs
}

/// What `{{ }}`, `echo` and the right side of `assign` hold: an expression and the filters it
/// goes through. Evaluate it with [`Variable::evaluate`].
#[derive(Clone, Debug)]
pub struct Variable {
    name: Expr,
    filters: Vec<FilterCall>,
}

impl Variable {
    /// Parses output markup with the token grammar. `strict2` accepts a filter with a colon
    /// and no arguments and a comma after the last argument, and rejects bare brackets.
    pub(crate) fn parse(
        markup: &str,
        strict2: bool,
        registry: Option<&Environment>,
    ) -> Result<Variable, Error> {
        let mut tokens = Tokens::new(markup, strict2)?;
        let mut variable = Variable { name: literal(Value::Nil), filters: Vec::new() };
        if tokens.look(TokenKind::EndOfString) {
            return Ok(variable);
        }
        variable.name = Expr::parse(&tokens.expression()?)?;
        while tokens.accept(TokenKind::Pipe).is_some() {
            let name = tokens.consume(TokenKind::Id)?;
            if registry.is_some_and(|env| !env.has_filter(&name)) {
                return Err(undefined_filter(&name));
            }
            let mut call = FilterCall { name, positional: Vec::new(), keywords: Vec::new() };
            if tokens.accept(TokenKind::Colon).is_some() {
                if strict2 {
                    let at_end = |tokens: &Tokens| {
                        tokens.look(TokenKind::Pipe) || tokens.look(TokenKind::EndOfString)
                    };
                    if !at_end(&tokens) {
                        strict2_argument(&mut tokens, &mut call)?;
                    }
                    while tokens.accept(TokenKind::Comma).is_some() && !at_end(&tokens) {
                        strict2_argument(&mut tokens, &mut call)?;
                    }
                } else {
                    strict_argument(&mut tokens, &mut call)?;
                    while tokens.accept(TokenKind::Comma).is_some() {
                        strict_argument(&mut tokens, &mut call)?;
                    }
                }
            }
            call.keywords = keyword_pairs(call.keywords);
            variable.filters.push(call);
        }
        tokens.finish()?;
        Ok(variable)
    }

    /// The value of the expression after every filter, the render's `global_filter` last.
    pub fn evaluate(&self, cx: &mut Context) -> Result<Value, Error> {
        let mut value = self.name.evaluate(cx)?;
        for call in &self.filters {
            let mut args = Vec::with_capacity(
                call.positional.len().saturating_add(usize::from(!call.keywords.is_empty())),
            );
            for expr in &call.positional {
                args.push(expr.evaluate(cx)?);
            }
            if !call.keywords.is_empty() {
                let mut keywords = Hash::new();
                for (key, expr) in &call.keywords {
                    keywords.insert(Value::str(key), expr.evaluate(cx)?);
                }
                args.push(Value::from(keywords));
            }
            value = cx.invoke(&call.name, value, &args)?;
        }
        cx.apply_global_filter(value)
    }

    /// Interpolations and `echo` filter the value at the write. `assign` only evaluates it.
    pub(crate) fn write(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let value = self.evaluate(cx)?;
        let value = cx.apply_output_filter(value)?;
        value::write(&value, cx, out)
    }
}

fn strict2_argument(tokens: &mut Tokens, call: &mut FilterCall) -> Result<(), Error> {
    if tokens.look(TokenKind::Id) && tokens.look_ahead(TokenKind::Colon, 1) {
        let key = tokens.consume(TokenKind::Id)?;
        tokens.consume(TokenKind::Colon)?;
        let value = Expr::parse(&tokens.expression()?)?;
        call.keywords.push((key, value));
    } else {
        call.positional.push(Expr::parse(&tokens.expression()?)?);
    }
    Ok(())
}

/// `strict` rebuilds an argument as text and lets the legacy attribute pattern decide whether
/// it is a keyword, so a key the pattern does not accept, such as `key?`, is positional.
fn strict_argument(tokens: &mut Tokens, call: &mut FilterCall) -> Result<(), Error> {
    let mut text = String::new();
    if tokens.look(TokenKind::Id) && tokens.look_ahead(TokenKind::Colon, 1) {
        text.push_str(&tokens.consume_any());
        text.push_str(&tokens.consume_any());
        text.push(' ');
    }
    text.push_str(&tokens.expression()?);
    match legacy::just_attribute(&text) {
        Some((key, value)) => call.keywords.push((key.to_string(), Expr::parse(value)?)),
        None => call.positional.push(Expr::parse(&text)?),
    }
    Ok(())
}

/// One side of a comparison: an expression, or one of the two literals that test a value
/// instead of standing for one.
#[derive(Clone, Debug)]
pub enum Operand {
    Expr(Expr),
    Blank,
    Empty,
}

impl Operand {
    /// Parses an operand's text. `blank` and `empty` are the tests here, and the empty string
    /// everywhere else.
    pub fn parse(markup: &str) -> Result<Operand, Error> {
        Ok(match markup {
            "blank" => Operand::Blank,
            "empty" => Operand::Empty,
            other => Operand::Expr(Expr::parse(other)?),
        })
    }

    fn evaluate(&self, cx: &mut Context) -> Result<Evaluated, Error> {
        Ok(match self {
            Operand::Expr(expr) => Evaluated::Value(expr.evaluate(cx)?),
            Operand::Blank => Evaluated::Blank,
            Operand::Empty => Evaluated::Empty,
        })
    }
}

enum Evaluated {
    Value(Value),
    Blank,
    Empty,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operator {
    Equal,
    NotEqual,
    Order(OrderOp),
    Contains,
}

impl Operator {
    fn parse(text: &str) -> Option<Operator> {
        Some(match text {
            "==" => Operator::Equal,
            "!=" | "<>" => Operator::NotEqual,
            "<" => Operator::Order(OrderOp::Less),
            ">" => Operator::Order(OrderOp::Greater),
            "<=" => Operator::Order(OrderOp::LessOrEqual),
            ">=" => Operator::Order(OrderOp::GreaterOrEqual),
            "contains" => Operator::Contains,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
struct Comparison {
    left: Operand,
    right: Option<(Operator, Operand)>,
}

impl Comparison {
    fn parse(tokens: &mut Tokens) -> Result<Comparison, Error> {
        let left = Operand::parse(&tokens.expression()?)?;
        let right = match tokens.accept(TokenKind::Comparison) {
            Some(text) => {
                let operator = Operator::parse(&text)
                    .ok_or_else(|| Error::argument(format!("Unknown operator {text}")))?;
                Some((operator, Operand::parse(&tokens.expression()?)?))
            }
            None => None,
        };
        Ok(Comparison { left, right })
    }

    /// The value of the comparison, or of the lone operand when there is no operator.
    fn evaluate(&self, cx: &mut Context) -> Result<Value, Error> {
        let left = self.left.evaluate(cx)?;
        let Some((operator, right)) = &self.right else {
            // A lone `blank` or `empty` is an object to the reference, and so is true.
            return Ok(match left {
                Evaluated::Value(value) => value,
                Evaluated::Blank | Evaluated::Empty => Value::Bool(true),
            });
        };
        let left = materialize(left, cx)?;
        let right = materialize(right.evaluate(cx)?, cx)?;
        let result = match operator {
            Operator::Equal => equal(&left, &right, cx)?,
            Operator::NotEqual => !equal(&left, &right, cx)?,
            Operator::Order(op) => match (&left, &right) {
                (Evaluated::Value(a), Evaluated::Value(b)) => value::order(a, b, *op, cx)?,
                _ => false,
            },
            Operator::Contains => match (&left, &right) {
                (Evaluated::Value(a), Evaluated::Value(b)) => value::contains(a, b, cx)?,
                // The literals print as the empty string, which every string contains.
                (Evaluated::Value(Value::Str(_)), _) => true,
                _ => false,
            },
        };
        Ok(Value::Bool(result))
    }
}

fn materialize(operand: Evaluated, cx: &mut Context) -> Result<Evaluated, Error> {
    Ok(match operand {
        Evaluated::Value(value) => Evaluated::Value(to_liquid_value(value, cx)?),
        other => other,
    })
}

fn equal(left: &Evaluated, right: &Evaluated, cx: &mut Context) -> Result<bool, Error> {
    Ok(match (left, right) {
        (Evaluated::Value(a), Evaluated::Value(b)) => value::loose_eq(a, b, cx)?,
        (Evaluated::Blank, Evaluated::Value(value))
        | (Evaluated::Value(value), Evaluated::Blank) => value::is_blank(value, cx)?,
        (Evaluated::Empty, Evaluated::Value(value))
        | (Evaluated::Value(value), Evaluated::Empty) => value::is_empty(value, cx)?,
        _ => false,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Logic {
    And,
    Or,
}

/// What `if`, `unless` and `when` test: comparisons joined by `and` and `or`. There is no
/// precedence. The chain is read from the left and stops at the first comparison that decides
/// it, which groups `a and b or c` as `a and (b or c)`.
#[derive(Clone, Debug)]
pub struct Condition {
    first: Comparison,
    rest: Vec<(Logic, Comparison)>,
}

impl Condition {
    /// Reads a whole condition from the tokens.
    pub fn parse(tokens: &mut Tokens) -> Result<Condition, Error> {
        let first = Comparison::parse(tokens)?;
        let mut rest = Vec::new();
        loop {
            let logic = if tokens.accept_id("and") {
                Logic::And
            } else if tokens.accept_id("or") {
                Logic::Or
            } else {
                break;
            };
            rest.push((logic, Comparison::parse(tokens)?));
        }
        Ok(Condition { first, rest })
    }

    /// `left == right`, the test of one `when` value.
    pub fn equality(left: Expr, right: Operand) -> Condition {
        let comparison =
            Comparison { left: Operand::Expr(left), right: Some((Operator::Equal, right)) };
        Condition { first: comparison, rest: Vec::new() }
    }

    /// Whether the condition holds.
    pub fn evaluate(&self, cx: &mut Context) -> Result<bool, Error> {
        let mut result = self.first.evaluate(cx)?;
        for (logic, comparison) in &self.rest {
            let holds = truthy(&to_liquid_value(result.clone(), cx)?);
            if holds == (*logic == Logic::Or) {
                break;
            }
            result = comparison.evaluate(cx)?;
        }
        Ok(truthy(&to_liquid_value(result, cx)?))
    }
}

/// The key a `cycle` without a name shares its position under: how Ruby prints the list of
/// its values. `None` when a value is not a literal, since then every tag has its own key.
pub fn literal_list_key(values: &[Expr]) -> Option<Str> {
    let mut text = String::from("[");
    for (at, value) in values.iter().enumerate() {
        if at > 0 {
            text.push_str(", ");
        }
        match value.as_literal()? {
            Value::Nil => text.push_str("nil"),
            Value::Bool(b) => text.push_str(if *b { "true" } else { "false" }),
            Value::Int(n) => text.push_str(&n.to_string()),
            Value::Float(f) => text.push_str(&value::float_to_s(*f)),
            Value::Str(s) => text.push_str(&value::inspect_str(s)),
            Value::Range(range) => {
                text.push_str(&range.begin.to_string());
                text.push_str("..");
                text.push_str(&range.end.as_ref().map(Int::to_string).unwrap_or_default());
            }
            _ => return None,
        }
    }
    text.push(']');
    Some(Str::from(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn literal_of(markup: &str) -> Option<Value> {
        Expr::parse(markup).unwrap().as_literal().cloned()
    }

    #[test]
    fn literals() {
        assert!(matches!(literal_of("nil"), Some(Value::Nil)));
        assert!(matches!(literal_of(" 'a b' "), Some(Value::Str(s)) if s.as_bytes() == b"a b"));
        assert!(matches!(literal_of("\""), Some(Value::Str(s)) if s.is_empty()));
        assert!(matches!(literal_of("-12"), Some(Value::Int(n)) if n == Int::from(-12)));
        assert!(matches!(literal_of("1.5"), Some(Value::Float(f)) if f == 1.5));
        assert!(matches!(literal_of("1.2.3"), Some(Value::Float(f)) if f == 1.2));
        assert!(matches!(literal_of("blank"), Some(Value::Str(s)) if s.is_empty()));
        assert!(literal_of("x").is_none());
        assert!(literal_of("-x").is_none());
    }

    #[test]
    fn ranges() {
        assert_eq!(range_parts("(1..5)"), Some(("1", "5")));
        assert_eq!(range_parts("( a.b .. c )"), Some(("a.b", "c")));
        assert_eq!(range_parts("(1...5)"), Some(("1.", "5")));
        assert_eq!(range_parts("(1 .. 2 3)"), None);
        assert!(matches!(literal_of("(1..3)"), Some(Value::Range(r)) if r.len() == Some(3)));
        assert!(literal_of("(1..n)").is_none());
        assert!(
            Expr::parse("(true..3)")
                .unwrap_err()
                .message()
                .contains("Invalid expression type 'true'")
        );
    }

    #[test]
    fn lookups_are_scanned() {
        assert_eq!(
            lookup_pieces("a.b['c d'][e[0]].size?"),
            ["a", "b", "['c d']", "[e[0]]", "size?"]
        );
        assert_eq!(lookup_pieces("a[b"), ["a", "b"]);
        assert_eq!(lookup_pieces("%"), Vec::<&str>::new());
    }
}
