//! The block parser. It owns trimming and structure: it turns the template lexer's tokens into
//! a `Body`, hands each tag its markup through a `TagParser`, and ends a body at any name that
//! is not a registered tag, so that the open tag receives `else`, `when` and its end tag.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::expr::{Expr, Variable};
use super::lexer::Tokenizer;
use super::tokens::Tokens;
use super::{Construct, Grammar, ParseMode};
use crate::error::{
    Error, ErrorKind, invalid_delimiter, nesting_too_deep, tag_never_closed, tag_termination,
    unexpected_else, unexpected_outer_tag, unknown_tag, variable_termination,
};
use crate::render::{Body, Context, Output};
use crate::tags::{Node, Tag};
use crate::value::{self, is_space_byte, lstrip, strip_text};
use crate::{Environment, ParseOptions};

/// How deep blocks may nest, and how deep `liquid` tags may. Liquid's own limit.
const MAX_DEPTH: usize = 100;

/// Ids for tag instances, unique in the process, so that two templates of one render never
/// share one.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) type Slots = HashMap<TypeId, Box<dyn Any + Send + Sync>>;

/// What one parse carries from tag to tag.
pub(crate) struct ParseState {
    env: Environment,
    options: ParseOptions,
    /// The template's tokens, and above them the lines of each open `liquid` tag.
    tokenizers: Vec<Tokenizer>,
    /// Ruby Liquid's `parse_context.line_number`, moved at the same points.
    line: Option<u32>,
    /// A `-%}` or `-}}` was just read: the next text loses its leading whitespace.
    trim_next: bool,
    depth: usize,
    slots: Slots,
}

/// What ended a body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ended {
    /// A name that is no registered tag: `else`, `when`, an end tag, or a mistake. The tag that
    /// asked for the body decides which.
    Tag { name: String, markup: String },
    /// The template, or the `liquid` tag the body is in, ran out.
    EndOfInput,
}

impl Ended {
    /// Whether the body ended at the name `name`.
    pub fn is_tag(&self, name: &str) -> bool {
        matches!(self, Ended::Tag { name: found, .. } if found == name)
    }
}

/// Parses a whole template. `trim` says whether its first text loses its leading whitespace,
/// and comes back as what the last token read left for the text after it, from a parse that
/// failed too: the reference keeps that flag in the parse context a template shares with the
/// partials parsed while it renders, and no parse resets it.
pub(crate) fn parse_document(
    env: &Environment,
    source: &str,
    options: &ParseOptions,
    trim: &mut bool,
) -> Result<(Body, Slots), Error> {
    let line = options.line_numbers.then_some(1);
    let mut state = ParseState {
        env: env.clone(),
        options: options.clone(),
        tokenizers: vec![Tokenizer::document(Arc::from(source), line)],
        line,
        trim_next: *trim,
        depth: 0,
        slots: Slots::new(),
    };
    let mut body = Body::new();
    let parsed = match parse_into(&mut body, &mut state) {
        Ok(Ended::EndOfInput) => Ok(()),
        Ok(Ended::Tag { name, .. }) if name == "else" || name == "end" => {
            Err(unexpected_outer_tag(&name))
        }
        Ok(Ended::Tag { name, .. }) => Err(unknown_tag(&name)),
        Err(error) => Err(error),
    };
    *trim = state.trim_next;
    match parsed {
        Ok(()) => Ok((body, state.slots)),
        // The parser's current line is the last place that can know where a syntax error is.
        Err(error) if error.kind() == ErrorKind::Syntax => Err(error.at_line(state.line)),
        Err(error) => Err(error),
    }
}

fn shift(state: &mut ParseState) -> Option<String> {
    state.tokenizers.last_mut()?.shift().map(str::to_owned)
}

fn sync_line(state: &mut ParseState) {
    if let Some(tokenizer) = state.tokenizers.last() {
        state.line = tokenizer.line();
    }
}

fn newlines(text: &str) -> u32 {
    u32::try_from(text.bytes().filter(|&byte| byte == b'\n').count()).unwrap_or(u32::MAX)
}

