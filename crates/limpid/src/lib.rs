//! limpid renders Liquid templates to the same bytes as Shopify's Ruby Liquid.
//!
//! A host builds an [`Environment`] once, parses templates with it and renders them many times:
//!
//! ```
//! use limpid::{Environment, ParseOptions, RenderOptions, Value};
//!
//! let env = Environment::builder().build();
//! let template = env.parse("Hello {{ name | upcase }}!", &ParseOptions::default())?;
//! let globals = Value::hash([("name", Value::str("world"))]);
//! let rendered = template.render(&globals, RenderOptions::default())?;
//! assert_eq!(rendered.output, b"Hello WORLD!");
//! # Ok::<(), limpid::Error>(())
//! ```
//!
//! The design is in `docs/ARCHITECTURE.md`.

pub mod error;
pub mod filters;
pub mod partials;
pub mod render;
pub mod syntax;
pub mod tags;
pub mod value;

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

pub use error::{Error, ErrorKind, RenderMode};
pub use filters::{Arity, Filter};
pub use partials::{Partial, Partials};
pub use render::{Body, Context, ForLoop, Interrupt, Limits, Output, Registers, Timestamp};
pub use syntax::{Condition, Construct, Ended, Expr, Grammar, ParseMode, TagParser, Variable};
pub use tags::{Node, Tag};
pub use value::{Date, Encoding, Hash, Int, Object, Range, Str, Time, Value};

use syntax::Slots;

/// The stack of the thread a render runs on. Nested bodies are counted and capped, and this
/// leaves each level far more room than a debug build takes.
const RENDER_STACK_BYTES: usize = 256 << 20;

/// The tags and filters templates may use, and the default source of partials. Build one,
/// share it, and parse with it. Cloning is cheap.
#[derive(Clone)]
pub struct Environment {
    registry: Arc<Registry>,
    /// Kept beside the registry, so that the environment a render hands out can leave it out.
    partials: Option<Arc<dyn Partials>>,
}

#[derive(Default)]
struct Registry {
    tags: HashMap<String, Arc<dyn Tag>>,
    filters: HashMap<String, Arc<dyn Filter>>,
}

impl Environment {
    /// A builder that starts with Liquid's standard tags and filters.
    pub fn builder() -> EnvironmentBuilder {
        filters::standard(tags::standard(EnvironmentBuilder::empty()))
    }

    /// Parses a template. Its partials are parsed with the same options during a render. A
    /// parse error carries the name `options` gives the template.
    pub fn parse(&self, source: &str, options: &ParseOptions) -> Result<Template, Error> {
        self.parse_after(source, options, &mut false)
    }

    /// Parses a template after another of the same render. `trim` is the parser's trim flag:
    /// what the parse before this one left, and on return what this one leaves, also when it
    /// fails.
    pub(crate) fn parse_after(
        &self,
        source: &str,
        options: &ParseOptions,
        trim: &mut bool,
    ) -> Result<Template, Error> {
        let name: Option<Arc<str>> = options.name.as_deref().map(Arc::from);
        let (root, slots) = syntax::parse_document(self, source, options, trim)
            .map_err(|error| error.in_template(name.as_ref()))?;
        Ok(Template {
            inner: Arc::new(Parsed {
                env: self.clone(),
                root,
                options: options.clone(),
                name,
                slots,
                trims_next: *trim,
            }),
        })
    }

    /// The tag registered as `name`.
    pub fn tag(&self, name: &str) -> Option<Arc<dyn Tag>> {
        self.registry.tags.get(name).cloned()
    }

    /// The filter registered as `name`.
    pub fn filter(&self, name: &str) -> Option<Arc<dyn Filter>> {
        self.registry.filters.get(name).cloned()
    }

    /// The source of partials a render uses unless its options name another.
    pub fn partials(&self) -> Option<Arc<dyn Partials>> {
        self.partials.clone()
    }

