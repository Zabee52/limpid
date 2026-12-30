//! Rendering: `Context`, which holds everything that changes during a render, `Body`, `Output`
//! and the resource meter.

mod body;
mod forloop;
mod meter;
mod output;
mod registers;

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::sync::Arc;

pub use body::Body;
pub use forloop::ForLoop;
pub use meter::Limits;
pub use output::Output;
pub use registers::Registers;

use crate::error::{
    Error, ErrorKind, Outcome, RenderMode, nesting_too_deep, outcome, undefined_filter,
    undefined_variable,
};
use crate::partials::{Partial, Partials};
use crate::syntax::Expr;
use crate::value::{self, Int, LocalZone, Object, Str, Value, ZoneOffset, to_liquid};
use crate::{
    Environment, ErrorRenderer, GlobalFilter, OutputFilter, ParseOptions, RenderOptions, Template,
};
use meter::Meter;

/// Liquid's depth limit: a frame's base plus its scopes.
const MAX_DEPTH: usize = 100;
/// How many `Body` renders may be nested. The reference completes about a thousand, and the
/// render thread's stack is sized for this many.
pub(crate) const MAX_NESTING: usize = 2_000;

/// What `break` and `continue` leave for the loop around them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Interrupt {
    Break,
    Continue,
}

/// A point in time the host gives a render as "now". The engine never reads the clock.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timestamp {
    /// Seconds since the Unix epoch.
    pub seconds: i64,
    pub nanos: u32,
}

/// A loop normally binds just its loop object and its item. Keep those two names and
/// values in the scope itself, with a map for further names so the scan stays bounded.
#[derive(Default)]
struct Scope {
    inline: [Option<(Str, Value)>; 2],
    rest: HashMap<String, Value>,
}

impl Scope {
    fn get(&self, name: &str) -> Option<&Value> {
        for (key, value) in self.inline.iter().flatten() {
            if key.as_bytes() == name.as_bytes() {
                return Some(value);
            }
        }
        self.rest.get(name)
    }

    fn set(&mut self, name: &str, value: Value) {
        for slot in &mut self.inline {
            let Some((key, stored)) = slot else {
                *slot = Some((Str::new(name), value));
                return;
            };
            if key.as_bytes() == name.as_bytes() {
                *stored = value;
                return;
            }
        }
        if let Some(stored) = self.rest.get_mut(name) {
            *stored = value;
        } else {
            self.rest.insert(name.to_owned(), value);
        }
    }
}

/// What `render` isolates: a partial rendered with `render` gets a fresh frame, and one
/// rendered with `include` stays in its caller's.
#[derive(Default)]
struct Frame {
    /// The outermost scope, which `assign` and `capture` write.
    bottom: Scope,
    /// The scopes that loops and `include` pushed, innermost last.
    pushed: Vec<Scope>,
    counters: HashMap<String, Int>,
    interrupts: Vec<Interrupt>,
    state: HashMap<TypeId, Box<dyn Any + Send>>,
    /// How many `render` frames are below this one.
    base_depth: usize,
    template_name: Option<Arc<str>>,
    /// Ruby Liquid's `strict_variables`, `strict_filters` and `global_filter`. A render sets
    /// them on its context, and the context `render` builds for a partial starts without
    /// them: `Context#new_isolated_subcontext` carries the exception renderer and leaves
    /// these three behind.
    strict_variables: bool,
    strict_filters: bool,
    global_filter: Option<GlobalFilter>,
}

impl Frame {
    fn lookup(&self, name: &str) -> Option<&Value> {
        self.pushed.iter().rev().find_map(|scope| scope.get(name)).or_else(|| self.bottom.get(name))
    }

    fn depth(&self) -> usize {
        self.base_depth.saturating_add(1).saturating_add(self.pushed.len())
    }
}

