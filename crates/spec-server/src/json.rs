//! liquid-spec's `json` test filter: `JsonFilter` in `lib/liquid/spec/test_filters.rb`, and what
//! the json gem writes for the data it hands over.
//!
//! The filter works in the source's two passes, so that the first failure is the one Ruby
//! reports. [`as_json`] is `item_as_json`: it turns the value into arrays, hashes and scalars.
//! [`generate`] is `to_json`: the json gem's layout without spaces and its 100 levels of
//! nesting. Two keys of a hash that are one string are the gem's error.
//!
//! ActiveSupport replaces `to_json`, so the filter writes as the json gem does, and as
//! ActiveSupport has it when the render's `active_support` is on:
//!
//! | | The json gem | Under `active_support` |
//! |---|---|---|
//! | `<`, `>`, `&`, U+2028 and U+2029 in a string | as they are | `\uXXXX` escapes |
//! | A float that is not finite | `JSON::GeneratorError` | `null` |
//! | A `BigDecimal` that is the input | Ruby's `to_s`, as in `0.15e1` | the plain notation, as in `1.5` |
//! | A `BigDecimal` inside the input | the string of Ruby's `to_s` | the string of the plain notation, and `null` for one that is not finite |
//! | An object that is no drop | the string of its `to_s`, which holds its address | the hash of its instance variables |
//!
//! No two runs of Ruby print the same address, so without `active_support` the filter refuses
//! to write an object that is no drop, and says so where the gem would have written it.
//!
//! The gem writes a float's digits with Grisu2, which for about one float in two hundred does
//! not find the shortest digits, as in `9.999999999999999e+22` for `1e23`. This writes the
//! shortest digits.

use std::sync::Arc;

use limpid::value::{self, to_liquid};
use limpid::{Context, Date, Encoding, Error, Hash, Object, Str, Time, Value};

use crate::markers::{BigDecimal, RubyClass};
use crate::ruby::{Instance, Kind, as_hash, ruby_inspect, ruby_to_s};

/// `JSON.generate`'s `max_nesting`.
const MAX_NESTING: usize = 100;

/// How deep [`as_json`] follows a value before it reports what Ruby reports when its stack is
/// full. No value a spec or a template makes is this deep.
const MAX_DEPTH: usize = 256;

/// `input.to_s` for a `BigDecimal`, which is Ruby's notation and under `active_support` the
/// plain one, and `item_as_json(input).to_json` for anything else.
pub fn json(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    if input.downcast::<BigDecimal>().is_some() {
        return ruby_to_s(&input, cx).map(Value::Str);
    }
    let data = as_json(&input, &mut Vec::new(), cx)?;
    let mut out = String::new();
    generate(&data, 0, &mut out, cx)?;
    Ok(Value::str(out))
}

/// Whether Ruby's `item.respond_to?(:to_liquid)` holds. A class has no `to_liquid`, and neither
/// has an object that is no drop unless its class defines one.
fn responds_to_liquid(item: &Value) -> bool {
    match item.downcast::<Instance>() {
        Some(instance) => {
            instance.class().kind != Kind::Plain || instance.class().to_liquid.is_some()
        }
        None => item.downcast::<RubyClass>().is_none(),
    }
}

/// `item_as_json`: the item after `to_liquid`, as data. A hash keeps its keys, anything with
/// `to_a` becomes an array, any other drop becomes the hash that says it is not allowed, and
/// what is left is written by `to_json`: a scalar as itself, and anything else as the gem
/// writes an object it does not know, or as ActiveSupport's `as_json` has it.
///
/// `open` holds the arrays and hashes being walked, by address. One that holds itself never
/// ends in Ruby either: its stack fills up.
fn as_json(item: &Value, open: &mut Vec<*const ()>, cx: &mut Context) -> Result<Value, Error> {
    let item = if responds_to_liquid(item) { to_liquid(item.clone(), cx)? } else { item.clone() };
    if let Some(hash) = as_hash(&item) {
        enter(open, std::ptr::from_ref(hash).cast())?;
        let mut plain = Hash::new();
        for (key, value) in hash.iter() {
            plain.insert(key.clone(), as_json(value, open, cx)?);
        }
        open.pop();
        return Ok(Value::from(plain));
    }
    let items = match &item {
        Value::Array(items) => {
            enter(open, Arc::as_ptr(items).cast())?;
            items.to_vec()
        }
        Value::Range(range) if range.end.is_none() => {
            let cause = "cannot convert endless range to an array";
            return Err(Error::internal_with_class("RangeError", cause));
        }
        Value::Range(_) => return value::items(&item, cx).map(Value::array),
        Value::Object(object) => match object_as_json(&item, object.as_ref(), cx)? {
            Ok(items) => {
                enter(open, Arc::as_ptr(object).cast())?;
                items
            }
            Err(scalar) => return Ok(scalar),
        },
        scalar => return Ok(scalar.clone()),
    };
    let plain: Result<Vec<_>, _> = items.iter().map(|item| as_json(item, open, cx)).collect();
    open.pop();
    plain.map(Value::array)
}

