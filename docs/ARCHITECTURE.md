# Architecture

limpid renders Liquid templates to the same bytes as Shopify's Ruby Liquid. A host program, such
as a storefront, plugs its own data, filters and tags into it without changing the engine.

## Crates

| Crate | Holds | Knows about shops |
|---|---|---|
| `limpid` | The engine: parsing, the value model, rendering, the standard tags and filters | No |
| `limpid-spec-server` | The JSON-RPC bridge for liquid-spec, and the test drops liquid-spec asks for | No |
| a host crate, later | A shop's objects, filters, tags and template storage | Yes |

The engine does no I/O and reads no clock. Templates, partials, the current time and all data
come from the host.

## Decisions that are fixed

1. **One value model.** `value/` alone decides how a value is tested for truth, printed, compared,
   converted to a number, indexed, iterated, and whether it is empty or blank. Tags and filters
   call it and never match on the shape of host data themselves. The model follows Ruby where
   Liquid's behaviour is Ruby's: integers and floats are distinct, a hash keeps insertion order and
   may have keys that are not strings, and there are ranges and symbols.
2. **Host data is lazy.** A host value is an `Object`: the engine asks it for one property, one
   index or one iteration at a time, and every such call may fail. Nothing requires a host to
   build a whole object tree before rendering. This is what Liquid calls a drop.
3. **Tags and filters are registered.** An `Environment` holds them. The standard ones are
   registered through the same public API a host uses, one file per tag and one file per filter
   family, so that adding one touches no shared file.
4. **A template is immutable and shareable.** Parsing produces a `Template` that is `Send + Sync`
   and can render on many threads at once. Everything that changes during a render lives in
   `Context`.
5. **Errors have one home.** `error.rs` defines the kinds, the exact wording and the two ways an
   error surfaces: raised to the caller, or written into the output as
   `Liquid error (line N): message`. The choice is made in one place, by the render mode. Every
   node carries its line number.
6. **Parse modes are isolated.** `strict2` is the grammar. What `strict` and `lax` accept in
   addition lives in its own module instead of in conditionals spread over the tags.
7. **Rendering walks a tree for now.** A compiled form may replace the walk later. Nothing outside
   `syntax/` and `render/` may depend on the shape of the tree, so that it can.
8. **What Ruby Liquid does not do is opt-in.** HTML auto-escaping, a deterministic step budget and
   strict variables are `Options` that default to off. With defaults, output is Ruby Liquid's.
9. **No input can crash or hang the process.** No panics, no `unsafe`, bounded nesting, checked
   arithmetic. Liquid's own resource limits are implemented as Liquid defines them.

## Layout of `crates/limpid/src`

```
lib.rs          public API: Environment, Template, Options, re-exports
error.rs        error kinds, wording, line numbers, inline rendering of errors
value/          Value, Object (the drop trait), conversions, comparison, Ruby-style printing
syntax/         template lexer, expression lexer and parser, block parser, parse modes
render/         Context (scopes, registers, interrupts, limits, partial cache), output buffer
tags/           one file per tag, plus the Tag and Node traits and the standard registry
filters/        one file per family (string, math, array, html, date, ...), plus the Filter trait
partials.rs     the trait a host implements to supply `include` and `render` sources
```

## Extension points

These are the five things a host supplies. Signatures are the intended shape. Change one when a
spec forces it, and update this section in the same commit.

```rust
/// Host data, resolved one step at a time. Liquid's "drop".
pub trait Object: Send + Sync + fmt::Debug {
    /// A property or index. `None` means there is no such key.
    fn get(&self, key: &Value, cx: &mut Context) -> Result<Option<Value>, Error>;
    /// The plain value this object stands for in conditions, comparisons and filters, if any.
    fn to_liquid_value(&self, cx: &mut Context) -> Result<Option<Value>, Error> { Ok(None) }
    /// What `{{ object }}` prints.
    fn render(&self, cx: &mut Context) -> Result<Value, Error>;
    /// The items of `{% for %}`, for an object that is a collection.
    fn iter(&self, cx: &mut Context) -> Result<Option<Vec<Value>>, Error> { Ok(None) }
}

pub trait Filter: Send + Sync {
    fn call(&self, input: Value, args: &FilterArgs, cx: &mut Context) -> Result<Value, Error>;
}

pub trait Tag: Send + Sync {
    /// Reads the tag's markup, and its body up to the end tag if it is a block.
    fn parse(&self, parser: &mut TagParser) -> Result<Box<dyn Node>, Error>;
}

pub trait Node: Send + Sync + fmt::Debug {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error>;
}

/// Where `{% include %}` and `{% render %}` find their templates.
pub trait Partials: Send + Sync {
    fn read(&self, name: &str) -> Result<Option<String>, Error>;
}
```

A host builds an environment once and renders many times:

```rust
let env = Environment::builder()          // starts with Liquid's standard tags and filters
    .filter("money", Money)
    .tag("section", Section)
    .partials(ThemeFiles::new(dir))
    .build();
let template = env.parse(source)?;
let html = template.render(&globals, RenderOptions { registers, ..Default::default() })?;
```

`registers` carry what the host needs during a render and templates must not see, such as the
current time or a handle to the shop being rendered.