/// Everything that changes during one top-level render. Tags, filters and host objects are
/// handed it and reach variables, state, partials and limits through it.
pub struct Context {
    env: Environment,
    parse_options: ParseOptions,
    globals: Value,
    current: Frame,
    /// The frames below the current one, outermost first.
    parents: Vec<Frame>,
    strict_filters_in_isolated_frames: bool,
    registers: Registers,
    partials: Option<Arc<dyn Partials>>,
    partial_cache: HashMap<String, Template>,
    /// The parser's trim flag, carried from the template's parse to each partial's in the
    /// order the render parses them.
    parser_trims: bool,
    meter: Meter,
    errors: Vec<Error>,
    disabled_tags: HashMap<String, usize>,
    nesting: usize,
    mode: RenderMode,
    /// Whether the render answers as a Ruby process that has loaded ActiveSupport. Like the
    /// clock and the zone it is a fact about the process, so every frame has it.
    active_support: bool,
    now: Option<Timestamp>,
    zone: LocalZone,
    output_filter: Option<OutputFilter>,
    exception_renderer: Option<ErrorRenderer>,
}

impl Context {
    pub(crate) fn new(
        env: Environment,
        parse_options: ParseOptions,
        globals: Value,
        options: RenderOptions,
    ) -> Context {
        Context {
            partials: options.partials.or_else(|| env.partials()),
            env: env.without_partials(),
            parse_options,
            globals,
            current: Frame {
                strict_variables: options.strict_variables,
                strict_filters: options.strict_filters,
                global_filter: options.global_filter,
                ..Frame::default()
            },
            parents: Vec::new(),
            strict_filters_in_isolated_frames: options.strict_filters_in_isolated_frames,
            registers: options.registers,
            partial_cache: HashMap::new(),
            parser_trims: false,
            meter: Meter::new(options.limits),
            errors: Vec::new(),
            disabled_tags: HashMap::new(),
            nesting: 0,
            mode: options.mode,
            active_support: options.active_support,
            now: options.now,
            zone: match options.zone {
                Some(rules) => LocalZone::Rules(rules),
                None => LocalZone::Fixed(options.utc_offset),
            },
            output_filter: options.output_filter,
            exception_renderer: options.exception_renderer,
        }
    }

    /// Says where the parse of the template being rendered left the parser's trim flag.
    pub(crate) fn after_parse(mut self, parser_trims: bool) -> Context {
        self.parser_trims = parser_trims;
        self
    }

    // Variables.

    /// The value of an expression a tag got from its parser.
    pub fn evaluate(&mut self, expr: &Expr) -> Result<Value, Error> {
        expr.evaluate(self)
    }

    /// The variable `name`: from the frame's scopes, innermost first, then its counters, then
    /// the globals. A variable nobody set is nil, or an error under strict variables.
    pub fn get(&mut self, name: &str) -> Result<Value, Error> {
        self.find_variable(&Value::str(name))
    }

    /// Like [`Context::get`], for a name that an expression produced and that may be any value.
    pub fn find_variable(&mut self, key: &Value) -> Result<Value, Error> {
        self.find_in(self.parents.len(), key, self.current.strict_variables)
    }

    fn frame(&self, depth: usize) -> &Frame {
        self.parents.get(depth).unwrap_or(&self.current)
    }

    fn global(&mut self, key: &Value) -> Result<Option<Value>, Error> {
        match &self.globals {
            Value::Hash(hash) => Ok(hash.get(key).cloned()),
            Value::Object(host) => host.clone().get(key, self),
            _ => Ok(None),
        }
    }

    /// The variable `key` of the frame at `depth`, or `None` when no scope, no counter and no
    /// global has the key. The globals are asked once, since an object there may load on `get`.
    fn resolve(&mut self, depth: usize, key: &Value) -> Result<Option<Value>, Error> {
        let name = key.as_str().and_then(Str::as_str);
        let frame = self.frame(depth);
        if let Some(found) = name.and_then(|name| frame.lookup(name)).cloned() {
            return to_liquid(found, self).map(Some);
        }
        let found = match name.and_then(|name| frame.counters.get(name)).cloned() {
            Some(counter) => Some(Value::Int(counter)),
            None => self.global(key)?,
        };
        match found {
            Some(found) if !found.is_nil() => to_liquid(found, self).map(Some),
            // A `self` that is nil outside the scopes is still Liquid's `self`.
            Some(_) if name == Some("self") => Ok(Some(self_drop(depth))),
            found => Ok(found),
        }
    }

