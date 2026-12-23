//! The trait host data implements.

use std::any::Any;
use std::cmp::Ordering;
use std::fmt;

use super::{Str, Value};
use crate::error::Error;
use crate::render::Context;

/// Host data, resolved one step at a time. Liquid's "drop". `Any` lets a host filter downcast.
///
/// The engine calls a hook that resolves one thing when Ruby Liquid calls its counterpart:
/// never early, never twice, never from a cache. [`Object::slice`] is the exception: an array
/// filter asks once for every item, also where Ruby would stop at the first match (`find`,
/// `has`, `find_index`) or walk the collection more than once. Every hook may fail.
pub trait Object: Any + Send + Sync + fmt::Debug {
    /// A property or index. `None` means there is no such key. `size`, `first` and `last` come
    /// here too when a lookup names them.
    fn get(&self, key: &Value, cx: &mut Context) -> Result<Option<Value>, Error>;

    /// Ruby's `size`, `first` or `last` method, which the filter of that name calls: `name` is
    /// one of the three. `None`: the object has no such method, and the filter gives 0 or nil.
    /// The default asks `get`. An object whose `get` answers keys that are not its methods, as
    /// a drop with its own `[]` does, says here what the methods give.
    fn method(&self, name: &str, cx: &mut Context) -> Result<Option<Value>, Error> {
        self.get(&Value::str(name), cx)
    }

    /// Ruby's `to_s`: what `{{ object }}` prints and what a filter that needs a string receives.
    fn to_s(&self, cx: &mut Context) -> Result<Str, Error>;

    /// The form printed when the object is nested in an array or hash.
    fn inspect(&self, cx: &mut Context) -> Result<Str, Error> {
        self.to_s(cx)
    }

    /// The value that replaces this object at the `to_liquid` points. `None`: itself.
    fn to_liquid(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(None)
    }

    /// The plain value this object stands for where `to_liquid_value` applies. `None`: itself.
    fn to_liquid_value(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(None)
    }

    /// The number that math filters compute with: an integer or a float. `None` counts as 0,
    /// and so does any other value. A float given here computes as Ruby's Float does, where a
    /// float a template holds computes as the decimal Liquid makes of it.
    fn to_number(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(None)
    }

    /// `==` against another value. `None`: equal only to itself.
    fn equals(&self, _rhs: &Value, _cx: &mut Context) -> Result<Option<bool>, Error> {
        Ok(None)
    }

    /// `<=>` against another value. `None`: the two have no order.
    fn compare(&self, _rhs: &Value, _cx: &mut Context) -> Result<Option<Ordering>, Error> {
        Ok(None)
    }

    /// Items `from..to` of a collection, to the end when `to` is `None`. `None`: not a collection.
    /// `for` and `tablerow` pass their window, and a filter asks for everything, once.
    fn slice(
        &self,
        _from: usize,
        _to: Option<usize>,
        _cx: &mut Context,
    ) -> Result<Option<Vec<Value>>, Error> {
        Ok(None)
    }

    /// Ruby's `include?`, which `contains` asks. `None`: a collection is searched through
    /// `slice`, item by item with `==`, and anything else contains nothing.
    fn contains(&self, _item: &Value, _cx: &mut Context) -> Result<Option<bool>, Error> {
        Ok(None)
    }

    /// Ruby's `empty?`, which `== empty` and the `default` filter ask. `None`: not empty.
    fn is_empty(&self, _cx: &mut Context) -> Result<Option<bool>, Error> {
        Ok(None)
    }

    /// Ruby's `blank?`, which `== blank` asks. `None`: blank when `is_empty` says empty.
    fn is_blank(&self, _cx: &mut Context) -> Result<Option<bool>, Error> {
        Ok(None)
    }
}
