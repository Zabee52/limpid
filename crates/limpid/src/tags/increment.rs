//! `{% increment name %}`: writes a counter, then adds one to it. The counter is shared with
//! `decrement` and lives apart from assigned variables.

use crate::error::Error;
use crate::syntax::TokenKind;
use crate::value::{Int, strip};
use crate::{Construct, Context, EnvironmentBuilder, Grammar, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("increment", |parser: &mut TagParser| {
        Ok(Box::new(Increment { name: counter_name(parser)? }) as Box<dyn Node>)
    })
}

#[derive(Debug)]
struct Increment {
    name: String,
}

/// The counter's name, which `decrement` reads the same way: one identifier under the token
/// grammar, and the whole markup under the legacy grammar.
pub(super) fn counter_name(parser: &TagParser) -> Result<String, Error> {
    let markup = String::from_utf8_lossy(strip(parser.markup().as_bytes())).into_owned();
    match parser.grammar(Construct::Tag) {
        Grammar::Token => {
            let parse = || {
                let mut tokens = parser.tokens(&markup)?;
                let name = tokens.consume(TokenKind::Id)?;
                tokens.finish()?;
                Ok(name)
            };
            parse().map_err(|error| parser.markup_error(error))
        }
        Grammar::Legacy => Ok(markup),
    }
}

impl Node for Increment {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let counter = cx.counter(&self.name);
        let value = counter.clone();
        *counter = value.add(&Int::ONE)?;
        out.push_str(&value.to_string());
        Ok(())
    }
}
