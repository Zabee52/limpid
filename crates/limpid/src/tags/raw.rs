//! `{% raw %}`: its body is written as it stands, unparsed.

use crate::error::{Error, tag_unexpected_args};
use crate::syntax::{closing_tag, trims_after};
use crate::value::is_space_byte;
use crate::{Context, EnvironmentBuilder, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("raw", parse)
}

#[derive(Debug)]
struct Raw {
    body: String,
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    if !parser.markup().bytes().all(is_space_byte) {
        return Err(tag_unexpected_args(parser.name()));
    }
    let end_name = parser.end_name();
    let mut body = String::new();
    while let Some(token) = parser.next_token() {
        if let Some((before, name)) = closing_tag(&token) {
            if name == end_name {
                parser.trim_next_text(trims_after(&token));
                body.push_str(before);
                return Ok(Box::new(Raw { body }));
            }
        }
        body.push_str(&token);
    }
    Err(parser.never_closed())
}

impl Node for Raw {
    fn render(&self, _cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        out.push_str(&self.body);
        Ok(())
    }

    fn blank(&self) -> bool {
        self.body.is_empty()
    }
}
