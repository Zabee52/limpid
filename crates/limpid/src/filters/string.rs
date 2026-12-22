//! String filters: `upcase`, `downcase`, `append`. The rest of the family (`capitalize`,
//! `prepend`, `strip`, `lstrip`, `rstrip`, `strip_newlines`, `newline_to_br`, `replace`,
//! `replace_first`, `replace_last`, `remove`, `remove_first`, `remove_last`, `slice`, `split`,
//! `truncate`, `truncatewords`, `squish`) is not written yet.

use crate::error::{Error, incompatible_encodings};
use crate::filters::{Arity, arg};
use crate::value::{self, Value};
use crate::{Context, EnvironmentBuilder};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("upcase", Arity::exactly(0), upcase)
        .filter_fn("downcase", Arity::exactly(0), downcase)
        .filter_fn("append", Arity::exactly(1), append)
}

/// Maps the characters of a string that is valid text. Bytes that are not text stay as they
/// are, which is what Ruby does with a broken string.
fn map_text(input: &Value, cx: &mut Context, map: fn(&str) -> String) -> Result<Value, Error> {
    let text = value::to_s(input, cx)?;
    Ok(match text.as_str() {
        Some(valid) => Value::Str(text.derive(map(valid).into_bytes())),
        None => Value::Str(text),
    })
}

fn upcase(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    map_text(&input, cx, str::to_uppercase)
}

fn downcase(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    // Ruby maps each character on its own, so a sigma at the end of a word stays medial.
    map_text(&input, cx, |text| text.chars().flat_map(char::to_lowercase).collect())
}

fn append(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    let suffix = value::to_s(arg(args, 0), cx)?;
    match text.concat(&suffix) {
        Some(joined) => Ok(Value::Str(joined)),
        None => Err(incompatible_encodings(text.encoding().name(), suffix.encoding().name())),
    }
}
