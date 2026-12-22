//! Array filters: `size`, `first`, `last`, `join`. The rest of the family (`reverse`, `sort`,
//! `sort_natural`, `uniq`, `compact`, `concat`, `map`, `where`, `reject`, `find`, `find_index`,
//! `has`, `sum`) is not written yet.

use crate::error::{Error, incompatible_encodings};
use crate::filters::Arity;
use crate::value::{self, Str, Value};
use crate::{Context, EnvironmentBuilder};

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
    let mut joined = Str::empty();
    for (index, item) in value::items(&input, cx)?.iter().enumerate() {
        let text = value::to_s(item, cx)?;
        for part in [(index > 0).then_some(&separator), Some(&text)].into_iter().flatten() {
            joined = joined
                .concat(part)
                .ok_or_else(|| incompatible_encodings(joined.encoding().name(), part.encoding().name()))?;
        }
    }
    Ok(Value::Str(joined))
}
