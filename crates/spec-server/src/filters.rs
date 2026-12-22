//! liquid-spec's test filters, registered as a host registers its own.
//!
//! They are the methods of `FakeFilters` and `JsonFilter` in liquid-spec's
//! `lib/liquid/spec/test_filters.rb`. To support one, write its function here and add its line
//! to [`register`]. A filter that is not listed is unknown to the engine, so only the specs
//! that use it fail.

use limpid::filters::arg;
use limpid::value::{to_s, truthy};
use limpid::{Arity, Context, EnvironmentBuilder, Error, Value};

/// Adds the test filters to an environment.
pub fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("ruby_default", Arity::exactly(1), ruby_default)
        .filter_fn("fakey", Arity::between(0, 1), fakey)
        .filter_fn("raisy", Arity::exactly(0), raisy)
        .filter_fn("fake_ruby_error_filter", Arity::exactly(0), fake_ruby_error_filter)
        .filter_fn("asset_url", Arity::exactly(0), asset_url)
}

/// `text || default`
fn ruby_default(input: Value, args: &[Value], _cx: &mut Context) -> Result<Value, Error> {
    Ok(if truthy(&input) { input } else { arg(args, 0).clone() })
}

fn fakey(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = to_s(&input, cx)?;
    Ok(Value::str(format!("{} (fake)", text.to_string_lossy())))
}

/// `raise "Error"`: not a Liquid error, so it prints as `internal`.
fn raisy(_input: Value, _args: &[Value], _cx: &mut Context) -> Result<Value, Error> {
    Err(Error::internal_with_class("RuntimeError", "Error"))
}

fn fake_ruby_error_filter(
    _input: Value,
    _args: &[Value],
    _cx: &mut Context,
) -> Result<Value, Error> {
    Err(Error::internal_with_class("StandardError", "fake ruby error"))
}

fn asset_url(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let name = to_s(&input, cx)?;
    Ok(Value::str(format!("ruby asset_url for {}", name.to_string_lossy())))
}
