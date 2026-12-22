//! HTML filters: `escape`. The rest of the family (`h`, `escape_once`, `strip_html`) is not
//! written yet.

use crate::error::Error;
use crate::filters::Arity;
use crate::value::{self, Value};
use crate::{Context, EnvironmentBuilder};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("escape", Arity::exactly(0), escape)
}

fn escape(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    if input.is_nil() {
        return Ok(Value::Nil);
    }
    let text = value::to_s(&input, cx)?;
    let mut escaped = Vec::with_capacity(text.byte_len());
    for &byte in text.as_bytes() {
        match byte {
            b'&' => escaped.extend_from_slice(b"&amp;"),
            b'<' => escaped.extend_from_slice(b"&lt;"),
            b'>' => escaped.extend_from_slice(b"&gt;"),
            b'"' => escaped.extend_from_slice(b"&quot;"),
            b'\'' => escaped.extend_from_slice(b"&#39;"),
            other => escaped.push(other),
        }
    }
    Ok(Value::Str(text.derive(escaped)))
}
