//! `{% tablerow item in collection cols: 3 %}`: a loop that writes table rows and cells.
//!
//! It walks what `for` walks and shares the window with it (`for_::window`), but it reads
//! `cols`, `limit` and `offset` with Ruby's `to_i` where `for` insists on an integer, it writes
//! a row even when there is nothing to walk, and it has no `else`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::for_::{reach, window};
use crate::error::{self, Error};
use crate::syntax::{TokenKind, legacy};
use crate::value::{self, Int, MathError, Object, Str, Value};
use crate::{
    Body, Construct, Context, EnvironmentBuilder, Expr, Grammar, Interrupt, Node, Output, TagParser,
};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("tablerow", parse)
}

/// The attributes the token grammar accepts. `range` is accepted and never read.
const ALLOWED_ATTRIBUTES: [&str; 4] = ["cols", "limit", "offset", "range"];

#[derive(Debug)]
struct TableRow {
    variable: String,
    collection: Expr,
    attributes: Attributes,
    body: Body,
}

/// The attributes the tag reads when it renders. One written twice keeps its last value.
#[derive(Debug, Default)]
struct Attributes {
    cols: Option<Expr>,
    limit: Option<Expr>,
    offset: Option<Expr>,
}

impl Attributes {
    fn set(&mut self, key: &str, value: Expr) {
        match key {
            "cols" => self.cols = Some(value),
            "limit" => self.limit = Some(value),
            "offset" => self.offset = Some(value),
            // Any other key is parsed and never evaluated.
            _ => {}
        }
    }
}

struct Markup {
    variable: String,
    collection: Expr,
    attributes: Attributes,
}

fn parse_markup(parser: &TagParser) -> Result<Markup, Error> {
    let mut attributes = Attributes::default();
    match parser.grammar(Construct::Tag) {
        Grammar::Token => {
            let mut tokens = parser.tokens(parser.markup())?;
            let variable = tokens.consume(TokenKind::Id)?;
            if !tokens.accept_id("in") {
                return Err(error::for_invalid_in());
            }
            let collection = tokens.expr()?;
            tokens.accept(TokenKind::Comma);
            while tokens.look(TokenKind::Id) {
                let key = tokens.consume_any();
                if !ALLOWED_ATTRIBUTES.contains(&key.as_str()) {
                    return Err(Error::syntax(format!(
                        "Invalid attribute '{key}' in tablerow loop. Valid attributes are cols, limit, offset, and range"
                    )));
                }
                tokens.consume(TokenKind::Colon)?;
                attributes.set(&key, tokens.expr()?);
                tokens.accept(TokenKind::Comma);
            }
            tokens.finish()?;
            Ok(Markup { variable, collection, attributes })
        }
        Grammar::Legacy => {
            let (variable, collection) =
                legacy::tablerow_markup(parser.markup()).ok_or_else(|| {
                    Error::syntax(
                        "Syntax Error in 'table_row loop' - Valid syntax: table_row [item] in [collection] cols=3",
                    )
                })?;
            let collection = parser.expr(collection)?;
            // Every `key: value` of the markup is an attribute, whatever its key.
            for (key, value) in legacy::attributes(parser.markup()) {
                attributes.set(key, parser.expr(value)?);
            }
            Ok(Markup { variable: variable.to_string(), collection, attributes })
        }
    }
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let markup = parse_markup(parser).map_err(|error| parser.markup_error(error))?;
    Ok(Box::new(TableRow {
        variable: markup.variable,
        collection: markup.collection,
        attributes: markup.attributes,
        body: parser.block()?,
    }))
}

/// What `cols`, `limit` and `offset` become: Ruby's `to_i`, so nil and text without a number
/// are zero and a float loses its fraction. A value with no `to_i` is `invalid integer`.
fn attribute_to_i(value: &Value) -> Result<Int, Error> {
    match value {
        Value::Float(f) if !f.is_finite() => Err(error::float_domain(&value::float_to_s(*f))),
        other => value::to_i(other)?.ok_or_else(error::invalid_integer),
    }
}

impl TableRow {
    fn attribute(attribute: Option<&Expr>, cx: &mut Context) -> Result<Option<Int>, Error> {
        match attribute {
            Some(expr) => attribute_to_i(&cx.evaluate(expr)?).map(Some),
            None => Ok(None),
        }
    }

