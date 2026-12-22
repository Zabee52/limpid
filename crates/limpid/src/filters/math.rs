//! Math filters: `plus`, `minus`, `times`, `divided_by`, `modulo`, `abs`, `round`, `ceil`,
//! `floor`, `at_least`, `at_most`.
//!
//! Every number comes from `value::to_number` and every result from `value::Number`: integers
//! stay integers of any size, and anything with a float or a decimal string is computed as
//! Ruby's BigDecimal computes it and becomes a float again. Only an object that answers
//! `to_number` with a float computes as Ruby's Float. The filters only say which operation it
//! is and in what order the reference converts its operands.

use std::cmp::Ordering;

use crate::error::Error;
use crate::filters::{Arity, arg};
use crate::value::{self, Int, MathError, Number, Value};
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
        .filter_fn("modulo", Arity::exactly(1), |input, args, cx| {
            binary(input, args, cx, Number::modulo)
        })
        .filter_fn("abs", Arity::exactly(0), abs)
        .filter_fn("round", Arity::between(0, 1), round)
        .filter_fn("ceil", Arity::exactly(0), |input, _, cx| whole(input, cx, Number::ceil))
        .filter_fn("floor", Arity::exactly(0), |input, _, cx| whole(input, cx, Number::floor))
        .filter_fn("at_least", Arity::exactly(1), |input, args, cx| {
            bounded(input, args, cx, Ordering::Greater)
        })
        .filter_fn("at_most", Arity::exactly(1), |input, args, cx| {
            bounded(input, args, cx, Ordering::Less)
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

fn abs(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    Ok(Value::from(value::to_number(&input, cx)?.abs()))
}

/// `ceil` and `floor`: always an integer, which NaN and the infinities do not have.
fn whole(
    input: Value,
    cx: &mut Context,
    operation: fn(&Number) -> Result<Int, MathError>,
) -> Result<Value, Error> {
    Ok(Value::Int(operation(&value::to_number(&input, cx)?)?))
}

/// `{{ number | round: places }}`. The places are a number like any other, cut to its integer
/// part. With none, or with fewer than one for anything but an integer, the result is an
/// integer.
fn round(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let number = value::to_number(&input, cx)?;
    let places = match args.first() {
        Some(places) => c_int(&value::to_number(places, cx)?)?,
        None => 0,
    };
    Ok(Value::from(number.round(places)?))
}

/// Ruby's conversion of a number to a C `int`, which is what its `round` takes: the integer
/// part, when an `int` holds it. The failure is Ruby's `RangeError`, not a Liquid error. Only
/// a BigDecimal that is NaN or an infinity fails as those do everywhere else.
fn c_int(places: &Number) -> Result<i32, Error> {
    // A `long` holds every float from -2^63 up to, but not including, 2^63.
    const LONG_LIMIT: f64 = 9_223_372_036_854_775_808.0;
    let long = match places {
        // The machine cuts a Float, so one no `long` holds is refused as a float.
        Number::Float(f) if (-LONG_LIMIT..LONG_LIMIT).contains(f) => f.trunc() as i64,
        Number::Float(f) => {
            return Err(range_error(format!("float {} out of range of integer", general(*f))));
        }
        other => other
            .truncate()?
            .as_i64()
            .ok_or_else(|| range_error("bignum too big to convert into 'long'".to_string()))?,
    };
    i32::try_from(long).map_err(|_| {
        let side = if long < 0 { "small" } else { "big" };
        range_error(format!("integer {long} too {side} to convert to 'int'"))
    })
}

fn range_error(message: String) -> Error {
    Error::internal_with_class("RangeError", message)
}

/// C's `%.10g` as Ruby prints it, for a float no `long` holds. Such a float always takes the
/// exponent form: up to ten digits without the zeros at their end, a sign on the exponent
/// and two digits in it at least.
fn general(f: f64) -> String {
    if f.is_nan() {
        return "NaN".to_string();
    }
    if f.is_infinite() {
        return if f < 0.0 { "-Inf" } else { "Inf" }.to_string();
    }
    let scientific = format!("{f:.9e}");
    let (digits, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits = digits.trim_end_matches('0').trim_end_matches('.');
    let (sign, exponent) = match exponent.strip_prefix('-') {
        Some(exponent) => ('-', exponent),
        None => ('+', exponent),
    };
    format!("{digits}e{sign}{exponent:0>2}")
}

/// `at_least` and `at_most`: the argument when it lies on the `beyond` side of the input, and
/// the input otherwise. NaN lies on no side of anything. The reference reads the argument
/// first.
fn bounded(
    input: Value,
    args: &[Value],
    cx: &mut Context,
    beyond: Ordering,
) -> Result<Value, Error> {
    let bound = value::to_number(arg(args, 0), cx)?;
    let number = value::to_number(&input, cx)?;
    Ok(Value::from(if bound.compare(&number) == Some(beyond) { bound } else { number }))
}

#[cfg(test)]
mod tests {
    use crate::{Environment, ErrorKind, ParseOptions, RenderMode, RenderOptions, Value};

    fn globals() -> Value {
        Value::hash([
            ("inf", Value::from(f64::INFINITY)),
            ("nan", Value::from(f64::NAN)),
            ("nzero", Value::from(-0.0)),
            ("tiny", Value::from(1e-300)),
            ("nul", Value::str("1.5\0")),
        ])
    }

    fn render(source: &str) -> String {
        let env = Environment::builder().build();
        let template = env.parse(source, &ParseOptions::default()).unwrap();
        let rendered = template.render(&globals(), RenderOptions::default()).unwrap();
        String::from_utf8(rendered.output).unwrap()
    }

    /// What Ruby Liquid renders for each template, with the globals above.
    #[test]
    fn the_filters_answer_as_the_reference_does() {
        let cases = [
            ("{{ 10 | modulo: 3 }}", "1"),
            ("{{ -7 | modulo: 3 }}", "2"),
            ("{{ 7 | modulo: -3 }}", "-2"),
            ("{{ -7.5 | modulo: 2 }}", "0.5"),
            ("{{ -7.5 | modulo: 2.5 }}", "0.0"),
            ("{{ nzero | modulo: 3 }}", "-0.0"),
            ("{{ 1 | modulo: 0 }}", "Liquid error: divided by 0"),
            ("{{ 1.5 | modulo: 0.0 }}", "Liquid error: divided by 0"),
            ("{{ inf | modulo: 0 }}", "Liquid error: divided by 0"),
            ("{{ nan | modulo: 0 }}", "NaN"),
            ("{{ 5 | modulo: inf }}", "5.0"),
            ("{{ -5 | modulo: inf }}", "Infinity"),
            ("{{ 1 | divided_by: 0 }}", "Liquid error: divided by 0"),
            ("{{ 1.0 | divided_by: 0 }}", "Infinity"),
            ("{{ 0.0 | divided_by: 0 }}", "NaN"),
            ("{{ 1.5 | divided_by: nzero }}", "-Infinity"),
            ("{{ -1 | divided_by: inf }}", "-0.0"),
            ("{{ 0 | times: -2.5 }}", "-0.0"),
            ("{{ 0 | times: inf }}", "NaN"),
            ("{{ nzero | minus: 0 }}", "-0.0"),
            ("{{ nzero | plus: 0 }}", "0.0"),
            ("{{ inf | minus: inf }}", "NaN"),
            ("{{ -17.42 | abs }}", "17.42"),
            ("{{ '-17' | abs }}", "17"),
            ("{{ nzero | abs }}", "0.0"),
            ("{{ nan | abs }}", "NaN"),
            ("{{ 2.5 | round }}", "3"),
            ("{{ -2.5 | round }}", "-3"),
            ("{{ 2.675 | round: 2 }}", "2.68"),
            ("{{ 4.0 | round: 2 }}", "4.0"),
            ("{{ 1234.5678 | round: -1 }}", "1230"),
            ("{{ 1250 | round: -2 }}", "1300"),
            ("{{ 1234 | round: 2 }}", "1234"),
            ("{{ 1234.5678 | round: -0.9 }}", "1235"),
            ("{{ 1234.5678 | round: '1.9' }}", "1234.6"),
            ("{{ 1234.5678 | round: nil }}", "1235"),
            ("{{ 1234.5678 | round: 'abc' }}", "1235"),
            ("{{ -0.04 | round: 1 }}", "-0.0"),
            ("{{ -0.04 | round }}", "0"),
            ("{{ 1234.5678 | round: 2147483647 }}", "1234.5678"),
            ("{{ 1234.5678 | round: -2147483648 }}", "0"),
            ("{{ 1234 | round: -2147483648 }}", "0"),
            ("{{ inf | round: 2 }}", "Infinity"),
            ("{{ inf | round }}", "Liquid error: Computation results in 'Infinity'"),
            ("{{ 1 | round: nan }}", "Liquid error: Computation results in 'NaN' (Not a Number)"),
            ("{{ nan | ceil }}", "Liquid error: Computation results in 'NaN' (Not a Number)"),
            ("{{ inf | times: -1 | floor }}", "Liquid error: Computation results in '-Infinity'"),
            ("{{ -1.2 | ceil }}", "-1"),
            ("{{ -1.2 | floor }}", "-2"),
            ("{{ '4.3' | ceil }}", "5"),
            ("{{ tiny | ceil }}", "1"),
            ("{{ 'abc' | floor }}", "0"),
            ("{{ 4 | at_least: 5 }}", "5"),
            ("{{ 4.5 | at_least: 5 }}", "5"),
            ("{{ 5 | at_most: 4.0 }}", "4.0"),
            ("{{ 5 | at_most: 5.0 }}", "5"),
            ("{{ nan | at_least: 3 }}", "NaN"),
            ("{{ 3 | at_least: nan }}", "3"),
            ("{{ nzero | at_least: 0 }}", "-0.0"),
            ("{{ ' 1.5 ' | plus: 0 }}", "1.5"),
            ("{{ '1.5x' | plus: 0 }}", "1"),
            ("{{ '+3.5' | plus: 0 }}", "3"),
            ("{{ '-0.0' | times: 1 }}", "-0.0"),
            ("{{ '-0' | times: 1 }}", "0"),
            ("{{ nul | plus: 0 }}", "Liquid error: string contains null byte"),
        ];
        for (template, expected) in cases {
            assert_eq!(render(template), expected, "{template}");
        }
    }

    /// Ruby's `round` takes a C `int`, and what does not fit is Ruby's own `RangeError`.
    #[test]
    fn places_that_no_c_int_holds_are_a_range_error() {
        let failure = |source: &str| {
            let env = Environment::builder().build();
            let template = env.parse(source, &ParseOptions::default()).unwrap();
            let options = RenderOptions { mode: RenderMode::Raise, ..RenderOptions::default() };
            let error = template.render(&globals(), options).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Internal, "{source}");
            assert_eq!(error.cause_class(), Some("RangeError"), "{source}");
            error.cause().unwrap_or_default().to_string()
        };
        assert_eq!(
            failure("{{ 1.5 | round: 2147483648 }}"),
            "integer 2147483648 too big to convert to 'int'"
        );
        assert_eq!(
            failure("{{ 15 | round: -2147483649 }}"),
            "integer -2147483649 too small to convert to 'int'"
        );
        assert_eq!(
            failure("{{ 15 | round: 9223372036854775808 }}"),
            "bignum too big to convert into 'long'"
        );
        assert_eq!(
            failure("{{ 1.5 | round: '-1000000000000000000000000000000.5' }}"),
            "bignum too big to convert into 'long'"
        );
        assert_eq!(render("{{ 1.5 | round: 2147483648 }}"), "Liquid error: internal");
    }

    /// Places that are a Float, as an object's `to_number` may be, are cut by the machine,
    /// and a float no `long` holds is named the way Ruby's `%.10g` prints it.
    #[test]
    fn places_that_are_a_float_are_cut_or_named() {
        let places = |float: f64| super::c_int(&super::Number::Float(float));
        assert_eq!(places(2.9).unwrap(), 2);
        assert_eq!(places(-0.9).unwrap(), 0);
        assert_eq!(places(2_147_483_647.5).unwrap(), i32::MAX);
        let failure = |float: f64| {
            let error = places(float).unwrap_err();
            assert_eq!(error.cause_class(), Some("RangeError"), "{float}");
            error.cause().unwrap_or_default().to_string()
        };
        assert_eq!(failure(2_147_483_648.5), "integer 2147483648 too big to convert to 'int'");
        assert_eq!(failure(1e18), "integer 1000000000000000000 too big to convert to 'int'");
        assert_eq!(failure(1e20), "float 1e+20 out of range of integer");
        assert_eq!(failure(-9.3e18), "float -9.3e+18 out of range of integer");
        assert_eq!(failure(f64::MAX), "float 1.797693135e+308 out of range of integer");
        assert_eq!(failure(f64::NAN), "float NaN out of range of integer");
        assert_eq!(failure(f64::INFINITY), "float Inf out of range of integer");
        assert_eq!(failure(f64::NEG_INFINITY), "float -Inf out of range of integer");
    }
}
