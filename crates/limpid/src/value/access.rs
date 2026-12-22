//! Indexing and iteration.

use std::sync::Arc;

use super::{Int, Str, Value, to_liquid};
use crate::error::{Error, memory_limits};
use crate::render::{Context, SelfDrop};

/// The most items a filter may spread a range into. The reference has no such bound, and a
/// range of a billion would take the process with it.
const MAX_EXPANSION: usize = 1 << 20;
/// How deep `flatten` follows nested arrays.
const MAX_DEPTH: usize = 256;

/// One step of a variable lookup, `object.key` or `object[key]`. `None` means the object has
/// no such key, which is nil to a template and an error under strict variables.
///
/// `command` is true for a key written after a dot. Then `size`, `first` and `last` fall back
/// to the object's own length and ends when it has no entry of that name.
pub fn lookup(
    object: &Value,
    key: &Value,
    command: bool,
    cx: &mut Context,
) -> Result<Option<Value>, Error> {
    match object {
        Value::Object(host) => return host.get(key, cx),
        Value::Hash(hash) => {
            if let Some(found) = hash.get(key) {
                return Ok(Some(found.clone()));
            }
        }
        Value::Array(items) => {
            if let Value::Int(index) = key {
                return Ok(Some(at(items, index).cloned().unwrap_or(Value::Nil)));
            }
        }
        _ => {}
    }
    if !command {
        return Ok(None);
    }
    let name = match key {
        Value::Str(name) => name.as_bytes(),
        _ => return Ok(None),
    };
    Ok(match (name, object) {
        (b"size", Value::Float(_) | Value::Nil | Value::Bool(_)) => None,
        (b"size", _) => Some(size(object, cx)?),
        (b"first", Value::Array(_) | Value::Hash(_) | Value::Str(_) | Value::Range(_)) => {
            Some(first(object, cx)?)
        }
        (b"last", Value::Array(_) | Value::Str(_)) => Some(last(object, cx)?),
        (b"last", Value::Range(range)) => range.end.clone().map(Value::Int),
        _ => None,
    })
}

/// The item at a Ruby index: negative counts from the end.
fn at<'a>(items: &'a [Value], index: &Int) -> Option<&'a Value> {
    let index = index.as_i64()?;
    let position = if index < 0 {
        items.len().checked_sub(usize::try_from(index.unsigned_abs()).ok()?)?
    } else {
        usize::try_from(index).ok()?
    };
    items.get(position)
}

/// Liquid's `self` answers lookups from its scope, so a variable named `size` is found by
/// `self.size`, but it has no size, first or last of its own for the filters of those names.
fn is_self(value: &Value) -> bool {
    value.downcast::<SelfDrop>().is_some()
}

/// What the `size` filter gives: a length for a string, array, hash or range, the byte size of
/// an integer, an object's own `size`, and 0 for everything else.
pub fn size(value: &Value, cx: &mut Context) -> Result<Value, Error> {
    Ok(match value {
        Value::Str(s) => Value::from(s.char_len()),
        Value::Array(items) => Value::from(items.len()),
        Value::Hash(hash) => Value::from(hash.len()),
        Value::Int(n) => Value::from(n.byte_size()),
        Value::Range(range) => match range.len() {
            Some(len) => Value::from(len),
            None => Value::Float(f64::INFINITY),
        },
        Value::Object(_) if is_self(value) => Value::from(0usize),
        Value::Object(host) => host.get(&Value::str("size"), cx)?.unwrap_or(Value::from(0usize)),
        _ => Value::from(0usize),
    })
}

/// What the `first` filter gives. A string gives its first character, a hash its first pair.
pub fn first(value: &Value, cx: &mut Context) -> Result<Value, Error> {
    Ok(match value {
        Value::Str(s) => Value::Str(s.chars().first().map_or_else(Str::empty, |c| s.derive(*c))),
        Value::Array(items) => items.first().cloned().unwrap_or(Value::Nil),
        Value::Hash(hash) => match hash.first() {
            Some((key, value)) => Value::array([key.clone(), value.clone()]),
            None => Value::Nil,
        },
        Value::Range(range) => Value::Int(range.begin.clone()),
        Value::Object(_) if is_self(value) => Value::Nil,
        Value::Object(host) => host.get(&Value::str("first"), cx)?.unwrap_or(Value::Nil),
        _ => Value::Nil,
    })
}

/// What the `last` filter gives. A hash has no last.
pub fn last(value: &Value, cx: &mut Context) -> Result<Value, Error> {
    Ok(match value {
        Value::Str(s) => Value::Str(s.chars().last().map_or_else(Str::empty, |c| s.derive(*c))),
        Value::Array(items) => items.last().cloned().unwrap_or(Value::Nil),
        Value::Range(range) => range.end.clone().map_or(Value::Nil, Value::Int),
        Value::Object(_) if is_self(value) => Value::Nil,
        Value::Object(host) => host.get(&Value::str("last"), cx)?.unwrap_or(Value::Nil),
        _ => Value::Nil,
    })
}

