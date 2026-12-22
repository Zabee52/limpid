//! `{% continue %}`: goes on with the next pass of the loop around it.

use crate::error::Error;
use crate::{Context, EnvironmentBuilder, Interrupt, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("continue", |_: &mut TagParser| Ok(Box::new(Continue) as Box<dyn Node>))
}

#[derive(Debug)]
struct Continue;

impl Node for Continue {
    fn render(&self, cx: &mut Context, _out: &mut Output) -> Result<(), Error> {
        cx.push_interrupt(Interrupt::Continue);
        Ok(())
    }
}