/// Appends nodes to `body` until a name that is no tag, or the end of the input.
fn parse_into(body: &mut Body, state: &mut ParseState) -> Result<Ended, Error> {
    let Some(tokenizer) = state.tokenizers.last() else {
        return Ok(Ended::EndOfInput);
    };
    state.line = tokenizer.line();
    if tokenizer.for_liquid_tag() {
        parse_liquid_lines(body, state)
    } else {
        parse_document_tokens(body, state)
    }
}

fn parse_document_tokens(body: &mut Body, state: &mut ParseState) -> Result<Ended, Error> {
    while let Some(token) = shift(state) {
        if token.is_empty() {
            continue;
        }
        if token.starts_with("{%") {
            trim_around(body, state, &token);
            let Some(parts) = tag_token(&token) else {
                return if token.ends_with("%}") {
                    Ok(Ended::Tag { name: token.clone(), markup: token })
                } else {
                    Err(tag_termination(&token))
                };
            };
            let skipped = newlines(parts.before_name).saturating_add(newlines(parts.before_markup));
            state.line = state.line.map(|line| line.saturating_add(skipped));
            if parts.name == "liquid" {
                // The line is not brought back to the template's here, as in the reference.
                parse_liquid_tag(body, state, parts.markup)?;
                continue;
            }
            let Some(tag) = state.env.tag(parts.name) else {
                return Ok(Ended::Tag {
                    name: parts.name.to_string(),
                    markup: parts.markup.to_string(),
                });
            };
            let line = state.line;
            let node = parse_tag(state, tag.as_ref(), parts.name, parts.markup)?;
            body.push_node(node, line, Some(Arc::from(parts.name)));
        } else if token.starts_with("{{") {
            trim_around(body, state, &token);
            let line = state.line;
            let variable = parse_variable(output_markup(&token)?, state, line)?;
            body.push_node(Box::new(OutputNode { variable }), line, None);
        } else {
            let text = if state.trim_next {
                let kept = lstrip(token.as_bytes()).len();
                token.get(token.len().saturating_sub(kept)..).unwrap_or_default()
            } else {
                token.as_str()
            };
            state.trim_next = false;
            body.push_text(text);
        }
        sync_line(state);
    }
    Ok(Ended::EndOfInput)
}

/// `{%-` and `{{-` strip the end of the text before them, when text is the node before them in
/// this body. `-%}` and `-}}` mark the next text for stripping.
fn trim_around(body: &mut Body, state: &mut ParseState, token: &str) {
    let bytes = token.as_bytes();
    if bytes.get(2) == Some(&b'-') {
        body.rstrip_last_text();
    }
    state.trim_next = trims_after(token);
}

/// Whether a tag or output token ends in `-%}` or `-}}`.
pub fn trims_after(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len().checked_sub(3).and_then(|at| bytes.get(at)) == Some(&b'-')
}

/// The markup between `{{` and `}}`, without the whitespace-control dashes.
fn output_markup(token: &str) -> Result<&str, Error> {
    if !token.ends_with("}}") {
        return Err(variable_termination(token));
    }
    let bytes = token.as_bytes();
    let start = if bytes.get(2) == Some(&b'-') { 3 } else { 2 };
    let mut last = bytes.len().checked_sub(3);
    if last.is_some_and(|at| bytes.get(at) == Some(&b'-')) {
        last = last.and_then(|at| at.checked_sub(1));
    }
    Ok(match last {
        Some(last) if last >= start => token.get(start..=last).unwrap_or_default(),
        _ => "",
    })
}

/// Stamps syntax errors and unknown filters with their line and `in "{{markup}}"`.
fn parse_variable(markup: &str, state: &ParseState, line: Option<u32>) -> Result<Variable, Error> {
    let registry = state.options.validate_filters.then_some(&state.env);
    Variable::parse(markup, state.options.mode == ParseMode::Strict2, registry).map_err(|error| {
        if matches!(error.kind(), ErrorKind::Syntax | ErrorKind::UndefinedFilter) {
            error.on_line(line).in_markup(format_args!("{{{{{markup}}}}}"))
        } else {
            error
        }
    })
}

/// `{{ expression | filters }}`.
#[derive(Debug)]
struct OutputNode {
    variable: Variable,
}

impl Node for OutputNode {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let value = self.variable.evaluate(cx)?;
        value::write(&value, cx, out)
    }
}

