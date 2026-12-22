//! Tags: the two traits a tag implements, and the standard tags, one file each.
//!
//! To add a tag, write its file and add its line to [`standard`]. `AGENTS.md` says how.

mod assign;
mod break_;
mod capture;
mod case;
mod comment;
mod continue_;
mod cycle;
mod decrement;
mod doc;
mod echo;
mod for_;
mod if_;
mod ifchanged;
mod include;
mod increment;
mod inline_comment;
mod raw;
mod render;
mod tablerow;
mod unless;

use std::fmt;

use crate::error::Error;
use crate::{Context, EnvironmentBuilder, Output, TagParser};

/// A tag: it reads its markup and any bodies it owns, and gives back the node that renders.
pub trait Tag: Send + Sync {
    fn parse(&self, parser: &mut TagParser) -> Result<Box<dyn Node>, Error>;
}

/// A function is a tag.
impl<F> Tag for F
where
    F: Fn(&mut TagParser) -> Result<Box<dyn Node>, Error> + Send + Sync,
{
    fn parse(&self, parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
        self(parser)
    }
}

/// What a tag becomes in a parsed template. It is immutable: what it must remember during a
/// render lives in the [`Context`].
pub trait Node: Send + Sync + fmt::Debug {
    /// Writes what the node renders. An error is caught by the `Body` the node stands in,
    /// which records it and lets the render mode decide the rest. An `Err` that came out of a
    /// child `Body::render` must be handed on untouched.
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error>;

    /// True for a node a reader never sees, such as `assign`. A block is blank when its
    /// bodies are.
    fn blank(&self) -> bool {
        false
    }
}

/// Registers Liquid's standard tags, each from its own file, through the public API.
/// `liquid` is not here: it belongs to the block parser.
pub(crate) fn standard(env: EnvironmentBuilder) -> EnvironmentBuilder {
    let files: [fn(EnvironmentBuilder) -> EnvironmentBuilder; 20] = [
        assign::register,
        break_::register,
        capture::register,
        case::register,
        comment::register,
        continue_::register,
        cycle::register,
        decrement::register,
        doc::register,
        echo::register,
        for_::register,
        if_::register,
        ifchanged::register,
        include::register,
        increment::register,
        inline_comment::register,
        raw::register,
        render::register,
        tablerow::register,
        unless::register,
    ];
    files.into_iter().fold(env, |env, register| register(env))
}
