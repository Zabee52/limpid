//! `{% for item in collection %}` with `{% else %}`, `limit`, `offset` and `reversed`.

use std::collections::HashMap;

use crate::error::{self, Error};
use crate::syntax::TokenKind;
use crate::value::{self, Int, LoopItems, Value};
use crate::{
    Body, Context, Ended, EnvironmentBuilder, Expr, ForLoop, Interrupt, Node, Output, TagParser,
};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("for", parse)
}

/// Where each loop stopped, by the loop's name, for `offset: continue`. Per frame.
#[derive(Default)]
struct Offsets(HashMap<String, Int>);

/// The `forloop` objects of the loops being rendered, innermost last. Per frame.
#[derive(Default)]
struct ForStack(Vec<Value>);

#[derive(Debug)]
enum Offset {
    Expr(Expr),
    /// `offset: continue`: where the last loop of the same name stopped.
    Continue,
}

#[derive(Debug)]
struct For {
    variable: String,
    collection: Expr,
    /// The variable and the collection's text, which name the loop.
    name: String,
    reversed: bool,
    offset: Option<Offset>,
    limit: Option<Expr>,
    body: Body,
    else_body: Option<Body>,
    blank: bool,
}

struct Markup {
    variable: String,
    collection: Expr,
    name: String,
    reversed: bool,
    offset: Option<Offset>,
    limit: Option<Expr>,
}

/// `for` reads its markup with the token grammar in every mode that exists so far.
fn parse_markup(parser: &TagParser) -> Result<Markup, Error> {
    let mut tokens = parser.tokens(parser.markup())?;
    let variable = tokens.consume(TokenKind::Id)?;
    if !tokens.accept_id("in") {
        return Err(error::for_invalid_in());
    }
    let collection_text = tokens.expression()?;
    let collection = parser.expr(&collection_text)?;
    let name = format!("{variable}-{collection_text}");
    let reversed = tokens.accept_id("reversed");
    let (mut offset, mut limit) = (None, None);
    while tokens.look(TokenKind::Comma) || tokens.look(TokenKind::Id) {
        tokens.accept(TokenKind::Comma);
        let is_limit = tokens.accept_id("limit");
        if !is_limit && !tokens.accept_id("offset") {
            return Err(Error::syntax(
                "Invalid attribute in for loop. Valid attributes are limit and offset",
            ));
        }
        tokens.consume(TokenKind::Colon)?;
        let text = tokens.expression()?;
        if is_limit {
            limit = Some(parser.expr(&text)?);
        } else if text == "continue" {
            offset = Some(Offset::Continue);
        } else {
            offset = Some(Offset::Expr(parser.expr(&text)?));
        }
    }
    tokens.finish()?;
    Ok(Markup { variable, collection, name, reversed, offset, limit })
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let markup = parse_markup(parser).map_err(|error| parser.markup_error(error))?;
    let (mut body, ended) = parser.body()?;
    let mut blank = body.blank();
    let mut else_body = match &ended {
        Ended::Tag { name, .. } if name == "else" => {
            let (else_body, ended) = parser.body()?;
            blank &= else_body.blank();
            match &ended {
                // A second `else` starts the branch over, and the reference stops reading the
                // tag there: the branch is empty, and what it held still counts for blankness.
                Ended::Tag { name, .. } if name == "else" => Some(Body::default()),
                ended if ended.is_tag(&parser.end_name()) => Some(else_body),
                other => return Err(parser.unexpected(other)),
            }
        }
        ended if ended.is_tag(&parser.end_name()) => None,
        other => return Err(parser.unexpected(other)),
    };
    if blank {
        body.remove_blank_text();
        if let Some(else_body) = &mut else_body {
            else_body.remove_blank_text();
        }
    }
    Ok(Box::new(For {
        variable: markup.variable,
        collection: markup.collection,
        name: markup.name,
        reversed: markup.reversed,
        offset: markup.offset,
        limit: markup.limit,
        body,
        else_body,
        blank,
    }))
}

/// A window bound as an index: below zero is zero, and beyond any length is the end.
fn as_index(bound: &Int) -> usize {
    if bound.is_negative() { 0 } else { bound.as_usize().unwrap_or(usize::MAX) }
}

/// The items `from..to` of a collection that a loop walks: `for` here, and `tablerow`, which
/// alone passes `allow_endless`. The bounds are the integers the tag computed, of any size and
/// sign, and `value::loop_items` says what each kind of collection gives.
pub(super) fn window(
    collection: &Value,
    from: &Int,
    to: Option<&Int>,
    allow_endless: bool,
    cx: &mut Context,
) -> Result<LoopItems, Error> {
    value::loop_items(collection, as_index(from), to.map(as_index), allow_endless, cx)
}

