# limpid

A Liquid template engine in Rust, built to render the same bytes as Shopify's Ruby Liquid.

Correctness is judged by [liquid-spec](https://github.com/Shopify/liquid-spec), Shopify's acceptance suite.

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
