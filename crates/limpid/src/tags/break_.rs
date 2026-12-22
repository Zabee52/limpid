//! `{% break %}`: leaves the loop around it.

use crate::error::Error;
use crate::{Context, EnvironmentBuilder, Interrupt, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("break", |_: &mut TagParser| Ok(Box::new(Break) as Box<dyn Node>))
}

#[derive(Debug)]
struct Break;

impl Node for Break {
    fn render(&self, cx: &mut Context, _out: &mut Output) -> Result<(), Error> {
        cx.push_interrupt(Interrupt::Break);
        Ok(())
    }
}
