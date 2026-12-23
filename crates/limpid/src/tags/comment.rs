//! `{% comment %}`: its body is read and thrown away. Comments nest, and a `raw` inside one
//! hides an `endcomment`.

use crate::error::{Error, tag_never_closed};
use crate::syntax::{closing_tag, liquid_line, tag_token, trims_after};
use crate::{Context, EnvironmentBuilder, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("comment", parse)
}

#[derive(Debug)]
struct Comment;

/// Reads on to the end of a `raw` inside the comment.
fn skip_raw(parser: &mut TagParser) -> Result<(), Error> {
    while let Some(token) = parser.next_token() {
        if closing_tag(&token).is_some_and(|(_, name)| name == "endraw") {
            return Ok(());
        }
    }
    Err(tag_never_closed("raw"))
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    // The reference counts a comment as a block before it reads on, so the hundred and first
    // is too deep, though nothing in it is parsed.
    parser.check_depth()?;
    let in_liquid_tag = parser.in_liquid_tag();
    let mut depth = 1usize;
    while let Some(token) = parser.next_token() {
        let name = if in_liquid_tag {
            liquid_line(&token).map(|(name, _)| name)
        } else {
            tag_token(&token).map(|parts| parts.name)
        };
        match name {
            Some("raw") => skip_raw(parser)?,
            Some("comment") => depth = depth.saturating_add(1),
            Some("endcomment") => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth == 0 {
            if !in_liquid_tag {
                parser.trim_next_text(trims_after(&token));
            }
            return Ok(Box::new(Comment));
        }
    }
    Err(parser.never_closed())
}

impl Node for Comment {
    fn render(&self, _cx: &mut Context, _out: &mut Output) -> Result<(), Error> {
        Ok(())
    }

    fn blank(&self) -> bool {
        true
    }
}
