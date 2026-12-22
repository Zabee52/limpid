//! `{% # text %}`: a comment in one tag. Inside it every line must start with `#`.

use crate::error::Error;
use crate::value::is_space_byte;
use crate::{Context, EnvironmentBuilder, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("#", parse)
}

#[derive(Debug)]
struct InlineComment;

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    // The reference's pattern: a line break, then something that is neither `#` nor whitespace.
    let unmarked_line = parser.markup().split('\n').skip(1).any(|line| {
        line.bytes().find(|&byte| !is_space_byte(byte)).is_some_and(|first| first != b'#')
    });
    if unmarked_line {
        return Err(Error::syntax(
            "Syntax error in tag '#' - Each line of comments must be prefixed by the '#' character",
        ));
    }
    Ok(Box::new(InlineComment))
}

impl Node for InlineComment {
    fn render(&self, _cx: &mut Context, _out: &mut Output) -> Result<(), Error> {
        Ok(())
    }

    fn blank(&self) -> bool {
        true
    }
}
