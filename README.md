# limpid

A Liquid template engine in Rust, built to render the same bytes as Shopify's Ruby Liquid.

Correctness is judged by [liquid-spec](https://github.com/Shopify/liquid-spec), Shopify's acceptance suite.

## Hosting untrusted templates

Set `ParseOptions::max_source_bytes` for each source and `RenderOptions::limits` for each render.
Bound the total input, the partial cache, execution time and memory in the host. Run untrusted
templates in a separate process without credentials or network access, with a deadline the host can enforce.

For HTML, choose an escaping policy in `RenderOptions::output_filter`. It is off by default.
Handle literal markup, error text and the output of custom tags separately. See
[parsing](docs/ARCHITECTURE.md#parsing) and [rendering](docs/ARCHITECTURE.md#rendering).

## Rendering many templates

Wrap a synchronous worker loop in [`limpid::with_render_stack`](crates/limpid/src/stack.rs)
to start one thread for the loop. Each call to `Template::render` still gets a fresh context.
Hooks share the worker's thread-local state, so keep request data in registers. Without this
opt-in, each root parse and render starts and joins its own thread.

## Run the specs

```sh
scripts/replay    # the score
scripts/gate      # what a change must pass
```

Both need cargo and nothing else: they replay, from `spec/recorded/`, what liquid-spec's runner
sends and what Ruby answered when `scripts/record` last asked it.

Asking Ruby itself needs Ruby 3 or later and the gems:

```sh
(cd spec && bundle config set --local path vendor/bundle && bundle install)
scripts/versus "{{ 'a' | upcase }}"    # where Ruby Liquid and limpid differ on a template
scripts/spec                           # the suite, run by liquid-spec itself
scripts/record                         # writes spec/recorded/ anew
```

[AGENTS.md](AGENTS.md) describes how work is done here, and
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) the design.

## Layout

- `crates/limpid`: the engine. It knows nothing about shops.
- `crates/spec-server`: a JSON-RPC bridge that lets liquid-spec drive the engine.

## Licence

limpid is available under the [MIT licence](LICENSE). Keep the following notices with the
corresponding material when redistributing it.

- [Ruby date and time](notices/ruby-date-and-time.txt). The time parser follows
  [Tadayoshi Funaba's date parser](https://github.com/ruby/date/blob/v3.5.1/ext/date/date_parse.c)
  and [Ruby's time library](https://github.com/ruby/time/blob/v0.4.2/lib/time.rb).
- [Liquid](notices/liquid.txt) and [Active Support](notices/active-support.txt). The engine uses
  Liquid's diagnostic messages. The test corpus includes recorded answers from these libraries.
- [liquid-spec](spec/recorded/liquid-spec/LICENSE.txt). Its notice covers the recorded suite
  and the [verdict logic](crates/spec-server/src/judge.rs) ported from the Ruby runner.
