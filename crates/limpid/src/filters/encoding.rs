//! Encoding filters: `base64_encode`, `base64_decode`, `base64_url_safe_encode`,
//! `base64_url_safe_decode`.
//!
//! The encoding a result carries is Ruby's, and it shows: `{{ 'é' | base64_encode |
//! base64_decode | size }}` is 2, because Base64 text is US-ASCII and the bytes it decodes to
//! are not.

use crate::error::Error;
use crate::filters::Arity;
use crate::value::{self, Encoding, Str, Value};
use crate::{Context, EnvironmentBuilder};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("base64_encode", Arity::exactly(0), base64_encode)
        .filter_fn("base64_decode", Arity::exactly(0), base64_decode)
        .filter_fn("base64_url_safe_encode", Arity::exactly(0), base64_url_safe_encode)
        .filter_fn("base64_url_safe_decode", Arity::exactly(0), base64_url_safe_decode)
}

const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_SAFE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const PAD: u8 = b'=';

/// Ruby's `Base64.strict_encode64`, and `urlsafe_encode64` with the other alphabet: padded,
/// without line breaks, and US-ASCII whatever the input's encoding was.
fn encode(input: &Value, cx: &mut Context, alphabet: &[u8; 64]) -> Result<Value, Error> {
    let text = value::to_s(input, cx)?;
    let mut encoded = Vec::with_capacity(text.byte_len().div_ceil(3).saturating_mul(4));
    for chunk in text.as_bytes().chunks(3) {
        let mut group = [0u8; 4];
        group.iter_mut().skip(1).zip(chunk).for_each(|(slot, byte)| *slot = *byte);
        let bits = u32::from_be_bytes(group);
        // Three bytes are four digits of six bits, the highest first. A chunk that is short
        // of bytes is short of as many digits, and padding stands in for them.
        let digits = [bits >> 18, bits >> 12, bits >> 6, bits];
        for (at, digit) in digits.into_iter().enumerate() {
            let digit = alphabet.get((digit & 63) as usize).copied().unwrap_or(PAD);
            encoded.push(if at <= chunk.len() { digit } else { PAD });
        }
    }
    Ok(Value::Str(Str::from_bytes(encoded, Encoding::UsAscii)))
}

fn base64_encode(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    encode(&input, cx, STANDARD)
}

fn base64_url_safe_encode(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    encode(&input, cx, URL_SAFE)
}

/// The six bits a digit stands for. Ruby's URL-safe decoding turns `-` and `_` into `+` and
/// `/` and then decodes the standard alphabet, so it accepts all four.
fn digit_value(digit: u8, url_safe: bool) -> Option<u8> {
    match digit {
        b'A'..=b'Z' => digit.checked_sub(b'A'),
        b'a'..=b'z' => digit.checked_sub(b'a')?.checked_add(26),
        b'0'..=b'9' => digit.checked_sub(b'0')?.checked_add(52),
        b'+' => Some(62),
        b'/' => Some(63),
        b'-' if url_safe => Some(62),
        b'_' if url_safe => Some(63),
        _ => None,
    }
}

/// Ruby's `unpack1("m0")`: groups of four digits and nothing else, where only the last group
/// may end in padding, and the bits its padding cuts off must be zero.
fn decode_strict(text: &[u8], url_safe: bool) -> Option<Vec<u8>> {
    let value = |digit: u8| digit_value(digit, url_safe);
    let mut decoded = Vec::with_capacity(text.len().div_ceil(4).saturating_mul(3));
    let mut groups = text.chunks(4).peekable();
    while let Some(group) = groups.next() {
        let last = groups.peek().is_none();
        match *group {
            [a, b, PAD, PAD] if last => {
                let (a, b) = (value(a)?, value(b)?);
                if b & 0x0f != 0 {
                    return None;
                }
                decoded.push(a << 2 | b >> 4);
            }
            [a, b, c, PAD] if last => {
                let (a, b, c) = (value(a)?, value(b)?, value(c)?);
                if c & 0x03 != 0 {
                    return None;
                }
                decoded.extend([a << 2 | b >> 4, b << 4 | c >> 2]);
            }
            [a, b, c, d] => {
                let (a, b, c, d) = (value(a)?, value(b)?, value(c)?, value(d)?);
                decoded.extend([a << 2 | b >> 4, b << 4 | c >> 2, c << 6 | d]);
            }
            _ => return None,
        }
    }
    Some(decoded)
}

/// Ruby's `Base64.urlsafe_decode64` before it decodes: text that does not end in padding and
/// is not a whole number of groups is padded to one.
fn padded(text: &[u8]) -> Vec<u8> {
    let mut padded = text.to_vec();
    if !text.ends_with(&[PAD]) {
        padded.resize(text.len().checked_next_multiple_of(4).unwrap_or(text.len()), PAD);
    }
    padded
}

/// The decoded bytes as the reference returns them: in the encoding of the Base64 text when
/// they are valid in it, and binary otherwise.
fn decode(input: &Value, cx: &mut Context, name: &str, url_safe: bool) -> Result<Value, Error> {
    let text = value::to_s(input, cx)?;
    let decoded = if url_safe {
        decode_strict(&padded(text.as_bytes()), true)
    } else {
        decode_strict(text.as_bytes(), false)
    };
    let Some(decoded) = decoded else {
        return Err(Error::argument(format!("invalid base64 provided to {name}")));
    };
    let binary = Str::from_bytes(decoded, Encoding::Binary);
    let coerced = binary.with_encoding(text.encoding());
    Ok(Value::Str(if coerced.is_valid() { coerced } else { binary }))
}

fn base64_decode(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    decode(&input, cx, "base64_decode", false)
}

fn base64_url_safe_decode(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    decode(&input, cx, "base64_url_safe_decode", true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_decoding_takes_whole_groups_only() {
        assert_eq!(decode_strict(b"", false), Some(vec![]));
        assert_eq!(decode_strict(b"Zm9v", false), Some(b"foo".to_vec()));
        assert_eq!(decode_strict(b"Zm8=", false), Some(b"fo".to_vec()));
        assert_eq!(decode_strict(b"Zg==", false), Some(b"f".to_vec()));
        // Short of a group, padding in the middle, and bits the padding cuts off.
        for refused in ["Zm9", "Zg=", "Zg==Zm9v", "Zm8=Zm9v", "Zh==", "Zm9=", "Zm 9v", "===="] {
            assert_eq!(decode_strict(refused.as_bytes(), false), None, "{refused}");
        }
    }

    #[test]
    fn url_safe_decoding_pads_and_takes_both_alphabets() {
        let decode = |text: &str| decode_strict(&padded(text.as_bytes()), true);
        assert_eq!(decode("Pz4_"), Some(b"?>?".to_vec()));
        assert_eq!(decode("Pz4/"), Some(b"?>?".to_vec()));
        assert_eq!(decode("SGVsbG8"), Some(b"Hello".to_vec()));
        assert_eq!(decode("Zg"), Some(b"f".to_vec()));
        assert_eq!(decode("Z"), None);
        assert_eq!(decode("Zg="), None);
        assert_eq!(decode_strict(b"Pz4_", false), None);
    }
}