    /// The same tags and filters without the source of partials. A render hands this out, so
    /// that a template parsed inside it does not own the partials it may be cached in.
    pub(crate) fn without_partials(&self) -> Environment {
        Environment { registry: self.registry.clone(), partials: None }
    }
}

impl fmt::Debug for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Environment({} tags, {} filters)",
            self.registry.tags.len(),
            self.registry.filters.len()
        )
    }
}

/// Collects tags, filters and partials into an [`Environment`]. The standard tags and filters
/// are registered through these same methods.
#[derive(Default)]
pub struct EnvironmentBuilder {
    registry: Registry,
    partials: Option<Arc<dyn Partials>>,
}

impl EnvironmentBuilder {
    /// A builder with nothing registered, not even the standard tags and filters.
    pub fn empty() -> EnvironmentBuilder {
        EnvironmentBuilder::default()
    }

    /// Registers a tag, replacing an earlier one of that name. A function
    /// `fn(&mut TagParser) -> Result<Box<dyn Node>, Error>` is a tag.
    pub fn tag(mut self, name: &str, tag: impl Tag + 'static) -> EnvironmentBuilder {
        self.registry.tags.insert(name.to_string(), Arc::new(tag));
        self
    }

    /// Registers a filter, replacing an earlier one of that name.
    pub fn filter(mut self, name: &str, filter: impl Filter + 'static) -> EnvironmentBuilder {
        self.registry.filters.insert(name.to_string(), Arc::new(filter));
        self
    }

    /// Registers a function as a filter that takes `arity` arguments after its input.
    pub fn filter_fn(
        self,
        name: &str,
        arity: Arity,
        call: filters::FilterFn,
    ) -> EnvironmentBuilder {
        self.filter(name, filters::FnFilter::new(arity, call))
    }

    /// Sets where `include` and `render` find their templates. A render may name another.
    pub fn partials(mut self, partials: impl Partials + 'static) -> EnvironmentBuilder {
        self.partials = Some(Arc::new(partials));
        self
    }

    pub fn build(self) -> Environment {
        Environment { registry: Arc::new(self.registry), partials: self.partials }
    }
}

/// How a template is parsed. A template keeps its options, and its partials are parsed with
/// them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ParseOptions {
    pub mode: ParseMode,
    /// Whether errors carry the line they happened on.
    pub line_numbers: bool,
    /// The name errors print, as in `Liquid error (snippets/card line 3)`.
    pub name: Option<String>,
}

/// How a template is rendered.
#[derive(Default)]
pub struct RenderOptions {
    /// Whether the first error ends the render or each is written where it happened.
    pub mode: RenderMode,
    /// A variable nobody set is an error instead of nil.
    pub strict_variables: bool,
    /// A filter nobody registered is an error instead of passing its input on.
    pub strict_filters: bool,
    pub limits: Limits,
    /// Host values for filters, tags and objects, which templates cannot read.
    pub registers: Registers,
    /// Where `include` and `render` find their templates, in place of the environment's.
    pub partials: Option<Arc<dyn Partials>>,
    /// What `now` and `today` mean. The engine never reads the clock.
    pub now: Option<Timestamp>,
    /// The time zone, in seconds east of UTC.
    pub utc_offset: i32,
}

/// What a render produced.
#[derive(Clone, Debug)]
pub struct Rendered {
    /// The bytes written. They are text in `encoding`, which is UTF-8 unless a value brought
    /// bytes in another encoding.
    pub output: Vec<u8>,
    pub encoding: Encoding,
    /// Every error the render recorded, in order.
    pub errors: Vec<Error>,
}

/// A parsed template. It is immutable, cheap to clone, and can render on many threads at once.
#[derive(Clone)]
pub struct Template {
    inner: Arc<Parsed>,
}

struct Parsed {
    env: Environment,
    root: Body,
    options: ParseOptions,
    name: Option<Arc<str>>,
    slots: Slots,
    /// The parser's trim flag after the last token: whether the template ended in `-%}` or
    /// `-}}`. The first partial a render parses starts from it.
    trims_next: bool,
}

