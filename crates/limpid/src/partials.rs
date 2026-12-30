//! Where `include` and `render` find their templates.

use std::collections::HashMap;

use crate::error::{Error, ErrorKind};
use crate::{Context, ParseOptions, Template};

/// What a host hands back for a partial's name.
#[derive(Clone, Debug)]
pub enum Partial {
    /// The source, which the engine parses with the options of the including template.
    /// `name` is what errors print, as in `Liquid error (snippets/card line 3)`.
    Source { name: String, source: String },
    /// A template the host parsed itself, with `cx.environment()` and the options `load` was
    /// given, and may keep across renders. Errors print the name it was parsed under, and so
    /// does the error of a parse that failed, which `load` hands on as it is.
    ///
    /// Parse it with the environment of the context and not with one the host holds: the
    /// context's has no source of partials, so a cache of such templates may live in the very
    /// `Partials` an environment owns without the two keeping each other alive.
    ///
    /// When [`ParseOptions::validate_filters`] is set, a template parsed without validation or
    /// with a different registry is rejected with [`ErrorKind::Context`]. Keep a separate cache
    /// per environment and key it by the full parse options, including the validation flag.
    Template(Template),
}

impl Partial {
    pub fn source(name: impl Into<String>, source: impl Into<String>) -> Partial {
        Partial::Source { name: name.into(), source: source.into() }
    }
}

/// Where `{% include %}` and `{% render %}` find their templates.
pub trait Partials: Send + Sync {
    /// Loads the partial `name`. The engine asks once per name and parse mode in a render and
    /// caches the result for the rest of it. A load that fails, or whose source does not
    /// parse, is not remembered: it is asked for again at each use.
    ///
    /// `options` are those of the template being rendered, with `name` set to the partial's
    /// name. A host that parses the source itself parses with them, after replacing `name`
    /// when errors should print another, and may key its cache of templates by them.
    ///
    /// When there is no such partial, the error says so: Liquid has no wording of its own.
    fn load(&self, name: &str, options: &ParseOptions, cx: &Context) -> Result<Partial, Error>;
}

/// Partials held in memory, by name.
impl Partials for HashMap<String, String> {
    fn load(&self, name: &str, _options: &ParseOptions, _cx: &Context) -> Result<Partial, Error> {
        match self.get(name) {
            Some(source) => Ok(Partial::source(name, source.as_str())),
            None => Err(Error::new(ErrorKind::FileSystem, format!("No such template '{name}'"))),
        }
    }
}
