//! `{% decrement name %}`: takes one from a counter, then writes it. The counter is shared
//! with `increment`.

use super::increment::counter_name;
use crate::error::Error;
use crate::value::Int;
use crate::{Context, EnvironmentBuilder, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("decrement", |parser: &mut TagParser| {
        Ok(Box::new(Decrement { name: counter_name(parser)? }) as Box<dyn Node>)
    })
}

#[derive(Debug)]
struct Decrement {
    name: String,
}

impl Node for Decrement {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let counter = cx.counter(&self.name);
        let value = counter.sub(&Int::ONE)?;
        *counter = value.clone();
        out.push_str(&value.to_string());
        Ok(())
    }
}
