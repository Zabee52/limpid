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
mod stack;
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
pub use stack::with_render_stack;
pub use syntax::{Condition, Construct, Ended, Expr, Grammar, ParseMode, TagParser, Variable};
pub use tags::{Node, Tag};
pub use value::{
    Date, Encoding, Hash, Int, Object, Range, Str, Time, Value, ZoneOffset, ZoneRules,
};

use syntax::Slots;

/// Allow for nested blocks, liquid tags and an expression at their independent depth caps.
const PARSE_STACK_BYTES: usize = 8 << 20;

fn on_parse_stack<T: Send>(parse: impl FnOnce() -> Result<T, Error> + Send) -> Result<T, Error> {
    if let Some(_lease) = stack::Lease::take() {
        return parse();
    }
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .stack_size(PARSE_STACK_BYTES)
            .spawn_scoped(scope, parse)
            .map_err(|error| Error::internal(format!("the parse thread did not start: {error}")))?;
        match thread.join() {
            Ok(result) => result,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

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

#[derive(Clone, Default)]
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
    ///
    /// By default, a host tag parser runs on a separate thread without the caller's thread-local
    /// state. Inside [`with_render_stack`], a root parse reuses the worker thread. A panic in
    /// the parser unwinds to the caller in either case.
    /// Lazy [`Partial::Source`] parsing uses the render thread's stack directly.
    pub fn parse(&self, source: &str, options: &ParseOptions) -> Result<Template, Error> {
        self.parse_source(source, options, None)
    }

    /// A lazy partial already has the render stack and shares its trim flag with the next
    /// parse, even on failure. A root starts with a fresh flag and needs its own stack.
    fn parse_source(
        &self,
        source: &str,
        options: &ParseOptions,
        render_trim: Option<&mut bool>,
    ) -> Result<Template, Error> {
        let name: Option<Arc<str>> = options.name.as_deref().map(Arc::from);
        if options.max_source_bytes.is_some_and(|limit| source.len() > limit) {
            return Err(error::memory_limits().in_template(name.as_ref()));
        }
        let is_root = render_trim.is_none();
        let mut root_trim = false;
        let trim = render_trim.unwrap_or(&mut root_trim);
        let mut parse = || syntax::parse_document(self, source, options, trim);
        let parsed = if is_root { on_parse_stack(parse) } else { parse() };
        let (root, slots) = parsed.map_err(|error| error.in_template(name.as_ref()))?;
        Ok(Template {
            inner: Arc::new(Parsed {
                env: self.clone(),
                root,
                output_hint: source.len().min(4096),
                options: options.clone(),
                name,
                slots,
                trims_next: *trim,
            }),
        })
    }

    /// The tag registered as `name`. To register it again, in another environment or under
    /// another name, hand the builder a function that calls it:
    /// `builder.tag("alias", move |parser: &mut TagParser| tag.parse(parser))`.
    pub fn tag(&self, name: &str) -> Option<Arc<dyn Tag>> {
        self.registry.tags.get(name).cloned()
    }

    /// The filter registered as `name`. It is a [`Filter`] itself, so `builder.filter("alias",
    /// filter)` registers it again.
    pub fn filter(&self, name: &str) -> Option<Arc<dyn Filter>> {
        self.registry.filters.get(name).cloned()
    }

    fn has_filter(&self, name: &str) -> bool {
        self.registry.filters.contains_key(name)
    }

    /// The names tags are registered under, in no order. `liquid` is not among the standard
    /// ones, since it belongs to the parser. A tag a host registers under that name is listed
    /// here, and is never called ([`EnvironmentBuilder::tag`]).
    pub fn tag_names(&self) -> impl Iterator<Item = &str> {
        self.registry.tags.keys().map(String::as_str)
    }

    /// The names filters are registered under, in no order.
    pub fn filter_names(&self) -> impl Iterator<Item = &str> {
        self.registry.filters.keys().map(String::as_str)
    }

    /// The source of partials a render uses unless its options name another.
    pub fn partials(&self) -> Option<Arc<dyn Partials>> {
        self.partials.clone()
    }

    /// A builder that starts with everything this environment holds: its tags, its filters
    /// and its source of partials. It is how one environment is made from another, with a tag
    /// added, replaced or taken out.
    pub fn to_builder(&self) -> EnvironmentBuilder {
        EnvironmentBuilder { registry: (*self.registry).clone(), partials: self.partials.clone() }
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
    ///
    /// The parser keeps one name for itself, as Ruby Liquid's does: the lines of `liquid` are
    /// statements of the body the tag stands in, so a tag registered as `liquid` is never
    /// called. Every other name, `raw`, `comment` and `#` included, is a registered tag that
    /// can be replaced or taken out. `{{ }}` is no tag, and it and `{% liquid %}` work in an
    /// environment with nothing registered.
    pub fn tag(mut self, name: &str, tag: impl Tag + 'static) -> EnvironmentBuilder {
        self.registry.tags.insert(name.to_string(), Arc::new(tag));
        self
    }

    /// Takes out the tag registered as `name`, a standard one included: a template that uses
    /// it then fails to parse with `Unknown tag`, as for any name nobody registered.
    pub fn without_tag(mut self, name: &str) -> EnvironmentBuilder {
        self.registry.tags.remove(name);
        self
    }

    /// Takes out the filter registered as `name`: a template that uses it gets its input
    /// back, or an error under strict filters, as for any name nobody registered.
    pub fn without_filter(mut self, name: &str) -> EnvironmentBuilder {
        self.registry.filters.remove(name);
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

    /// The environment, which is immutable from here on.
    pub fn build(self) -> Environment {
        Environment { registry: Arc::new(self.registry), partials: self.partials }
    }
}

/// How a template is parsed. A template keeps its options, and its partials are parsed with
/// them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ParseOptions {
    pub mode: ParseMode,
    /// Reject an unregistered filter in any parsed chain, even in an unreachable branch.
    /// The error is [`ErrorKind::UndefinedFilter`], with the template's name and, when
    /// tracked, the line of the output or tag. The check neither evaluates nor calls filters.
    ///
    /// Both `include` and `render` load partials lazily. To validate before publication, parse
    /// each permitted target separately with this option, including dynamic targets.
    /// [`Partial::Template`] requires the same registry and validation enabled.
    /// Runtime calls such as [`Context::invoke`] obey the render's strictness options instead.
    pub validate_filters: bool,
    /// Whether errors carry the line they happened on.
    pub line_numbers: bool,
    /// The name errors print, as in `Liquid error (snippets/card line 3)`.
    pub name: Option<String>,
    /// Maximum UTF-8 bytes per source, inclusive. `None` (the default) has no limit.
    /// The parser checks the root and every [`Partial::Source`] before copying or lexing
    /// them. A larger source returns [`ErrorKind::Memory`] under its own name.
    ///
    /// Bound reads and decompression before allocating strings. Budget the total bytes and
    /// number of sources separately. [`Partial::Template`] is already compiled: parse it
    /// with the supplied options and key the cache by them.
    pub max_source_bytes: Option<usize>,
}

/// Ruby Liquid's `global_filter`: a function a value passes through after its own filters.
pub type GlobalFilter = Arc<dyn Fn(Value, &mut Context) -> Result<Value, Error> + Send + Sync>;

/// A host's transformation at a value's output site. See [`RenderOptions::output_filter`].
pub type OutputFilter = GlobalFilter;

/// Ruby Liquid's `exception_renderer`: the text an error becomes where it happened.
pub type ErrorRenderer = Arc<dyn Fn(&Error) -> String + Send + Sync>;

/// How a template is rendered.
#[derive(Default)]
pub struct RenderOptions {
    /// Whether the first error ends the render or each is written where it happened.
    pub mode: RenderMode,
    /// A variable nobody set is an error instead of nil. Not inside a partial that `render`
    /// renders: Ruby Liquid builds that partial's context anew and does not carry this
    /// option, `strict_filters` or `global_filter` into it, so there a missing variable is nil
    /// again. A partial that `include` renders shares its caller's context and keeps all three.
    pub strict_variables: bool,
    /// A filter nobody registered is an error instead of passing its input on. Not inside a
    /// partial that `render` renders, as for `strict_variables`.
    pub strict_filters: bool,
    /// Whether an unknown filter is an error when called in [`Context::isolated`], including
    /// nested `render` tags. Independent of [`Self::strict_filters`] in the caller. Both
    /// options check only calls that run. See [`ParseOptions::validate_filters`] for parsing.
    pub strict_filters_in_isolated_frames: bool,
    pub limits: Limits,
    /// Host values for filters, tags and objects, which templates cannot read.
    pub registers: Registers,
    /// Where `include` and `render` find their templates, in place of the environment's.
    pub partials: Option<Arc<dyn Partials>>,
    /// What `now` and `today` mean. The engine never reads the clock.
    pub now: Option<Timestamp>,
    /// The time zone, in seconds east of UTC, for a zone that has one offset all year.
    pub utc_offset: i32,
    /// The time zone as rules, for one whose offset changes with the date, as with daylight
    /// saving: a function from an instant to the zone's offset and name then, which the host
    /// answers from its own zone database. It replaces `utc_offset`. The clock, an epoch
    /// number and a text that names no zone are then shown and read as the zone has them on
    /// their own date, and `%Z` prints the name. A text can name the zone by the names the
    /// rules give in its year, as `10:00 CEST` does under Berlin's.
    pub zone: Option<ZoneRules>,
    /// The value of every `{{ }}`, `echo` and `assign` passes through Ruby Liquid's
    /// `global_filter` after its own filters, before it is
    /// written or stored. So a value that is assigned and then written passes twice, as in
    /// Ruby. An error it returns is the error of the tag it ran for. As in Ruby too, it does
    /// not reach into a partial that `render` renders, whose output is written as it is: a
    /// host that escapes with it escapes there by other means, such as an `escape` in the
    /// partial. A partial that `include` renders passes through it.
    pub global_filter: Option<GlobalFilter>,
    /// A host policy for `{{ }}`, `echo` and the selected value of `cycle`, including inside
    /// `include` and isolated `render` partials. Off by default. Each write passes its whole
    /// value through the function once, after its own filters and any applicable
    /// [`global_filter`](Self::global_filter). The node prints the returned value as usual
    /// and handles an error as its own. A host can use [`Value::downcast`] to recognize a
    /// trusted object before converting ordinary values to escaped text.
    ///
    /// Assignments and conditions do not call it. A `capture` filters the writes inside it
    /// and stores an ordinary string, so writing that string filters it again. The usual
    /// limits count the resulting bytes after the write, including inside a capture.
    ///
    /// This does not sanitize template text, error messages or a host tag's own writes.
    /// Host tags can opt in with [`Context::apply_output_filter`].
    pub output_filter: Option<OutputFilter>,
    /// Ruby Liquid's `exception_renderer`, for inline mode: called with each error the render
    /// records, it gives the text that is written where the error happened, in place of
    /// `Liquid error (line 1): ...`. It is called for the errors that write nothing too, those
    /// of a blank tag, of an undefined variable and of a limit that ends a partial, and its
    /// text is then dropped. Raise mode does not call it.
    pub exception_renderer: Option<ErrorRenderer>,
    /// Renders as Ruby Liquid does in a Ruby process that has loaded ActiveSupport, the
    /// library Rails is built on. Off by default: a render then follows the `liquid` gem on
    /// its own.
    ///
    /// ActiveSupport redefines methods of Ruby's own classes, and four of them change what a
    /// template renders. With this on:
    ///
    /// - A UTF-8 string is `blank` when it is only Unicode white space, such as a no-break
    ///   space. Off, and in every other encoding, only ASCII white space counts: space, tab,
    ///   line feed, vertical tab, form feed and carriage return.
    /// - A range `contains` a range that lies within it: `(1..5) contains (2..3)`. Off, a
    ///   range contains numbers only.
    /// - A [`Time`] has an order with a [`Date`], taken as the midnight UTC it starts at, and
    ///   with a number, read as a Julian day, and `==` holds where the two are level. Off,
    ///   `<` is the error `comparison of Time with Date failed`, `sort` is `cannot sort
    ///   values of incompatible types`, and `==` is false.
    /// - A [`Date`] inside an array or a hash prints as `Thu, 29 Feb 2024`. Off, it prints as
    ///   Ruby's own `#<Date: 2024-02-29 ((2460370j,0s,0n),+0s,2299161j)>`.
    ///
    /// The four go together, as in Ruby, where a process has loaded ActiveSupport or has
    /// not. For the same reason the option holds for the whole render, inside every partial,
    /// where `strict_variables` stops at `render`. [`Context::active_support`] reads it, for
    /// a filter, tag or object of the host whose own answer depends on the same thing.
    ///
    /// Two things ActiveSupport brings do not depend on it. A string marked with
    /// [`Str::html_safe`], ActiveSupport's `SafeBuffer`, escapes what is joined to it either
    /// way: the mark is in the data a host passes. And a [`Time`] against a string answers
    /// as plain Ruby does either way, where ActiveSupport reads the string as a time: `<` is
    /// the error `comparison of Time with String failed` and `==` is false.
    ///
    /// One thing plain Ruby does is not followed with it off. Ruby's own `Time#<=>` hands a
    /// value that is no time to that value's `<=>`, so there an object that has an order
    /// with a time is sorted with one and can equal one. Here a [`Time`] on the left of a
    /// host's object does not ask it: the two have no order and are not equal. With the
    /// object on the left its own `compare` and `equals` answer.
    pub active_support: bool,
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
    // Bound speculative allocation for long templates that produce little output.
    output_hint: usize,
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
    /// By default each call starts and joins a new thread. Inside [`with_render_stack`],
    /// top-level renders reuse the worker thread. Pass request state to hooks in registers
    /// or in the objects themselves. In either render mode, a panic in a hook drops the output
    /// and returns an `internal` error whose cause holds the panic's message.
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
        if let Some(_lease) = stack::Lease::take() {
            // The closure owns the render context. Discard it on unwind, as join does below.
            return std::panic::catch_unwind(std::panic::AssertUnwindSafe(render))
                .unwrap_or_else(|panic| Err(render_panicked(panic.as_ref())));
        }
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
        let mut out = Output::with_capacity(self.inner.output_hint);
        cx.swap_template_name(self.inner.name.clone());
        match self.inner.root.render(cx, &mut out) {
            Ok(()) => {}
            // A limit breach at the root: its message replaces the whole output.
            Err(error) if error.kind() == ErrorKind::Memory => {
                let error = cx.abort(error)?;
                out = Output::new();
                out.push_str(&cx.error_text(&error));
            }
            Err(error) => return Err(error),
        }
        let encoding = out.encoding();
        Ok(Rendered { output: out.into_bytes(), encoding, errors: cx.take_errors() })
    }

    fn name_or(&self, fallback: Option<&str>) -> Option<Arc<str>> {
        self.inner.name.clone().or_else(|| fallback.map(Arc::from))
    }

    // A precompiled template has no source to reparse. The registry is immutable and
    // shared with cx.environment(), even when the default partials were stripped.
    fn check_filter_policy(&self, cx: &Context, requested: Option<&str>) -> Result<(), Error> {
        if !cx.parse_options().validate_filters
            || (self.options().validate_filters
                && Arc::ptr_eq(&self.inner.env.registry, &cx.environment().registry))
        {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Context,
            "partial must be parsed with filter validation in this environment",
        )
        .in_template(self.name_or(requested).as_ref()))
    }

    /// Renders the template inside a render, as `include` and `render` do with a partial: it
    /// sets the template name errors print and starts the per-template scores afresh. A limit
    /// breach stops the template without a message, and the caller goes on. The render's
    /// `exception_renderer` is asked about that error as about any other, and its text is
    /// dropped. With [`ParseOptions::validate_filters`] the same check applies here as for
    /// [`Partial::Template`], even when a tag supplies the template directly.
    pub fn render_into(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        self.check_filter_policy(cx, None)?;
        cx.reset_scores()?;
        let name = self.name_or(cx.template_name());
        let previous = cx.swap_template_name(name);
        let result = match self.inner.root.render(cx, out) {
            // The reference rescues the limit's error where a template's render ends, the
            // root's and a partial's alike, and hands it to its renderer there. The root
            // writes the text, and the tag that rendered a partial has no use for it.
            Err(error) if error.kind() == ErrorKind::Memory => cx.abort(error).map(|error| {
                cx.error_text(&error);
            }),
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
