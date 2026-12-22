//! Array filters: `size`, `first`, `last`, `join`. The rest of the family (`reverse`, `sort`,
//! `sort_natural`, `uniq`, `compact`, `concat`, `map`, `where`, `reject`, `find`, `find_index`,
//! `has`, `sum`) is not written yet.

use crate::error::Error;
use crate::filters::Arity;
use crate::value::{self, Str, Value};
use crate::{Context, EnvironmentBuilder, Output};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("size", Arity::exactly(0), |input, _, cx| value::size(&input, cx))
        .filter_fn("first", Arity::exactly(0), |input, _, cx| value::first(&input, cx))
        .filter_fn("last", Arity::exactly(0), |input, _, cx| value::last(&input, cx))
        .filter_fn("join", Arity::between(0, 1), join)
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
