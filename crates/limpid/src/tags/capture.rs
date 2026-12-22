//! `{% capture name %}`: renders its body into a variable instead of the output.

use crate::error::Error;
use crate::syntax::{TokenKind, legacy};
use crate::value::{Value, strip};
use crate::{Body, Construct, Context, EnvironmentBuilder, Grammar, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("capture", parse)
}

#[derive(Debug)]
struct Capture {
    to: String,
    body: Body,
}

fn parse_target(parser: &TagParser) -> Result<String, Error> {
    match parser.grammar(Construct::Tag) {
        Grammar::Token => {
            let markup = String::from_utf8_lossy(strip(parser.markup().as_bytes()));
            let mut tokens = parser.tokens(&markup)?;
            let name = tokens.consume(TokenKind::Id)?;
            tokens.finish()?;
            Ok(name)
        }
        Grammar::Legacy => match legacy::first_signature(parser.markup()) {
            Some(name) => Ok(name.to_string()),
            None => Err(Error::syntax("Syntax Error in 'capture' - Valid syntax: capture [var]")),
        },
    }
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let to = parse_target(parser).map_err(|error| parser.markup_error(error))?;
    Ok(Box::new(Capture { to, body: parser.block()? }))
}

impl Node for Capture {
    fn render(&self, cx: &mut Context, _out: &mut Output) -> Result<(), Error> {
        let text = cx.capture(|cx, out| self.body.render(cx, out))?;
        cx.set(&self.to, Value::Str(text));
        Ok(())
    }

    fn blank(&self) -> bool {
        true
    }
}
