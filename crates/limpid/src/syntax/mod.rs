//! Parsing: the template lexer, the block parser, the token grammar, the legacy pattern grammar
//! and the table that says which of the two a parse mode reads a construct with.

mod block;
mod expr;
pub mod legacy;
mod lexer;
mod tokens;

pub use block::{Ended, TagParser, TagToken, closing_tag, liquid_line, tag_token, trims_after};
pub(crate) use block::{Slots, parse_document};
pub use expr::{Condition, Expr, Operand, Variable, keyword_pairs, literal_list_key};
pub use tokens::{TokenKind, Tokens};

/// How strictly markup is read. Ruby Liquid's `error_mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ParseMode {
    /// The token grammar everywhere.
    #[default]
    Strict2,
    /// The token grammar for output, `if`, `unless` and `for`, and the legacy grammar elsewhere.
    Strict,
}

/// The two grammar families.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grammar {
    /// The expression lexer and parser.
    Token,
    /// Ruby Liquid's quoted-fragment and attribute patterns.
    Legacy,
}

/// What a grammar is chosen for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Construct {
    /// `{{ }}`, `echo` and the right side of `assign`.
    Output,
    /// The markup of `if`, `unless` and `for`.
    Condition,
    /// The markup of any other tag.
    Tag,
}

impl ParseMode {
    /// The mode table: the grammar this mode reads a construct with.
    pub fn grammar(self, construct: Construct) -> Grammar {
        match (self, construct) {
            (ParseMode::Strict2, _) => Grammar::Token,
            (ParseMode::Strict, Construct::Output | Construct::Condition) => Grammar::Token,
            (ParseMode::Strict, Construct::Tag) => Grammar::Legacy,
        }
    }

    /// The name Ruby Liquid gives the mode.
    pub fn name(self) -> &'static str {
        match self {
            ParseMode::Strict2 => "strict2",
            ParseMode::Strict => "strict",
        }
    }
}