    /// The reference's `find_variable` in the frame at `depth`: the variable, Liquid's `self`
    /// for that name when nothing is set under it, and for any other name nobody set nil, or
    /// the error when `strict` says so.
    fn find_in(&mut self, depth: usize, key: &Value, strict: bool) -> Result<Value, Error> {
        match self.resolve(depth, key)? {
            Some(found) => Ok(found),
            None if key.as_str().and_then(Str::as_str) == Some("self") => Ok(self_drop(depth)),
            None if strict => {
                let key = value::to_s(key, self)?;
                Err(undefined_variable(&key.to_string_lossy()))
            }
            None => Ok(Value::Nil),
        }
    }

    /// Sets a variable in the frame's outermost scope, as `assign` and `capture` do.
    pub fn set(&mut self, name: &str, value: Value) {
        self.current.bottom.set(name, value);
    }

    /// Sets a variable in the innermost scope, as a loop does for its variable and a partial
    /// tag for its arguments.
    pub fn set_local(&mut self, name: &str, value: Value) {
        let scope = self.current.pushed.last_mut().unwrap_or(&mut self.current.bottom);
        scope.set(name, value);
    }

    /// The counter `increment` and `decrement` share under `name`. It starts at zero, and a
    /// variable lookup finds it after the scopes and before the globals.
    pub fn counter(&mut self, name: &str) -> &mut Int {
        self.current.counters.entry(name.to_string()).or_insert(Int::ZERO)
    }

    /// Runs `body` with a new innermost scope, which `for`, `tablerow` and `include` do. It
    /// fails with `Nesting too deep` beyond Liquid's depth limit.
    pub fn scoped<T>(
        &mut self,
        body: impl FnOnce(&mut Context) -> Result<T, Error>,
    ) -> Result<T, Error> {
        self.current.pushed.push(Scope::default());
        let result =
            if self.current.depth() > MAX_DEPTH { Err(nesting_too_deep()) } else { body(self) };
        self.current.pushed.pop();
        result
    }

    /// Runs `body` in a new frame, which `render` does: no variables but the globals, its own
    /// counters, interrupts and tag state. Registers, partials, limits, recorded errors,
    /// disabled tags and the exception renderer stay shared. As in Ruby, strict variables,
    /// strict filters and the global filter start off. A host can turn on strict filters
    /// separately with [`RenderOptions::strict_filters_in_isolated_frames`].
    pub fn isolated<T>(
        &mut self,
        body: impl FnOnce(&mut Context) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if self.current.depth() > MAX_DEPTH {
            return Err(nesting_too_deep());
        }
        let frame = Frame {
            base_depth: self.current.base_depth.saturating_add(1),
            strict_filters: self.strict_filters_in_isolated_frames,
            ..Frame::default()
        };
        self.parents.push(std::mem::replace(&mut self.current, frame));
        let result = body(self);
        if let Some(parent) = self.parents.pop() {
            self.current = parent;
        }
        result
    }

    /// Runs `body` in the frame that called [`Context::isolated`], which `render` does to
    /// evaluate a partial's arguments where they were written.
    pub fn in_caller<T>(&mut self, body: impl FnOnce(&mut Context) -> T) -> T {
        let Some(caller) = self.parents.pop() else {
            return body(self);
        };
        let inner = std::mem::replace(&mut self.current, caller);
        let result = body(self);
        self.parents.push(std::mem::replace(&mut self.current, inner));
        result
    }

    // Memory.

