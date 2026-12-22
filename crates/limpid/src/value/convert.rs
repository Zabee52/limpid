//! Conversions: the two Liquid conversion points and the three conversions to a number.

use super::{Decimal, Int, MathError, Number, Str, Value, is_space_byte, strip_checked, to_s};
use crate::error::{Error, invalid_integer, string_contains_null_byte};
use crate::render::Context;

/// How many times an object may answer `to_liquid` with another object before the chain is cut.
const MAX_CHAIN: usize = 32;

/// Ruby Liquid's `to_liquid`. It applies when a variable is found, at each lookup step, to each
/// filter result and to each item a filter iterates. A symbol becomes a string here.
pub fn to_liquid(value: Value, cx: &mut Context) -> Result<Value, Error> {
    let mut value = value;
    for _ in 0..MAX_CHAIN {
        value = match value {
            Value::Symbol(name) => return Ok(Value::Str(Str::new(name))),
            Value::Object(ref object) => match object.to_liquid(cx)? {
                Some(replacement) => replacement,
                None => return Ok(value),
            },
            other => return Ok(other),
        };
    }
    Ok(value)
}

/// Ruby Liquid's `to_liquid_value`: the plain value an object stands for. It applies in
/// conditions, in `case`, to a lookup key, and in `default` and `uniq`.
pub fn to_liquid_value(value: Value, cx: &mut Context) -> Result<Value, Error> {
    match &value {
        Value::Object(object) => Ok(object.to_liquid_value(cx)?.unwrap_or(value)),
        _ => Ok(value),
    }
}

/// The lenient conversion math filters use, Ruby Liquid's `Utils.to_number`. An integer stays
/// one, and a float becomes the decimal it prints as. A string is a decimal when, stripped,
/// it is `-?digits.digits`, and otherwise the integer it starts with, which is 0 when it
/// starts with none. Anything else counts as 0, unless it is an object with a number.
///
/// A string fails where Ruby's `strip` fails, and a decimal with a NUL around it fails too.
pub fn to_number(value: &Value, cx: &mut Context) -> Result<Number, Error> {
    Ok(match value {
        Value::Int(n) => Number::Int(n.clone()),
        Value::Float(f) => Number::from_f64(*f),
        Value::Str(s) => match std::str::from_utf8(strip_checked(s)?) {
            Ok(text) if Decimal::is_decimal(text.as_bytes()) => {
                // Ruby reads the decimal from the string as it was, and refuses the NUL that
                // `strip` took off.
                if s.as_bytes().contains(&0) {
                    return Err(string_contains_null_byte());
                }
                Number::Decimal(Decimal::parse(text).ok_or(MathError::TooLarge)?)
            }
            _ => Number::Int(string_to_i(s.as_bytes())),
        },
        Value::Object(object) => match object.to_number(cx)? {
            Some(Value::Int(n)) => Number::Int(n),
            Some(Value::Float(f)) => Number::from_f64(f),
            _ => Number::Int(Int::ZERO),
        },
        _ => Number::Int(Int::ZERO),
    })
}

/// The strict conversion: an integer, or text Ruby's `Integer()` accepts. Everything else is
/// the error `invalid integer`.
pub fn to_integer(value: &Value, cx: &mut Context) -> Result<Int, Error> {
    if let Value::Int(n) = value {
        return Ok(n.clone());
    }
    let text = to_s(value, cx)?;
    text.as_str().and_then(parse_integer).ok_or_else(invalid_integer)
}

/// Ruby's `to_i`, which ranges and `tablerow` use. `None` for a value Ruby gives no `to_i`,
/// such as a boolean or an array, and for a float that is not finite.
pub fn to_i(value: &Value) -> Option<Int> {
    match value {
        Value::Nil => Some(Int::ZERO),
        Value::Int(n) => Some(n.clone()),
        Value::Float(f) => Int::from_f64(*f),
        Value::Str(s) => Some(string_to_i(s.as_bytes())),
        _ => None,
    }
}

/// Splits `digits` into the leading run Ruby reads as one number: digits, each `_` between two
/// of them dropped.
fn leading_digits(bytes: &[u8], is_digit: impl Fn(u8) -> bool) -> (String, usize) {
    let mut digits = String::new();
    let mut used = 0usize;
    let mut iter = bytes.iter().copied().peekable();
    while let Some(byte) = iter.next() {
        if is_digit(byte) {
            digits.push(byte as char);
        } else if byte == b'_'
            && !digits.is_empty()
            && iter.peek().is_some_and(|&next| is_digit(next))
        {
            // A separator between two digits.
        } else {
            break;
        }
        used = used.saturating_add(1);
    }
    (digits, used)
}

