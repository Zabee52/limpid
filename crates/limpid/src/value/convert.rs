//! Conversions: the two Liquid conversion points and the three conversions to a number.

use super::{
    Decimal, Int, MathError, Number, Str, Value, is_space_byte, strip_checked, time_to_i, to_s,
};
use crate::error::{
    Error, bignum_too_big, float_out_of_range, integer_out_of_int, invalid_integer,
    string_contains_null_byte,
};
use crate::render::Context;

/// How many times an object may answer `to_liquid` with another object before the chain is cut.
const MAX_CHAIN: usize = 32;

/// Ruby Liquid's `to_liquid`. It applies when a variable is found, at each lookup step, to each
/// filter result and to each item a filter iterates. A symbol becomes a string here.
pub fn to_liquid(value: Value, cx: &mut Context) -> Result<Value, Error> {
    let mut value = value;
    for _ in 0..MAX_CHAIN {
        value = match value {
            Value::Symbol(name) => return Ok(Value::Str(Str::ascii_or_utf8(name))),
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
            _ => match scan_integer(s.as_bytes(), false) {
                Some(integer) => Number::Int(integer?),
                None => Number::Int(Int::ZERO),
            },
        },
        Value::Object(object) => match object.to_number(cx)? {
            Some(Value::Int(n)) => Number::Int(n),
            // Liquid takes the object's number as it is: a float stays a Float here, where a
            // float in the template's own data became a BigDecimal above.
            Some(Value::Float(f)) => Number::Float(f),
            _ => Number::Int(Int::ZERO),
        },
        _ => Number::Int(Int::ZERO),
    })
}

/// The strict conversion: an integer, or text Ruby's `Integer()` accepts. Everything else is
/// the error `invalid integer`, and text that writes an integer of more digits than one may
/// have here is the error of that limit.
pub fn to_integer(value: &Value, cx: &mut Context) -> Result<Int, Error> {
    if let Value::Int(n) = value {
        return Ok(n.clone());
    }
    let text = to_s(value, cx)?;
    match scan_integer(text.as_bytes(), true) {
        Some(Ok(integer)) => Ok(integer),
        Some(Err(error)) => Err(Error::from(error)),
        None => Err(invalid_integer()),
    }
}

/// Ruby's `to_i`, which ranges and `tablerow` use. `None` for a value Ruby gives no `to_i`,
/// such as a boolean, an array or a date, and for a float that is not finite. The error is
/// text that writes an integer of more digits than one may have here.
pub fn to_i(value: &Value) -> Result<Option<Int>, Error> {
    Ok(match value {
        Value::Nil => Some(Int::ZERO),
        Value::Int(n) => Some(n.clone()),
        Value::Float(f) => Int::from_f64(*f),
        Value::Str(s) => Some(string_to_i(s.as_bytes())?),
        Value::Object(_) => time_to_i(value),
        _ => None,
    })
}

/// Ruby's `NUM2LONG` of an integer: the integer, when a C `long` holds it.
pub(crate) fn c_long(value: &Int) -> Result<i64, Error> {
    value.as_i64().ok_or_else(bignum_too_big)
}

/// Ruby's `NUM2LONG` of a float: its integer part, when a C `long` holds that.
pub(crate) fn c_long_from_float(float: f64) -> Result<i64, Error> {
    // A `long` holds every float from -2^63 up to, but not including, 2^63.
    const LONG_LIMIT: f64 = 9_223_372_036_854_775_808.0;
    if (-LONG_LIMIT..LONG_LIMIT).contains(&float) {
        Ok(float.trunc() as i64)
    } else {
        Err(float_out_of_range(&c_general(float)))
    }
}

/// Ruby's `NUM2INT`: a `long` as a C `int`.
pub(crate) fn c_int(long: i64) -> Result<i32, Error> {
    i32::try_from(long).map_err(|_| integer_out_of_int(long))
}

