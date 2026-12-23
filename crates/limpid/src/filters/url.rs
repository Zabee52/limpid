//! URL filters: `url_encode`, `url_decode`.

use crate::error::{Error, invalid_byte_sequence};
use crate::filters::Arity;
use crate::value::{self, Encoding, Value};
use crate::{Context, EnvironmentBuilder};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("url_encode", Arity::exactly(0), url_encode).filter_fn(
        "url_decode",
        Arity::exactly(0),
        url_decode,
    )
}

const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";

/// Ruby's `CGI.escape`: letters, digits and `-._~` stay, a space becomes `+`, and every other
/// byte becomes `%XX`. It works on bytes, so a string that is not valid text is taken too,
/// and the result keeps the input's encoding. A string in which nothing changes comes back as
/// it is, html safe when it was.
fn url_encode(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    if input.is_nil() {
        return Ok(Value::Nil);
    }
    let text = value::to_s(&input, cx)?;
    let mut encoded = Vec::with_capacity(text.byte_len());
    for &byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte)
            }
            b' ' => encoded.push(b'+'),
            _ => {
                let digit = |nibble: u8| HEX_DIGITS.get(usize::from(nibble)).copied();
                encoded.push(b'%');
                encoded.extend(digit(byte >> 4));
                encoded.extend(digit(byte & 0x0f));
            }
        }
    }
    if encoded == text.as_bytes() {
        return Ok(Value::Str(text));
    }
    Ok(Value::Str(text.derive(encoded)))
}

fn hex_value(digit: u8) -> Option<u8> {
    char::from(digit).to_digit(16).and_then(|value| u8::try_from(value).ok())
}

/// Ruby's `CGI.unescape` on bytes: `%XX` becomes the byte and `+` a space. A `%` that no two
/// hexadecimal digits follow stays as it is, and one within the last two bytes ends the
/// decoding: what follows it stays too, a `+` included.
fn unescape(bytes: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    loop {
        rest = match *rest {
            [] => break,
            [b'%'] | [b'%', _] => {
                decoded.extend_from_slice(rest);
                break;
            }
            [b'%', high, low, ref after @ ..] => match (hex_value(high), hex_value(low)) {
                (Some(high), Some(low)) => {
                    decoded.push(high << 4 | low);
                    after
                }
                _ => {
                    decoded.push(b'%');
                    rest.get(1..).unwrap_or_default()
                }
            },
            [b'+', ref after @ ..] => {
                decoded.push(b' ');
                after
            }
            [byte, ref after @ ..] => {
                decoded.push(byte);
                after
            }
        };
    }
    decoded
}

/// `CGI.unescape` and the reference's check after it. The result is UTF-8 when its bytes are
/// valid UTF-8, whatever the input's encoding was, and keeps the input's encoding otherwise.
/// A result that is not valid in the encoding it ends up with is refused. A string in which
/// nothing was decoded is a copy of the input, html safe when the input was.
fn url_decode(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    if input.is_nil() {
        return Ok(Value::Nil);
    }
    let text = value::to_s(&input, cx)?;
    let decoded = text.derive(unescape(text.as_bytes()));
    let utf8 = decoded.with_encoding(Encoding::Utf8);
    let decoded = if utf8.is_valid() { utf8 } else { decoded };
    if !decoded.is_valid() {
        return Err(invalid_byte_sequence(decoded.encoding().name()));
    }
    let untouched = text.is_html_safe() && decoded.as_bytes() == text.as_bytes();
    Ok(Value::Str(if untouched { decoded.html_safe() } else { decoded }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_percent_near_the_end_stops_the_decoding() {
        let cases: [(&str, &str); 10] = [
            ("a+b%20c", "a b c"),
            ("%41%4a%4A", "AJJ"),
            ("%zz+", "%zz "),
            ("a%4+", "a%4 "),
            ("%%41", "%A"),
            ("%2541", "%41"),
            ("%+", "%+"),
            ("+%+", " %+"),
            ("+%4", " %4"),
            ("+%41+%", " A %"),
        ];
        for (encoded, decoded) in cases {
            assert_eq!(unescape(encoded.as_bytes()), decoded.as_bytes(), "{encoded}");
        }
    }
}