fn split_sign(bytes: &[u8]) -> (bool, &[u8]) {
    match bytes.split_first() {
        Some((b'-', rest)) => (true, rest),
        Some((b'+', rest)) => (false, rest),
        _ => (false, bytes),
    }
}

fn skip_spaces(bytes: &[u8]) -> &[u8] {
    let start = bytes.iter().position(|&b| !is_space_byte(b)).unwrap_or(bytes.len());
    bytes.get(start..).unwrap_or_default()
}

/// Ruby's `String#to_i`: the leading integer, or 0 when there is none.
pub fn string_to_i(bytes: &[u8]) -> Int {
    let (negative, rest) = split_sign(skip_spaces(bytes));
    let (digits, _) = leading_digits(rest, |b| b.is_ascii_digit());
    let magnitude = Int::parse(&digits).unwrap_or(Int::ZERO);
    if negative { magnitude.neg() } else { magnitude }
}

/// Ruby's `String#to_f`: the leading float, or 0.0 when there is none.
pub fn string_to_f64(bytes: &[u8]) -> f64 {
    let (negative, rest) = split_sign(skip_spaces(bytes));
    let (whole, used) = leading_digits(rest, |b| b.is_ascii_digit());
    if whole.is_empty() {
        return 0.0;
    }
    let mut text = whole;
    let mut rest = rest.get(used..).unwrap_or_default();
    if let Some((b'.', after)) = rest.split_first() {
        let (fraction, used) = leading_digits(after, |b| b.is_ascii_digit());
        if !fraction.is_empty() {
            text.push('.');
            text.push_str(&fraction);
            rest = after.get(used..).unwrap_or_default();
        }
    }
    if let Some((b'e' | b'E', after)) = rest.split_first() {
        let (exp_negative, after_sign) = split_sign(after);
        let (exponent, _) = leading_digits(after_sign, |b| b.is_ascii_digit());
        if !exponent.is_empty() {
            text.push('e');
            if exp_negative {
                text.push('-');
            }
            text.push_str(&exponent);
        }
    }
    let magnitude: f64 = text.parse().unwrap_or(0.0);
    if negative { -magnitude } else { magnitude }
}

/// Ruby's `Integer(text)`: surrounding whitespace, a sign, a radix prefix and `_` between
/// digits are accepted, and nothing may be left over.
pub fn parse_integer(text: &str) -> Option<Int> {
    let trimmed = text.trim_matches(|c: char| c.is_ascii() && is_space_byte(c as u8));
    let (negative, rest) = split_sign(trimmed.as_bytes());
    let (radix, digits): (u32, &[u8]) = match rest {
        [b'0', b'x' | b'X', digits @ ..] => (16, digits),
        [b'0', b'b' | b'B', digits @ ..] => (2, digits),
        [b'0', b'o' | b'O', digits @ ..] => (8, digits),
        [b'0', b'd' | b'D', digits @ ..] => (10, digits),
        [b'0', digits @ ..] if !digits.is_empty() => (8, digits),
        digits => (10, digits),
    };
    let (run, used) = leading_digits(digits, |b| (b as char).is_digit(radix));
    if run.is_empty() || used != digits.len() {
        return None;
    }
    let magnitude = if radix == 10 {
        Int::parse(&run)?
    } else {
        let base = Int::from(i64::from(radix));
        let mut total = Int::ZERO;
        for digit in run.chars().filter_map(|c| c.to_digit(radix)) {
            total = total.mul(&base).ok()?.add(&Int::from(i64::from(digit))).ok()?;
        }
        total
    };
    Some(if negative { magnitude.neg() } else { magnitude })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruby_to_i_reads_a_prefix() {
        assert_eq!(string_to_i(b"  42abc"), Int::from(42));
        assert_eq!(string_to_i(b"-1_000"), Int::from(-1000));
        assert_eq!(string_to_i(b"abc"), Int::ZERO);
        assert_eq!(string_to_i(b"1__0"), Int::ONE);
    }

    #[test]
    fn ruby_to_f_reads_a_prefix() {
        assert_eq!(string_to_f64(b"1.2.3"), 1.2);
        assert_eq!(string_to_f64(b"5."), 5.0);
        assert_eq!(string_to_f64(b"-2.5e2x"), -250.0);
        assert_eq!(string_to_f64(b"x"), 0.0);
    }

    #[test]
    fn ruby_integer_is_strict() {
        assert_eq!(parse_integer(" 12 "), Some(Int::from(12)));
        assert_eq!(parse_integer("0x1f"), Some(Int::from(31)));
        assert_eq!(parse_integer("010"), Some(Int::from(8)));
        assert_eq!(parse_integer("-1_000"), Some(Int::from(-1000)));
        assert_eq!(parse_integer("1.0"), None);
        assert_eq!(parse_integer(""), None);
        assert_eq!(parse_integer("12abc"), None);
    }
}
