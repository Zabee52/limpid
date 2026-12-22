# limpid

A Liquid template engine in Rust, built to render the same bytes as Shopify's Ruby Liquid.

Correctness is judged by [liquid-spec](https://github.com/Shopify/liquid-spec), Shopify's acceptance suite.

## Run the specs

```sh
cargo build --release -p limpid-spec-server
cd spec && bundle install && bundle exec liquid-spec run adapter.rb
```

Needs Ruby 3 or later. `spec/adapter.rb` lists the features the engine does not claim yet.

## Layout

- `crates/limpid`: the engine. It knows nothing about shops.
- `crates/spec-server`: a JSON-RPC bridge that lets liquid-spec drive the engine.
