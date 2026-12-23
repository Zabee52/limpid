//! Filters: the trait a filter implements, how its arguments are counted and read, and the
//! standard filters, one file per family.
//!
//! To add a filter, write it in its family's file and add its line to that file's `register`.
//! `AGENTS.md` says how.

mod array;
mod date;
mod encoding;
mod html;
mod math;
mod misc;
mod string;
mod url;

use crate::error::{Error, wrong_number_of_arguments};
use crate::value::{Hash, Value};
use crate::{Context, EnvironmentBuilder};

/// A filter: `{{ input | name: arg, key: value }}`.
pub trait Filter: Send + Sync {
    /// How many arguments follow the input. The engine checks before `call` and counts the
    /// input in the error, as in `wrong number of arguments (given 2, expected 1)`.
    fn arity(&self) -> Arity;

    /// `args` holds the evaluated positional arguments in order, then one hash of the keyword
    /// arguments if any were written, wherever they stood. That hash counts as one argument.
    ///
    /// The input arrives as it is: an object arrives as the object. The result goes through
    /// `to_liquid`.
    fn call(&self, input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error>;
}

/// A registered filter is a filter, so the one `Environment::filter` hands out can be
/// registered again, in another environment or under another name.
impl Filter for std::sync::Arc<dyn Filter> {
    fn arity(&self) -> Arity {
        (**self).arity()
    }

    fn call(&self, input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
        (**self).call(input, args, cx)
    }
}

/// How many arguments a filter takes after its input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arity {
    min: usize,
    /// `None` when there is no upper bound.
    max: Option<usize>,
}

impl Arity {
    /// Exactly `count` arguments.
    pub const fn exactly(count: usize) -> Arity {
        Arity { min: count, max: Some(count) }
    }

    /// From `min` to `max` arguments: the ones past `min` have defaults.
    pub const fn between(min: usize, max: usize) -> Arity {
        Arity { min, max: Some(max) }
    }

    /// `min` arguments or more.
    pub const fn at_least(min: usize) -> Arity {
        Arity { min, max: None }
    }

    /// Fails the way Ruby does when `given` arguments do not fit. Both numbers in the message
    /// count the input.
    pub fn check(self, given: usize) -> Result<(), Error> {
        if given >= self.min && self.max.is_none_or(|max| given <= max) {
            return Ok(());
        }
        let min = self.min.saturating_add(1);
        let expected = match self.max {
            Some(max) if max == self.min => min.to_string(),
            Some(max) => format!("{min}..{}", max.saturating_add(1)),
            None => format!("{min}+"),
        };
        Err(wrong_number_of_arguments(given.saturating_add(1), &expected))
    }
}

/// The signature of a filter written as a function.
pub type FilterFn = fn(Value, &[Value], &mut Context) -> Result<Value, Error>;

/// A function as a filter. [`EnvironmentBuilder::filter_fn`] makes one.
#[derive(Clone, Copy, Debug)]
pub struct FnFilter {
    arity: Arity,
    call: FilterFn,
}

impl FnFilter {
    pub fn new(arity: Arity, call: FilterFn) -> FnFilter {
        FnFilter { arity, call }
    }
}

impl Filter for FnFilter {
    fn arity(&self) -> Arity {
        self.arity
    }

    fn call(&self, input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
        (self.call)(input, args, cx)
    }
}

/// The positional argument at `index`, or nil when it was left out.
pub fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Nil)
}

/// The keyword arguments, when the call wrote any: they arrive as one hash after the
/// positional arguments.
pub fn keywords(args: &[Value]) -> Option<&Hash> {
    args.last().and_then(Value::as_hash)
}

/// The keyword argument `name`, as in `default: 'x', allow_false: true`.
pub fn keyword<'a>(args: &'a [Value], name: &str) -> Option<&'a Value> {
    keywords(args).and_then(|hash| hash.get_str(name))
}

/// Registers Liquid's standard filters, each family from its own file, through the public API.
pub(crate) fn standard(env: EnvironmentBuilder) -> EnvironmentBuilder {
    let files: [fn(EnvironmentBuilder) -> EnvironmentBuilder; 8] = [
        array::register,
        date::register,
        encoding::register,
        html::register,
        math::register,
        misc::register,
        string::register,
        url::register,
    ];
    files.into_iter().fold(env, |env, register| register(env))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arity_errors_count_the_input() {
        let message = |arity: Arity, given| arity.check(given).unwrap_err().message().to_string();
        assert_eq!(
            message(Arity::exactly(1), 2),
            "wrong number of arguments (given 3, expected 2)"
        );
        assert_eq!(
            message(Arity::between(1, 2), 0),
            "wrong number of arguments (given 1, expected 2..3)"
        );
        assert_eq!(
            message(Arity::at_least(1), 0),
            "wrong number of arguments (given 1, expected 2+)"
        );
        assert!(Arity::between(0, 1).check(1).is_ok());
    }
}