    /// A tag's own state for this render, created on first use. It is per frame: empty inside
    /// `render`, shared with `include`.
    pub fn state<T: Default + Send + 'static>(&mut self) -> &mut T {
        let slot =
            self.current.state.entry(TypeId::of::<T>()).or_insert_with(|| Box::<T>::default());
        // The key is the type, so the cast holds. The fallback only keeps this free of panics.
        slot.downcast_mut().unwrap_or_else(|| Box::leak(Box::default()))
    }

    /// A value the host put in the render's registers. Templates cannot see registers.
    pub fn register<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.registers.get()
    }

    // Interrupts.

    /// Leaves an interrupt for the loop around the current node. `Body::render` stops at once.
    pub fn push_interrupt(&mut self, interrupt: Interrupt) {
        self.current.interrupts.push(interrupt);
    }

    /// Takes the latest interrupt, which a loop does after each pass.
    pub fn pop_interrupt(&mut self) -> Option<Interrupt> {
        self.current.interrupts.pop()
    }

    pub fn interrupted(&self) -> bool {
        !self.current.interrupts.is_empty()
    }

    // Filters.

    /// Calls the filter `name`. The engine checks the number of arguments first. A name that
    /// is no filter gives the input back, or an error under strict filters.
    ///
    /// Ruby's `ArgumentError` raised while the filter runs, by the filter or by anything it
    /// asks, is Liquid's argument error from here on, as the reference's strainer makes it.
    /// The `to_liquid` of the result is asked after that, and its error stays what it is.
    pub fn invoke(&mut self, name: &str, input: Value, args: &[Value]) -> Result<Value, Error> {
        let Some(filter) = self.env.filter(name) else {
            return if self.current.strict_filters {
                Err(undefined_filter(name))
            } else {
                to_liquid(input, self)
            };
        };
        filter.arity().check(args.len())?;
        let result = filter.call(input, args, self).map_err(Error::liquid_argument)?;
        to_liquid(result, self)
    }

    /// Passes a value that has been through its own filters through the render's
    /// `global_filter`, as `{{ }}`, `echo` and `assign` do. Without one the value is itself,
    /// and the frame of a `render` partial has none.
    pub(crate) fn apply_global_filter(&mut self, value: Value) -> Result<Value, Error> {
        match self.current.global_filter.clone() {
            Some(filter) => filter(value, self),
            None => Ok(value),
        }
    }

    /// Passes a value through [`RenderOptions::output_filter`], if set. A host tag calls
    /// this just before printing a value, once per write.
    pub fn apply_output_filter(&mut self, value: Value) -> Result<Value, Error> {
        match self.output_filter.clone() {
            Some(filter) => filter(value, self),
            None => Ok(value),
        }
    }

    // Partials.

    /// The partial `name`, loaded through [`Partials`], parsed with the options of the
    /// template being rendered under the partial's own name, and cached for the rest of the
    /// render. A parse failure is not cached and comes back as an error under the partial's
    /// name.
    ///
    /// The parser's trim flag goes from one parse of the render to the next, as it does in the
    /// reference, where a template and its partials are parsed with one parse context: when
    /// the last tag or output the parser read ended in `-%}` or `-}}`, in the template or in
    /// the partial parsed before this one, the text this partial starts with loses its leading
    /// whitespace.
    pub fn partial(&mut self, name: &str) -> Result<Template, Error> {
        // The parse mode is fixed for the lifetime of this context.
        if let Some(cached) = self.partial_cache.get(name) {
            return Ok(cached.clone());
        }
        let Some(partials) = self.partials.clone() else {
            return Err(Error::new(
                ErrorKind::FileSystem,
                "This liquid context does not allow includes.",
            ));
        };
        let options = ParseOptions { name: Some(name.to_string()), ..self.parse_options.clone() };
        let template = match partials.load(name, &options, self)? {
            Partial::Template(template) => {
                template.check_filter_policy(self, Some(name))?;
                template
            }
            Partial::Source { name, source } => {
                let options = ParseOptions { name: Some(name), ..options };
                self.env.parse_source(&source, &options, Some(&mut self.parser_trims))?
            }
        };
        self.partial_cache.insert(name.to_owned(), template.clone());
        Ok(template)
    }

    /// The name of the template being rendered, which errors print.
    pub fn template_name(&self) -> Option<&str> {
        self.current.template_name.as_deref()
    }

    pub(crate) fn swap_template_name(&mut self, name: Option<Arc<str>>) -> Option<Arc<str>> {
        std::mem::replace(&mut self.current.template_name, name)
    }

    // Limits and output.

    /// Renders into a buffer of its own and gives back what was written, as `capture` does.
    /// The bytes count toward the assign score.
    pub fn capture(
        &mut self,
        body: impl FnOnce(&mut Context, &mut Output) -> Result<(), Error>,
    ) -> Result<Str, Error> {
        let previous = self.meter.begin_capture();
        let mut out = Output::new();
        let result = body(self, &mut out);
        self.meter.end_capture(previous);
        result.map(|()| out.into_str())
    }

    /// Adds to the render score, which a loop does for each item of a range.
    pub fn charge_render(&mut self, amount: usize) -> Result<(), Error> {
        self.meter.render_score(amount)
    }

    pub(crate) fn tracks_assignments(&self) -> bool {
        self.meter.tracks_assignments()
    }

    /// Adds to the assign score, which `assign` does with the size of what it stores.
    pub fn charge_assign(&mut self, amount: u64) -> Result<(), Error> {
        self.meter.assign_score(amount)
    }

    /// Holds what has been written to the render's limits: Liquid's `increment_write_score`.
    /// `Body::render` calls it after each node. A tag that writes on its own between bodies,
    /// as `tablerow` writes its rows and cells, calls it after what it wrote, so that a limit
    /// stops the tag there. Outside a `capture` the length of `out` is held to the output
    /// limit, and inside one its growth counts as assigned bytes.
    pub fn charge_write(&mut self, out: &Output) -> Result<(), Error> {
        self.meter.write_score(out.len())
    }

    pub(crate) fn reset_scores(&mut self) -> Result<(), Error> {
        self.meter.reset()
    }

    pub(crate) fn enter_body(&mut self) -> Result<(), Error> {
        if self.nesting >= MAX_NESTING {
            return Err(nesting_too_deep());
        }
        self.nesting = self.nesting.saturating_add(1);
        Ok(())
    }

    pub(crate) fn leave_body(&mut self) {
        self.nesting = self.nesting.saturating_sub(1);
    }

    // Disabled tags.

    /// Runs `body` with the tags `names` disabled, as `render` does with `include`. A
    /// disabled tag renders as an error.
    pub fn with_disabled_tags<T>(
        &mut self,
        names: &[&str],
        body: impl FnOnce(&mut Context) -> T,
    ) -> T {
        for name in names {
            let count = self.disabled_tags.entry((*name).to_string()).or_insert(0);
            *count = count.saturating_add(1);
        }
        let result = body(self);
        for name in names {
            if let Some(count) = self.disabled_tags.get_mut(*name) {
                *count = count.saturating_sub(1);
            }
        }
        result
    }

    pub fn tag_disabled(&self, name: &str) -> bool {
        self.disabled_tags.get(name).is_some_and(|count| *count > 0)
    }

    // Options.

    /// The tags and filters of the render. It carries no default source of partials, which the
    /// render reaches through [`Context::partial`]: a template parsed with it, as a
    /// [`Partials`] does to hand back [`Partial::Template`], does not keep that source alive
    /// and may be cached inside it.
    pub fn environment(&self) -> &Environment {
        &self.env
    }

    /// The options the template being rendered was parsed with.
    pub fn parse_options(&self) -> &ParseOptions {
        &self.parse_options
    }

    pub fn mode(&self) -> RenderMode {
        self.mode
    }

    /// Whether the render answers as Ruby Liquid does in a process that has loaded
    /// ActiveSupport: [`RenderOptions::active_support`](crate::RenderOptions::active_support).
    /// It is the same in every partial of the render.
    pub fn active_support(&self) -> bool {
        self.active_support
    }

    /// Whether a variable nobody set, or a method an object does not have, is an error here:
    /// the render's option, and false inside a partial that `render` renders.
    pub fn strict_variables(&self) -> bool {
        self.current.strict_variables
    }

    /// Whether a filter nobody registered is an error when called in the current frame.
    /// In a `render` partial this is [`RenderOptions::strict_filters_in_isolated_frames`].
    pub fn strict_filters(&self) -> bool {
        self.current.strict_filters
    }

    /// The time the host gave as "now", for `now` and `today` in the date filter.
    pub fn now(&self) -> Option<Timestamp> {
        self.now
    }

    /// The render's time zone, in seconds east of UTC. A zone with rules has the offset they
    /// give for now, or for the Unix epoch in a render without a clock.
    pub fn utc_offset(&self) -> i32 {
        self.zone_at(self.now.map_or(0, |now| now.seconds)).utc_offset
    }

    /// The render's time zone at the instant `seconds` since the Unix epoch: its offset, and
    /// its name when the host's rules give one.
    pub fn zone_at(&self, seconds: i64) -> ZoneOffset {
        match &self.zone {
            LocalZone::Fixed(utc_offset) => ZoneOffset { utc_offset: *utc_offset, name: None },
            LocalZone::Rules(rules) => rules(seconds),
        }
    }

    /// The zone of the render's own times.
    pub(crate) fn zone(&self) -> LocalZone {
        self.zone.clone()
    }

    // Errors.

    fn record(&mut self, error: Error) -> Error {
        if error.is_recorded() {
            return error;
        }
        let error = error.recorded();
        self.errors.push(error.clone());
        error
    }

    /// Decides what becomes of the error of a node on `line`. Every error is recorded. Raise
    /// mode hands it on, and inline mode writes its text where the node stood, unless the
    /// node is blank or the error is one that is only recorded.
    pub(crate) fn handle(
        &mut self,
        error: Error,
        line: Option<u32>,
        blank: bool,
        out: &mut Output,
    ) -> Result<(), Error> {
        let decided = outcome(self.mode, error.kind(), blank);
        if decided == Outcome::Abort {
            // On its way to the template boundary, which records it.
            return Err(error);
        }
        let error =
            self.record(error.at_line(line).in_template(self.current.template_name.as_ref()));
        match decided {
            Outcome::Raise | Outcome::Abort => Err(error),
            // The message joins the output as any text does. When its encoding cannot, that
            // failure goes to the body's caller, as an error raised while handling one does.
            Outcome::Write => out.write_text(&self.error_text(&error)),
            Outcome::Silent => {
                // The reference asks its renderer for every error, and drops this one's text.
                self.error_text(&error);
                Ok(())
            }
        }
    }

    /// The text of a recorded error in inline mode: what the render's `exception_renderer`
    /// makes of it, or the error as Liquid prints it.
    pub(crate) fn error_text(&self, error: &Error) -> String {
        match &self.exception_renderer {
            Some(renderer) => renderer(error),
            None => error.to_string(),
        }
    }

    /// Records a limit breach at the boundary of the template it stopped. In raise mode it
    /// goes on to the caller of the render.
    pub(crate) fn abort(&mut self, error: Error) -> Result<Error, Error> {
        let error = self.record(error.in_template(self.current.template_name.as_ref()));
        match self.mode {
            RenderMode::Raise => Err(error),
            RenderMode::Inline => Ok(error),
        }
    }

    pub(crate) fn take_errors(&mut self) -> Vec<Error> {
        std::mem::take(&mut self.errors)
    }
}