/// The parts of a `{% name markup %}` token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TagToken<'a> {
    before_name: &'a str,
    pub name: &'a str,
    before_markup: &'a str,
    /// Everything after the name and the whitespace that follows it, untrimmed at its end.
    pub markup: &'a str,
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn span(text: &str, from: usize, accept: impl Fn(u8) -> bool) -> usize {
    let run = text
        .as_bytes()
        .get(from..)
        .unwrap_or_default()
        .iter()
        .take_while(|&&byte| accept(byte))
        .count();
    from.saturating_add(run)
}

/// The end of a tag name that starts at `from`: `#`, or a run of word characters.
fn name_end(text: &str, from: usize) -> Option<usize> {
    if text.as_bytes().get(from) == Some(&b'#') {
        return Some(from.saturating_add(1));
    }
    let end = span(text, from, is_word);
    (end > from).then_some(end)
}

/// Splits a tag token the way the reference's `FullToken` pattern does. `None` for a token
/// that is no well-formed tag, such as `{% %}`.
pub fn tag_token(token: &str) -> Option<TagToken<'_>> {
    let inner = token.strip_prefix("{%")?.strip_suffix("%}")?;
    let inner = inner.strip_prefix('-').unwrap_or(inner);
    let name_start = span(inner, 0, is_space_byte);
    let name_end = name_end(inner, name_start)?;
    let markup_start = span(inner, name_end, is_space_byte);
    let markup = inner.get(markup_start..)?;
    Some(TagToken {
        before_name: inner.get(..name_start)?,
        name: inner.get(name_start..name_end)?,
        before_markup: inner.get(name_end..markup_start)?,
        markup: markup.strip_suffix('-').unwrap_or(markup),
    })
}

/// Splits a line of a `liquid` tag into the tag's name and markup, as the reference's
/// `LiquidTagToken` pattern does.
pub fn liquid_line(line: &str) -> Option<(&str, &str)> {
    let name_start = span(line, 0, is_space_byte);
    let name_end = name_end(line, name_start)?;
    let markup_start = span(line, name_end, is_space_byte);
    Some((line.get(name_start..name_end)?, line.get(markup_start..)?))
}

/// What `raw` looks for in each token, the reference's `FullTokenPossiblyInvalid` pattern: a
/// tag at the end of the token, whatever stands before it. Gives the text before the tag and
/// the tag's name.
pub fn closing_tag(token: &str) -> Option<(&str, &str)> {
    let body = token.strip_suffix("%}")?;
    // The pattern is greedy, so the last `{%` that a name follows wins.
    body.rmatch_indices("{%").find_map(|(at, opener)| {
        let after = at.saturating_add(opener.len());
        let after =
            if body.as_bytes().get(after) == Some(&b'-') { after.saturating_add(1) } else { after };
        let name_start = span(body, after, is_space_byte);
        let name_end = span(body, name_start, is_word);
        (name_end > name_start).then_some((body.get(..at)?, body.get(name_start..name_end)?))
    })
}

fn parse_liquid_lines(body: &mut Body, state: &mut ParseState) -> Result<Ended, Error> {
    while let Some(token) = shift(state) {
        if !token.bytes().all(is_space_byte) {
            let Some((name, markup)) = liquid_line(&token) else {
                return Ok(Ended::Tag { name: token.clone(), markup: token });
            };
            if name == "liquid" {
                // The reference steps back a line here and does not come back to the outer
                // tag's line afterwards.
                state.line = state.line.map(|line| line.saturating_sub(1));
                parse_liquid_tag(body, state, markup)?;
                continue;
            }
            let Some(tag) = state.env.tag(name) else {
                return Ok(Ended::Tag { name: name.to_string(), markup: markup.to_string() });
            };
            let line = state.line;
            let node = parse_tag(state, tag.as_ref(), name, markup)?;
            body.push_node(node, line, Some(Arc::from(name)));
        }
        sync_line(state);
    }
    Ok(Ended::EndOfInput)
}

/// `liquid` is reserved: its lines become statements of the enclosing body.
fn parse_liquid_tag(body: &mut Body, state: &mut ParseState, markup: &str) -> Result<(), Error> {
    if state.tokenizers.len() > MAX_DEPTH {
        return Err(nesting_too_deep());
    }
    state.tokenizers.push(Tokenizer::liquid_tag(markup, state.line));
    let ended = parse_liquid_lines(body, state);
    state.tokenizers.pop();
    match ended? {
        Ended::EndOfInput => Ok(()),
        Ended::Tag { name, .. } => Err(unknown_in_block(&name, "liquid", "%}")),
    }
}

