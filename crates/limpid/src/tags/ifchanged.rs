//! `{% ifchanged %}`: renders its body, and writes it only when it differs from what the last
//! `ifchanged` wrote.

use crate::error::Error;
use crate::value::Str;
use crate::{Body, Context, EnvironmentBuilder, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("ifchanged", parse)
}

#[derive(Debug)]
struct Ifchanged {
    body: Body,
}

/// What the last `ifchanged` of the frame wrote. Every `ifchanged` shares it, nested ones
/// too, and it is `None` until the first has rendered.
#[derive(Default)]
struct Last(Option<Str>);

/// The markup is not read: the reference accepts anything there.
fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    Ok(Box::new(Ifchanged { body: parser.block()? }))
}

impl Node for Ifchanged {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        // Rendered aside, but not as `capture` does: the reference counts these bytes as
        // output, not as assigned.
        let mut aside = Output::new();
        self.body.render(cx, &mut aside)?;
        let text = aside.into_str();
        let last = &mut cx.state::<Last>().0;
        if last.as_ref().is_some_and(|last| last.equals(&text)) {
            return Ok(());
        }
        *last = Some(text.clone());
        out.write(&text)
    }

    /// A blank body makes the tag blank, and still keeps its whitespace.
    fn blank(&self) -> bool {
        self.body.blank()
    }
}
