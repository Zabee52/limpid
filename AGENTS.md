# Working on limpid

limpid is a Liquid template engine in Rust. It must render the same bytes as Shopify's Ruby Liquid.

"Correct" is decided by [liquid-spec](https://github.com/Shopify/liquid-spec), run with the settings
its own adapter for Ruby Liquid uses. The design is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## The loop

1. `scripts/known-failures` prints the score. `spec/known_failures.txt` is the queue of work.
2. Take failing specs in your area, lowest complexity first: `scripts/spec -n some_spec_name` or
   `scripts/spec -n /regex/`.
3. Read the failing spec whole, starting with its `hint:`. Then read the guide it points to:
   `scripts/liquid-spec docs` lists them, `scripts/liquid-spec docs filters` prints one.
4. When the behaviour is unclear, ask the reference instead of guessing:
   ```sh
   scripts/versus "{{ '0.2' | plus: '0.1' }}" "{% if %}"
   ```
   It renders each template with Ruby Liquid and with limpid the way the specs run them, in
   both parse modes and both render modes, and prints where the output, the error class or the
   message differ. `-v` prints the reference's answer when they agree too. A Ruby file of cases
   gives a template its data, partials and limits: `spec/versus.rb` shows the format.
   `scripts/liquid-spec tools eval spec/adapter.rb --compare` is not a substitute: it runs the
   reference in `lax` mode, which no spec here uses, and reports every error class as
   `StandardError`.
   The reference's Ruby source is in `spec/vendor/bundle/ruby/*/bundler/gems/liquid-*/lib/liquid`
   of the main checkout.
5. Implement the general rule the spec is an instance of.
6. Run `scripts/gate`. It must pass before you commit.

## Rules

- **Never special-case a spec.** No matching on spec names, template text or expected output.
- **The reference is right.** An expectation that looks wrong is a recorded quirk. Conform to it.
  `QUIRKS.md` in the liquid-spec gem explains many of them.
- **Never edit, skip or delete a spec.** `missing_features` in `spec/adapter.rb` stays equal to the
  list in liquid-spec's `examples/liquid_ruby.rb`.
- **`spec/known_failures.txt` only shrinks.** Remove a name in the commit that makes its spec pass
  (`scripts/known-failures --prune`). A spec that starts failing is a regression: fix it.
  liquid-spec matches the list by name, and a few names belong to two specs
  (`slice_negative_index` and `slice_out_of_bounds` among the failing ones). While one of such a
  pair passes and the other fails, the gate fails either way, so make both pass in one change.
- **One rule, one place.** How a value prints, compares, converts and iterates is decided in
  `value/`. How an error is worded and shown is decided in `error.rs`. A tag or filter that
  re-implements either is wrong even when its specs pass.
- **Never panic.** No `unwrap`, indexing or unchecked arithmetic on anything that came from a
  template or from data. No unbounded recursion. No `unsafe`. Clippy denies these outside tests
  (`[workspace.lints]` in `Cargo.toml`), so use `get`, `first`, `split_at_checked`,
  `saturating_add` and `checked_*`, and do not answer a lint with `#[allow]`.
- **Liquid's output is the default.** Behaviour Ruby Liquid does not have is opt-in, through a
  field of `RenderOptions` or `ParseOptions` that defaults to off.
- **A new dependency needs a reason** in the commit message. Prefer the standard library.
- **Keep the architecture document true.** Change it in the commit that changes an extension point.

## Adding a filter

A filter lives in the file of its family: `crates/limpid/src/filters/{string, html, url, encoding,
math, array, date, misc}.rs`. Write a function and add one line to that file's `register`. No
other file changes. `math.rs`, `array.rs` and `misc.rs` show the shape:

```rust
pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("append", Arity::exactly(1), append)
}

fn append(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    let suffix = value::to_s(arg(args, 0), cx)?;
    value::concat(&text, &suffix).map(Value::Str)
}
```

- **Arguments.** `Arity::exactly(n)`, `between(min, max)` or `at_least(min)` counts what follows
  the input. The engine checks it and words the error, so a filter never counts. `filters::arg(args,
  i)` is the argument or nil. Keyword arguments arrive as one hash after the positional ones:
  `filters::keyword(args, "allow_false")` and `filters::keywords(args)` read it.
- **Values come from `value/`, never from a `match` on the input.** `value::to_s` for a string,
  `to_number` for math (`Number::add`, `sub`, `mul`, `div` and so on, whose `MathError` becomes
  Liquid's error with `?`), `to_integer` for an argument that must be an integer (`invalid
  integer`), `items` for what a filter iterates, `lookup` for a property of an item, `size`,
  `first` and `last`, `truthy`, `loose_eq` (`==`), `compare` (`<=>`), `key_eq` and `key_hash`
  (`uniq`), `is_empty`, `is_blank`, and `to_liquid_value` where the reference calls it.
- **Strings are bytes with an encoding.** `text.as_str()` is `Some` only for valid text, and Ruby
  leaves a broken string as it is. Build a result with `text.derive(bytes)`, which keeps the
  encoding, with `value::concat` for two strings, or with an `Output` for many (`join` does),
  never with `format!` on a lossy copy. `value::strip`, `lstrip` and `rstrip` know Ruby's
  whitespace.
- **Errors.** `Error::argument("...")` is Liquid's `ArgumentError`, and it prints as `Liquid error
  (line N): ...`. The line is added by the engine. Wording that Liquid or Ruby fixes lives in
  `error.rs` as a function: add one there instead of writing the text in the filter.
- **The context.** `cx.now()` and `cx.utc_offset()` are the clock, `cx.register::<T>()` a host
  value, and `cx.invoke(name, input, args)` another filter.
- If `value/` lacks what you need, add it there, small and additive, and say so in your report.
  Everything public in a file of `value/` is exported, so `value/mod.rs` does not change. A
  helper only your family uses stays in your file.

Run the family's specs with `scripts/spec -n /append/`, ask the reference with `scripts/versus`,
and finish with `scripts/gate`.

## Adding a tag

A tag lives in its own file, `crates/limpid/src/tags/<name>.rs`, which already exists with an
empty `register` for every standard tag. Write a parse function and a `Node`, and register the
function in that file. No other file changes. A tag takes one of three shapes:

| Shape | Read | Shows |
|---|---|---|
| No body | `assign.rs`, `increment.rs`, `break_.rs` | markup parsing, `cx.set`, `cx.counter`, `cx.push_interrupt` |
| Bodies | `capture.rs`, `if_.rs`, `case.rs`, `for_.rs` | `parser.block()`, `parser.body()` with `else` and `when`, `cx.scoped`, `cx.set_local`, `ForLoop`, interrupts |
| Unparsed body | `raw.rs`, `comment.rs` | `parser.next_token()`, `closing_tag`, `trims_after`, `parser.trim_next_text` |

`include.rs` and `render.rs` show partials, and `crates/limpid/tests/extension.rs` shows each
shape from a host's side, with state and a slot.

```rust
pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.tag("capture", parse)
}

fn parse(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let to = parse_target(parser).map_err(|error| parser.markup_error(error))?;
    Ok(Box::new(Capture { to, body: parser.block()? }))
}

impl Node for Capture {
    fn render(&self, cx: &mut Context, _out: &mut Output) -> Result<(), Error> {
        let text = cx.capture(|cx, out| self.body.render(cx, out))?;
        cx.set(&self.to, Value::Str(text));
        Ok(())
    }
    fn blank(&self) -> bool { true }
}
```

- **Markup.** `parser.grammar(Construct::Tag)` says which grammar the parse mode uses for the
  tag: `Construct::Condition` is the markup of `if`, `unless` and `for`, `Construct::Output` an
  output expression, and `Construct::Tag` everything else. Write one parse per family:
  `parser.tokens(markup)` gives the token parser (`consume`, `accept`, `accept_id`, `look`,
  `expr`, `finish`), and `syntax::legacy` holds the pattern scanners of the legacy grammar (add
  yours there). `parser.expr(text)` is an `Expr` and `parser.variable(markup)` an expression
  with its filter chain. Wrap a markup error in `parser.markup_error(..)`, which adds the line
  and `in "markup"`.
- **Bodies.** `parser.block()` reads one body up to the end tag. `parser.body()` reads up to any
  name that is not a registered tag and returns it as `Ended::Tag { name, markup }`, which is how
  `else` arrives. Answer a name you do not expect with `parser.unexpected(&ended)` and a missing
  end with `parser.never_closed()`.
- **Rendering.** `Body::render` is the only way to render child nodes, and an `Err` from it goes
  up untouched. `cx.evaluate(&expr)` evaluates. Truth, printing and iteration come from `value/`
  (`truthy`, `to_s`, `write`, `for_items`), as for a filter.
- **A node is immutable.** What a tag remembers during a render is `cx.state::<T>()`, a type of
  your own, per frame: empty inside `render`, shared with `include`. `parser.id()` tells two
  instances of a tag apart. `cycle` and `ifchanged` need both.
- **Blank.** `blank()` is true for a tag a reader never sees. A block is blank when its bodies
  are (`body.blank()`), and then drops their whitespace text with `body.remove_blank_text()`.
- **Errors.** Wording lives in `error.rs`, as for a filter. A tag that `render` disables checks
  `cx.tag_disabled(name)`.

Run the tag's specs with `scripts/spec -n /cycle/`, ask the reference with `scripts/versus`, and
finish with `scripts/gate`.

## Adding a test drop or a test filter

liquid-spec's own drops and filters belong to the spec server, not to the engine:
`crates/spec-server/src/drops.rs` builds an `Object` for a Ruby class name, and
`crates/spec-server/src/filters.rs` registers the test filters. A class the server cannot
rebuild fails only the specs that use it, with `the spec server cannot rebuild a CLASS`, so the
list of failing specs says which class to write next. The Ruby originals are in the liquid-spec
gem, under `spec/vendor/bundle/ruby/*/bundler/gems/liquid-spec-*/lib/liquid/spec`:
`test_drops.rb`, `test_filters.rb` and `deps/`. The wire format that carries a drop's class and
instance variables is documented at the top of `crates/spec-server/src/wire.rs`, and its Ruby
half is `LimpidWire` in `spec/adapter.rb`.

## Working in parallel

Each task runs in its own git worktree on its own branch, cut from `dev`:

```sh
git worktree add ../limpid-wt/<task> -b <task> dev
```

The worktree builds into its own `target/` and borrows the installed gems from the main checkout,
so `scripts/spec` and `scripts/gate` work there unchanged.

Stay inside the files your task owns. A change to a shared file (`value/`, `error.rs`, `render/`,
`syntax/`) should be small and additive, and your report must list it, because it is where merges
conflict. Do not edit `spec/known_failures.txt` by hand: `scripts/known-failures --prune` rewrites
it, and the merger runs it again after merging.

Commit on your branch. Do not push, and do not merge into `dev` yourself.