/// An object as data: `Ok` with its items when it has `to_a`, and `Err` with what stands for
/// it otherwise.
fn object_as_json(
    item: &Value,
    object: &dyn Object,
    cx: &mut Context,
) -> Result<Result<Vec<Value>, Value>, Error> {
    // The gem writes the string of `to_s`. So does ActiveSupport's `BigDecimal#as_json`, which
    // is nil for one that is not finite.
    if let Some(decimal) = item.downcast::<BigDecimal>() {
        return Ok(Err(match cx.active_support() && !decimal.is_finite() {
            true => Value::Nil,
            false => Value::Str(ruby_to_s(item, cx)?),
        }));
    }
    let not_allowed = || Value::hash([("error", Value::str("json not allowed for this object"))]);
    let instance = item.downcast::<Instance>();
    Ok(match instance.map(|instance| instance.class().kind) {
        // `Enumerable#to_a`
        Some(Kind::EnumerableDrop) => object.slice(0, None, cx)?.ok_or_else(not_allowed),
        Some(Kind::Drop) => Err(not_allowed()),
        // ActiveSupport's `Object#as_json` is the hash of the object's instance variables.
        Some(Kind::Plain) if cx.active_support() => {
            Err(Value::from(instance.map(Instance::ivars).unwrap_or_default()))
        }
        // Without it the object is left as it is, for the gem to write.
        Some(Kind::Plain) => Err(item.clone()),
        None if item.downcast::<RubyClass>().is_some() => Err(Value::Str(object.to_s(cx)?)),
        // A Time has `to_a`, and a Date is written as its text.
        None if item.downcast::<Time>().is_some() => Ok(value::items(item, cx)?),
        None if item.downcast::<Date>().is_some() => Err(Value::Str(object.to_s(cx)?)),
        None => Err(not_allowed()),
    })
}

/// Opens an array, a hash or a collection, unless it is open already or the walk is too deep.
fn enter(open: &mut Vec<*const ()>, address: *const ()) -> Result<(), Error> {
    if open.len() >= MAX_DEPTH || open.iter().any(|known| std::ptr::eq(*known, address)) {
        return Err(Error::internal_with_class("SystemStackError", "stack level too deep"));
    }
    open.push(address);
    Ok(())
}

fn generator_error(cause: impl Into<String>) -> Error {
    Error::internal_with_class("JSON::GeneratorError", cause)
}

