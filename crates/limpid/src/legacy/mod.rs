//! A Liquid engine for templates written by people and models we do not trust.
//!
//! It differs from Shopify's Liquid on purpose in two ways: `{{ }}` escapes HTML unless a value
//! went through `raw`, and every render runs on a fixed budget of steps, bytes and depth.

mod error;
mod filters;
mod lexer;
mod parser;
mod render;
mod value;

pub use error::{Error, Kind};
pub use render::{Cx, Host, Limits, NoHost, Scope};
pub use value::{Map, Value, escape_html};

use std::sync::Arc;

#[derive(Debug)]
pub struct Template {
    pub(crate) name: Arc<str>,
    pub(crate) nodes: Vec<parser::Node>,
    /// The body of `{% schema %}`, unparsed.
    pub schema: Option<String>,
}

impl Template {
    pub fn parse(name: &str, src: &str) -> Result<Template, Error> {
        parser::parse(name, src)
    }

    /// Renders with no host, for a template that uses no snippets or blocks.
    pub fn render(&self, globals: &Map, limits: Limits) -> Result<String, Error> {
        let mut cx = Cx::new(&NoHost, globals, limits);
        cx.render(self, &mut Scope::default())?;
        Ok(cx.out)
    }
}