fn parse_tag(
    state: &mut ParseState,
    tag: &dyn Tag,
    name: &str,
    markup: &str,
) -> Result<Box<dyn Node>, Error> {
    let line = state.line;
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    tag.parse(&mut TagParser { state, name, markup, line, id })
}

/// The error for a name that ended the body of `block` and is not what the block expects.
fn unknown_in_block(name: &str, block: &str, delimiter: &str) -> Error {
    if name == "else" {
        unexpected_else(block)
    } else if name.starts_with("end") {
        invalid_delimiter(name, block, delimiter)
    } else {
        unknown_tag(name)
    }
}

/// What a tag parses with: its own markup, the two grammars, and the bodies and raw tokens
/// that follow it, from the template and from the lines of a `liquid` tag alike.
pub struct TagParser<'a> {
    state: &'a mut ParseState,
    name: &'a str,
    markup: &'a str,
    line: Option<u32>,
    id: u64,
}

impl TagParser<'_> {
    /// The tag's name as written.
    pub fn name(&self) -> &str {
        self.name
    }

    /// Everything after the name, untrimmed at its end.
    pub fn markup(&self) -> &str {
        self.markup
    }

    /// The line the tag is on, when lines are tracked.
    pub fn line(&self) -> Option<u32> {
        self.line
    }

    pub fn mode(&self) -> ParseMode {
        self.state.options.mode
    }

    /// The options the template is being parsed with.
    pub fn options(&self) -> &ParseOptions {
        &self.state.options
    }

    /// The grammar the parse mode reads `construct` with. A tag supplies one parse for each.
    pub fn grammar(&self, construct: Construct) -> Grammar {
        self.mode().grammar(construct)
    }

    /// An id unique to this tag instance. It is the same on every render of the template, a
    /// cached partial included, so a tag like `cycle` can key its state by it.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The token parser over `markup`, which is any string: all the tag's markup, or a part.
    pub fn tokens(&self, markup: &str) -> Result<Tokens, Error> {
        Tokens::new(markup, self.mode() == ParseMode::Strict2)
    }

    /// An expression from its text: a literal, a variable with its lookups, or a range.
    pub fn expr(&self, text: &str) -> Result<Expr, Error> {
        Expr::parse(text)
    }

    /// An expression and its filter chain, as `{{ }}`, `echo` and the right side of `assign`
    /// hold it. A syntax error comes back stamped with the tag's line and `in "{{markup}}"`.
    pub fn variable(&self, markup: &str) -> Result<Variable, Error> {
        parse_variable(markup, self.state, self.line)
    }

    /// Stamps a syntax error in the tag's markup with the tag's line and `in "markup"`,
    /// replacing what an inner parse set. Other errors pass through.
    pub fn markup_error(&self, error: Error) -> Error {
        self.markup_error_in(self.markup, error)
    }

    /// Like [`TagParser::markup_error`], for markup that is not the tag's own: the markup of
    /// an `elsif`, which the error shows with the line of its `if`.
    pub fn markup_error_in(&self, markup: &str, error: Error) -> Error {
        if error.kind() != ErrorKind::Syntax {
            return error;
        }
        error.on_line(self.line).in_markup(strip_text(markup))
    }

    /// Fails with `Nesting too deep` where [`TagParser::body`] would: inside a hundred
    /// bodies. It is for a tag that counts as a block and reads its body itself, with
    /// [`TagParser::next_token`], as `comment` does. `raw` and `doc` do not ask.
    pub fn check_depth(&self) -> Result<(), Error> {
        if self.state.depth >= MAX_DEPTH {
            return Err(nesting_too_deep());
        }
        Ok(())
    }

    /// Parses the nodes that follow, up to a name that is no registered tag or to the end of
    /// the input, and says which. This is how `else`, `when` and the end tag reach the tag.
    pub fn body(&mut self) -> Result<(Body, Ended), Error> {
        self.check_depth()?;
        self.state.depth = self.state.depth.saturating_add(1);
        let mut body = Body::new();
        let ended = parse_into(&mut body, self.state);
        self.state.depth = self.state.depth.saturating_sub(1);
        Ok((body, ended?))
    }

    /// The whole of a block without branches: a body that must end at `end` and the tag's name.
    pub fn block(&mut self) -> Result<Body, Error> {
        let (body, ended) = self.body()?;
        if ended.is_tag(&self.end_name()) { Ok(body) } else { Err(self.unexpected(&ended)) }
    }

    /// The name that closes this tag: `end` and its own name.
    pub fn end_name(&self) -> String {
        format!("end{}", self.name)
    }

    /// The standard error for a body that ended where this tag did not expect: an `else` that
    /// does not belong, a wrong end tag, an unknown tag, or a tag never closed.
    pub fn unexpected(&self, ended: &Ended) -> Error {
        match ended {
            Ended::EndOfInput => tag_never_closed(self.name),
            Ended::Tag { name, .. } => unknown_in_block(name, self.name, &self.end_name()),
        }
    }

    /// The standard error for a tag that was never closed.
    pub fn never_closed(&self) -> Error {
        tag_never_closed(self.name)
    }

    /// The next token exactly as the lexer cut it, unparsed: text, a `{% %}` or `{{ }}` token,
    /// or a line when the tag stands in a `liquid` tag. For `raw`, `comment`, `doc` and tags
    /// like `schema`, which read their body themselves.
    pub fn next_token(&mut self) -> Option<String> {
        shift(self.state)
    }

    /// Whether the tag stands in a `liquid` tag, where each token is a line.
    pub fn in_liquid_tag(&self) -> bool {
        self.state.tokenizers.last().is_some_and(Tokenizer::for_liquid_tag)
    }

    /// Says whether the text after the tag loses its leading whitespace. A tag that reads raw
    /// tokens sets this from its closing token, with [`trims_after`].
    pub fn trim_next_text(&mut self, trim: bool) {
        self.state.trim_next = trim;
    }

    /// A typed slot the host gets back from the `Template`, such as a schema's JSON.
    pub fn slot<T: Default + Send + Sync + 'static>(&mut self) -> &mut T {
        let slot = self.state.slots.entry(TypeId::of::<T>()).or_insert_with(|| Box::<T>::default());
        // The key is the type, so the cast holds. The fallback only keeps this free of panics.
        slot.downcast_mut().unwrap_or_else(|| Box::leak(Box::default()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_tokens_split_like_the_reference() {
        let parts = tag_token("{%- if  a == b -%}").unwrap();
        assert_eq!((parts.name, parts.markup), ("if", "a == b "));
        let comment = tag_token("{%#note%}").unwrap();
        assert_eq!((comment.name, comment.markup), ("#", "note"));
        let spread = tag_token("{%\n assign\n x = 1 %}").unwrap();
        assert_eq!(
            (spread.before_name, spread.before_markup, spread.markup),
            ("\n ", "\n ", "x = 1 ")
        );
        assert_eq!(tag_token("{% %}"), None);
        assert_eq!(tag_token("{%-%}"), None);
        assert_eq!(tag_token("{%}"), None);
        assert_eq!(tag_token("{%"), None);
    }

    #[test]
    fn output_markup_drops_the_dashes() {
        assert_eq!(output_markup("{{ a }}").unwrap(), " a ");
        assert_eq!(output_markup("{{-a-}}").unwrap(), "a");
        assert_eq!(output_markup("{{-}}").unwrap(), "");
        assert_eq!(output_markup("{{}}").unwrap(), "");
        assert!(output_markup("{{ a }").is_err());
    }

    #[test]
    fn lines_and_closing_tags() {
        assert_eq!(liquid_line("  echo  x | y "), Some(("echo", "x | y ")));
        assert_eq!(liquid_line("# note"), Some(("#", "note")));
        assert_eq!(liquid_line("!"), None);
        assert_eq!(closing_tag("{% endraw %}"), Some(("", "endraw")));
        assert_eq!(closing_tag("{{ a {%- endraw -%}"), Some(("{{ a ", "endraw")));
        assert_eq!(closing_tag("{% endraw {% %}"), Some(("", "endraw")));
        assert_eq!(closing_tag("text"), None);
        assert!(trims_after("{% a -%}"));
        assert!(!trims_after("{%"));
    }
}
