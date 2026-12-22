//! The value model. This module alone decides how a value is tested for truth, printed,
//! compared, converted to a number, indexed and iterated, and whether it is empty or blank.
//!
//! Tags and filters call the functions re-exported here. None of them matches on the shape of
//! host data itself.

mod access;
mod convert;
mod hash;
mod num;
mod object;
mod print;
mod relate;
mod str;

use std::sync::Arc;

pub use access::{Items, first, for_items, items, last, lookup, size};
pub use convert::{
    parse_integer, string_to_f64, string_to_i, to_i, to_integer, to_liquid, to_liquid_value,
    to_number,
};
pub use hash::Hash;
pub use num::{Decimal, Int, MathError, Number, compare_int_float};
pub use object::Object;
pub use print::{float_to_s, inspect, inspect_str, to_s, write};
pub use relate::{
    OrderOp, compare, contains, find_bytes, is_blank, is_empty, key_eq, key_hash, loose_eq, order,
    truthy,
};
pub use str::{
    Encoding, Str, concat, is_space_byte, is_strip_byte, lstrip, rstrip, strip, strip_text,
};

/// A Liquid value.
#[derive(Clone, Debug, Default)]
pub enum Value {
    #[default]
    Nil,
    Bool(bool),
    Int(Int),
    Float(f64),
    Str(Str),
    /// A Ruby symbol. It lives only as a hash key or nested in an array or hash, and is a
    /// string as soon as a template reaches it.
    Symbol(Arc<str>),
    Array(Arc<Vec<Value>>),
    Hash(Arc<Hash>),
    Range(Arc<Range>),
    /// Host data, resolved one step at a time: Liquid's drop.
    Object(Arc<dyn Object>),
}

/// A range of integers. It is never expanded into its items unless something iterates it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Range {
    pub begin: Int,
    /// `None` is an endless range.
    pub end: Option<Int>,
    /// Whether `end` is left out, as in Ruby's `1...5`.
    pub exclusive: bool,
}

impl Range {
    pub fn new(begin: impl Into<Int>, end: impl Into<Int>) -> Range {
        Range { begin: begin.into(), end: Some(end.into()), exclusive: false }
    }

    /// How many integers the range holds. `None` when it is endless or too long to count.
    pub fn len(&self) -> Option<usize> {
        let end = self.end.as_ref()?;
        let span = end.sub(&self.begin).ok()?;
        let span = if self.exclusive { span } else { span.add(&Int::ONE).ok()? };
        if span.is_negative() { Some(0) } else { span.as_usize() }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == Some(0)
    }

    /// The item at `index`, counted from the start. The caller keeps `index` inside `len`.
    pub fn at(&self, index: usize) -> Value {
        Value::Int(self.begin.add(&Int::from(index)).unwrap_or_else(|_| self.begin.clone()))
    }

    /// The last integer in the range, when it has one.
    pub fn last(&self) -> Option<Int> {
        let end = self.end.as_ref()?;
        if self.exclusive { end.sub(&Int::ONE).ok() } else { Some(end.clone()) }
    }
}

impl Value {
    pub fn str(text: impl AsRef<str>) -> Value {
        Value::Str(Str::new(text))
    }

    pub fn symbol(name: impl AsRef<str>) -> Value {
        Value::Symbol(Arc::from(name.as_ref()))
    }

    pub fn array(items: impl IntoIterator<Item = Value>) -> Value {
        Value::Array(Arc::new(items.into_iter().collect()))
    }

    pub fn hash<K: Into<Value>>(entries: impl IntoIterator<Item = (K, Value)>) -> Value {
        Value::Hash(Arc::new(entries.into_iter().collect()))
    }

    pub fn range(begin: impl Into<Int>, end: impl Into<Int>) -> Value {
        Value::Range(Arc::new(Range::new(begin, end)))
    }

    pub fn object(object: impl Object) -> Value {
        Value::Object(Arc::new(object))
    }

    pub fn is_nil(&self) -> bool {
        matches!(self, Value::Nil)
    }

    pub fn as_str(&self) -> Option<&Str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_hash(&self) -> Option<&Hash> {
        match self {
            Value::Hash(hash) => Some(hash),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<&Int> {
        match self {
            Value::Int(n) => Some(n),
            _ => None,
        }
    }

    /// The host object behind this value, when it is one of type `T`.
    pub fn downcast<T: Object>(&self) -> Option<&T> {
        match self {
            Value::Object(object) => (object.as_ref() as &dyn std::any::Any).downcast_ref(),
            _ => None,
        }
    }

    /// Ruby's name for the value's class, as error messages print it.
    pub fn class_name(&self) -> &'static str {
        match self {
            Value::Nil => "NilClass",
            Value::Bool(true) => "TrueClass",
            Value::Bool(false) => "FalseClass",
            Value::Int(_) => "Integer",
            Value::Float(_) => "Float",
            Value::Str(_) => "String",
            Value::Symbol(_) => "Symbol",
            Value::Array(_) => "Array",
            Value::Hash(_) => "Hash",
            Value::Range(_) => "Range",
            Value::Object(_) => "Liquid::Drop",
        }
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}

impl From<i64> for Value {
    fn from(n: i64) -> Value {
        Value::Int(Int::from(n))
    }
}

impl From<i32> for Value {
    fn from(n: i32) -> Value {
        Value::Int(Int::from(i64::from(n)))
    }
}

impl From<usize> for Value {
    fn from(n: usize) -> Value {
        Value::Int(Int::from(n))
    }
}

impl From<Int> for Value {
    fn from(n: Int) -> Value {
        Value::Int(n)
    }
}

impl From<f64> for Value {
    fn from(f: f64) -> Value {
        Value::Float(f)
    }
}

impl From<&str> for Value {
    fn from(text: &str) -> Value {
        Value::str(text)
    }
}

impl From<String> for Value {
    fn from(text: String) -> Value {
        Value::Str(Str::from(text))
    }
}

impl From<Str> for Value {
    fn from(text: Str) -> Value {
        Value::Str(text)
    }
}

impl From<Vec<Value>> for Value {
    fn from(items: Vec<Value>) -> Value {
        Value::Array(Arc::new(items))
    }
}

impl From<Hash> for Value {
    fn from(hash: Hash) -> Value {
        Value::Hash(Arc::new(hash))
    }
}

impl From<Range> for Value {
    fn from(range: Range) -> Value {
        Value::Range(Arc::new(range))
    }
}

impl<T: Into<Value>> From<Option<T>> for Value {
    fn from(value: Option<T>) -> Value {
        value.map_or(Value::Nil, Into::into)
    }
}
