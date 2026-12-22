# limpid

A Liquid template engine in Rust, built to render the same bytes as Shopify's Ruby Liquid.

Correctness is judged by [liquid-spec](https://github.com/Shopify/liquid-spec), Shopify's acceptance suite.

## Run the specs

```sh
(cd spec && bundle config set --local path vendor/bundle && bundle install)
scripts/known-failures    # the score
scripts/gate              # what a change must pass
```

Needs Ruby 3 or later. [AGENTS.md](AGENTS.md) describes how work is done here, and
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) the design.

## Layout

- `crates/limpid`: the engine. It knows nothing about shops.
- `crates/spec-server`: a JSON-RPC bridge that lets liquid-spec drive the engine.