/// `JSON.generate` for data [`as_json`] made. `depth` counts the arrays and hashes around
/// `data`.
fn generate(data: &Value, depth: usize, out: &mut String, cx: &mut Context) -> Result<(), Error> {
    let inner = depth.saturating_add(1);
    let nest = |out: &mut String, bracket: char| {
        if inner > MAX_NESTING {
            let cause = format!(
                "nesting of {inner} is too deep. Did you try to serialize objects with circular \
                 references?"
            );
            return Err(Error::internal_with_class("JSON::NestingError", cause));
        }
        out.push(bracket);
        Ok(())
    };
    match data {
        Value::Nil => out.push_str("null"),
        Value::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Value::Int(n) => out.push_str(&n.to_string()),
        Value::Float(f) => float(*f, out, cx.active_support())?,
        Value::Str(text) => string(text, out, cx.active_support())?,
        Value::Array(items) => {
            nest(out, '[')?;
            for (at, item) in items.iter().enumerate() {
                out.push_str(if at == 0 { "" } else { "," });
                generate(item, inner, out, cx)?;
            }
            out.push(']');
        }
        Value::Hash(hash) => {
            nest(out, '{')?;
            let mut written: Vec<Str> = Vec::new();
            for (at, (key, item)) in hash.iter().enumerate() {
                out.push_str(if at == 0 { "" } else { "," });
                // A key that is no string is written as its `to_s`, and the gem refuses a
                // second key that is written as the first.
                let key = ruby_to_s(key, cx)?;
                if written.iter().any(|known| known.as_bytes() == key.as_bytes()) {
                    let key = ruby_inspect(&Value::Str(key), cx)?;
                    let hash = ruby_inspect(data, cx)?;
                    return Err(generator_error(format!("detected duplicate key {key} in {hash}")));
                }
                string(&key, out, cx.active_support())?;
                written.push(key);
                out.push(':');
                generate(item, inner, out, cx)?;
            }
            out.push('}');
        }
        // The gem writes anything else as its `to_s`. Of the objects `as_json` leaves only one
        // that is no drop, and Ruby's `to_s` of a class that defines none holds the object's
        // address.
        other => match other.downcast::<Instance>() {
            Some(instance) if instance.class().to_s.is_none() => {
                let class = instance.class().name;
                let cause =
                    format!("the spec server cannot write the address Ruby prints for a {class}");
                return Err(Error::internal_with_class("NotImplementedError", cause));
            }
            _ => string(&ruby_to_s(other, cx)?, out, cx.active_support())?,
        },
    }
    Ok(())
}

/// A string between quotes. The gem takes UTF-8 and binary that reads as UTF-8, and asks Ruby
/// to transcode the rest, which fails at the first byte that is not ASCII. `active_support` is
/// the render's option: with it, what HTML or JavaScript would read as its own is escaped.
fn string(text: &Str, out: &mut String, active_support: bool) -> Result<(), Error> {
    let Ok(valid) = std::str::from_utf8(text.as_bytes()) else {
        let byte = text.as_bytes().iter().find(|byte| !byte.is_ascii()).copied();
        let byte = byte.unwrap_or_default();
        return Err(generator_error(match text.encoding() {
            Encoding::Binary => format!("\"\\x{byte:02X}\" from ASCII-8BIT to UTF-8"),
            Encoding::UsAscii => format!("\"\\x{byte:02X}\" on US-ASCII"),
            Encoding::Utf8 => "source sequence is illegal/malformed utf-8".to_string(),
        }));
    };
    out.push('"');
    for c in valid.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' if active_support => {
                out.push_str(&format!("\\u{:04x}", u32::from(c)));
            }
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    Ok(())
}

