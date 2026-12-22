//! The date filter: `date`.
//!
//! The filter is Liquid's own few lines. What a time is, how Ruby reads one from text and how
//! `strftime` formats it are `value::Time`'s, and what counts as a time is `value::to_time`'s.

use crate::error::Error;
use crate::filters::{Arity, arg};
use crate::value::{self, Date, Value};
use crate::{Context, EnvironmentBuilder};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("date", Arity::exactly(1), date)
}

/// `{{ article.published_at | date: '%Y-%m-%d' }}`. An empty format, and an input that is no
/// time, give the input back as it came.
fn date(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let format = value::to_s(arg(args, 0), cx)?;
    if format.is_empty() {
        return Ok(input);
    }
    if let Some(date) = input.downcast::<Date>() {
        return date.strftime(&format).map(Value::Str);
    }
    match value::to_time(&input, cx)? {
        Some(time) => time.strftime(&format).map(Value::Str),
        None => Ok(input),
    }
}
