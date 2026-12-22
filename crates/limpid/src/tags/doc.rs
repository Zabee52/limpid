//! `{% doc %}`: documentation for a partial. Its body is read without being parsed, as `raw`
//! reads its own, and never rendered. A `doc` tag inside it is an error.

use crate::error::{Error, block_tag_unexpected_args};
use crate::syntax::{closing_tag, trims_after};
use crate::value::is_space_byte;
use crate::{Context, EnvironmentBuilder, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("doc", parse)
}

#[derive(Debug)]
struct Doc {
    /// Whether the body holds nothing at all.
    empty: bool,
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    if !parser.markup().bytes().all(is_space_byte) {
        return Err(block_tag_unexpected_args(parser.name()));
    }
    let name = parser.name().to_string();
    let end_name = parser.end_name();
    let mut empty = true;
    while let Some(token) = parser.next_token() {
        // A token counts as a tag when it ends in one, whatever stands before it.
        if let Some((before, tag)) = closing_tag(&token) {
            if tag == name {
                return Err(Error::syntax(
                    "Syntax Error in 'doc' - Nested doc tags are not allowed",
                ));
            }
            if tag == end_name {
                parser.trim_next_text(trims_after(&token));
                empty &= before.is_empty();
                return Ok(Box::new(Doc { empty }));
            }
        }
        empty &= token.is_empty();
    }
    Err(parser.never_closed())
}

impl Node for Doc {
    fn render(&self, _cx: &mut Context, _out: &mut Output) -> Result<(), Error> {
        Ok(())
    }

    fn blank(&self) -> bool {
        self.empty
    }
}
