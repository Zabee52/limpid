//! Math filters: `plus`, `minus`, `times`, `divided_by`. The rest of the family (`modulo`,
//! `abs`, `round`, `ceil`, `floor`, `at_least`, `at_most`) is not written yet.
//!
//! All arithmetic is `value::Number`'s: integers stay integers of any size, and anything with
//! a float or a decimal string is computed exactly and becomes a float again.

use crate::error::Error;
use crate::filters::{Arity, arg};
use crate::value::{self, MathError, Number, Value};
use crate::{Context, EnvironmentBuilder};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("plus", Arity::exactly(1), |input, args, cx| binary(input, args, cx, Number::add))
        .filter_fn("minus", Arity::exactly(1), |input, args, cx| {
            binary(input, args, cx, Number::sub)
        })
        .filter_fn("times", Arity::exactly(1), |input, args, cx| {
            binary(input, args, cx, Number::mul)
        })
        .filter_fn("divided_by", Arity::exactly(1), |input, args, cx| {
            binary(input, args, cx, Number::div)
        })
}

/// A filter of two numbers. A `MathError` becomes Liquid's error through `Error::from`, which
/// is where `divided by 0` gets its wording.
fn binary(
    input: Value,
    args: &[Value],
    cx: &mut Context,
    operation: fn(&Number, &Number) -> Result<Number, MathError>,
) -> Result<Value, Error> {
    let left = value::to_number(&input, cx)?;
    let right = value::to_number(arg(args, 0), cx)?;
    Ok(Value::from(operation(&left, &right)?))
}
