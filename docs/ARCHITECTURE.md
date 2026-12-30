# Architecture

limpid renders Liquid templates to the same bytes as Shopify's Ruby Liquid. A host program, such
as a storefront, plugs its own data, filters and tags into it without changing the engine.
Ruby Liquid here is the `liquid` gem in a Ruby that has loaded nothing else. What ActiveSupport
changes in Ruby is behind one option, `RenderOptions::active_support`: `AGENTS.md` lists the four
rules, and the sections below say "under `active_support`" where a rule is one of them.

## Crates

| Crate | Holds | Knows about shops |
|---|---|---|
| `limpid` | The engine: parsing, the value model, rendering, the standard tags and filters | No |
| `limpid-spec-server` | The bridge for liquid-spec, and its test drops and filters, written as a host. It also replays the requests `scripts/record` wrote down, without Ruby | No |
| a host crate, later | A shop's objects, filters, tags and template storage | Yes |

The engine does no I/O and reads neither the clock nor the process environment. Templates,
partials, the current time, the time zone and all data come from the host.

liquid-spec's stock JSON transport cannot carry every spec the bridge is judged on: it replaces
bytes that are not UTF-8, turns hash keys into strings and sends Ruby's `inspect` text for typed
hashes. So `spec/adapter.rb` and the server own their wire format in both directions, and the
server rebuilds real values and prints them through `value/`. The server is a host like any
other and uses the public API alone:

| File of `crates/spec-server/src` | Holds |
|---|---|
| `main.rs` | The JSON-RPC loop: `compile` and `render` of liquid-spec's protocol. A malformed request is a protocol error, and a Liquid error is a result. `render` takes the option `active_support`, which `spec/adapter.rb` sends, and sets `RenderOptions::active_support` from it. With the argument `replay` the binary replays the records instead of answering the pipe |
| `wire.rs` | The wire format, documented at its top: values in with `_ruby_type` markers, output out as text or base64 with its encoding, errors out with the class Ruby Liquid raises |
| `ruby.rs` | Ruby, as far as the test classes and filters lean on it: a class as a table of the methods its Ruby source defines, the `Object` that answers the engine's hooks for an instance the way Ruby Liquid treats a drop or a plain object, and Ruby's own `[]` and `NoMethodError`. Ruby's own `to_s`, `inspect`, order and sort are the engine's, called from here |
| `drops.rs` | liquid-spec's test drops, each described as such a class, behind one registry function keyed by Ruby class name |
| `markers.rs` | The values of the wire markers the engine has no value for: a Ruby class, a `BigDecimal`, and a reference from inside a value to one that encloses it |
| `filters.rs` | liquid-spec's test filters, registered through `EnvironmentBuilder` and kept out of the standard set |
| `json.rs` | The `json` test filter, with the output of `to_json`: the json gem's, and under `active_support` ActiveSupport's, with its escapes and its forms of a float that is not finite, a decimal and a plain object. The json gem's layout of a float over the digits `value::float_digits` gives |
| `files.rs` | A spec's partials, as a `Partials` |
| `replay.rs` | `limpid-spec-server replay`, which `scripts/replay` and `scripts/gate` run: reads `spec/recorded/`, stops when a record or what it was recorded from has changed, and gives each recorded request to the same `call` the pipe feeds, a spec's under both settings of `active_support` and a case's under its reference's setting. It holds the specs to `spec/known_failures.txt` and prints the differences, the failures and the lines a pull request quotes. With `--prune` or `--init`, which `scripts/known-failures` passes on, it writes that list from the specs that fail |
| `judge.rs` | liquid-spec's verdict on an answer, ported from its `runner.rb`, and the comparison of `spec/versus.rb`: the table at its top names the Ruby each rule is a port of. `spec/record.rb` stops a recording when `runner.rb` is no longer the file the port was read against, and `spec/recorded/scoring.jsonl` holds liquid-spec's own answers for the ported rules, which every replay compares |

Three of the server's rules are Ruby's own and not the engine's, and each reads the render's
option with `cx.active_support()`: `to_json` in `json.rs`, a `BigDecimal`'s `to_s` in `ruby.rs`
and `html_safe?` in `filters.rs`.

A class `drops.rs` does not know, a marker `wire.rs` cannot rebuild and a filter `filters.rs` does
not have fail only the specs that use them: the value becomes an object whose every hook is an
error, and the filter is unknown to the engine.

## Decisions that are fixed