impl Template {
    /// The name the template was parsed under.
    pub fn name(&self) -> Option<&str> {
        self.inner.name.as_deref()
    }

    pub fn options(&self) -> &ParseOptions {
        &self.inner.options
    }

    /// What a tag left for the host while parsing, such as a schema's JSON.
    pub fn slot<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.inner.slots.get(&TypeId::of::<T>()).and_then(|slot| slot.downcast_ref())
    }

    /// Renders the template. `globals` is a hash, or an [`Object`] that resolves names on
    /// first use.
    ///
    /// In raise mode the first error comes back as `Err`. In inline mode the result holds the
    /// output, with each error's text where it happened, and every recorded error. One error
    /// comes back as `Err` in inline mode too, as the reference raises it: text of the template
    /// outside every tag that cannot join the output, because a value turned the output into
    /// another encoding and the text holds a byte beyond ASCII.
    ///
    /// The render runs on a thread of its own, started for this call and joined before it
    /// returns. Objects, filters, tags and partials are therefore called on that thread: what
    /// the caller keeps in a thread-local, such as an async runtime's handle or a tracing span,
    /// is not there, and belongs in a register or in the object itself. A panic in one of them
    /// ends the render with an `internal` error whose cause holds the panic's message, in
    /// either render mode, and the output written so far is dropped.
    pub fn render(&self, globals: &Value, options: RenderOptions) -> Result<Rendered, Error> {
        let render = move || {
            let mut cx = Context::new(
                self.inner.env.clone(),
                self.inner.options.clone(),
                globals.clone(),
                options,
            )
            .after_parse(self.inner.trims_next);
            self.render_root(&mut cx)
        };
        // The walk recurses once per nested body, so it runs on a stack sized for the cap.
        std::thread::scope(|scope| {
            let thread = std::thread::Builder::new()
                .stack_size(RENDER_STACK_BYTES)
                .spawn_scoped(scope, render);
            match thread.map(|handle| handle.join()) {
                Ok(Ok(result)) => result,
                Ok(Err(panic)) => Err(render_panicked(panic.as_ref())),
                Err(error) => {
                    Err(Error::internal(format!("the render thread did not start: {error}")))
                }
            }
        })
    }

    fn render_root(&self, cx: &mut Context) -> Result<Rendered, Error> {
        let mut out = Output::new();
        cx.swap_template_name(self.inner.name.clone());
        match self.inner.root.render(cx, &mut out) {
            Ok(()) => {}
            // A limit breach at the root: its message replaces the whole output.
            Err(error) if error.kind() == ErrorKind::Memory => {
                let error = cx.abort(error)?;
                out = Output::new();
                out.push_str(&error.to_string());
            }
            Err(error) => return Err(error),
        }
        let encoding = out.encoding();
        Ok(Rendered { output: out.into_bytes(), encoding, errors: cx.take_errors() })
    }

    /// Renders the template inside a render, as `include` and `render` do with a partial: it
    /// sets the template name errors print and starts the per-template scores afresh. A limit
    /// breach stops the template without a message, and the caller goes on.
    pub fn render_into(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        cx.reset_scores()?;
        let name = self.inner.name.clone().or_else(|| cx.template_name().map(Arc::from));
        let previous = cx.swap_template_name(name);
        let result = match self.inner.root.render(cx, out) {
            Err(error) if error.kind() == ErrorKind::Memory => cx.abort(error).map(drop),
            other => other,
        };
        cx.swap_template_name(previous);
        result
    }
}

/// The cause every panic in a render is reported under, followed by the panic's message.
pub const RENDER_PANICKED: &str = "the render panicked";

fn render_panicked(panic: &(dyn Any + Send)) -> Error {
    let message = panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str));
    Error::internal(match message {
        Some(message) => format!("{RENDER_PANICKED}: {message}"),
        None => RENDER_PANICKED.to_string(),
    })
}

impl fmt::Debug for Template {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Template")
            .field("name", &self.inner.name)
            .field("root", &self.inner.root)
            .finish()
    }
}
