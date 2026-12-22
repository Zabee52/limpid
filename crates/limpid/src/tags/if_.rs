//! `{% if %}`, `{% elsif %}` and `{% else %}`. `unless` is the same tag with its first test
//! turned around, and gets its parser from here.

use crate::error::Error;
use crate::{Body, Condition, Context, Ended, EnvironmentBuilder, Node, Output, TagParser};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("if", |parser: &mut TagParser| parse(parser, false))
}

#[derive(Debug)]
struct If {
    /// Each branch with its test. `None` is `else`.
    branches: Vec<(Option<Condition>, Body)>,
    /// `unless`: the first test is turned around.
    negate_first: bool,
    blank: bool,
}

/// `if`, `unless` and `for` read their markup with the token grammar in every mode that
/// exists so far. The error carries the line of the opening tag and the branch's own markup.
fn parse_condition(parser: &TagParser, markup: &str) -> Result<Condition, Error> {
    let parse = || {
        let mut tokens = parser.tokens(markup)?;
        let condition = Condition::parse(&mut tokens)?;
        tokens.finish()?;
        Ok(condition)
    };
    parse().map_err(|error| parser.markup_error_in(markup, error))
}

pub(super) fn parse(parser: &mut TagParser, negate_first: bool) -> Result<Box<dyn Node>, Error> {
    let mut branches = Vec::new();
    let mut condition = Some(parse_condition(parser, parser.markup())?);
    loop {
        let (body, ended) = parser.body()?;
        branches.push((condition, body));
        condition = match &ended {
            Ended::Tag { name, markup } if name == "elsif" => {
                Some(parse_condition(parser, markup)?)
            }
            Ended::Tag { name, .. } if name == "else" => None,
            ended if ended.is_tag(&parser.end_name()) => break,
            other => return Err(parser.unexpected(other)),
        };
    }
    // Only a tag whose every branch is blank loses its whitespace: a blank branch beside one
    // that prints keeps its text.
    let blank = branches.iter().all(|(_, body)| body.blank());
    if blank {
        for (_, body) in &mut branches {
            body.remove_blank_text();
        }
    }
    Ok(Box::new(If { branches, negate_first, blank }))
}

impl Node for If {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        for (index, (condition, body)) in self.branches.iter().enumerate() {
            let holds = match condition {
                Some(condition) => condition.evaluate(cx)? != (self.negate_first && index == 0),
                None => true,
            };
            if holds {
                return body.render(cx, out);
            }
        }
        Ok(())
    }

    fn blank(&self) -> bool {
        self.blank
    }
}
