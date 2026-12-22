//! `{% case %}` with `{% when %}` and `{% else %}`.

use crate::error::Error;
use crate::syntax::{Operand, TokenKind, legacy};
use crate::{
    Body, Condition, Construct, Context, Ended, EnvironmentBuilder, Expr, Grammar, Node, Output,
    TagParser,
};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("case", parse)
}

#[derive(Debug)]
struct Case {
    /// In the order written. A `when` with several values is several tests of one body, and
    /// the body renders once for each value that matches.
    branches: Vec<Branch>,
    bodies: Vec<Body>,
    blank: bool,
}

#[derive(Debug)]
struct Branch {
    /// `None` is `else`, which renders unless a `when` before it matched.
    test: Option<Condition>,
    body: usize,
}

fn parse_subject(parser: &TagParser) -> Result<Expr, Error> {
    match parser.grammar(Construct::Tag) {
        Grammar::Token => {
            let mut tokens = parser.tokens(parser.markup())?;
            let subject = tokens.expr()?;
            tokens.finish()?;
            Ok(subject)
        }
        Grammar::Legacy => match legacy::first_fragment(parser.markup()) {
            Some(fragment) => parser.expr(fragment),
            None => Err(Error::syntax("Syntax Error in 'case' - Valid syntax: case [condition]")),
        },
    }
}

/// The values of one `when`, separated by `or` or a comma.
fn parse_when(parser: &TagParser, markup: &str) -> Result<Vec<Operand>, Error> {
    let mut values = Vec::new();
    match parser.grammar(Construct::Tag) {
        Grammar::Token => {
            let mut tokens = parser.tokens(markup)?;
            loop {
                values.push(Operand::parse(&tokens.expression()?)?);
                if !tokens.accept_id("or") && tokens.accept(TokenKind::Comma).is_none() {
                    break;
                }
            }
            tokens.finish()?;
        }
        Grammar::Legacy => {
            let mut rest = Some(markup);
            while let Some(markup) = rest {
                let (value, more) = legacy::when_value(markup).ok_or_else(|| {
                    Error::syntax(
                        "Syntax Error in tag 'case' - Valid when condition: {% when [condition] [or condition2...] %}",
                    )
                })?;
                values.push(Operand::parse(value)?);
                rest = more;
            }
        }
    }
    Ok(values)
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let subject = parse_subject(parser).map_err(|error| parser.markup_error(error))?;
    let mut branches = Vec::new();
    let mut bodies: Vec<Body> = Vec::new();
    // What stands before the first `when` is parsed and never rendered.
    let (lead, mut ended) = parser.body()?;
    let mut blank = lead.blank();
    loop {
        let body = bodies.len();
        match &ended {
            Ended::Tag { name, markup } if name == "when" => {
                for value in parse_when(parser, markup)? {
                    branches.push(Branch {
                        test: Some(Condition::equality(subject.clone(), value)),
                        body,
                    });
                }
            }
            Ended::Tag { name, markup } if name == "else" => {
                if !markup.trim().is_empty() {
                    return Err(Error::syntax(
                        "Syntax Error in tag 'case' - Valid else condition: {% else %} (no parameters) ",
                    ));
                }
                branches.push(Branch { test: None, body });
            }
            ended if ended.is_tag(&parser.end_name()) => break,
            other => return Err(parser.unexpected(other)),
        }
        let (parsed, next) = parser.body()?;
        blank &= parsed.blank();
        bodies.push(parsed);
        ended = next;
    }
    if blank {
        bodies.iter_mut().for_each(Body::remove_blank_text);
    }
    Ok(Box::new(Case { branches, bodies, blank }))
}

impl Node for Case {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let mut run_else = true;
        for branch in &self.branches {
            let holds = match &branch.test {
                Some(test) => test.evaluate(cx)?,
                None => run_else,
            };
            if holds {
                run_else &= branch.test.is_none();
                if let Some(body) = self.bodies.get(branch.body) {
                    body.render(cx, out)?;
                }
            }
        }
        Ok(())
    }

    fn blank(&self) -> bool {
        self.blank
    }
}