1. **One value model.** `value/` alone decides how a value is tested for truth, printed, compared,
   converted to a number, indexed, iterated, and whether it is empty or blank. Tags and filters
   call it and never match on the shape of host data themselves. The model is Ruby's wherever
   Liquid's behaviour is Ruby's. [The value model](#the-value-model) says what that takes.
2. **Host data is lazy.** A host value is an `Object`: the engine asks it for one property, one
   index or one window of items at a time, and every such call may fail. Nothing requires a host
   to build an object tree before rendering, and the globals may be an `Object` too. A hook
   that resolves one thing, such as a property, an index, `to_s` or `to_liquid`, is called
   when Ruby Liquid calls its counterpart, never early, twice or from a cache, because an
   object may count its calls or fail. The items of a collection are the exception. `slice`
   stands for Ruby's `each`, and it answers a window where `each` is a walk that can stop.
   An item's `to_liquid` goes with the walk: Ruby asks it on every pass, so `sort` and
   `sort_natural` with a property ask it twice there and once here.
   `for` and `tablerow` ask once for the window they show, and an array filter asks once for
   every item, whatever the filter: `find`, `has` and `find_index`, which stop at the first
   match in Ruby, receive the whole collection here, and `where`, `uniq`, `compact`, `sum`,
   `sort` and `sort_natural`, which walk a collection two or three times in Ruby, ask for it
   once. The output is Ruby's, and a collection that builds its items on demand builds all
   of them for any array filter. This is what Liquid calls a drop.
3. **Tags and filters are registered.** An `Environment` holds them. The standard ones are
   registered through the same public API a host uses, one file per tag and one file per filter
   family. Every standard tag and family has its file and its line in the registry already, so
   that writing one touches no shared file.
4. **A template is immutable and shareable.** Parsing produces a `Template` that is `Send + Sync`
   and can render on many threads at once. Everything that changes during a render lives in
   `Context`, including what a tag remembers from one call to the next.
5. **Errors have one home.** `error.rs` defines the kinds, how an error prints and what becomes of
   it. Each message's wording has one home too: the file that raises it when no other does,
   such as a tag's own `Syntax Error in 'case' - ...`, and a function of `error.rs` when two
   files raise it or when `value/`, `syntax/` or `render/` raises it for many callers. An
   error has a kind and a message, and a line, a template name and a markup context
   that are each set once, by the first place that knows them: a tag parsing its markup, then the
   parser with its current line, then `Body` with the node's line. It prints as
   `Liquid error (NAME line N): message in "markup"`, with `syntax error` for the syntax kind and
   unset parts left out. `Body` catches and records each node's error, and one function decides
   what follows from the render mode, the kind and whether the node is blank.
6. **A parse mode is a table from construct to grammar.** There are two grammar families: the
   token grammar (expression lexer and parser) and the legacy pattern grammar (Ruby Liquid's
   quoted-fragment and attribute scanning). `strict2` uses the token grammar everywhere. `strict`
   uses it for output (`{{ }}`, `echo`, the right side of `assign`), `if`, `unless` and `for`, and
   the legacy grammar for the other tags. No mode contains another. The table is
   `ParseMode::grammar`, the legacy scanners are `syntax/legacy.rs`, and a tag supplies one parse
   per family. `lax` is not implemented: it would be a third row of the table, with the legacy
   grammar everywhere except that output tries the token grammar first.
7. **Rendering walks a tree for now.** A compiled form may replace the walk later. A node holds
   its children only as `Expr` and `Body`, opaque handles that `TagParser` gave it, and evaluates
   or renders them through `Context`. Nothing outside `syntax/` and `render/` knows what is behind
   a handle, so that it can change.
8. **What Ruby Liquid does not do is opt-in.** With default options, output is Ruby Liquid's:
   the `liquid` gem in a Ruby that has loaded nothing else. What ActiveSupport changes in
   Ruby's own classes is one field, `active_support`, off by default, for the four rules
   together, because a Ruby process has loaded ActiveSupport or has not.
   A deterministic step budget, for instance, would be a field of
   `RenderOptions` that defaults to off. Ruby Liquid's own render options are fields of
   `RenderOptions` too. Strict variables and strict filters: a variable nobody set, a drop
   method that is not there or a filter nobody registered is an error instead of nil. One
   difference is deliberate: Ruby Liquid looks a strict variable up in its first environment
   only, and limpid looks in every scope, the counters and the globals. liquid-spec does not
   exercise it. `global_filter` is a function the value of every
   `{{ }}`, `echo` and `assign` passes through after its own filters. `exception_renderer`
   gives the text an error writes in inline mode. Of these four options, a partial that
   `render` renders keeps only the last, as in Ruby Liquid ([Rendering](#rendering)).
   `active_support` is not one of them: it holds in every partial.
9. **Bound nesting and parsing work.** No panics and no `unsafe`: the workspace lints in
   `Cargo.toml` forbid `unsafe` and deny `unwrap`, `expect`, `panic!`, indexing and unchecked
   integer arithmetic outside tests. Arithmetic never overflows: integers promote. Nesting is
   bounded when parsing, by Liquid's depth limit, and when rendering, by that limit and by a
   count of nested body renders. These bounds assume the engine stacks described under
   [Parsing](#parsing) and [Rendering](#rendering), sufficient memory, and bounded host
   callbacks. They do not protect arbitrary recursion in a host extension. Liquid's own resource
   limits are implemented as Liquid defines them. Four bounds are limpid's own, where Ruby
   has none and answers: 100 levels of brackets in a lookup, of a range inside a range or of
   `liquid` inside `liquid` (`Nesting too deep`), 256 levels of two distinct collections
   compared or ordered (the same error), an integer or decimal of 10,800 digits and a range
   of more than 1,048,576 items spread by a filter (`Memory limits exceeded`). `tools fuzz` of
   liquid-spec can reach each of them. Parsing reads a template once: a scanner
   resumes after the text it just read instead of starting again one byte later, so time grows
   with the length and not with its square. `tests/never_panics.rs` feeds the engine random,
   mutated and endlessly nested templates and requires each to return, and parses 200 KB of
   each repeated shape, such as an unclosed delimiter or a long run of one character in a
   tag's markup, within a time limit.

## Layout of `crates/limpid/src`

```
lib.rs          public API: Environment and its builder, Template, ParseOptions, RenderOptions,
                Rendered, re-exports
stack.rs        with_render_stack and exclusive use of a worker stack
error.rs        error kinds, the wording files share, and the one function that decides what
                becomes of an error
value/          Value, Str, numbers, Object (the drop trait), conversions, relations, printing,
                Time and Date
syntax/         template lexer, block parser and TagParser, token parser, legacy scanners, Expr,
                the mode table
render/         Context and its frames, Body, Output, the resource meter, registers, the forloop
                object
tags/           one file per tag, plus the Tag and Node traits and the standard registry
filters/        one file per family (string, html, url, encoding, math, array, date, misc), plus
                the Filter trait, Arity and the argument helpers
partials.rs     the trait a host implements to supply `include` and `render` templates
```

`crates/limpid/tests/extension.rs` uses the crate from outside, as a host does, and exercises
every extension point. When an extension point changes, that test changes with it.
`tests/time.rs` does the same for `Time`, `Date` and the render's clock, and
`tests/active_support.rs` for each rule of `active_support`, with the option off and on.

**Registration.** Each file of `tags/` and `filters/` has one function,
`register(env: EnvironmentBuilder) -> EnvironmentBuilder`, that adds what the file defines through
the builder's public methods. `tags::standard` and `filters::standard` call every file's function,
and `Environment::builder()` starts from them. The `liquid` tag has no file: its lines become
statements of the enclosing body, so it belongs to the block parser.

## The value model

A value is nil, a boolean, an integer, a float, a string, a symbol, an array, a hash, a range or
an object (`Arc<dyn Object>`). Each has a public constructor, for hosts and the spec bridge.

- **Strings are bytes** with Ruby's encoding tag: UTF-8, US-ASCII or binary. `Str` belongs to
  `value/` and nothing else assumes UTF-8. Short text fits inline and longer strings share
  their backing bytes. The tag shows in Ruby Liquid, where
  `{{ 'é' | base64_encode | base64_decode | size }}` is 2, so length, character filters, equality
  and concatenation follow it, even on bytes that are not valid text. `Output` is such a string.
  A string may be marked html safe (`Str::html_safe`), which is ActiveSupport's `SafeBuffer`,
  whatever `active_support` is: the mark is the host's data. The rule for what keeps the mark
  and what is escaped on the way into such a string is in
  `value/str.rs` (`concat`, `piece`, `rebuilt`, `rewritten`), and a filter that returns its
  input unchanged where Ruby would build a new string says so with `rewritten`.
- **Numbers.** An integer has any size: operations promote and never wrap, and a result that fits
  is small again. A float is an `f64`, printed the way Ruby's `Float#to_s` prints it. Math
  filters compute exactly, integers as integers and anything with a float or a decimal string as
  an arbitrary-precision decimal whose result becomes a float again. The one float Liquid
  makes no decimal of is the one an object's `to_number` answers with, and that one computes
  as Ruby's Float does. An integer and a float
  compare exactly, not through a cast. The three conversions are separate functions: `to_number`
  (lenient, for math), `to_integer` (strict, `invalid integer`) and `to_i` (Ruby's, for ranges
  and `tablerow`). Big integers and decimals are written in `value/` on the standard library,
  since the operations are few, and no other module sees how they are stored. An integer has
  at most 10,800 digits, which Ruby does not stop at: a result past that is the error
  `Memory limits exceeded`, as is a digit string of that length that any of the three
  conversions reads, and an integer literal of that length fails the parse with it. Within the cap, multiplying and dividing two integers
  costs the product of their lengths, and reading one from text costs its length in decimal
  and at most its length times its limbs in another radix.
- **Symbols, hashes and ranges.** A symbol is only a hash key or a nested element, and becomes a
  string at `to_liquid`. A hash keeps insertion order, and a key is any value, matched by key
  equality. Small string-keyed records can be scanned directly. Records collected in one pass
  with strictly increasing string keys can use binary search on the entries up to `SORTED_LIMIT`.
  Other large records and hashes with other keys use a separate index. A loop over an array or
  hash keeps a shared window and builds each item as the loop reaches it.
  A range is an integer begin,
  an optional end and an exclusive flag, never expanded
  but by a filter that works on its items. Such a filter spreads at most 1,048,576 of them,
  and a longer range is the error `Memory limits exceeded`, where Ruby has no bound.
- **Times.** `Time` and `Date` are Ruby's: what a host hands a template as `created_at`, and
  what the `date` filter computes with. They are built-in implementations of `Object`
  (`value/time.rs`), so `Value` has no variant for them and a filter finds one with
  `value.downcast::<Time>()`. They print, inspect and format as Ruby's do, and have no
  properties. Where Ruby tells them from a drop the engine does too, by rules that all live in
  `value/time.rs`: two equal times, or dates, are one hash key and one item to `uniq`; they are
  `Comparable`, so `<` against a value they have no order with is an error where a drop makes
  the condition false; a date reads a number as an astronomical Julian day, as Ruby's own
  `Date#<=>` does, and its `==` is that `<=>`, so a date equals the number its day is; a time
  has an order among times and none with a date or a number, and under `active_support` it
  has one with a date, as the midnight UTC it starts at, and with a number, as a date reads
  it, and its `==` follows; a time does not ask a host's object for its order, where plain
  Ruby's `Time#<=>` does;
  errors name them `Time` and `Date`; an array filter iterates a time as Ruby's `Time#to_a`; and under strict
  variables a property of one is an undefined variable, not a drop's undefined method.
  A host builds one with a plain constructor: `Time::utc(seconds, nanos)`,
  `Time::at(seconds, nanos, utc_offset)` and `.with_zone("KST")` for the name `%Z` prints,
  `Date::new(year, month, day)`, and `date.at(..)` or `date.at_utc(..)` for a time of day.
  Inside, seconds and years are integers of any size, as in Ruby, and the calendar is the
  proleptic Gregorian one, computed here without a dependency. Ruby's `Date` is not: by
  default it follows the Julian calendar before 15 October 1582, so a host's date before that
  day is another day here. A date nested in an array or a hash prints as Ruby's
  `Date#inspect`, `#<Date: 2001-02-03 ((2451944j,0s,0n),+0s,2299161j)>`: its Julian day
  number and the day of calendar reform that Ruby's `Date.new` gives, since a date here
  holds no other. Under `active_support` it prints `Sat, 03 Feb 2001`. `value::to_date` is Liquid's
  `Utils.to_date`: the `Temporal`, a `Time` or a `Date`, that the `date` filter formats, for a
  host's own filter to take the same values.
  `strftime` is a port of Ruby's `strftime.c`, and for a `Date` of the date gem's, which
  differs. `Time::parse` is a port of `Date._parse` and of `make_time` in Ruby's `time.rb`, on
  a small matcher for Ruby's own patterns (`value/time/regex.rs`), so that the patterns stay
  as Ruby wrote them. The engine has no zone database, so the render's zone is the host's
  to describe, in one of two ways. As one offset, `RenderOptions.utc_offset`: the clock, an
  epoch number and a text without a zone are at that offset whatever the date, and `%Z`
  prints a name only for UTC, where Ruby prints the zone's abbreviation. Or as rules,
  `RenderOptions.zone`, a function from an instant to the zone's offset and name then
  (`ZoneOffset`), which a host answers from its own zone database: then each of those times
  has the offset and the name of its own date, as under Ruby's `TZ`. A text without a zone is
  Ruby's `Time.local`, read from the rules alone (`LocalZone::instant_of` in `value/time.rs`):
  an hour the clocks show twice is the second of the two, and an hour they skip is read with
  the offset from before it. A text that names a zone by letters is Ruby's
  `Time.zone_offset` (`zone_offset` in `value/time/parse.rs`): the names of Ruby's own table
  first, and then the names the rules give on the first of January and of July of the text's
  year, so that `CEST` is two hours east under Berlin's rules and no zone, and the text
  local, under any other. With one offset the engine has no name but UTC's to know. A zone
  whose offset changes with the date and that the host gives as one offset is an hour from
  Ruby's in the other season.
- **Relations.** One function each, never one `PartialEq`: truth; loose equality (`==`, for
  conditions, `where` and `contains`); key equality and its hash (`eql?`, for hash keys and
  `uniq`), under which `1`, `1.0` and `"1"` differ; and ordering (`<=>`, for `sort`, `<` and `>`).
  An object equals only itself and has no order unless its hooks say otherwise.
  `value::cannot_compare` is Ruby's error for two values without an order, and
  `value::sort_by` Ruby's `sort` with a block that may fail: glibc's merge sort, since Ruby
  sorts with the C library's and where equal items land depends on it. A value is
  equal to itself in one step, as in Ruby, which asks whether two collections are one object
  before it reads them. Key equality and a filter's flattening follow nesting of any depth
  without recursion. `==` and `<=>` follow 256 levels, and two collections that are not one
  object and differ only below that are the error `Nesting too deep`. A string is blank when
  it is all white space: ASCII's, and under `active_support` Unicode's in a UTF-8 string. A
  range contains a number within it, and under `active_support` a range within it. `contains`,
  empty and blank ask an object too, so they take the context: a collection that is an object
  answers `contains` itself or is searched through `slice`, and `== empty`, `== blank` and
  `default` are what its `is_empty` and `is_blank` say.
- **Access.** There are two ways into a value, and they differ. `lookup` is one step of a
  variable, `a.b` or `a[b]`: nil for anything Liquid cannot index. `property` is Ruby's
  `item[key]`, which `map`, `where`, `sort`, `uniq`, `compact` and `sum` read an item with: the
  `[]` of the item's Ruby class, so a string answers with a character, an integer with a bit,
  a key the class refuses is the error `cannot select the property`, and an item with no `[]`
  is left to the filter.
- **Printing.** `to_s` is the one conversion to a string, for output and filters alike. `inspect`
  is the form of a value nested in an array or hash. `{{ }}` alone prints an array item by item.
  These are Liquid's forms, which write a hash as `{"a"=>1}`. `ruby_to_s` and `ruby_inspect`
  are Ruby's own, which write it as `{"a" => 1, b: 2}`: `cycle` prints its values with them,
  and so does a test drop of the spec server. Printing follows 256 levels of nesting and
  writes `[...]` or `{...}` below, as Ruby does for a collection that holds itself. A string
  is escaped as `String#inspect` escapes it, except that of the code points Unicode has not
  assigned only the ones set aside as no character are escaped: the rest take a table of
  Unicode the engine does not carry.
  What `to_s` gives carries the encoding Ruby gives it: US-ASCII for nil, a boolean, a number,
  a range and a symbol with an ASCII name, and UTF-8 for an array or a hash. It shows where a
  filter reads the tag: `{{ 4462 | base64_decode | size }}` is 3, and 1 for the string `'4462'`.
- **Conversion points.** `to_liquid` applies when a variable is found, at each lookup step, to
  each filter result and to each item a filter iterates, and nowhere else. Each point asks
  once: an object whose `to_liquid` answers another object with its own is replaced by that
  one, which the next point asks. `to_liquid_value`
  applies in conditions, in `case`, to a lookup key, and in `default` and `uniq`. A filter gets
  its input as it is, so an object arrives as the object.

## Parsing

`env.parse(source, &options)` takes the mode, whether lines are tracked and the template's name.
The `Template` keeps these `ParseOptions`, and its partials are parsed with them during a render,
each under its own name. With `max_source_bytes`, the parser checks each source's UTF-8 byte
length before it copies or tokenizes the source. The limit is inclusive, so zero accepts only
empty sources. A larger root or lazy `Partial::Source`, at any depth, fails with
`ErrorKind::Memory` under the source's name. The default is unlimited.

The host bounds the read and decompression before constructing a string. It also budgets the
number of partials, their total size and cache lifetime separately. A byte limit on one source
does not bound the size of its syntax tree. A `Partial::Template` has already been parsed and is
trusted. Compile it with the supplied options and include them in the cache key so a template
compiled without a limit cannot be reused under a tighter one.

liquid-spec judges `strict2` and `strict`. It does not run `lax` with this adapter.

- **Stack.** Block, `liquid` and expression nesting can reach their limits together.
  By default, `Environment::parse` starts and joins a thread with an 8 MiB stack for the parse.
  Failure to start it returns an internal error. A host tag parser runs there, without the
  caller's thread-local state, and a panic in it still unwinds to the caller. A lazy
  `Partial::Source` is parsed directly on the render thread, which already has space for the
  walk and the parser. A host precompiling partials uses `Environment::parse` as for a root.
  An outer parse in `with_render_stack` uses the worker stack described under Rendering.
  The host still needs stack for the call and for dropping the returned tree. The regression
  test exercises a fresh 128 KiB native caller with the standard tags, not an already depleted
  stack. Hosts must size their own stacks for direct calls to lower-level syntax APIs, and
  bound their own tag parsers and recursive calls into the engine.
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
  a plain name, such as `a.b`.
- **Filter names.** With `ParseOptions::validate_filters`, each filter in a parsed chain
  must be registered in the environment. This covers `{{ }}`, `assign`, `echo` and a host tag
  using `TagParser::variable`, even in a branch that never runs. The first unknown name gives
  `UndefinedFilter` with the available template name and line of the tag or output. No filter
  runs during validation. Arity and calls a host makes through `cx.invoke` are checked at runtime.
  The default accepts unknown names.
- **Lines.** With `line_numbers`, the parser counts lines exactly as the reference's
  `parse_context.line_number` does, quirks included: after a `liquid` tag the count is the
  reference's, not the true line.

## Rendering

One `Context` serves one top-level render. `render` pushes an isolation frame on it with
`cx.isolated(..)` and evaluates the partial's arguments where they were written with
`cx.in_caller(..)`. `include` stays in its caller's frame.

| Per frame | Shared by all frames |
|---|---|
| Scope stack, counters, interrupt stack, tag state, strict variables, strict filters, the global filter | Globals, registers, partials and their cache, the resource meter, recorded errors, disabled-tag counts, the nesting count, the `Environment`, the render mode, the output filter, the exception renderer, the clock and the zone, the `active_support` option |

The frame of the template has the three options the render was given, and the frame `render`
pushes has none of them: the reference builds a partial's context anew
(`Context#new_isolated_subcontext`) and carries over the registers, the resource limits, the
errors, the disabled tags, the filters, the static environments and the exception renderer,
and not `strict_variables`, `strict_filters` or `global_filter`. Inside `{% render %}` a
missing variable is nil and output skips the global filter. An unknown filter passes its input
on unless the host sets `RenderOptions::strict_filters_in_isolated_frames` separately. This
option checks only calls that run, in every isolated frame. `include` keeps its caller's options.
Every frame shares `active_support` because it describes the Ruby process.

- **Filtering writes.** A host can set `RenderOptions::output_filter` to a function with the
  same signature as `global_filter`. Every frame shares it, including isolated partials.
  It runs once per interpolation, `echo` or `cycle`, on the
  whole value just before the node prints it. That is after the expression's own filters and
  any applicable `global_filter`. A host may recognize a trusted object by
  `value.downcast::<Trusted>()` and escape everything else. A failure is the node's error.
  Assignments and conditions skip this hook. A `capture` filters the writes into its
  buffer and yields an ordinary string, which passes through the function again on each
  subsequent write. The usual limits measure the resulting bytes after the node writes them.
  The host still decides how to sanitize literal markup, inline errors and the output of its
  own tags. A host tag can call `cx.apply_output_filter(value)` before printing a value.

- **Variables.** Lookup goes through the frame's scopes from the top, then its counters, then the
  globals. `cx.set` writes the bottom scope (`assign`, `capture`), `cx.set_local` the top scope
  (loop variables, partial arguments) and `cx.counter` the counters (`increment`, `decrement`).
  A scope holds its first two names and values inline and uses a map for additional names.
  Rebinding a variable keeps the name. When either assignment limit is enabled, `assign`
  counts nested entries up to its depth cap. Without either limit it skips that walk.
  No tag writes the globals. They are Liquid's static environments, and `render` partials see them.
  `self` is not a variable unless something is set under that name: it resolves to an object
  that looks its keys up as variables, so `self.title` is `title`, and it prints as
  `Liquid::SelfDrop`. Each step asks the globals once, as any lookup does. Its variables are
  those of the frame that made it, also once it is handed to a partial. Whether a name it
  does not have is an error under strict variables is said by the frame that looks the name
  up, as for any other value: nil in a partial that `render` renders, an error in the
  template and in what `include` renders. A filter that reads a property of it, as `map`
  and `where` do, asks Ruby's `SelfDrop#[]` instead (`value::property`): the variable, nil
  for a name nobody set whatever strict variables say, and itself under the name `self`.
- **Memory.** `cx.state::<T>()` is a tag's own state, per frame: empty inside `render`, shared
  with `include`. `cx.register::<T>()` reads a host value (`Any + Send + Sync`, not a Liquid
  value) from any frame. Templates cannot see registers.
- **`Body::render` is the only way to render child nodes**, for host tags too. It charges the
  render score, catches each node's error, stops while an interrupt is pending, checks the write
  score after each node and counts nesting. Interrupts are a stack in the frame, because one
  loop pass can leave several, and `Node::render` never returns a control-flow value.
- **Partials.** `cx.partial(name)` loads through `Partials`, parses with the options of the
  template being rendered and the partial's own name. The parse mode is fixed for the render,
  so frames share a cache keyed by name. A parse failure is not cached and surfaces under the
  partial's name. The parser's trim flag goes from one parse of a render to the next, because
  the reference parses a template and its partials with one parse context and no parse resets
  the flag: when the last tag or output the parser read ended in `-%}` or `-}}`, at the end
  of the template, at the end of the partial parsed before or where that partial's parse
  failed, the text the next parsed partial starts with loses its leading whitespace. A render
  starts from the state the template's parse ended in. The reference, whose parse context
  lives as long as the parsed template, starts a second render of it from where the first
  render's last parse ended, which an immutable template cannot do. A `Partial::Template`
  was parsed on its own and takes no part in this.
  `template.render_into(cx, out)` renders a template inside a render, setting
  the template name and resetting the per-template scores. `cx.with_disabled_tags(..)` is how
  `render` forbids `include` inside it. `cx.environment()` is the render's tags and filters
  without its default partials. A host that keeps parsed partials across renders parses them
  with it, so that the cache can live in the `Partials` an environment owns: parsed with the
  full environment, each cached template would hold the environment that holds the cache, and
  neither would ever be freed.
- **Validating partials.** `include` and `render` load source only when reached. They apply
  the root's filter validation policy at that point. To check before publication, parse every
  permitted source with validation on and serve only those versions, including all possible
  targets of a dynamic `include`. Cache by environment and full parse options. A validating
  render refuses a `Partial::Template` parsed without validation or with another registry,
  even one with the same names. Cloning shares the registry. Rebuilding creates another.
  This check runs before caching and also at `render_into` for templates passed directly by
  host tags. A mismatch is a context error since no source is available.
- **Filters.** `cx.invoke(name, input, args)` is the one way a filter runs, from `{{ }}` and from a
  tag alike: it checks the argument count, calls the filter and applies `to_liquid` to the
  result. A name that is no filter gives the input back, or an error under strict filters.
  Ruby's `ArgumentError` raised while the filter runs, by the filter or by an object it asks,
  becomes Liquid's argument error there and prints its message, as the reference's strainer
  rescues it around every filter. No other class does, and the `to_liquid` of the result is
  outside it.
- **Errors.** Every error is recorded. Raise mode then hands it to the caller. Inline mode writes
  its text where the node stood, with two exceptions. A blank node's error and an undefined
  variable, drop method or filter are recorded only. A limit breach aborts the template being
  rendered: a partial stops without a message and its caller goes on, and at the root the message
  replaces the whole output. A host failure that is not a Liquid error has the kind `internal`
  and may name the exception class the host raised, which raise mode hands back unchanged.
  The class `ArgumentError`, and what Ruby itself derives from it, is the one Liquid makes
  its own in two places, around a filter and around `<`, `>`, `<=` and `>=` in a condition:
  `Error::liquid_argument` is that rule for both.
  `error::outcome` is the one function that decides. Wording that more than one file raises is
  a function of `error.rs`, and no text is written twice (decision 5). In inline mode the
  render's `exception_renderer`, when the host gave one, is asked for the text of each error
  recorded, a limit's message included, and the text of an error that writes nothing is
  dropped, as is that of the limit that ends a partial: the reference calls its own at the
  same points, a template's render being where it rescues a limit's error, the root's and a
  partial's alike.
  Text of the template and an error's message join the output by the rule a value's text
  follows (`Output::write_text`). When a value has turned the output into another encoding and
  the text holds a byte beyond ASCII, the reference raises outside the place where it catches a
  node's error, so the `Body` fails as a whole: the tag that holds it gets the error as its
  own, and at the root `render` returns it in either mode.
- **Limits and output.** One meter, shared and configured per render, keeps per-template and
  cumulative scores. `Output` is an in-memory buffer, not a streaming sink: the root may discard
  it, `cx.capture(..)` renders into its own, and its byte length is what the limits measure. A
  tag that renders a body aside without capturing it, as `ifchanged` does and `tablerow` for
  each cell, renders into an `Output` it makes: those bytes count as output, and as assigned
  only inside a `capture`. `cx.charge_write(out)` is Liquid's `increment_write_score`: `Body`
  calls it after each node, and a tag that writes on its own between bodies calls it after
  what it wrote, as `tablerow` does for each row and cell, so that a limit stops the tag
  there. `Output` is also the string builder of a filter that joins strings, since it follows
  their encodings.
- **Time.** `RenderOptions` carries the current time and the zone, as one offset or as the
  host's rules, and `cx.now()`, `cx.utc_offset()` (the zone's offset now) and
  `cx.zone_at(seconds)` read them. The engine never reads the clock. `value::to_date` turns them
  into the `Time` that `now` and `today` are, and gives `Time::parse` the parts a text leaves
  out. In a render without a clock `now` is no time, so the `date` filter gives it back, and
  what a text leaves out is 1970-01-01 00:00:00.
- **Depth.** Liquid's depth is the frame's base plus its scope count, at most 100: `for`,
  `tablerow` and `include` push a scope with `cx.scoped(..)`, and `render` adds one to the base.
  Separately, `Context` allows up to 2,000 nested `Body` renders, above the roughly 1,000
  the reference completes. The walk uses a 256 MiB stack to accommodate that depth and lazy
  partial parsing. By default each `Template::render` starts and joins a dedicated thread.
  Hooks cannot see the caller's thread-local state. A hook panic drops the output and returns
  an internal error with the panic message in either mode.
- **Worker loop.** `with_render_stack` starts a scoped thread once for a synchronous loop.
  Its stack adds 8 MiB for the host above the engine budget. Run outer parses and renders
  near the top of the loop. Each takes exclusive use of the stack until it returns or
  unwinds. A hook calling `Environment::parse` or `Template::render` starts a fresh thread
  just as it would outside the loop. The worker catches render panics at the same boundary
  and lets parser panics unwind. Every render still builds a fresh context and meter.
  Thread-local state in host hooks persists between calls, including after a caught panic.
  Use registers for request data. A host that needs fresh thread-local state on every call
  should use the default path.

## Extension points

A host supplies the five traits below and is handed `Context` (above) and `TagParser`. Change a
signature when a spec forces it, and update this section in the same commit.

```rust
/// Host data, resolved one step at a time. Liquid's "drop". `Any` lets a host filter downcast.
pub trait Object: Any + Send + Sync + fmt::Debug {
    /// A property or index. `None` means there is no such key. `size`, `first` and `last` come
    /// here too when a lookup names them.
    fn get(&self, key: &Value, cx: &mut Context) -> Result<Option<Value>, Error>;
    /// Ruby's `size`, `first` or `last` method, which the filter of that name calls: `name` is
    /// one of the three. `None`: the object has no such method, and the filter gives 0 or nil.
    /// The default asks `get`. An object whose `get` answers keys that are not its methods, as
    /// a drop with its own `[]` does, says here what the methods give.
    fn method(&self, name: &str, cx: &mut Context) -> Result<Option<Value>, Error> {
        self.get(&Value::str(name), cx)
    }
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
    /// `for` and `tablerow` pass their window, and a filter asks for everything, once.
    fn slice(&self, from: usize, to: Option<usize>, cx: &mut Context)
        -> Result<Option<Vec<Value>>, Error> { Ok(None) }
    /// Ruby's `include?`, which `contains` asks. `None`: a collection is searched through
    /// `slice`, item by item with `==`, and anything else contains nothing.
    fn contains(&self, item: &Value, cx: &mut Context) -> Result<Option<bool>, Error> { Ok(None) }
    /// Ruby's `empty?`, which `== empty` and the `default` filter ask. `None`: not empty.
    fn is_empty(&self, cx: &mut Context) -> Result<Option<bool>, Error> { Ok(None) }
    /// Ruby's `blank?`, which `== blank` asks. `None`: blank when `is_empty` says empty.
    fn is_blank(&self, cx: &mut Context) -> Result<Option<bool>, Error> { Ok(None) }
}

pub trait Filter: Send + Sync {
    /// How many arguments follow the input: `Arity::exactly(n)`, `between(min, max)` or
    /// `at_least(min)`. The engine checks before `call` and counts the input in the error, as
    /// in `wrong number of arguments (given 2, expected 1)`.
    fn arity(&self) -> Arity;
    /// `args` holds the evaluated positional arguments in order, then one hash of the keyword
    /// arguments if any were written, wherever they stood. That hash counts as one argument.
    fn call(&self, input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error>;
}

/// A filter that needs no state is a plain function, registered with `filter_fn`.
pub type FilterFn = fn(Value, &[Value], &mut Context) -> Result<Value, Error>;

/// A function `Fn(&mut TagParser) -> Result<Box<dyn Node>, Error>` is a tag.
pub trait Tag: Send + Sync {
    /// Reads the tag's markup and any bodies it owns.
    fn parse(&self, parser: &mut TagParser) -> Result<Box<dyn Node>, Error>;
}

/// Immutable once parsed: what a tag remembers during a render lives in `cx.state::<T>()`.
pub trait Node: Send + Sync + fmt::Debug {
    /// An error is caught by the `Body` the node stands in. An `Err` that came out of a child
    /// `Body::render` must be handed on untouched.
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error>;
    /// True for a node a reader never sees, such as `assign`. A block is blank when its bodies are.
    fn blank(&self) -> bool { false }
}

/// Where `{% include %}` and `{% render %}` find their templates.
pub trait Partials: Send + Sync {
    /// The engine asks once per successfully loaded name in a render. `options` are those of the
    /// template being rendered with `name` set to the partial's name, and can key a host's
    /// cache of parsed templates. When there is no such partial, the error says so: Liquid has
    /// no wording of its own.
    fn load(&self, name: &str, options: &ParseOptions, cx: &Context) -> Result<Partial, Error>;
}

pub enum Partial {
    /// The source, which the engine parses with the options of the including template.
    /// `name` is what errors print, as in `Liquid error (snippets/card line 3)`.
    Source { name: String, source: String },
    /// A template the host parsed with `cx.environment()` and `options`, and may keep across
    /// renders. Errors print the name it was parsed under, the error of a failed parse too.
    Template(Template),
}
```

A `HashMap<String, String>` of sources by name is a `Partials`.

`TagParser` gives a tag the following, from the template and from a `liquid` tag's lines alike:

| Method | Gives |
|---|---|
| `name()`, `markup()`, `line()` | The tag's name as written, its markup untrimmed and its line when lines are tracked |
| `mode()`, `options()`, `grammar(construct)` | The parse mode, the template's `ParseOptions`, and which grammar family the mode uses for a `Construct` |
| `tokens(markup)` | The token parser (`Tokens`) over any markup string |
| `expr(text)`, `variable(markup)` | An `Expr` from an expression's text, and a `Variable`: an expression with its filter chain, as `{{ }}` has |
| `syntax::legacy::*` | The legacy scanners, plain functions over the markup |
| `syntax::keyword_pairs(pairs)` | `key: value` pairs as Ruby's hash keeps them when a key is written twice: the first one's place, the last one's value |
| `body()` | A `Body` and what ended it: `Ended::Tag { name, markup }` for a name that is no registered tag, or `Ended::EndOfInput` |
| `block()` | The body of a tag with one body, up to `end` + its name. Any other ending is the standard error |
| `end_name()`, `unexpected(&ended)`, `never_closed()` | The end tag's name and the standard errors for an unexpected name and a tag never closed |
| `markup_error(error)`, `markup_error_in(markup, error)` | A markup error stamped with the tag's line and `in "markup"` |
| `next_token()`, `trim_next_text(bool)`, `in_liquid_tag()`, `check_depth()` | The next unparsed token and the trim-next-text flag, for `raw`, `comment`, `doc` or a `schema`, and the `Nesting too deep` of `body()` for one of them that counts as a block, as `comment` does. `syntax::{tag_token, closing_tag, liquid_line, trims_after}` read such a token |
| `id()` | A number unique to this tag instance and stable for a cached partial, so `cycle` can key state by it |
| `slot::<T>()` | A typed slot for what the host should get back with `template.slot::<T>()`, such as a schema's JSON |

A host builds an environment once and renders many times:

```rust
let env = Environment::builder()          // starts with Liquid's standard tags and filters
    .filter("money", Money)               // a type that implements Filter
    .filter_fn("handle", Arity::exactly(0), handle)
    .tag("section", Section)              // a type that implements Tag, or a function
    .partials(ThemeFiles::new(dir))       // the default, which a render may replace
    .build();
let template = env.parse(source, &ParseOptions::default())?;
let rendered = template.render(&globals, RenderOptions { registers, ..Default::default() })?;
```

`EnvironmentBuilder::empty()` starts with nothing registered. A later registration under a name
replaces the earlier one, the standard ones included, and `without_tag(name)` and
`without_filter(name)` take one out. `env.tag_names()` and `env.filter_names()` list what an
environment holds, and `env.to_builder()` starts a new one from it. What `env.filter(name)`
hands out is a `Filter` and registers as one, and what `env.tag(name)` hands out registers
through a function that calls it. The parser keeps one name
for itself, as Ruby Liquid's does: a tag registered as `liquid` is never called. `ParseOptions` is the mode (`strict2` by
default), `max_source_bytes`, `line_numbers` and the template's `name`, which errors print: the errors of its
render, and the error `parse` returns. It is `Eq` and `Hash`, so a host can key a cache of
templates by it. The optional `validate_filters` flag in `ParseOptions` participates in
equality and hashing, keeping validated templates separate from permissively parsed ones.

`rendered.output` is bytes, `rendered.encoding` their encoding, and `rendered.errors` every error
the render recorded. In raise mode the first error is the `Err` of `render` instead. `globals` is
a hash or an `Object` that resolves names on demand. For an immutable input, a host can use
`Value::lazy_globals(names, resolve)` to convert only the top-level fields that templates read.
Each declared name has its own `OnceLock` shared by clones and partials. Build a new set for
each input. Dynamic or fallible lookups use the ordinary `Object` hooks on every call.
`RenderOptions` carries `mode` (raise or inline, inline by default), `strict_variables`,
`strict_filters`, `strict_filters_in_isolated_frames`, `limits`, `registers`, `partials`, `now`,
the zone as `utc_offset` in seconds,
UTC by default, or as `zone`, the rules of one whose offset changes with the date, which
replace it, Ruby Liquid's two hooks, both absent by default: `global_filter`, a function
`Fn(Value, &mut Context) -> Result<Value, Error>`, and `exception_renderer`, a function
`Fn(&Error) -> String`. Two more options are off by default: `output_filter`
([Rendering](#rendering)) and `active_support`, which turns on what ActiveSupport changes
in Ruby and which `cx.active_support()` reads.
