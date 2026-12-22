//! `{% assign name = expression | filters %}`: sets a variable in the outermost scope.

use crate::error::Error;
use crate::syntax::{TokenKind, legacy};
use crate::value::{Value, strip};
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
    let (target, source) = legacy::assignment(parser.markup())
        .ok_or_else(|| Error::syntax("Syntax Error in 'assign' - Valid syntax: assign [var] = [source]"))?;
    let to = match parser.grammar(Construct::Tag) {
        Grammar::Token => {
            let target = String::from_utf8_lossy(strip(target.as_bytes()));
            let mut tokens = parser.tokens(&target)?;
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
        let score = assign_score(&value, 0);
        cx.set(&self.to, value);
        cx.charge_assign(score)
    }

    fn blank(&self) -> bool {
        true
    }
}
