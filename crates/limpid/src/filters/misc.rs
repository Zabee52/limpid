//! Filters that belong to no other family: `default`. `json` is not standard Liquid and is
//! not here.

use crate::error::Error;
use crate::filters::{Arity, arg};
use crate::value::{self, Value};
use crate::{Context, EnvironmentBuilder};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("default", Arity::between(0, 2), default)
}

/// `{{ value | default: 'fallback', allow_false: true }}`: the fallback when the value is nil,
/// false or empty. With `allow_false`, false is kept. The options are the second argument, as
/// in the reference: keyword arguments written without a fallback become the fallback.
fn default(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let fallback = args.first().cloned().unwrap_or_else(|| Value::str(""));
    let allow_false = arg(args, 1)
        .as_hash()
        .and_then(|options| options.get_str("allow_false"))
        .is_some_and(value::truthy);
    let missing = if allow_false {
        input.is_nil()
    } else {
        !value::truthy(&value::to_liquid_value(input.clone(), cx)?)
    };
    Ok(if missing || value::is_empty(&input, cx)? { fallback } else { input })
}
