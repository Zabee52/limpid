//! `{% echo expression | filters %}`: `{{ }}` as a tag, for use inside `{% liquid %}`.

use crate::error::Error;
use crate::value;
use crate::{Context, EnvironmentBuilder, Node, Output, TagParser, Variable};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("echo", parse)
}

#[derive(Debug)]
struct Echo {
    variable: Variable,
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    Ok(Box::new(Echo { variable: parser.variable(parser.markup())? }))
}

impl Node for Echo {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let value = self.variable.evaluate(cx)?;
        let value = cx.apply_output_filter(value)?;
        // The reference renders into a string of its own first, so an error writes nothing.
        let mut text = Output::new();
        value::write(&value, cx, &mut text)?;
        out.write(&text.into_str())
    }
}