/// C's `%.10g` as Ruby prints it, for a float no `long` holds. Such a float always takes the
/// exponent form: up to ten digits without the zeros at their end, a sign on the exponent
/// and two digits in it at least.
fn c_general(float: f64) -> String {
    if float.is_nan() {
        return "NaN".to_string();
    }
    if float.is_infinite() {
        return if float < 0.0 { "-Inf" } else { "Inf" }.to_string();
    }
    let scientific = format!("{float:.9e}");
    let (digits, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits = digits.trim_end_matches('0').trim_end_matches('.');
    let (sign, exponent) = match exponent.strip_prefix('-') {
        Some(exponent) => ('-', exponent),
        None => ('+', exponent),
    };
    format!("{digits}e{sign}{exponent:0>2}")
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

/// Ruby's `String#to_i`: the leading integer, or 0 when there is none. Whitespace and a sign
/// may come first, `0d` may follow them, and one `_` may stand between two digits. The error
/// is an integer of more digits than one may have here.
pub fn string_to_i(bytes: &[u8]) -> Result<Int, MathError> {
    scan_integer(bytes, false).unwrap_or(Ok(Int::ZERO))
}

/// Ruby's `Integer(text)`: whitespace, a sign, a radix prefix (`0x`, `0b`, `0o`, `0d`, or a
/// plain leading zero for octal) and one `_` between two digits are accepted, and nothing but
/// whitespace may be left over.
///
/// Ruby reads the text as a C string, and one consequence shows: a number that does not fit in
/// 64 bits, or that holds a `_`, may end at a NUL, and what follows the NUL is not read at all.
/// A smaller number may not: `"12\0"` is refused and `"66666666666666666666\0abc"` is read.
pub fn parse_integer(text: &[u8]) -> Option<Int> {
    scan_integer(text, true).and_then(Result::ok)
}

/// The byte at `index`, and NUL past the end, which is what Ruby finds there.
fn byte_at(bytes: &[u8], index: usize) -> u8 {
    bytes.get(index).copied().unwrap_or(0)
}

/// What is left after `count` bytes. Ruby refuses a step that would use the text up.
fn advance(bytes: &[u8], count: usize) -> Option<&[u8]> {
    bytes.get(count..).filter(|rest| !rest.is_empty())
}

/// Ruby's `rb_int_parse_cstr`, which both `Integer(text)` (`strict`) and `String#to_i` are.
/// `None` is text `Integer` refuses, and text in which `to_i` finds no number. The error is a
/// number with more digits than an integer here may have.
fn scan_integer(text: &[u8], strict: bool) -> Option<Result<Int, MathError>> {
    let mut rest = text;
    while is_space_byte(byte_at(rest, 0)) {
        rest = advance(rest, 1)?;
    }
    let negative = byte_at(rest, 0) == b'-';
    if matches!(byte_at(rest, 0), b'+' | b'-') {
        rest = advance(rest, 1)?;
    }

    // `Integer` takes the radix from a prefix. `to_i` reads decimal and knows `0d` alone.
    let mut radix = 10;
    if byte_at(rest, 0) == b'0' && rest.len() > 1 {
        let prefixed = match byte_at(rest, 1) {
            b'd' | b'D' => Some(10),
            b'x' | b'X' if strict => Some(16),
            b'b' | b'B' if strict => Some(2),
            b'o' | b'O' if strict => Some(8),
            _ => None,
        };
        match prefixed {
            Some(named) => {
                radix = named;
                rest = advance(rest, 2)?;
            }
            None if strict => radix = 8,
            None => {}
        }
    }
    let digit = |byte: u8| char::from(byte).to_digit(36).filter(|&value| value < radix);

    // Leading zeros go, and one `_` after each of them. What stops the run is read next,
    // unless it ends the number, in which case the last zero (or its `_`) is.
    if byte_at(rest, 0) == b'0' && rest.len() != 1 {
        let mut index = 0usize;
        let mut underscores = 0u8;
        let stop = loop {
            index = index.saturating_add(1);
            match byte_at(rest, index) {
                b'0' => underscores = 0,
                b'_' if underscores == 0 => underscores = 1,
                other => break other,
            }
        };
        if stop == 0 || is_space_byte(stop) {
            index = index.saturating_sub(1);
        }
        rest = rest.get(index..)?;
    }
    digit(byte_at(rest, 0))?;

    // A number that fits in 64 bits and has no `_` is read the short way, where a NUL is
    // not an end.
    let run = rest.iter().take_while(|&&byte| digit(byte).is_some()).count();
    let small = rest.iter().take(run).try_fold(0u64, |total, &byte| {
        total.checked_mul(u64::from(radix))?.checked_add(u64::from(digit(byte)?))
    });
    let magnitude = match small {
        Some(small) if byte_at(rest, run) != b'_' => {
            let after = rest.get(run..).unwrap_or_default();
            if strict && !after.iter().all(|&byte| is_space_byte(byte)) {
                return None;
            }
            Int::from(small)
        }
        _ => match big_integer(rest, radix, strict)? {
            Ok(magnitude) => magnitude,
            Err(error) => return Some(Err(error)),
        },
    };
    Some(Ok(if negative { magnitude.neg() } else { magnitude }))
}

/// The long way of `scan_integer`, Ruby's `str2big_scan_digits`: digits in `radix` with single
/// `_` between them, up to a NUL or to the first byte that is neither. When `strict`, only
/// whitespace may follow, up to the end or to a NUL.
fn big_integer(text: &[u8], radix: u32, strict: bool) -> Option<Result<Int, MathError>> {
    let digit = |byte: u8| char::from(byte).to_digit(36).filter(|&value| value < radix);
    let mut digits = Vec::new();
    let mut after_underscore = false;
    let mut index = 0usize;
    // How much of the text is unread, which Ruby counts apart from where it reads.
    let mut left = text.len();
    loop {
        let byte = byte_at(text, index);
        index = index.saturating_add(1);
        if byte == 0 {
            break;
        }
        if byte == b'_' {
            if after_underscore {
                if strict {
                    return None;
                }
                break;
            }
            after_underscore = true;
        } else if let Some(value) = digit(byte) {
            after_underscore = false;
            digits.push(value);
        } else {
            break;
        }
        left = left.saturating_sub(1);
        if left == 0 {
            break;
        }
    }
    if strict && after_underscore {
        return None;
    }
    if strict && left != 0 {
        // Back on the byte that ended the digits.
        index = index.saturating_sub(1);
        while is_space_byte(byte_at(text, index)) {
            index = index.saturating_add(1);
            left = left.saturating_sub(1);
            if left == 0 {
                break;
            }
        }
        if left != 0 && byte_at(text, index) != 0 {
            return None;
        }
    }
    if radix == 10 {
        let decimal: String =
            digits.iter().filter_map(|&value| char::from_digit(value, 10)).collect();
        return Some(Int::parse(&decimal).ok_or(MathError::TooLarge));
    }
    Some(Int::from_digits(&digits, radix))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ruby_to_i_reads_a_prefix() {
        assert_eq!(string_to_i(b"  42abc"), Ok(Int::from(42)));
        assert_eq!(string_to_i(b"-1_000"), Ok(Int::from(-1000)));
        assert_eq!(string_to_i(b"abc"), Ok(Int::ZERO));
        assert_eq!(string_to_i(b"1__0"), Ok(Int::ONE));
        // Past the digits an integer may have, the text is no zero: it is refused.
        assert_eq!(string_to_i("7".repeat(20_000).as_bytes()), Err(MathError::TooLarge));
        // What Ruby 4.0 answers for `text.to_i`.
        let cases: [(&[u8], &str); 22] = [
            (b"0d12", "12"),
            (b"-0D12", "-12"),
            (b"0x1f", "0"),
            (b"017", "17"),
            (b"08", "8"),
            (b"00012", "12"),
            (b"0_12", "12"),
            (b"0__12", "0"),
            (b"0_0_1", "1"),
            (b"_1", "0"),
            (b"1_", "1"),
            (b"\x0b12", "12"),
            (b"- 12", "0"),
            (b"++12", "0"),
            (b"12\0 34", "12"),
            (b"\0 12", "0"),
            (b"0d", "0"),
            (b"0d_1", "0"),
            (b"12e3", "12"),
            (b"66666666666666666666__1", "66666666666666666666"),
            (b"18446744073709551615_1", "184467440737095516151"),
            (b"1844674407370955161600\x0012", "1844674407370955161600"),
        ];
        for (text, expected) in cases {
            assert_eq!(
                string_to_i(text).unwrap().to_string(),
                expected,
                "{:?}",
                Str::new(String::from_utf8_lossy(text))
            );
        }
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
        assert_eq!(parse_integer(b" 12 "), Some(Int::from(12)));
        assert_eq!(parse_integer(b"0x1f"), Some(Int::from(31)));
        assert_eq!(parse_integer(b"010"), Some(Int::from(8)));
        assert_eq!(parse_integer(b"-1_000"), Some(Int::from(-1000)));
        assert_eq!(parse_integer(b"1.0"), None);
        assert_eq!(parse_integer(b""), None);
        assert_eq!(parse_integer(b"12abc"), None);
        // What Ruby 4.0 answers for `Integer(text)`, and `None` where it raises.
        let cases: [(&[u8], Option<&str>); 44] = [
            (b"0d12", Some("12")),
            (b"0b11", Some("3")),
            (b"0o17", Some("15")),
            (b"-0x1f", Some("-31")),
            (b"0x1_f", Some("31")),
            (b"00012", Some("10")),
            (b"0_12", Some("10")),
            (b"0_0_1", Some("1")),
            (b"0_0", Some("0")),
            (b"00", Some("0")),
            (b"0 ", Some("0")),
            (b"-0", Some("0")),
            (b"0d08", Some("8")),
            (b"\n-12", Some("-12")),
            (b"\x0b12\x0c", Some("12")),
            (b"1_2_3", Some("123")),
            (b"0__12", None),
            (b"1__0", None),
            (b"_1", None),
            (b"1_", None),
            (b"12_ ", None),
            (b"0_", None),
            (b"000_", None),
            (b"08", None),
            (b"0x", None),
            (b"0x_1", None),
            (b"0d-12", None),
            (b"- 12", None),
            (b"++12", None),
            (b"0 1", None),
            (b" ", None),
            (b"+", None),
            (b"12\xff", None),
            // A NUL ends a number only when the number is read the long way.
            (b"12\0", None),
            (b"12 \0", None),
            (b"18446744073709551615\0", None),
            (b"18446744073709551616\0", Some("18446744073709551616")),
            (b"1_0\0abc", Some("10")),
            (b"66666666666666666666\t\0", Some("66666666666666666666")),
            (b"66666666666666666666\0abc\ndef\xff", Some("66666666666666666666")),
            (b"66666666666666666666\n \x08\0", None),
            (b"66666666666666666666_\0", None),
            (b"66666666666666666666 A", None),
            (
                b"0xffffffffffffffffffffffffffffff\0zz",
                Some("1329227995784915872903807060280344575"),
            ),
        ];
        for (text, expected) in cases {
            let parsed = parse_integer(text).map(|int| int.to_string());
            assert_eq!(
                parsed.as_deref(),
                expected,
                "{:?}",
                Str::new(String::from_utf8_lossy(text))
            );
        }
    }

    /// The cases the string filters brought, for `truncate` and `slice` read their arguments
    /// with `to_integer`.
    #[test]
    fn ruby_integer_ends_a_long_number_at_a_nul() {
        assert_eq!(parse_integer(b"0_7"), Some(Int::from(7)));
        assert_eq!(parse_integer(b"0_"), None);
        let two_to_64 = Int::parse("18446744073709551616");
        assert_eq!(parse_integer(b"18446744073709551616\0abc"), two_to_64);
        assert_eq!(parse_integer(b"18446744073709551616\t\0"), two_to_64);
        assert_eq!(parse_integer(b"18446744073709551616\n\x08\0"), None);
        assert_eq!(parse_integer(b"18446744073709551615\0"), None);
        assert_eq!(parse_integer(b"666666\0"), None);
        assert_eq!(parse_integer(b"1_0\0_3"), Some(Int::from(10)));
        assert_eq!(parse_integer(b"10\0_3"), None);
        assert_eq!(parse_integer(b"0_7\0"), None);
        assert_eq!(parse_integer(b"0\0"), None);
    }
}
