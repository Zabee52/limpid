# Architecture

limpid renders Liquid templates to the same bytes as Shopify's Ruby Liquid. A host program, such
as a storefront, plugs its own data, filters and tags into it without changing the engine.

## Crates

| Crate | Holds | Knows about shops |
|---|---|---|
| `limpid` | The engine: parsing, the value model, rendering, the standard tags and filters | No |
| `limpid-spec-server` | The bridge for liquid-spec, and its test drops and filters, written as a host | No |
| a host crate, later | A shop's objects, filters, tags and template storage | Yes |

The engine does no I/O and reads neither the clock nor the process environment. Templates,
partials, the current time, the time zone and all data come from the host.

liquid-spec's stock JSON transport cannot carry every spec the bridge is judged on: it replaces
bytes that are not UTF-8, turns hash keys into strings and sends Ruby's `inspect` text for typed
hashes. So `spec/adapter.rb` and the server own their wire format in both directions, and the
server rebuilds real values and prints them through `value/`. Its test drops and test filters,
`json` among them, are registered through the public API and stay out of the standard set.

## Decisions that are fixed

1. **One value model.** `value/` alone decides how a value is tested for truth, printed, compared,
   converted to a number, indexed, iterated, and whether it is empty or blank. Tags and filters
   call it and never match on the shape of host data themselves. The model is Ruby's wherever
   Liquid's behaviour is Ruby's. [The value model](#the-value-model) says what that takes.
2. **Host data is lazy.** A host value is an `Object`: the engine asks it for one property, one
   index or one window of items at a time, and every such call may fail. Nothing requires a host
   to build an object tree before rendering, and the globals may be an `Object` too. A hook is
   called exactly when Ruby Liquid calls its counterpart, never early, twice or from a cache,
   because an object may count its calls or fail. This is what Liquid calls a drop.
3. **Tags and filters are registered.** An `Environment` holds them. The standard ones are
   registered through the same public API a host uses, one file per tag and one file per filter
   family, so that adding one touches no shared file.
4. **A template is immutable and shareable.** Parsing produces a `Template` that is `Send + Sync`
   and can render on many threads at once. Everything that changes during a render lives in
   `Context`, including what a tag remembers from one call to the next.
5. **Errors have one home.** `error.rs` defines the kinds, the exact wording and what becomes of
   an error. An error has a kind and a message, and a line, a template name and a markup context
   that are each set once, by the first place that knows them: a tag parsing its markup, then the
   parser with its current line, then `Body` with the node's line. It prints as
   `Liquid error (NAME line N): message in "markup"`, with `syntax error` for the syntax kind and
   unset parts left out. `Body` catches and records each node's error, and one function decides
   what follows from the render mode, the kind and whether the node is blank.
6. **A parse mode is a table from construct to grammar.** There are two grammar families: the
   token grammar (expression lexer and parser) and the legacy pattern grammar (Ruby Liquid's
   quoted-fragment and attribute scanning). `strict2` uses the token grammar everywhere. `strict`
   uses it for output (`{{ }}`, `echo`, the right side of `assign`), `if`, `unless` and `for`, and
   the legacy grammar for the other tags. `lax` uses the legacy grammar, except that output tries
   the token grammar first. No mode contains another. The table and the legacy scanners are one
   module of `syntax/`, and a tag supplies one parse per family.
7. **Rendering walks a tree for now.** A compiled form may replace the walk later. A node holds
   its children only as `Expr` and `Body`, opaque handles that `TagParser` gave it, and evaluates
   or renders them through `Context`. Nothing outside `syntax/` and `render/` knows what is behind
   a handle, so that it can change.
8. **What Ruby Liquid does not do is opt-in.** HTML auto-escaping and a deterministic step budget
   are options that default to off. With defaults, output is Ruby Liquid's. Strict variables and
   strict filters are Ruby Liquid's own render options and behave as it defines them.
9. **No input can crash or hang the process.** No panics and no `unsafe`. Arithmetic never
   overflows: integers promote. Nesting is bounded twice, by Liquid's depth limit and by a count
   of nested body renders that fails before the native stack can. Liquid's own resource limits
   are implemented as Liquid defines them.

## Layout of `crates/limpid/src`

```
lib.rs          public API: Environment, Template, ParseOptions, RenderOptions, re-exports
error.rs        error kinds, wording, and the one function that decides what becomes of an error
value/          Value, Str, numbers, Object (the drop trait), conversions, relations, printing
syntax/         template lexer, block parser, token parser, legacy scanners, Expr, the mode table
render/         Context, Body, Output, the resource meter, the partial cache
tags/           one file per tag, plus the Tag and Node traits and the standard registry
filters/        one file per family (string, math, array, html, date, ...), plus the Filter trait
partials.rs     the trait a host implements to supply `include` and `render` templates
```

## The value model

A value is nil, a boolean, an integer, a float, a string, a symbol, an array, a hash, a range or
an object (`Arc<dyn Object>`). Each has a public constructor, for hosts and the spec bridge.

- **Strings are bytes** with Ruby's encoding tag: UTF-8, US-ASCII or binary. `Str` belongs to
  `value/` and nothing else assumes UTF-8. The tag shows in Ruby Liquid, where
  `{{ 'é' | base64_encode | base64_decode | size }}` is 2, so length, character filters, equality
  and concatenation follow it, even on bytes that are not valid text. `Output` is such a string.
- **Numbers.** An integer has any size: operations promote and never wrap, and a result that fits
  is small again. A float is an `f64`, printed the way Ruby's `Float#to_s` prints it. Math
  filters compute exactly, integers as integers and anything with a float or a decimal string as
  an arbitrary-precision decimal whose result becomes a float again. An integer and a float
  compare exactly, not through a cast. The three conversions are separate functions: `to_number`
  (lenient, for math), `to_integer` (strict, `invalid integer`) and `to_i` (Ruby's, for ranges
  and `tablerow`). Big integers and decimals are written in `value/` on the standard library,
  since the operations are few, and no other module sees how they are stored.
- **Symbols, hashes and ranges.** A symbol is only a hash key or a nested element, and becomes a
  string at `to_liquid`. A hash keeps insertion order, and a key is any value, matched by key
  equality. A range is an integer begin, an optional end and an exclusive flag, never expanded.
- **Relations.** One function each, never one `PartialEq`: truth; loose equality (`==`, for
  conditions, `where` and `contains`); key equality and its hash (`eql?`, for hash keys and
  `uniq`), under which `1`, `1.0` and `"1"` differ; and ordering (`<=>`, for `sort`, `<` and `>`).
  An object equals only itself and has no order unless its hooks say otherwise.
- **Printing.** `to_s` is the one conversion to a string, for output and filters alike. `inspect`
  is the form of a value nested in an array or hash. `{{ }}` alone prints an array item by item.
- **Conversion points.** `to_liquid` applies when a variable is found, at each lookup step, to
  each filter result and to each item a filter iterates, and nowhere else. `to_liquid_value`
  applies in conditions, in `case`, to a lookup key, and in `default` and `uniq`. A filter gets
  its input as it is, so an object arrives as the object.

## Parsing

`env.parse(source, &options)` takes the mode, whether lines are tracked and the template's name.
The `Template` keeps these `ParseOptions`, and its partials are parsed with them during a render.
liquid-spec judges `strict2` and `strict`. It does not run `lax` with this adapter.

- **The template lexer is lossless.** It yields exact slices of the source, trims nothing and
  knows no tag name. liquid-spec's guides say otherwise, and the reference decides.
- **The block parser owns trimming and structure.** `-%}` trims the start of the next text, and
  `{%-` trims the node before it only when that is text in the same body. A body ends at any name
  that is not a registered tag, and the open tag receives it: this is how `else`, `when` and the
  end tag arrive. `liquid` is reserved: its lines become statements of the enclosing body.
- **Blank.** A body is blank while all its nodes are. Whitespace-only text is blank and `{{ }}`
  never is. A blank `if`, `unless`, `case` or `for` drops the whitespace text of its bodies.
- **Expressions.** Both grammar families hand an expression's text to one expression parser.
  Where `strict` and `strict2` share the token grammar they differ by flags, such as bare
  brackets. The tree holds what only the legacy grammar produces: an `assign` target that is not
  a plain name, such as `a.b`, and in `lax` an operator kept as text that fails when evaluated.

## Rendering

One `Context` serves one top-level render. `render` pushes an isolation frame on it with
`cx.isolated(..)`, and `include` stays in its caller's frame.

| Per frame | Shared by all frames |
|---|---|
| Scope stack, counters, interrupt stack, tag state | Globals, registers, partials and their cache, the resource meter, recorded errors, disabled-tag counts, the nesting count, the `Environment` |

- **Variables.** Lookup goes through the frame's scopes from the top, then its counters, then the
  globals. `cx.set` writes the bottom scope (`assign`, `capture`), `cx.set_local` the top scope
  (loop variables, partial arguments) and `cx.counter` the counters (`increment`, `decrement`).
  No tag writes the globals. They are Liquid's static environments, and `render` partials see them.
- **Memory.** `cx.state::<T>()` is a tag's own state, per frame: empty inside `render`, shared
  with `include`. `cx.register::<T>()` reads a host value (`Any + Send + Sync`, not a Liquid
  value) from any frame. Templates cannot see registers.
- **`Body::render` is the only way to render child nodes**, for host tags too. It charges the
  render score, catches each node's error, stops while an interrupt is pending, checks the write
  score after each node and counts nesting. Interrupts are a stack in the frame, because one
  loop pass can leave several, and `Node::render` never returns a control-flow value.
- **Partials.** `cx.partial(name)` loads through `Partials`, parses with the including template's
  options and caches per render by name and mode, across frames. A parse failure is not cached
  and surfaces as a render error under the partial's name. `template.render_into(cx, out)` renders
  a template inside a render, setting the template name and resetting the per-template scores.
- **Errors.** Every error is recorded. Raise mode then hands it to the caller. Inline mode writes
  its text where the node stood, with two exceptions. A blank node's error and an undefined
  variable, drop method or filter are recorded only. A limit breach aborts the template being
  rendered: a partial stops without a message and its caller goes on, and at the root the message
  replaces the whole output. A host failure that is not a Liquid error has the kind `internal`.
- **Limits and output.** One meter, shared and configured per render, keeps per-template and
  cumulative scores. `Output` is an in-memory buffer, not a streaming sink: the root may discard
  it, `capture` renders into its own, and its byte length is what the limits measure.
- **Depth.** Liquid's depth is the frame's base plus its scope count, at most 100: `for`,
  `tablerow` and `include` push a scope, and `render` adds one to the base. Separately, `Context`
  counts nested `Body` renders and fails at a cap above the roughly 1,000 the reference completes.
  The walk runs on a thread whose stack is sized for that cap, so all of `Context` is `Send`.

## Extension points

A host supplies the five traits below and is handed `Context` (above) and `TagParser`. Change a
signature when a spec forces it, and update this section in the same commit.

```rust
/// Host data, resolved one step at a time. Liquid's "drop". `Any` lets a host filter downcast.
pub trait Object: Any + Send + Sync + fmt::Debug {
    /// A property or index. `None` means there is no such key. `size`, `first` and `last` come
    /// here too, from a lookup or from the filter of that name, which gives 0 or nil on `None`.
    fn get(&self, key: &Value, cx: &mut Context) -> Result<Option<Value>, Error>;
    /// Ruby's `to_s`: what `{{ object }}` prints and what a filter that needs a string receives.
    fn to_s(&self, cx: &mut Context) -> Result<Str, Error>;
    /// The form printed when the object is nested in an array or hash.
    fn inspect(&self, cx: &mut Context) -> Result<Str, Error> { self.to_s(cx) }
    /// The value that replaces this object at the `to_liquid` points. `None`: itself.
    fn to_liquid(&self, cx: &mut Context) -> Result<Option<Value>, Error> { Ok(None) }
    /// The plain value this object stands for where `to_liquid_value` applies. `None`: itself.
    fn to_liquid_value(&self, cx: &mut Context) -> Result<Option<Value>, Error> { Ok(None) }
    /// The number that math filters compute with. `None` counts as 0.
    fn to_number(&self, cx: &mut Context) -> Result<Option<Value>, Error> { Ok(None) }
    /// `==` against another value. `None`: equal only to itself.
    fn equals(&self, rhs: &Value, cx: &mut Context) -> Result<Option<bool>, Error> { Ok(None) }
    /// `<=>` against another value. `None`: the two have no order.
    fn compare(&self, rhs: &Value, cx: &mut Context) -> Result<Option<Ordering>, Error> { Ok(None) }
    /// Items `from..to` of a collection, to the end when `to` is `None`. `None`: not a collection.
    /// `for` and `tablerow` pass their window, and filters ask for everything.
    fn slice(&self, from: usize, to: Option<usize>, cx: &mut Context)
        -> Result<Option<Vec<Value>>, Error> { Ok(None) }
}

pub trait Filter: Send + Sync {
    /// How many arguments follow the input. The engine checks before `call` and counts the input
    /// in the error, as in `wrong number of arguments (given 2, expected 1)`.
    fn arity(&self) -> Arity;
    /// `args` holds the evaluated positional arguments in order, then one hash of the keyword
    /// arguments if any were written, wherever they stood. That hash counts as one argument.
    fn call(&self, input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error>;
}

pub trait Tag: Send + Sync {
    /// Reads the tag's markup and any bodies it owns.
    fn parse(&self, parser: &mut TagParser) -> Result<Box<dyn Node>, Error>;
}

pub trait Node: Send + Sync + fmt::Debug {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error>;
    /// True for a node a reader never sees, such as `assign`. A block is blank when its bodies are.
    fn blank(&self) -> bool { false }
}

/// Where `{% include %}` and `{% render %}` find their templates.
pub trait Partials: Send + Sync {
    /// A `Partial` holds the name that errors print, as in `Liquid error (snippets/card line 3)`,
    /// and the source or a template the host parsed with `options` and keeps across renders.
    /// When there is no such partial, the error says so: Liquid has no wording of its own.
    fn load(&self, name: &str, options: &ParseOptions, cx: &Context) -> Result<Partial, Error>;
}
```

`TagParser` gives a tag the following, from the template and from a `liquid` tag's lines alike:

- its name as written, its markup untrimmed, its line and the parse mode
- the token parser over any markup string, the legacy scanners, and `Expr` from an expression's text
- `body()`: a `Body` and what ended it (an unregistered tag's name and markup, or the end of input)
- the next unparsed token and the trim-next-text flag, for `raw`, `comment`, `doc` or a `schema`
- the standard errors for an unexpected name and a tag never closed, and a wrapper that stamps
  a markup error with the tag's line and `in "markup"`
- an id unique to this tag instance and stable for a cached partial, so `cycle` can key state by it
- a typed slot for what the host should get back from the `Template`, such as a schema's JSON

A host builds an environment once and renders many times:

```rust
let env = Environment::builder()          // starts with Liquid's standard tags and filters
    .filter("money", Money)
    .tag("section", Section)
    .partials(ThemeFiles::new(dir))       // the default, which a render may replace
    .build();
let template = env.parse(source, &ParseOptions::default())?;
let rendered = template.render(&globals, RenderOptions { registers, ..Default::default() })?;
```

`rendered.output` is bytes, and `rendered.errors` is every error the render recorded. `globals`
is a `Value`: a hash, or an `Object` that resolves `product` or `settings` on first use.
`RenderOptions` carries the render mode (raise or inline), strict variables and strict filters,
the resource limits, registers, partials, the current time and the time zone, UTC by default.
