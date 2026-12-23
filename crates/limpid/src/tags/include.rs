//! `{% include 'name' %}`: renders a partial in the caller's frame, so the partial sees and
//! sets the caller's variables. `render` shares the argument parsing below.

use crate::error::{Error, ErrorKind};
use crate::syntax::{TokenKind, Tokens, keyword_pairs, legacy};
use crate::value::Value;
use crate::{Construct, Context, EnvironmentBuilder, Expr, Grammar, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("include", parse)
}

/// What follows the template name in `include` and `render`.
#[derive(Debug)]
pub(super) struct PartialArgs {
    /// `with expression` or `for expression`.
    pub variable: Option<Expr>,
    /// Whether the keyword was `for`.
    pub for_loop: bool,
    /// `as name`: what the variable is called inside the partial.
    pub alias: Option<String>,
    /// `key: value` pairs. A key written twice keeps its first place and last value.
    pub attributes: Vec<(String, Expr)>,
}

/// The expression after `with` or `for`, as the reference keeps it: it tests what it parsed
/// for truth, and the literals `nil`, `null` and `false` parse to Ruby's nil and false. So one
/// of them there is a clause that was not written, though a variable that holds nil is not.
fn written(variable: Expr) -> Option<Expr> {
    match variable.as_literal() {
        Some(Value::Nil | Value::Bool(false)) => None,
        _ => Some(variable),
    }
}

/// Reads the arguments under the token grammar, after the template name, to the end.
pub(super) fn token_args(tokens: &mut Tokens) -> Result<PartialArgs, Error> {
    let for_loop = tokens.accept_id("for");
    let variable =
        if for_loop || tokens.accept_id("with") { written(tokens.expr()?) } else { None };
    let alias = if tokens.accept_id("as") { Some(tokens.consume(TokenKind::Id)?) } else { None };
    tokens.accept(TokenKind::Comma);
    let mut attributes = Vec::new();
    while tokens.look(TokenKind::Id) {
        let key = tokens.consume_any();
        tokens.consume(TokenKind::Colon)?;
        attributes.push((key, tokens.expr()?));
        tokens.accept(TokenKind::Comma);
    }
    tokens.finish()?;
    Ok(PartialArgs { variable, for_loop, alias, attributes: keyword_pairs(attributes) })
}

/// Reads the arguments under the legacy grammar from what its pattern matched.
pub(super) fn legacy_args(
    matched: &legacy::PartialMarkup,
    markup: &str,
) -> Result<PartialArgs, Error> {
    let variable = matched.with.map(|(_, text)| Expr::parse(text)).transpose()?.and_then(written);
    let mut attributes = Vec::new();
    for (key, value) in legacy::attributes(markup) {
        attributes.push((key.to_string(), Expr::parse(value)?));
    }
    Ok(PartialArgs {
        variable,
        for_loop: matched.with.is_some_and(|(keyword, _)| keyword == "for"),
        alias: matched.alias.map(str::to_string),
        attributes: keyword_pairs(attributes),
    })
}

/// The name a partial's variable gets when there is no `as`: the last part of its path.
pub(super) fn last_segment(name: &str) -> Option<&str> {
    name.trim_end_matches('/').rsplit('/').next().filter(|segment| !segment.is_empty())
}

#[derive(Debug)]
struct Include {
    template: Expr,
    args: PartialArgs,
}

fn parse_markup(parser: &TagParser) -> Result<Include, Error> {
    match parser.grammar(Construct::Tag) {
        Grammar::Token => {
            let mut tokens = parser.tokens(parser.markup())?;
            Ok(Include { template: tokens.expr()?, args: token_args(&mut tokens)? })
        }
        Grammar::Legacy => {
            let matched = legacy::partial_markup(parser.markup(), false).ok_or_else(|| {
                Error::syntax(
                    "Error in tag 'include' - Valid syntax: include '[template]' (with|for) [object|collection]",
                )
            })?;
            let args = legacy_args(&matched, parser.markup())?;
            Ok(Include { template: Expr::parse(matched.template)?, args })
        }
    }
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let include = parse_markup(parser).map_err(|error| parser.markup_error(error))?;
    Ok(Box::new(include))
}

impl Node for Include {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let Value::Str(name) = cx.evaluate(&self.template)? else {
            return Err(Error::argument("Argument error in tag 'include' - Illegal template name"));
        };
        let name = name.to_string_lossy().into_owned();
        let partial = cx.partial(&name)?;
        let variable_name = self.args.alias.as_deref().or_else(|| last_segment(&name));
        let variable = match &self.args.variable {
            Some(expr) => cx.evaluate(expr)?,
            // Without `with`, the variable named like the template. Not finding it is no error.
            None => match cx.get(&name) {
                Err(error) if error.kind() == ErrorKind::UndefinedVariable => Value::Nil,
                found => found?,
            },
        };
        cx.scoped(|cx| {
            for (key, expr) in &self.args.attributes {
                let value = cx.evaluate(expr)?;
                cx.set_local(key, value);
            }
            let passes = match &variable {
                Value::Array(items) => items.as_slice(),
                other => std::slice::from_ref(other),
            };
            for item in passes {
                if let Some(variable_name) = variable_name {
                    cx.set_local(variable_name, item.clone());
                }
                partial.render_into(cx, out)?;
            }
            Ok(())
        })
    }
}