fn flatten(items: &[Value], out: &mut Vec<Value>, depth: usize) {
    for item in items {
        match item {
            Value::Array(inner) if depth < MAX_DEPTH => {
                flatten(inner, out, depth.saturating_add(1))
            }
            other => out.push(other.clone()),
        }
    }
}

/// The items a filter works on. An array is flattened, a hash is one item, a range and a host
/// collection give their items, nil gives none and anything else is one item. Each item has
/// been through `to_liquid`.
pub fn items(value: &Value, cx: &mut Context) -> Result<Vec<Value>, Error> {
    let raw = match value {
        Value::Nil => Vec::new(),
        Value::Array(items) => {
            let mut flat = Vec::with_capacity(items.len());
            flatten(items, &mut flat, 0);
            flat
        }
        Value::Range(range) => {
            let len = range.len().filter(|&len| len <= MAX_EXPANSION).ok_or_else(memory_limits)?;
            (0..len).map(|index| range.at(index)).collect()
        }
        Value::Object(host) => match host.slice(0, None, cx)? {
            Some(items) => items,
            None => vec![value.clone()],
        },
        other => vec![other.clone()],
    };
    raw.into_iter().map(|item| to_liquid(item, cx)).collect()
}

/// What a loop walks: a list, or a stretch of integers that is never built.
#[derive(Clone, Debug)]
pub enum Items {
    List(Vec<Value>),
    Span { first: Int, len: usize, descending: bool },
}

impl Items {
    pub fn len(&self) -> usize {
        match self {
            Items::List(items) => items.len(),
            Items::Span { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether the items come from a range, each of which costs one point of render score
    /// when a loop reaches it.
    pub fn is_span(&self) -> bool {
        matches!(self, Items::Span { .. })
    }

    pub fn get(&self, index: usize) -> Option<Value> {
        match self {
            Items::List(items) => items.get(index).cloned(),
            Items::Span { len, .. } if index >= *len => None,
            Items::Span { first, descending, .. } => {
                let offset = Int::from(index);
                let item = if *descending { first.sub(&offset) } else { first.add(&offset) };
                item.ok().map(Value::Int)
            }
        }
    }

    pub fn reverse(&mut self) {
        match self {
            Items::List(items) => items.reverse(),
            Items::Span { first, len, descending } => {
                if let Some(steps) = len.checked_sub(1) {
                    let steps = Int::from(steps);
                    let end = if *descending { first.sub(&steps) } else { first.add(&steps) };
                    if let Ok(end) = end {
                        *first = end;
                        *descending = !*descending;
                    }
                }
            }
        }
    }
}

fn window(items: &[Value], from: usize, to: Option<usize>) -> Vec<Value> {
    let end = to.unwrap_or(items.len()).min(items.len());
    items.get(from..end).map(<[Value]>::to_vec).unwrap_or_default()
}

/// The items `from..to` that `for` or `tablerow` walks. A range is not built, a string is one
/// item whatever the window, a hash gives its pairs, and what is not a collection gives none.
///
/// Only `tablerow` may walk an endless range, and then only with a limit.
pub fn for_items(
    value: &Value,
    from: usize,
    to: Option<usize>,
    allow_endless: bool,
    cx: &mut Context,
) -> Result<Items, Error> {
    Ok(match value {
        Value::Range(range) => {
            let total = match range.len() {
                Some(total) => total,
                None if range.end.is_none() && allow_endless && to.is_some() => usize::MAX,
                None if range.end.is_none() => {
                    return Err(Error::internal_with_class(
                        "RangeError",
                        "cannot convert endless range to an array",
                    ));
                }
                None => usize::MAX,
            };
            let finish = to.unwrap_or(total).min(total);
            let first = range.begin.add(&Int::from(from)).map_err(Error::from)?;
            Items::Span { first, len: finish.saturating_sub(from), descending: false }
        }
        Value::Array(items) => Items::List(window(items, from, to)),
        Value::Hash(hash) => {
            let pairs: Vec<Value> = hash
                .iter()
                .map(|(key, value)| Value::Array(Arc::new(vec![key.clone(), value.clone()])))
                .collect();
            Items::List(window(&pairs, from, to))
        }
        Value::Str(s) if s.is_empty() => Items::List(Vec::new()),
        Value::Str(_) => Items::List(vec![value.clone()]),
        Value::Object(host) => Items::List(host.slice(from, to, cx)?.unwrap_or_default()),
        _ => Items::List(Vec::new()),
    })
}
