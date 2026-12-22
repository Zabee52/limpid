//! `{% render 'name' %}`: renders a partial in a frame of its own. The partial sees the
//! globals and its arguments, and nothing it sets reaches the caller.

use super::include::{PartialArgs, last_segment, legacy_args, token_args};
use crate::error::Error;
use crate::syntax::{TokenKind, legacy};
use crate::value::{self, Items, Value};
use crate::{
    Construct, Context, EnvironmentBuilder, Expr, ForLoop, Grammar, Node, Output, TagParser,
    Template,
};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("render", parse)
}

#[derive(Debug)]
struct Render {
    /// The template name, which must be a quoted string.
    template: Expr,
    args: PartialArgs,
}

fn parse_markup(parser: &TagParser) -> Result<Render, Error> {
    match parser.grammar(Construct::Tag) {
        Grammar::Token => {
            let mut tokens = parser.tokens(parser.markup())?;
            let template = parser.expr(&tokens.consume(TokenKind::String)?)?;
            Ok(Render { template, args: token_args(&mut tokens)? })
        }
        Grammar::Legacy => {
            let matched = legacy::partial_markup(parser.markup(), true).ok_or_else(|| {
                Error::syntax(
                    "Syntax error in tag 'render' - Template name must be a quoted string",
                )
            })?;
            let args = legacy_args(&matched, parser.markup())?;
            Ok(Render { template: parser.expr(matched.template)?, args })
        }
    }
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let render = parse_markup(parser).map_err(|error| parser.markup_error(error))?;
    Ok(Box::new(render))
}

impl Render {
    /// One render of the partial in a new frame. The arguments are evaluated in the caller's.
    fn pass(
        &self,
        partial: &Template,
        variable: Option<(&str, Value)>,
        forloop: Option<&std::sync::Arc<ForLoop>>,
        cx: &mut Context,
        out: &mut Output,
    ) -> Result<(), Error> {
        cx.isolated(|cx| {
            if let Some(forloop) = forloop {
                cx.set("forloop", Value::Object(forloop.clone()));
            }
            for (key, expr) in &self.args.attributes {
                let value = cx.in_caller(|cx| cx.evaluate(expr))?;
                cx.set(key, value);
            }
            if let Some((name, value)) = variable {
                cx.set(name, value);
            }
            partial.render_into(cx, out)
        })?;
        if let Some(forloop) = forloop {
            forloop.increment();
        }
        Ok(())
    }

    fn render_partial(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let Some(Value::Str(name)) = self.template.as_literal() else {
            return Err(Error::internal_with_class("ArgumentError", "ArgumentError"));
        };
        let name = name.to_string_lossy().into_owned();
        let partial = cx.partial(&name)?;
        let variable_name = self.args.alias.as_deref().or_else(|| last_segment(&name));
        let variable = match &self.args.variable {
            Some(expr) => cx.evaluate(expr)?,
            None => Value::Nil,
        };
        // `for` walks anything that can be walked, and renders anything else once.
        let items = match &variable {
            Value::Array(_) | Value::Hash(_) | Value::Range(_) if self.args.for_loop => {
                Some(value::for_items(&variable, 0, None, false, cx)?)
            }
            Value::Object(host) if self.args.for_loop => host.slice(0, None, cx)?.map(Items::List),
            _ => None,
        };
        let named =
            |value: Value| variable_name.filter(|_| !value.is_nil()).map(|name| (name, value));
        match items {
            Some(items) => {
                let forloop = ForLoop::new(name.as_str(), items.len(), Value::Nil);
                for index in 0..items.len() {
                    let Some(item) = items.get(index) else { break };
                    self.pass(&partial, named(item), Some(&forloop), cx, out)?;
                }
                Ok(())
            }
            None => self.pass(&partial, named(variable), None, cx, out),
        }
    }
}

impl Node for Render {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        cx.with_disabled_tags(&["include"], |cx| self.render_partial(cx, out))
    }
}
