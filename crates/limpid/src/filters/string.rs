//! String filters: `upcase`, `downcase`, `append`, `strip`, `lstrip`, `rstrip`. The rest of the
//! family (`capitalize`, `prepend`, `strip_newlines`, `newline_to_br`, `replace`,
//! `replace_first`, `replace_last`, `remove`, `remove_first`, `remove_last`, `slice`, `split`,
//! `truncate`, `truncatewords`, `squish`) is not written yet.

use crate::error::{Error, broken_string, invalid_byte_sequence};
use crate::filters::{Arity, arg};
use crate::value::{self, Encoding, Str, Value};
use crate::{Context, EnvironmentBuilder};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("upcase", Arity::exactly(0), upcase)
        .filter_fn("downcase", Arity::exactly(0), downcase)
        .filter_fn("append", Arity::exactly(1), append)
        .filter_fn("strip", Arity::exactly(0), strip)
        .filter_fn("lstrip", Arity::exactly(0), lstrip)
        .filter_fn("rstrip", Arity::exactly(0), rstrip)
}

/// Maps the case of a string as Ruby's `upcase` and `downcase` do. In UTF-8 the mapping is
/// Unicode's, and a string that is not valid text is refused. In the other encodings only the
/// ASCII letters change, whatever the other bytes are.
fn map_case(
    input: &Value,
    cx: &mut Context,
    unicode: fn(&str) -> String,
    ascii: fn(&mut [u8]),
) -> Result<Value, Error> {
    let text = value::to_s(input, cx)?;
    let mapped = match text.encoding() {
        Encoding::Utf8 => match text.as_str() {
            Some(valid) => unicode(valid).into_bytes(),
            // Ruby's own `ArgumentError`, which Liquid hands on as its own.
            None => return Err(Error::argument("input string invalid")),
        },
        Encoding::UsAscii | Encoding::Binary => {
            let mut bytes = text.as_bytes().to_vec();
            ascii(&mut bytes);
            bytes
        }
    };
    Ok(Value::Str(text.derive(mapped)))
}

fn upcase(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    map_case(&input, cx, str::to_uppercase, <[u8]>::make_ascii_uppercase)
}

fn downcase(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    // Ruby maps each character on its own, so a sigma at the end of a word stays medial.
    let unicode = |text: &str| text.chars().flat_map(char::to_lowercase).collect();
    map_case(&input, cx, unicode, <[u8]>::make_ascii_lowercase)
}

fn append(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    let suffix = value::to_s(arg(args, 0), cx)?;
    value::concat(&text, &suffix).map(Value::Str)
}

/// Ruby's `lstrip` reads characters from the start, so in UTF-8 it fails when the first
/// character it would keep is not text, and never looks further.
fn without_leading_space(text: &Str) -> Result<&[u8], Error> {
    let kept = value::lstrip(text.as_bytes());
    let starts_broken = std::str::from_utf8(kept).is_err_and(|error| error.valid_up_to() == 0);
    if text.encoding() == Encoding::Utf8 && starts_broken {
        return Err(invalid_byte_sequence(text.encoding().name()));
    }
    Ok(kept)
}

/// Ruby's `rstrip` refuses a string with any byte that is not text in its encoding.
fn without_trailing_space<'a>(text: &Str, bytes: &'a [u8]) -> Result<&'a [u8], Error> {
    if !text.is_valid() {
        return Err(broken_string(text.encoding().name()));
    }
    Ok(value::rstrip(bytes))
}

fn strip(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    let kept = without_trailing_space(&text, without_leading_space(&text)?)?;
    Ok(Value::Str(text.derive(kept)))
}

fn lstrip(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    Ok(Value::Str(text.derive(without_leading_space(&text)?)))
}

fn rstrip(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    Ok(Value::Str(text.derive(without_trailing_space(&text, text.as_bytes())?)))
}
