//! A parsed run of text and nodes, and the only way to render it.

use std::sync::Arc;

use super::{Context, Output};
use crate::error::{Error, disabled_tag};
use crate::tags::Node;
use crate::value::{is_space_byte, rstrip};

/// The nodes between two tags: what a block tag holds as its children. A tag gets one from
/// [`TagParser::body`](crate::TagParser::body) and renders it with [`Body::render`]. What is
/// inside stays private, so that the tree walk can become something faster.
#[derive(Debug)]
pub struct Body {
    entries: Vec<Entry>,
    blank: bool,
}

/// A body with nothing in it, which is blank.
impl Default for Body {
    fn default() -> Body {
        Body::new()
    }
}

#[derive(Debug)]
enum Entry {
    Text(Box<str>),
    Node {
        node: Box<dyn Node>,
        line: Option<u32>,
        /// The tag's name, which another tag may have disabled. `None` for `{{ }}`.
        tag: Option<Arc<str>>,
    },
}

impl Body {
    pub(crate) fn new() -> Body {
        Body { entries: Vec::new(), blank: true }
    }

    pub(crate) fn push_text(&mut self, text: &str) {
        self.blank &= text.bytes().all(is_space_byte);
        self.entries.push(Entry::Text(text.into()));
    }

    pub(crate) fn push_node(
        &mut self,
        node: Box<dyn Node>,
        line: Option<u32>,
        tag: Option<Arc<str>>,
    ) {
        // `{{ }}` is never blank, whatever it prints.
        self.blank &= tag.is_some() && node.blank();
        self.entries.push(Entry::Node { node, line, tag });
    }

    /// Strips the end of the text before a `{%-` or `{{-`, when text is what stands there.
    pub(crate) fn rstrip_last_text(&mut self) {
        if let Some(Entry::Text(text)) = self.entries.last_mut() {
            let kept = rstrip(text.as_bytes()).len();
            if let Some(stripped) = text.get(..kept) {
                *text = stripped.into();
            }
        }
    }

    /// True while every node is blank: whitespace text, and tags a reader never sees.
    pub fn blank(&self) -> bool {
        self.blank
    }

    /// Whether the body holds nothing at all.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Drops the text of a blank body, which is all whitespace. A blank `if`, `unless`, `case`
    /// or `for` calls this on its bodies, so that it prints nothing.
    pub fn remove_blank_text(&mut self) {
        if self.blank {
            self.entries.retain(|entry| !matches!(entry, Entry::Text(_)));
        }
    }

    /// Renders the nodes in order. This is the only way to render child nodes, for host tags
    /// too: it charges the render score, catches each node's error and lets the render mode
    /// decide what becomes of it, stops while an interrupt is pending, checks the write score
    /// after each node and counts nesting.
    ///
    /// An `Err` is an error the caller must hand on untouched: a raised error in raise mode, a
    /// limit breach that is on its way to the template boundary, or text of the template that
    /// could not join the output, which becomes the error of the tag that holds this body.
    pub fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        cx.enter_body()?;
        let result = self.render_entries(cx, out);
        cx.leave_body();
        result
    }

    fn render_entries(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        cx.charge_render(self.entries.len())?;
        for entry in &self.entries {
            match entry {
                // Text that cannot join the output fails the body, not a node of it: the
                // reference appends it outside the place where it catches a node's error.
                Entry::Text(text) => out.write_text(text)?,
                Entry::Node { node, line, tag } => {
                    let rendered = match tag {
                        Some(name) if cx.tag_disabled(name) => Err(disabled_tag(name)),
                        _ => node.render(cx, out),
                    };
                    if let Err(error) = rendered {
                        cx.handle(error, *line, tag.is_some() && node.blank(), out)?;
                    }
                    if cx.interrupted() {
                        break;
                    }
                }
            }
            cx.charge_write(out)?;
        }
        Ok(())
    }
}
