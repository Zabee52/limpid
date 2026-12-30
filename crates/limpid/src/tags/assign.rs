//! `{% assign name = expression | filters %}`: sets a variable in the outermost scope.

use crate::error::Error;
use crate::syntax::{TokenKind, legacy};
use crate::value::{Value, strip_text};
use crate::{Construct, Context, EnvironmentBuilder, Grammar, Node, Output, TagParser, Variable};

/// How deep the assign score follows nested arrays and hashes.
const MAX_DEPTH: usize = 256;

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("assign", parse)
}

#[derive(Debug)]
struct Assign {
    to: String,
    from: Variable,
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let assign = parse_markup(parser).map_err(|error| parser.markup_error(error))?;
    Ok(Box::new(assign))
}

fn parse_markup(parser: &TagParser) -> Result<Assign, Error> {
    // Both grammars split the markup with the same pattern.
    let (target, source) = legacy::assignment(parser.markup()).ok_or_else(|| {
        Error::syntax("Syntax Error in 'assign' - Valid syntax: assign [var] = [source]")
    })?;
    let to = match parser.grammar(Construct::Tag) {
        Grammar::Token => {
            let mut tokens = parser.tokens(strip_text(target))?;
            let name = tokens.consume(TokenKind::Id)?;
            tokens.finish()?;
            name
        }
        // The legacy grammar keeps the target as written, `a.b` included.
        Grammar::Legacy => target.to_string(),
    };
    Ok(Assign { to, from: parser.variable(source)? })
}

/// What a value costs against the assign limits: a string its bytes, a collection one more
/// than its parts, anything else one.
fn assign_score(value: &Value, depth: usize) -> u64 {
    let deeper = depth.saturating_add(1);
    match value {
        Value::Str(text) => u64::try_from(text.byte_len()).unwrap_or(u64::MAX),
        Value::Array(items) if depth < MAX_DEPTH => {
            items.iter().fold(1u64, |sum, item| sum.saturating_add(assign_score(item, deeper)))
        }
        Value::Hash(hash) if depth < MAX_DEPTH => hash.iter().fold(1u64, |sum, (key, item)| {
            sum.saturating_add(assign_score(key, deeper)).saturating_add(assign_score(item, deeper))
        }),
        _ => 1,
    }
}

impl Node for Assign {
    fn render(&self, cx: &mut Context, _out: &mut Output) -> Result<(), Error> {
        let value = self.from.evaluate(cx)?;
        let score = cx.tracks_assignments().then(|| assign_score(&value, 0));
        cx.set(&self.to, value);
        if let Some(score) = score {
            cx.charge_assign(score)?;
        }
        Ok(())
    }

    fn blank(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use crate::{Environment, Error, ErrorKind, Limits, ParseOptions, RenderOptions, Value};

    #[test]
    fn a_partial_stores_and_charges_the_full_value_before_aborting() -> Result<(), Error> {
        let env = Environment::builder().build();
        let template = env
            .parse("A{% include 'p' %}{{ x.size }}{% include 'q' %}Z", &ParseOptions::default())?;
        let partials = Arc::new(HashMap::from([
            (String::from("p"), String::from("{% assign x = input %}P")),
            (String::from("q"), String::from("{% assign y = 'abc' %}Q")),
        ]));
        // The array, hash, three key bytes, two value bytes and nil cost eight points.
        let input =
            Value::array([Value::hash([("key", Value::str("é"))]), Value::str(""), Value::Nil]);
        let globals = Value::hash([("input", input)]);
        for (local, total, output, errors) in [
            (None, None, "AP3QZ", 0),
            (Some(5), None, "A3QZ", 1),
            (None, Some(10), "AP3Z", 1),
            (Some(5), Some(11), "A3QZ", 1),
            (Some(5), Some(10), "A3Z", 2),
        ] {
            let options = RenderOptions {
                limits: Limits {
                    assign_score: local,
                    cumulative_assign_score: total,
                    ..Limits::default()
                },
                partials: Some(partials.clone()),
                ..RenderOptions::default()
            };
            let rendered = template.render(&globals, options)?;
            assert_eq!(rendered.output, output.as_bytes());
            assert_eq!(rendered.errors.len(), errors);
            assert!(rendered.errors.iter().all(|e| e.kind() == ErrorKind::Memory));
        }
        Ok(())
    }
}