/// A float as the gem lays its digits out: a whole number below `1e15` in full with `.0`, a
/// fraction in full unless it starts more than nine zeros after the point, and everything else
/// as `1.5e+300`, without `.0` and without padding the exponent. The gem refuses a NaN and an
/// infinity. `active_support` is the render's option: with it, `Float#as_json` makes them nil.
fn float(f: f64, out: &mut String, active_support: bool) -> Result<(), Error> {
    if !f.is_finite() {
        if active_support {
            out.push_str("null");
            return Ok(());
        }
        let name = if f.is_nan() {
            "NaN"
        } else if f.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        };
        return Err(generator_error(format!("{name} not allowed in JSON")));
    }
    out.push_str(if f.is_sign_negative() { "-" } else { "" });
    if f == 0.0 {
        out.push_str("0.0");
        return Ok(());
    }
    // The digits are the ones Ruby's `Float#to_s` prints. Only the layout is the gem's.
    let (digits, exponent) = value::float_digits(f);
    let count = i32::try_from(digits.len()).unwrap_or(i32::MAX);
    // The value is DIGITS times ten to this power.
    let scale = exponent.saturating_sub(count.saturating_sub(1));
    let zeros = |count: i32| "0".repeat(usize::try_from(count).unwrap_or(0));
    if scale >= 0 && exponent < 15 {
        out.push_str(&digits);
        out.push_str(&zeros(scale));
        out.push_str(".0");
    } else if scale < 0 && (scale > -7 || exponent.abs() < 10) {
        match digits.split_at_checked(usize::try_from(exponent.saturating_add(1)).unwrap_or(0)) {
            Some((whole, fraction)) if !whole.is_empty() => {
                out.push_str(whole);
                out.push('.');
                out.push_str(fraction);
            }
            _ => {
                out.push_str("0.");
                out.push_str(&zeros(exponent.saturating_neg().saturating_sub(1)));
                out.push_str(&digits);
            }
        }
    } else {
        let (first, rest) = digits.split_at_checked(1).unwrap_or((&digits, ""));
        out.push_str(first);
        if !rest.is_empty() {
            out.push('.');
            out.push_str(rest);
        }
        out.push_str(&format!("e{exponent:+}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(f: f64) -> String {
        let mut out = String::new();
        float(f, &mut out, true).expect("ActiveSupport writes every float");
        out
    }

    #[test]
    fn a_float_is_laid_out_as_the_json_gem_does() {
        let cases = [
            (1.0, "1.0"),
            (-0.0, "-0.0"),
            (0.1, "0.1"),
            (100.0, "100.0"),
            (1e14, "100000000000000.0"),
            (1e15, "1e+15"),
            (1e22, "1e+22"),
            (0.001, "0.001"),
            (1e-5, "0.00001"),
            (1e-7, "0.0000001"),
            (1e-9, "0.000000001"),
            (1e-10, "1e-10"),
            (2.5e-5, "0.000025"),
            (0.000123456, "0.000123456"),
            (1.5e300, "1.5e+300"),
            (-2.5, "-2.5"),
            (123456789.12345679, "123456789.12345679"),
            (5e-324, "5e-324"),
            (1.7976931348623157e308, "1.7976931348623157e+308"),
            (1.2345678901234568e17, "1.2345678901234568e+17"),
            (9.007199254740992e15, "9.007199254740992e+15"),
            (f64::NAN, "null"),
            (f64::NEG_INFINITY, "null"),
        ];
        for (f, expected) in cases {
            assert_eq!(written(f), expected);
            // The gem lays a finite float out the same way without ActiveSupport.
            if f.is_finite() {
                let mut out = String::new();
                float(f, &mut out, false).expect("a finite float");
                assert_eq!(out, expected);
            }
        }
    }

    #[test]
    fn the_json_gem_refuses_a_float_that_is_not_finite() {
        let cases = [
            (f64::NAN, "NaN not allowed in JSON"),
            (f64::INFINITY, "Infinity not allowed in JSON"),
            (f64::NEG_INFINITY, "-Infinity not allowed in JSON"),
        ];
        for (f, expected) in cases {
            let error = float(f, &mut String::new(), false).expect_err("not finite");
            assert_eq!(error.cause(), Some(expected));
        }
    }

    #[test]
    fn a_string_is_escaped_as_the_json_gem_does_and_as_active_support_does() {
        let text = Str::new("q\"b\\n\n\u{1}\u{1f}\u{7f}é</script>&\u{2028}");
        let mut out = String::new();
        string(&text, &mut out, false).expect("valid text");
        assert_eq!(out, "\"q\\\"b\\\\n\\n\\u0001\\u001f\u{7f}é</script>&\u{2028}\"");
        let mut out = String::new();
        string(&text, &mut out, true).expect("valid text");
        assert_eq!(
            out,
            "\"q\\\"b\\\\n\\n\\u0001\\u001f\u{7f}é\\u003c/script\\u003e\\u0026\\u2028\""
        );

        for active_support in [false, true] {
            let binary = Str::from_bytes(vec![b'a', 0xff], Encoding::Binary);
            let error = string(&binary, &mut String::new(), active_support).expect_err("no UTF-8");
            assert_eq!(error.cause(), Some("\"\\xFF\" from ASCII-8BIT to UTF-8"));
            let ascii = Str::from_bytes(vec![b'a', 0xfe], Encoding::UsAscii);
            let error = string(&ascii, &mut String::new(), active_support).expect_err("no ASCII");
            assert_eq!(error.cause(), Some("\"\\xFE\" on US-ASCII"));
            let broken = Str::from_bytes(vec![b'a', 0xff], Encoding::Utf8);
            let error = string(&broken, &mut String::new(), active_support).expect_err("no UTF-8");
            assert_eq!(error.cause(), Some("source sequence is illegal/malformed utf-8"));
        }
    }
}
