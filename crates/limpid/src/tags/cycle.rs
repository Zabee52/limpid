//! `{% cycle a, b, c %}`: writes its values in turn, one per render of the tag.
//!
//! Tags of one group share the turn. `{% cycle name: a, b %}` names its group, by whatever
//! the name evaluates to. Without a name the group is the list of values as the reference
//! prints it, which is its key in the registers: `["a", "b"]` for literals, so that every
//! cycle through the same literals is one group, and a text with an object's address in it
//! for anything looked up, so that the group is as wide as that object is shared.

use std::collections::HashMap;
use std::sync::Arc;

use crate::error::Error;
use crate::syntax::{TokenKind, Tokens, legacy, literal_list_key};
use crate::value::{self, Hash, Int, Value};
use crate::{Construct, Context, EnvironmentBuilder, Expr, Grammar, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("cycle", parse)
}

#[derive(Debug)]
struct Cycle {
    group: Group,
    values: Vec<Expr>,
}

/// What tells one group of cycles from another.
#[derive(Debug)]
enum Group {
    /// A name, evaluated on every render.
    Named(Expr),
    /// The printed list of literal values. A named cycle whose name is this very text is in
    /// the group too.
    Literals(Value),
    /// The printed list of values when one of them is looked up.
    Objects(Arc<[Identity]>),
}

/// One value of an unnamed group, as far as the reference's printed list tells it from
/// another.
#[derive(Debug, PartialEq, Eq, Hash)]
enum Identity {
    /// A literal, as Ruby inspects it.
    Literal(String),
    /// A range with a bound that is looked up. The reference keeps one object for each text
    /// of an expression, so two cycles that write the same range share it.
    Range(String),
    /// A variable. The reference copies it for each tag, so no other tag has this one.
    Lookup(u64),
}

/// Where each group stands. Per frame, as the reference keeps it in the registers.
#[derive(Default)]
struct Positions {
    /// By the value of a name, or the text of a list of literals.
    by_value: Hash,
    by_object: HashMap<Arc<[Identity]>, usize>,
}

enum Key {
    Value(Value),
    Object(Arc<[Identity]>),
}

impl Positions {
    fn get(&self, key: &Key) -> usize {
        let position = match key {
            Key::Value(value) => {
                self.by_value.get(value).and_then(Value::as_int).and_then(Int::as_usize)
            }
            Key::Object(identities) => self.by_object.get(identities).copied(),
        };
        position.unwrap_or(0)
    }

    fn set(&mut self, key: Key, position: usize) {
        match key {
            Key::Value(value) => self.by_value.insert(value, Value::from(position)),
            Key::Object(identities) => {
                self.by_object.insert(identities, position);
            }
        }
    }
}

/// The markup as written: the name when there is one, and each value with its text.
struct Markup {
    name: Option<Expr>,
    values: Vec<(Expr, String)>,
}

fn syntax_error() -> Error {
    Error::syntax("Syntax Error in 'cycle' - Valid syntax: cycle [name :] var [, var2, var3 ...]")
}

fn token_value(parser: &TagParser, tokens: &mut Tokens) -> Result<(Expr, String), Error> {
    let text = tokens.expression()?;
    Ok((parser.expr(&text)?, text))
}

/// `[name:] expression (, expression)*`, with a comma allowed after the last value.
fn parse_tokens(parser: &TagParser) -> Result<Markup, Error> {
    let mut tokens = parser.tokens(parser.markup())?;
    if tokens.look(TokenKind::EndOfString) {
        return Err(syntax_error());
    }
    let first = token_value(parser, &mut tokens)?;
    let mut markup = Markup { name: None, values: Vec::new() };
    if tokens.accept(TokenKind::Colon).is_some() {
        markup.name = Some(first.0);
        markup.values.push(token_value(parser, &mut tokens)?);
    } else {
        markup.values.push(first);
    }
    while tokens.accept(TokenKind::Comma).is_some() && !tokens.look(TokenKind::EndOfString) {
        markup.values.push(token_value(parser, &mut tokens)?);
    }
    tokens.finish()?;
    Ok(markup)
}

/// The reference's patterns: a quoted fragment and a colon name the group, and the values are
/// the first quoted fragment between each two commas.
fn parse_legacy(parser: &TagParser) -> Result<Markup, Error> {
    let markup = parser.markup();
    if let Some((name, values)) = legacy::named_cycle(markup) {
        let values = legacy_values(parser, values)?;
        Ok(Markup { name: Some(parser.expr(name)?), values })
    } else if legacy::starts_with_fragment(markup) {
        Ok(Markup { name: None, values: legacy_values(parser, markup)? })
    } else {
        Err(syntax_error())
    }
}

fn legacy_values(parser: &TagParser, text: &str) -> Result<Vec<(Expr, String)>, Error> {
    let mut values = Vec::new();
    for piece in text.split(',') {
        let Some(fragment) = legacy::first_fragment(piece) else { continue };
        let value = parser.expr(fragment)?;
        // The reference drops what parsed to nil from its list, which is a literal nil.
        if !value.as_literal().is_some_and(Value::is_nil) {
            values.push((value, fragment.to_string()));
        }
    }
    Ok(values)
}

/// The group of a cycle without a name.
fn unnamed_group(values: &[(Expr, String)], id: u64) -> Group {
    let exprs: Vec<Expr> = values.iter().map(|(value, _)| value.clone()).collect();
    if let Some(list) = literal_list_key(&exprs) {
        return Group::Literals(Value::Str(list));
    }
    let identity =
        |(value, text): &(Expr, String)| match literal_list_key(std::slice::from_ref(value)) {
            Some(literal) => Identity::Literal(literal.to_string_lossy().into_owned()),
            None if value.is_range() => Identity::Range(text.clone()),
            None => Identity::Lookup(id),
        };
    Group::Objects(values.iter().map(identity).collect())
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let markup = match parser.grammar(Construct::Tag) {
        Grammar::Token => parse_tokens(parser),
        Grammar::Legacy => parse_legacy(parser),
    };
    let markup = markup.map_err(|error| parser.markup_error(error))?;
    let group = match markup.name {
        Some(name) => Group::Named(name),
        None => unnamed_group(&markup.values, parser.id()),
    };
    let values = markup.values.into_iter().map(|(value, _)| value).collect();
    Ok(Box::new(Cycle { group, values }))
}

impl Node for Cycle {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let key = match &self.group {
            Group::Named(name) => Key::Value(cx.evaluate(name)?),
            Group::Literals(list) => Key::Value(list.clone()),
            Group::Objects(identities) => Key::Object(identities.clone()),
        };
        // Another tag of the group may have more values than this one. A turn beyond the
        // last value writes nothing, and the next one starts over.
        let position = cx.state::<Positions>().get(&key);
        let value = match self.values.get(position) {
            Some(value) => cx.evaluate(value)?,
            None => Value::Nil,
        };
        let value = cx.apply_output_filter(value)?;
        // The reference joins an array and prints anything else with Ruby's own `to_s`, which
        // is what joining the value alone does.
        let text = value::ruby_join(std::slice::from_ref(&value), cx)?;
        out.write(&text)?;
        let next = position.saturating_add(1);
        cx.state::<Positions>().set(key, if next >= self.values.len() { 0 } else { next });
        Ok(())
    }
}