/// Liquid's `self`: the variables of the frame that asked for it, without the rest of the
/// context. `self['name']` is how strict2 writes a bare `['name']`.
#[derive(Debug)]
pub(crate) struct SelfDrop {
    depth: usize,
}

fn self_drop(depth: usize) -> Value {
    Value::Object(Arc::new(SelfDrop { depth }))
}

impl SelfDrop {
    /// Ruby's `SelfDrop#[]`, which a filter reads a property of `self` with, as `map` and
    /// `where` do: the variable of that name as the frame `self` was made in finds it. The
    /// reference makes nil of an undefined variable there, so no name fails it, whatever
    /// strict variables say, and under the name `self` it finds itself. A lookup step,
    /// `self.name`, is [`Object::get`] instead, which asks first whether the name is defined.
    pub(crate) fn subscript(&self, key: &Value, cx: &mut Context) -> Result<Value, Error> {
        cx.find_in(self.depth, key, false)
    }
}

impl Object for SelfDrop {
    /// One lookup answers both of the reference's questions, whether the key is defined and
    /// what it holds. The reference turns an undefined-variable error from the second into nil,
    /// which only its first-environment rule for strict variables can raise, and limpid does
    /// not have that rule.
    ///
    /// The variables are those of the frame `self` was made in. Whether a name it does not
    /// have is an error is another frame's to say: the one that looks the name up, as the
    /// reference's lookup asks the context it is evaluated in. So the `self` of a strict
    /// template is not strict in a partial that `render` renders with it.
    fn get(&self, key: &Value, cx: &mut Context) -> Result<Option<Value>, Error> {
        match cx.resolve(self.depth, key)? {
            None if cx.strict_variables() => {
                let key = value::to_s(key, cx)?;
                Err(undefined_variable(&key.to_string_lossy()))
            }
            found => Ok(found),
        }
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("Liquid::SelfDrop"))
    }

    fn equals(&self, rhs: &Value, _cx: &mut Context) -> Result<Option<bool>, Error> {
        Ok(Some(rhs.downcast::<SelfDrop>().is_some_and(|other| other.depth == self.depth)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rebinding_an_item_reuses_its_name_even_when_long() {
        let mut scope = Scope::default();
        let item = "a_name_longer_than_an_inline_string";
        scope.set("forloop", Value::Nil);
        scope.set(item, Value::Bool(false));
        let name = scope.inline[1].as_ref().unwrap().0.as_bytes().as_ptr();
        scope.set(item, Value::Bool(true));
        assert_eq!(scope.inline[1].as_ref().unwrap().0.as_bytes().as_ptr(), name);
        assert_eq!(scope.rest.capacity(), 0);
        assert!(matches!(scope.get(item), Some(Value::Bool(true))));
    }

    #[test]
    fn scopes_shadow_and_restore_names_in_both_slots_and_the_map() -> Result<(), Error> {
        let env = Environment::builder().build();
        let mut cx =
            Context::new(env, ParseOptions::default(), Value::Nil, RenderOptions::default());
        let names = ["first", "second", "third", "fourth"];
        for name in names {
            cx.set(name, Value::Bool(false));
        }
        cx.scoped(|cx| {
            for name in names {
                cx.set_local(name, Value::Nil);
                cx.set(name, Value::Bool(true));
                assert!(cx.get(name)?.is_nil());
                cx.set_local(name, Value::Bool(false));
            }
            cx.isolated(|cx| {
                for name in names {
                    assert!(cx.get(name)?.is_nil());
                    cx.set_local(name, Value::Bool(true));
                    assert!(matches!(cx.in_caller(|cx| cx.get(name))?, Value::Bool(false)));
                    assert!(matches!(cx.get(name)?, Value::Bool(true)));
                }
                Ok(())
            })?;
            for name in names {
                assert!(matches!(cx.get(name)?, Value::Bool(false)));
            }
            Ok(())
        })?;
        for name in names {
            assert!(matches!(cx.get(name)?, Value::Bool(true)));
        }
        Ok(())
    }
}