/// The item a loop has reached, or `None` past the last one. An item of a range costs one
/// point of render score when the loop reaches it, and not before.
pub(super) fn reach(
    items: &LoopItems,
    index: usize,
    cx: &mut Context,
) -> Result<Option<Value>, Error> {
    let Some(item) = items.get(index) else { return Ok(None) };
    if items.is_span() {
        cx.charge_render(1)?;
    }
    Ok(Some(item))
}

impl For {
    /// The items the loop walks, after `offset`, `limit` and `reversed`.
    fn items(&self, cx: &mut Context) -> Result<LoopItems, Error> {
        let from = match &self.offset {
            Some(Offset::Continue) => {
                cx.state::<Offsets>().0.get(&self.name).cloned().unwrap_or(Int::ZERO)
            }
            Some(Offset::Expr(expr)) => match cx.evaluate(expr)? {
                Value::Nil => Int::ZERO,
                offset => value::to_integer(&offset, cx)?,
            },
            None => Int::ZERO,
        };
        let collection = cx.evaluate(&self.collection)?;
        let to = match &self.limit {
            Some(limit) => match cx.evaluate(limit)? {
                Value::Nil => None,
                limit => Some(value::to_integer(&limit, cx)?.add(&from)?),
            },
            None => None,
        };
        let mut items = window(&collection, &from, to.as_ref(), false, cx)?;
        if self.reversed {
            items.reverse();
        }
        let stopped = from.add(&Int::from(items.len()))?;
        cx.state::<Offsets>().0.insert(self.name.clone(), stopped);
        Ok(items)
    }

    fn walk(
        &self,
        items: &LoopItems,
        forloop: &ForLoop,
        cx: &mut Context,
        out: &mut Output,
    ) -> Result<(), Error> {
        for index in 0..items.len() {
            let Some(item) = reach(items, index, cx)? else { break };
            cx.set_local(&self.variable, item);
            self.body.render(cx, out)?;
            forloop.increment();
            if cx.pop_interrupt() == Some(Interrupt::Break) {
                break;
            }
        }
        Ok(())
    }
}

impl Node for For {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let items = self.items(cx)?;
        if items.is_empty() {
            return match &self.else_body {
                Some(else_body) => else_body.render(cx, out),
                None => Ok(()),
            };
        }
        cx.scoped(|cx| {
            let parent = cx.state::<ForStack>().0.last().cloned().unwrap_or(Value::Nil);
            let forloop = ForLoop::new(self.name.as_str(), items.len(), parent);
            cx.state::<ForStack>().0.push(Value::Object(forloop.clone()));
            cx.set_local("forloop", Value::Object(forloop.clone()));
            let result = self.walk(&items, &forloop, cx, out);
            cx.state::<ForStack>().0.pop();
            result
        })
    }

    fn blank(&self) -> bool {
        self.blank
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Weak};

    use crate::{Context, Environment, Error, Object, ParseOptions, RenderOptions, Str, Value};

    /// Check while the loop is live, before a copied window would be dropped.
    #[derive(Debug)]
    struct Copies(Weak<Vec<Value>>);

    impl Object for Copies {
        fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
            Ok(None)
        }

        fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
            Ok(Str::new(self.0.strong_count().to_string()))
        }
    }

    #[test]
    fn break_leaves_unvisited_array_items_and_hash_pairs_uncloned() {
        let env = Environment::builder().build();
        let source = concat!(
            "{% for x in data reversed offset:1 limit:2 %}",
            "{{ forloop.length }}/{{ x }}/{{ copies }}{% break %}{% endfor %}",
            "{% for x in data offset:continue %}/{{ x }}{% endfor %}"
        );
        let template = env.parse(source, &ParseOptions::default()).unwrap();
        for hash in [true, false] {
            let unseen = Arc::new(Vec::new());
            let copies = Value::object(Copies(Arc::downgrade(&unseen)));
            let values = [Value::Nil, Value::Array(unseen), Value::from(3), Value::from(4)];
            let (data, expected) = if hash {
                (Value::hash(["z", "a", "c", "b"].into_iter().zip(values)), "2/c3/1/b4")
            } else {
                (Value::array(values), "2/3/1/4")
            };
            let globals = Value::hash([("data", data), ("copies", copies)]);
            let rendered = template.render(&globals, RenderOptions::default()).unwrap();
            assert_eq!(rendered.output, expected.as_bytes());
        }
    }
}
