# limpid

A Liquid template engine in Rust, built to render the same bytes as Shopify's Ruby Liquid.

## Getting started

Run `cargo add limpid` in your project. Build an environment once and reuse compiled templates
with fresh data for each render.

```rust
use limpid::{Environment, ParseOptions, RenderOptions, Value};

fn main() -> Result<(), limpid::Error> {
    let env = Environment::builder().build();
    let template = env.parse("Hello {{ name | upcase }}!", &ParseOptions::default())?;
    let globals = Value::hash([("name", Value::str("world"))]);
    let rendered = template.render(&globals, RenderOptions::default())?;
    assert_eq!(rendered.output, b"Hello WORLD!");
    Ok(())
}
```

HTML escaping is off by default. Set an output filter for HTML and isolate untrusted templates
in a separate process with time and memory limits, no credentials and no network access.
See the [hosting guide](https://github.com/Zabee52/limpid#hosting-untrusted-templates)
and [API documentation](https://docs.rs/limpid).

The package includes the MIT licence in `LICENSE` and third-party notices in `notices/`.
