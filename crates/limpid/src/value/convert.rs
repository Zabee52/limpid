//! Conversions: the two Liquid conversion points and the three conversions to a number.

use super::{Decimal, Int, Number, Str, Value, is_space_byte, to_s};
use crate::error::{Error, invalid_integer};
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

/// The lenient conversion math filters use. Text that is not a number counts as 0, and so does
/// anything that is not a number, a string or an object with a number.
pub fn to_number(value: &Value, cx: &mut Context) -> Result<Number, Error> {
    Ok(match value {
        Value::Int(n) => Number::Int(n.clone()),
        Value::Float(f) => Number::from_f64(*f),
        Value::Str(s) => {
            let text = s.to_string_lossy();
            let trimmed = text.trim_matches(|c: char| c.is_ascii() && is_space_byte(c as u8));
            match Decimal::parse(trimmed) {
                Some(decimal) => Number::Decimal(decimal),
                None => Number::Int(string_to_i(s.as_bytes())),
            }
        }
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
/// digits are accepted, and nothing may be left over, except after a NUL byte that ends the
/// number ([`ends_at_nul`]).
pub fn parse_integer(text: &str) -> Option<Int> {
    let trimmed = text.trim_matches(|c: char| c.is_ascii() && is_space_byte(c as u8));
    let (negative, rest) = split_sign(trimmed.as_bytes());
    let (radix, digits): (u32, &[u8]) = match rest {
        [b'0', b'x' | b'X', digits @ ..] => (16, digits),
        [b'0', b'b' | b'B', digits @ ..] => (2, digits),
        [b'0', b'o' | b'O', digits @ ..] => (8, digits),
        [b'0', b'd' | b'D', digits @ ..] => (10, digits),
        // A zero before more digits makes them octal. It stays one of them, so that `0_7` is
        // a number.
        [b'0', _, ..] => (8, rest),
        digits => (10, digits),
    };
    let (run, used) = leading_digits(digits, |b| (b as char).is_digit(radix));
    let left_over = digits.get(used..).unwrap_or_default();
    if run.is_empty() || !(left_over.is_empty() || ends_at_nul(digits, left_over, radix)) {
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

/// Whether Ruby's `Integer` stops reading at the NUL byte in what the digits leave over. It
/// reads a number that does not fit a machine word, or whose first digits are followed by
/// `_`, as a C string: a NUL ends it, whatever comes after. Only whitespace may stand between
/// the digits and the NUL. A number that fits is read by its length, and a NUL is in its way.
fn ends_at_nul(digits: &[u8], left_over: &[u8], radix: u32) -> bool {
    if skip_spaces(left_over).first() != Some(&0) {
        return false;
    }
    // Zeros in front, and a `_` between them, are skipped before Ruby reads the first digits.
    let zeros = digits.iter().take_while(|&&b| b == b'0' || b == b'_').count();
    let all_zeros = digits.get(zeros).is_none_or(|&b| b == 0 || is_space_byte(b));
    let first = digits.get(if all_zeros { zeros.saturating_sub(1) } else { zeros }..);
    let first = first.unwrap_or_default();
    let plain = first.iter().take_while(|&&b| (b as char).is_digit(radix)).count();
    let fits_a_word = first.iter().take(plain).try_fold(0u64, |total, &b| {
        let digit = (b as char).to_digit(radix)?;
        total.checked_mul(u64::from(radix))?.checked_add(u64::from(digit))
    });
    first.get(plain) == Some(&b'_') || fits_a_word.is_none()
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
        assert_eq!(parse_integer("0_7"), Some(Int::from(7)));
        assert_eq!(parse_integer("0_"), None);
    }

    #[test]
    fn ruby_integer_ends_a_long_number_at_a_nul() {
        let two_to_64 = Int::parse("18446744073709551616");
        assert_eq!(parse_integer("18446744073709551616\0abc"), two_to_64);
        assert_eq!(parse_integer("18446744073709551616\t\0"), two_to_64);
        assert_eq!(parse_integer("18446744073709551616\n\x08\0"), None);
        assert_eq!(parse_integer("18446744073709551615\0"), None);
        assert_eq!(parse_integer("666666\0"), None);
        assert_eq!(parse_integer("1_0\0_3"), Some(Int::from(10)));
        assert_eq!(parse_integer("10\0_3"), None);
        assert_eq!(parse_integer("0_7\0"), None);
        assert_eq!(parse_integer("0\0"), None);
    }
}
