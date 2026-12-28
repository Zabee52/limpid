# Working on limpid

limpid is a Liquid template engine in Rust. It must render the same bytes as Shopify's Ruby Liquid.

"Correct" is decided by [liquid-spec](https://github.com/Shopify/liquid-spec), run with the settings
its own adapter for Ruby Liquid uses. The design is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

The engine's default is the plain `liquid` gem: what Ruby Liquid renders in a Ruby that has
loaded nothing else. ActiveSupport, the library Rails is built on, redefines methods of Ruby's
own classes, and four of them change what a template renders. `RenderOptions::active_support`
turns the four on together, for a host that wants the answers of a Ruby process that has loaded
ActiveSupport. That is how Shopify runs Liquid and how liquid-spec's adapter
(`examples/liquid_ruby.rb` in the gem) does, but no spec depends on the four: the suite passes
in full with the option off and with it on, and `scripts/gate` runs it both ways. The gate
needs no Ruby: it replays the requests and the answers that `scripts/record` wrote under
`spec/recorded/` when it last asked Ruby. `scripts/versus` asks a live Ruby, outside the gate:
plain Ruby Liquid, and with `--active-support` the other.

This table lists the four, and so does the documentation of `RenderOptions::active_support`,
which is what a host reads. Each is held by cases in `spec/cases/` that are asked of both
references. A rule of this kind that is found later goes behind the same option, with a row
here and a line there.

| What ActiveSupport changes | Plain Ruby Liquid, the default | With `active_support` | Where the rule is | Cases |
|---|---|---|---|---|
| `String#blank?` | a string `== blank` when it is empty or ASCII white space | also when it is Unicode white space, in UTF-8 | `value::is_blank` | `condition.rb` |
| `Range#include?` of a range | a range never contains a range | Ruby's `cover?`: it contains a range that lies within it | `value::contains` | `condition.rb` |
| `Time#<=>` and `Date#<=>` | a Time has no order with a Date or a number: `<` and `sort` raise, and `==` is false | a Time has an order with a Date, as the midnight UTC it starts at, and with a number, as a Julian day, and its `==` is that order | `value/time.rs` | `condition.rb`, `array.rb`, `filter.rb` |
| `Date#inspect` | `#<Date: 2024-01-01 ((2460311j,0s,0n),+0s,2299161j)>` | `Mon, 01 Jan 2024` | `value/time.rs` | `inspect.rb` |

Not behind the option:
- A string marked `html_safe` (a `SafeBuffer`) escapes what is joined to it, and a piece of it
  stays marked, whatever the option: the mark is in the data a host passes (`value/str.rs`).
  Only a Ruby with ActiveSupport can build one, so its cases are in
  `spec/cases/active_support_only/string.rb`.
- `.first` and `.last` on a string: Liquid's own lookup answers them (`variable_lookup.rb`),
  with the same characters where ActiveSupport is not loaded.
- A Time against a string, which is not followed with the option on either, and a probe with
  `--active-support` will show it. ActiveSupport parses the string as a `DateTime`, so
  `{% if time > '2024-01-01' %}` answers where the engine raises
  `comparison of Time with String failed`, as plain Ruby does. A string `DateTime.parse`
  refuses raises on both sides.
- A Time against an object that has an order of its own, which is not followed with the
  option off, and a probe without the flag will show it. Plain Ruby's `Time#<=>` hands a
  value that is no Time to that value's `<=>`, so `sort` orders a Time and such an object and
  `where` finds a Time the object is level with. ActiveSupport's does not: the sort raises
  `cannot sort values of incompatible types` and nothing is found, which is what the engine
  answers under both settings. With the object on the left the references and the engine
  agree.

The spec server's own Ruby follows the same option. Where a test filter's source calls a method
ActiveSupport replaces (`to_json`, `BigDecimal#to_s`, `html_safe?`), the server answers as plain
Ruby does, and as ActiveSupport has it when the render's `active_support` is on
(`crates/spec-server`, cases in `drop.rb`).

## The loop

1. `scripts/replay` prints the score, with the option off and with it on. It needs no Ruby.
   `spec/known_failures.txt` is the queue of work.
2. Take failing specs in your area, lowest complexity first. `scripts/queue`, which needs Ruby,
   lists them in that order with their file and template: `scripts/queue --filter truncate`,
   `--tag tablerow`, `--match REGEX`, and `--summary` for the counts by file, tag and filter.
   Run one without Ruby with `scripts/replay -n some_spec_name`: it replays every spec whose
   name holds that text, under both settings, and prints a failure with its template, what
   was expected and what limpid answered. `scripts/spec -n some_spec_name` or
   `scripts/spec -n /regex/` runs liquid-spec itself and needs Ruby.
3. Read the failing spec whole, starting with its `hint:`. A failure the replay prints ends in
   the address of the spec's file in liquid-spec, at the revision that was recorded. Then read
   the guide the hint points to: `scripts/liquid-spec docs` lists them,
   `scripts/liquid-spec docs filters` prints one.
4. When the behaviour is unclear, ask the reference instead of guessing. This needs Ruby:
   ```sh
   scripts/versus "{{ '0.2' | plus: '0.1' }}" "{% if %}"
   scripts/versus --active-support "{% if (1..5) contains (2..3) %}y{% endif %}"
   ```
   It renders each template with Ruby Liquid and with limpid, in both parse modes and both
   render modes, with liquid-spec's test drops and filters loaded, and prints where the
   output, the error class or the message differ. Without a flag the reference is plain Ruby
   Liquid and limpid renders with its defaults. With `--active-support` the reference has
   loaded ActiveSupport and limpid renders with `active_support` on. The last line names the
   reference that answered. `-v` prints the reference's answer when they agree too. A Ruby file
   of cases gives a template its data, partials and limits: `spec/versus.rb` shows the format.
   `scripts/liquid-spec tools eval spec/adapter.rb --compare` is not a substitute: it runs the
   reference in `lax` mode, which no spec here uses, and reports every error class as
   `StandardError`.
   The reference's Ruby source is in `spec/vendor/bundle/ruby/*/bundler/gems/liquid-*/lib/liquid`
   of the main checkout.
5. Implement the general rule the spec is an instance of.
6. Run `scripts/gate`. It must pass before you commit.

## The corpus of differences

liquid-spec samples the reference, and probing with `scripts/versus` finds behaviour it does not
sample. `spec/cases/*.rb` keeps that behaviour: one file of `scripts/versus` cases per filter
family, tag or construct, each case the smallest template that showed a difference from Ruby
Liquid, under a comment that states the rule. `scripts/gate` renders every case of
`spec/cases/*.rb` twice and fails when an answer is not the recorded one: with the engine's
defaults against what plain Ruby Liquid answered, and with `active_support` on against what
Ruby Liquid with ActiveSupport answered. So a case there agrees with both, and a case of one
of the four rules holds both answers: its comment states the two.
`spec/cases/active_support_only/` holds cases whose data only a Ruby with ActiveSupport can
build, a `SafeBuffer` so far, and they are held to that reference alone. A difference found
by probing is added there in the commit that fixes it. A case that still differs does not go
in: name it in your report instead.

The gate asks no Ruby. `spec/recorded/` holds what Ruby answered when `scripts/record` last
asked it: under `cases/`, each reference's answers to every case, and under `liquid-spec/`,
what liquid-spec's runner sends for every spec and what it compares the answer with. So a
new or changed case needs Ruby once, to record it:

1. Write the case in its file of `spec/cases/`, under its comment.
2. `TZ=UTC scripts/versus spec/cases/<file>.rb`, and the same with `--active-support`, ask
   both references live. Fix the engine until neither prints a difference.
3. `scripts/record` writes `spec/recorded/` anew.
4. Run `scripts/gate`, and commit the case file together with `spec/recorded/`.

The records are generated: never edit one by hand. They are stale once a case file,
`spec/adapter.rb`, `spec/versus.rb`, `spec/record.rb`, `spec/recording.rb` or
`spec/Gemfile.lock` has changed since the recording, even by a comment. The replay then
stops with one line that names the file and ends in `run scripts/record (it needs Ruby)`:

```
replay: spec/cases/date.rb changed after its answers were recorded: run scripts/record (it needs Ruby)
```

`scripts/replay` prints that line alone. `scripts/gate` stops earlier, in `cargo test`, where
the tests that replay the tree fail with the same sentence in their message. What the gate
checks of the records are counts and checksums, which catch a stale record and an accident. A
record edited together with its checksums passes it. `scripts/record --check` records again
and compares, and it is the only complete check of the records.

## Rules

- **Never special-case a spec.** No matching on spec names, template text or expected output.
- **The reference is right.** An expectation that looks wrong is a recorded quirk. Conform to it.
  `QUIRKS.md` in the liquid-spec gem explains many of them.
- **Never edit, skip or delete a spec.** `missing_features` in `spec/adapter.rb` stays equal to the
  list in liquid-spec's `examples/liquid_ruby.rb`.
- **`spec/known_failures.txt` only shrinks.** Remove a name in the commit that makes its spec pass
  (`scripts/known-failures --prune`). A spec that starts failing is a regression: fix it.
  The replay matches the list by name, as liquid-spec does, and a few names belong to two specs
  (`slice_negative_index` and `slice_out_of_bounds` are such names). While one of such a
  pair passes and the other fails, the gate fails either way, so make both pass in one change.
- **One rule, one place.** How a value prints, compares, converts and iterates is decided in
  `value/`. What kind an error has, how it prints and what becomes of it is decided in
  `error.rs`. A tag or filter that re-implements either is wrong even when its specs pass.
  A message's wording has one home as well. Wording that a single file raises is written in
  that file, as `tags/case.rs` writes `Syntax Error in 'case' - Valid syntax: case [condition]`.
  Wording that two files raise, or that `value/`, `syntax/` or `render/` raises on behalf of
  many callers, is a function of `error.rs`: `error::invalid_integer()`,
  `error::cannot_select_property(..)`. Move a message there when a second file needs it, and
  never write the same text twice.
- **Never panic.** No `unwrap`, indexing or unchecked arithmetic on anything that came from a
  template or from data. No unbounded recursion. No `unsafe`. Clippy denies these outside tests
  (`[workspace.lints]` in `Cargo.toml`), so use `get`, `first`, `split_at_checked`,
  `saturating_add` and `checked_*`, and do not answer a lint with `#[allow]`. The tree has
  one `#[allow(clippy::arithmetic_side_effects)]`, on arithmetic whose bounds its comment
  proves: the limbs of `value/num.rs`. It is the whole list, not a precedent.
- **Never hang.** Anything that reads a template reads it once. A scanner that fails at one
  place and starts again one byte later, scanning the same run each time, takes time that
  grows with the square of the template's length. Resume after the run you just scanned
  (`syntax/legacy.rs` says how at its top), and remember that a search found nothing instead
  of repeating it.
  `tests/never_panics.rs` parses 200 KB of each repeated shape within a time limit: add the
  shape that is worst for a scanner you write to `long_templates` there. The same holds for
  what a filter reads: a filter that searches or rewrites text goes into
  `the_string_filters_read_long_text_once`, a search for a substring into
  `a_search_reads_megabytes_once`, whose size is what a search that starts again at every byte
  cannot finish in time, and every filter into `FILTER_NAMES`, which the generated templates
  call with arguments it was not written for.
- **Plain Ruby Liquid's output is the default.** What ActiveSupport changes is behind
  `RenderOptions::active_support`, read with `cx.active_support()` at the rule's one home and
  never at a call site. Behaviour Ruby Liquid does not have is opt-in the same way, through a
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
  integer`), `items` for what a filter iterates, `size`, `first` and `last`, `truthy`,
  `loose_eq` (`==`), `compare` (`<=>`), `contains`, `key_eq` and `key_hash` (`uniq`),
  `is_empty(value, cx)`, `is_blank(value, cx)`, and `to_liquid_value` where the reference
  calls it.
- **A property of an item is `value::property(item, key, cx)`,** Ruby's `item[property]`, for
  `map`, `where`, `sort`, `uniq`, `compact`, `sum` and their relatives. It is not
  `value::lookup`, which is a variable's lookup step and answers nil where Ruby's `[]` answers
  with a character of a string or a bit of an integer, or raises. A key the item's `[]` refuses
  is already the error `cannot select the property 'key'`. `Ok(None)` is an item with no `[]`
  at all (nil, a boolean, a float, a range, a time, a date), and the reference's filters each
  treat it their own way: `map` gives nil for that item, `sum` counts it as 0, and `where`,
  `sort`, `uniq` and `compact` return nil for the whole filter. Read the filter in
  `standardfilters.rb` for `respond_to?(:[])` before choosing. `map` in `array.rs` shows the use.
- **Strings are bytes with an encoding.** `text.as_str()` is `Some` only for valid UTF-8 text.
  What Ruby does with a string that is not valid text differs from one method to the next:
  `upcase` raises `input string invalid` on broken UTF-8 and maps only ASCII letters in a
  binary string, `rstrip` raises `Encoding::CompatibilityError`, `lstrip` raises an
  `ArgumentError` only when it meets the broken byte, and `size` just counts. So never assume,
  and never pass the input through unchanged because it is broken: run every filter you write
  through `scripts/versus` with these three in a case file's `env` (`spec/versus.rb` has the
  format), and with a break at the start, in the middle and at the end:
  ```ruby
  { "bad" => "a\xffb", "bin" => "a\xffb".b, "ascii" => "a\xffb".dup.force_encoding("US-ASCII") }
  ```
  Build a result with `text.derive(bytes)`, which keeps the encoding, with
  `value::concat` for two strings, or with an `Output` for many (`join` does), never with
  `format!` on a lossy copy. `value::strip`, `lstrip` and `rstrip` know Ruby's whitespace.
- **Errors.** `Error::argument("...")` is Liquid's `ArgumentError`, and it prints as `Liquid error
  (line N): ...`. The line is added by the engine. Wording only your file raises is written
  there. Look in `error.rs` first: when the wording exists, call its function, and when another
  file raises the same text, move it there (the rule is under "One rule, one place"). An error
  Ruby raises that is not a Liquid error, such as `Encoding::CompatibilityError`, is
  `Error::internal_with_class(class, message)`. Ruby's own `ArgumentError` is the exception:
  the reference rescues it around every filter and makes it Liquid's, so `cx.invoke` turns an
  internal error of that class into Liquid's `ArgumentError` with the same message, whatever
  raised it while the filter ran.
- **The context.** `cx.now()`, `cx.utc_offset()` and `cx.zone_at(seconds)` are the clock and
  the zone, `cx.active_support()` whether the render follows a Ruby that has loaded
  ActiveSupport, `cx.register::<T>()` a host value, and `cx.invoke(name, input, args)` another
  filter.
- If `value/` lacks what you need, add it there, small and additive, and say so in your report.
  Everything `pub` in a file of `value/` is exported to hosts as well, so `value/mod.rs` does
  not change, and `pub` there is a promise: make a helper `pub` when it is a rule of the value
  model that a host filter needs too, and `pub(crate)` when only the standard filters do. A
  helper only your family uses stays in your file.

Run the family's specs with `scripts/spec -n /append/`, ask the reference with `scripts/versus`,
and finish with `scripts/gate`.

## Adding a tag

A tag lives in its own file, `crates/limpid/src/tags/<name>.rs`, which exists for every standard
tag. Write a parse function and a `Node`, and register the function in that file. No other file
changes. A tag takes one of three shapes:

| Shape | Read | Shows |
|---|---|---|
| No body | `assign.rs`, `increment.rs`, `break_.rs`, `cycle.rs` | markup parsing in both grammars, `cx.set`, `cx.counter`, `cx.push_interrupt`, `cx.state` keyed by a value or by `parser.id()` |
| Bodies | `capture.rs`, `if_.rs`, `case.rs`, `for_.rs`, `ifchanged.rs` | `parser.block()`, `parser.body()` with `else` and `when`, `cx.scoped`, `cx.set_local`, `ForLoop`, interrupts, a body rendered aside |
| Unparsed body | `raw.rs`, `comment.rs`, `doc.rs` | `parser.next_token()`, `closing_tag`, `trims_after`, `parser.trim_next_text` |

`include.rs` and `render.rs` show partials, and `crates/limpid/tests/extension.rs` shows each
shape from a host's side: branches, a condition, a filtered expression, state per frame, a slot,
an interrupt and a partial rendered in a frame of its own.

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
  `expr`, `finish`), whose token kinds are `crate::syntax::TokenKind`, and `syntax::legacy`
  holds the pattern scanners of the legacy grammar (add yours there, and see "Never hang").
  `parser.expr(text)` is an `Expr` and `parser.variable(markup)` an expression with its filter
  chain. `key: value` attributes written twice keep the first one's place and the last one's
  value in Ruby: collect them in order and pass them through `syntax::keyword_pairs`, as
  `include.rs` does. Wrap a markup error in `parser.markup_error(..)`, which adds the line and
  `in "markup"`.
- **Bodies.** `parser.block()` reads one body up to the end tag. `parser.body()` reads up to any
  name that is not a registered tag and returns it as `Ended::Tag { name, markup }`, which is how
  `else` arrives. Answer a name you do not expect with `parser.unexpected(&ended)` and a missing
  end with `parser.never_closed()`.
- **Rendering.** `Body::render` is the only way to render child nodes, and an `Err` from it goes
  up untouched. `cx.evaluate(&expr)` evaluates. Truth, printing and iteration come from `value/`
  (`truthy`, `to_s`, `write`, `for_items`), as for a filter.
- **A node is immutable.** What a tag remembers during a render is `cx.state::<T>()`, a type of
  your own, per frame: empty inside `render`, shared with `include`. `parser.id()` tells two
  instances of a tag apart. `cycle.rs` uses both, and `ifchanged.rs` the first.
- **Blank.** `blank()` is true for a tag a reader never sees. A block is blank when all its
  bodies are (`body.blank()`), and only then drops their whitespace text with
  `body.remove_blank_text()`: a blank branch beside one that prints keeps its text.
- **Errors.** As for a filter: a tag's own `Syntax Error in 'cycle' - ...` is written in its
  file, and wording another file raises too is a function of `error.rs`. A tag that `render`
  disables checks `cx.tag_disabled(name)`.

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

A drop is written as data, not as an `Object` of its own: a `Class` in `drops.rs` lists the
methods the Ruby source defines, each reading the instance variables the Ruby constructor set,
and `crates/spec-server/src/ruby.rs` gives every such class the behaviour Ruby Liquid gives a
drop. So a rule of `Liquid::Drop` is written once, in `ruby.rs`, and a class says only what its
source says. A test filter is written the way its Ruby source reads, with Ruby's own `to_s` and
`inspect` from `ruby.rs` where the source interpolates. A test filter whose Ruby calls a method
ActiveSupport replaces reads `cx.active_support()` and answers as the render's Ruby does. Ask
the reference what a drop or a filter does with inputs no spec has, as for any other rule.

`crates/spec-server` and `spec/adapter.rb` belong to one task at a time, the spec server's. A
filter or tag task does not add a drop, a test filter or a wire marker, even when its own specs
need one: a spec that still fails with `the spec server cannot rebuild a CLASS`, or that uses a
test filter such as `json`, is not yours to clear, and your report names it instead. Such a
spec passes once both sides have landed, and the merger's prune takes it off the list.

## Issues and pull requests

Every change starts as an issue and lands through a pull request that names it, so that what was
done and why each judgment was made can be followed later. The order is fixed: issue, pushed
branch, pull request, review, report. A step waits for the one before it.

1. **Issue.** Before a change there is an issue that says what is wrong or missing, the
   smallest case that shows it (Ruby's answer and limpid's when it is a difference), and what
   would close it. Search before filing: `gh issue list --state all --search "words"`.
2. **Branch, pushed.** One branch per issue, named `<issue number>-<a-few-words>` and cut from
   `origin/dev`. It is pushed when `scripts/gate` passes on its tip.
3. **Pull request.** Its body begins with `Closes #N` and follows
   `.github/pull_request_template.md`: the rules that changed, then the five last lines of
   `scripts/gate` as run on the branch's tip.
4. **Review.** A reader who did not write the change reads the whole diff of the open pull
   request: what is wrong, and what could be simpler. Each finding is then checked against the
   code (true, partly true or false) and weighed (fix now, file for later, or not worth it and
   why). Reading the branch before its pull request is open does not replace the review.
5. **Report.** The result goes to the maintainer as one report: the gate's five last lines, and
   every finding with its check and what is proposed for it. Nothing is fixed, merged or closed
   between the review and the report.

**Squash and merge** once the gate passes on the tip and every finding of the review is fixed,
filed as an issue, or declined with its reason in the pull request. `dev` gets one commit per
pull request: its subject is the pull request's title, so the title says what changed, and its
body lists the branch's commits, which stay readable on the pull request. Refer to a change by
its issue or pull request number. A branch commit's SHA is not in `dev`'s history. Nothing is
pushed to `dev` directly.

**Judgment goes on the record.** What was chosen over what and why, what was left out and what
was not verified are written in the issue or the pull request, not only in a commit message. A
finding that will not be fixed keeps its reason: in the pull request when its review raised the
finding, otherwise as an issue closed as not planned. Something found on the way that the pull
request does not fix is a new issue, linked from it.

Labels say what kind of work an issue is: `conformance` (makes specs pass), `difference`
(differs from Ruby where no spec looks), `robustness` (panics, hangs, limits, speed),
`host-api` (the API a host builds on), `spec-bridge`, `tooling` (gate, scripts, documents,
process), `review-finding` (found by a reviewer rather than by a spec) and `decision` (records a
judgment not to do something).

## Working in parallel

Each issue is worked in its own git worktree on its own branch, named as above and cut from
`origin/dev`. Pull requests merge on GitHub, so a local `dev` is behind until someone moves it:

```sh
git fetch origin
git worktree add ../limpid-wt/<branch> -b <branch> --no-track origin/dev
```

The worktree builds into its own `target/`, and `scripts/gate` needs nothing else there. The
scripts that ask Ruby borrow the installed gems from the main checkout, so `scripts/spec`,
`scripts/versus` and `scripts/record` work there unchanged.

Stay inside the files your task owns. A change to a shared file (`value/`, `error.rs`, `render/`,
`syntax/`) should be small and additive, and your report must list it, because it is where merges
conflict. `crates/spec-server` has one owner (above).

Do not edit `spec/known_failures.txt` by hand: `scripts/known-failures --prune` rewrites it.
Every branch only removes lines from it, so the merged list is the lines both sides kept. Git
works that out by itself when the removals are far apart and reports a conflict when they are
close. Resolve that conflict with the script and never by hand or by keeping one side:

```sh
scripts/known-failures --resolve   # writes the names both sides still list
git add spec/known_failures.txt
scripts/gate                       # a spec only one side fixed must pass in the merge
```

After a merge the merger runs `scripts/known-failures --prune` once more, because a spec that
needed two branches passes only now.

A conflict inside `spec/recorded/` is not resolved by hand either: once the files outside it
are merged, `scripts/record` writes the records of the merged tree.

Commit on your branch. Do not push, and do not merge into `dev` yourself: the coordinator files
the issue before your work starts, pushes your branch, opens its pull request, has it reviewed,
reports the result and merges it.