    fn walk(
        &self,
        items: &value::LoopItems,
        tablerowloop: &TableRowLoop,
        cx: &mut Context,
        out: &mut Output,
    ) -> Result<(), Error> {
        for index in 0..items.len() {
            let Some(item) = reach(items, index, cx)? else { break };
            cx.set_local(&self.variable, item);
            out.push_str("<td class=\"col");
            out.push_str(&tablerowloop.col().to_string());
            out.push_str("\">");
            // The reference renders a cell aside and appends it, as `ifchanged` does. A body
            // that fails as a whole leaves nothing of its cell, and a cell that cannot join
            // the output fails the table.
            let mut cell = Output::new();
            self.body.render(cx, &mut cell)?;
            out.write(&cell.into_str())?;
            out.push_str("</td>");
            cx.charge_write(out)?;
            if cx.pop_interrupt() == Some(Interrupt::Break) {
                break;
            }
            if tablerowloop.col_last() && !tablerowloop.last() {
                out.push_str("</tr>\n<tr class=\"row");
                out.push_str(&tablerowloop.row().saturating_add(1).to_string());
                out.push_str("\">");
                cx.charge_write(out)?;
            }
            tablerowloop.increment();
        }
        Ok(())
    }
}

impl Node for TableRow {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let collection = cx.evaluate(&self.collection)?;
        // Nil and false write nothing at all, and their attributes are never evaluated.
        if !value::truthy(&collection) {
            return Ok(());
        }
        let from = Self::attribute(self.attributes.offset.as_ref(), cx)?.unwrap_or(Int::ZERO);
        let to = match Self::attribute(self.attributes.limit.as_ref(), cx)? {
            Some(limit) => Some(from.add(&limit)?),
            None => None,
        };
        let items = window(&collection, &from, to.as_ref(), true, cx)?;
        let cols = Self::attribute(self.attributes.cols.as_ref(), cx)?
            .unwrap_or_else(|| Int::from(items.len()));

        out.push_str("<tr class=\"row1\">\n");
        cx.charge_write(out)?;
        cx.scoped(|cx| {
            let tablerowloop = Arc::new(TableRowLoop::new(items.len(), cols));
            cx.set_local("tablerowloop", Value::Object(tablerowloop.clone()));
            self.walk(&items, &tablerowloop, cx, out)
        })?;
        out.push_str("</tr>\n");
        cx.charge_write(out)
    }

    fn blank(&self) -> bool {
        self.body.blank()
    }
}

/// Liquid's `tablerowloop`: where the loop stands, as a pass and as a cell of the table.
#[derive(Debug)]
struct TableRowLoop {
    length: usize,
    /// Cells per row. Any integer: zero, a negative one or one beyond the length never ends a
    /// row.
    cols: Int,
    index: AtomicUsize,
    /// From 1, as is `row`.
    col: AtomicUsize,
    row: AtomicUsize,
}

impl TableRowLoop {
    fn new(length: usize, cols: Int) -> TableRowLoop {
        TableRowLoop {
            length,
            cols,
            index: AtomicUsize::new(0),
            col: AtomicUsize::new(1),
            row: AtomicUsize::new(1),
        }
    }

    fn index(&self) -> usize {
        self.index.load(Ordering::Relaxed)
    }

    fn col(&self) -> usize {
        self.col.load(Ordering::Relaxed)
    }

    fn row(&self) -> usize {
        self.row.load(Ordering::Relaxed)
    }

    fn last(&self) -> bool {
        self.index().checked_add(1) == Some(self.length)
    }

    fn col_last(&self) -> bool {
        Int::from(self.col()) == self.cols
    }

    /// Moves to the next pass: the next cell of the row, or the first of the next row.
    fn increment(&self) {
        self.index.store(self.index().saturating_add(1), Ordering::Relaxed);
        if self.col_last() {
            self.col.store(1, Ordering::Relaxed);
            self.row.store(self.row().saturating_add(1), Ordering::Relaxed);
        } else {
            self.col.store(self.col().saturating_add(1), Ordering::Relaxed);
        }
    }

    fn property(&self, name: &[u8]) -> Option<Result<Value, Error>> {
        let int = |result: Result<Int, MathError>| result.map(Value::Int).map_err(Error::from);
        let (length, index) = (Int::from(self.length), Int::from(self.index()));
        Some(match name {
            b"length" => Ok(Value::Int(length)),
            b"index" => int(index.add(&Int::ONE)),
            b"index0" => Ok(Value::Int(index)),
            b"rindex" => int(length.sub(&index)),
            b"rindex0" => int(length.sub(&index).and_then(|rest| rest.sub(&Int::ONE))),
            b"first" => Ok(Value::Bool(index.is_zero())),
            b"last" => Ok(Value::Bool(self.last())),
            b"col" => Ok(Value::from(self.col())),
            b"col0" => Ok(Value::from(self.col().saturating_sub(1))),
            b"col_first" => Ok(Value::Bool(self.col() == 1)),
            b"col_last" => Ok(Value::Bool(self.col_last())),
            b"row" => Ok(Value::from(self.row())),
            _ => return None,
        })
    }
}

impl Object for TableRowLoop {
    fn get(&self, key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        match key {
            Value::Str(name) => self.property(name.as_bytes()).transpose(),
            _ => Ok(None),
        }
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("Liquid::TablerowloopDrop"))
    }
}
