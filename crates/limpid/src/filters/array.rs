//! Array filters: `size`, `first`, `last`, `join`, `map`. The rest of the family (`reverse`,
//! `sort`, `sort_natural`, `uniq`, `compact`, `concat`, `where`, `reject`, `find`, `find_index`,
//! `has`, `sum`) is not written yet.

use crate::error::Error;
use crate::filters::{Arity, arg};
use crate::value::{self, Str, Value};
use crate::{Context, EnvironmentBuilder, Output};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("size", Arity::exactly(0), |input, _, cx| value::size(&input, cx))
        .filter_fn("first", Arity::exactly(0), |input, _, cx| value::first(&input, cx))
        .filter_fn("last", Arity::exactly(0), |input, _, cx| value::last(&input, cx))
        .filter_fn("join", Arity::between(0, 1), join)
        .filter_fn("map", Arity::exactly(1), map)
}

fn join(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let separator = match args.first() {
        Some(separator) => value::to_s(separator, cx)?,
        None => Str::new(" "),
    };
    // `Output` is the string builder: it appends in place and checks encodings as Ruby does.
    let mut joined = Output::new();
    for (index, item) in value::items(&input, cx)?.iter().enumerate() {
        if index > 0 {
            joined.write(&separator)?;
        }
        joined.write(&value::to_s(item, cx)?)?;
    }
    Ok(Value::Str(joined.into_str()))
}

/// `{{ products | map: 'title' }}`: the property of every item. An item that has no `[]`
/// gives nil.
fn map(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let property = arg(args, 0);
    // The reference keeps the item itself for this one name, which `items` has converted.
    let keeps_item = property.as_str().is_some_and(|name| name.as_bytes() == b"to_liquid");
    let mut mapped = Vec::new();
    for item in value::items(&input, cx)? {
        let found = if keeps_item { Some(item) } else { value::property(&item, property, cx)? };
        mapped.push(found.unwrap_or(Value::Nil));
    }
    Ok(Value::from(mapped))
}
