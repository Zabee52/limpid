//! Indexing and iteration.

use std::sync::Arc;

use super::{
    Hash, Int, Range, Str, Value, c_long, c_long_from_float, float_to_s, is_temporal, time_to_a,
    to_liquid, to_s,
};
use crate::error::{Error, cannot_select_property, memory_limits, undefined_drop_method};
use crate::render::{Context, SelfDrop};

/// The most items a filter may spread a range into. The reference has no such bound, and a
/// range of a billion would take the process with it.
const MAX_EXPANSION: usize = 1 << 20;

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
                // Ruby's `Array#[]` takes a C `long`, and refuses an integer that is none.
                let found = position(items.len(), c_long(index)?).and_then(|at| items.get(at));
                return Ok(Some(found.cloned().unwrap_or(Value::Nil)));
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
        // Liquid's lookup answers `first` and `last` on a string with a character. In a Ruby
        // that has loaded ActiveSupport its `String#first` and `last` answer before it, with
        // the same characters: they cut the string, so the empty string gives itself, html
        // safe mark and all, where the filters give a new one.
        (b"first" | b"last", Value::Str(text)) if text.is_empty() => Some(object.clone()),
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
    items.get(position(items.len(), index.as_i64()?)?)
}

/// Where a Ruby index points in a sequence of `len` items, when it points inside.
fn position(len: usize, index: i64) -> Option<usize> {
    let position = if index < 0 {
        len.checked_sub(usize::try_from(index.unsigned_abs()).ok()?)?
    } else {
        usize::try_from(index).ok()?
    };
    (position < len).then_some(position)
}

/// Ruby's `item[key]`, which `map`, `where`, `sort`, `uniq`, `compact` and `sum` read an item's
/// property with. It is the `[]` of the item's Ruby class and not a variable lookup: a hash
/// and an object look the key up, a string answers with a character or with the substring it
/// was asked for, an array with an item and an integer with a bit. Liquid's `self` has a `[]`
/// of its own, which finds a variable and is nil for a name nobody set, also under strict
/// variables, where an object's missing method is an error.
///
/// `Ok(None)` is an item that has no `[]` at all: nil, a boolean, a float, a range, a time or
/// a date. Each of the reference's filters answers that in its own way. A key the item's `[]`
/// refuses, such as a name on an integer, is the error `cannot select the property`.
pub fn property(item: &Value, key: &Value, cx: &mut Context) -> Result<Option<Value>, Error> {
    if let Some(this) = item.downcast::<SelfDrop>() {
        return this.subscript(key, cx).map(Some);
    }
    Ok(Some(match item {
        Value::Nil | Value::Bool(_) | Value::Float(_) | Value::Range(_) => return Ok(None),
        Value::Object(_) if !has_subscript(item) => return Ok(None),
        Value::Hash(hash) => hash.get(key).cloned().unwrap_or(Value::Nil),
        Value::Object(host) => match host.get(key, cx)? {
            Some(found) => found,
            None if cx.strict_variables() => {
                let key = to_s(key, cx)?;
                return Err(undefined_drop_method(&key.to_string_lossy()));
            }
            None => Value::Nil,
        },
        Value::Str(text) => str_subscript(text, key, cx)?,
        Value::Symbol(name) => str_subscript(&Str::new(name), key, cx)?,
        Value::Array(items) => match Subscript::of(key, cx)? {
            Subscript::Index(index) => at(items, &index).cloned().unwrap_or(Value::Nil),
            Subscript::Span(range) => match span(range, items.len())? {
                Some((from, count)) => {
                    Value::from(items.iter().skip(from).take(count).cloned().collect::<Vec<_>>())
                }
                None => Value::Nil,
            },
            Subscript::Text(_) => return Err(refused(key, cx)?),
        },
        Value::Int(n) => match key {
            Value::Int(index) => bit(n, index)?,
            Value::Float(f) => bit(n, &Int::from_f64(*f).ok_or_else(|| not_a_number(*f))?)?,
            Value::Range(range) => bit_span(n, range)?,
            _ => return Err(refused(key, cx)?),
        },
    }))
}

/// Whether the item's Ruby class has a `[]` at all, which the reference's `sort` asks of every
/// item (`respond_to?(:[])`) before it reads a property of any. [`property`] answers `Ok(None)`
/// for exactly the items this is false for: nil, a boolean, a float, a range, and a time or a
/// date, which are objects here and have no `[]` in Ruby either.
pub fn has_subscript(item: &Value) -> bool {
    match item {
        Value::Nil | Value::Bool(_) | Value::Float(_) | Value::Range(_) => false,
        Value::Object(_) => !is_temporal(item),
        _ => true,
    }
}

/// What the `[]` of a Ruby string or array makes of its argument.
enum Subscript<'a> {
    /// An integer, or a float cut to one. It fits a machine word.
    Index(Int),
    Span(&'a Range),
    Text(&'a Str),
}

impl Subscript<'_> {
    fn of<'a>(key: &'a Value, cx: &mut Context) -> Result<Subscript<'a>, Error> {
        match key {
            Value::Int(n) => c_long(n).map(|_| Subscript::Index(n.clone())),
            Value::Float(f) => Ok(Subscript::Index(Int::from(c_long_from_float(*f)?))),
            Value::Range(range) => Ok(Subscript::Span(range)),
            Value::Str(text) => Ok(Subscript::Text(text)),
            _ => Err(refused(key, cx)?),
        }
    }
}

/// Ruby's `TypeError` from a `[]` that cannot take the key, as the filters report it.
fn refused(key: &Value, cx: &mut Context) -> Result<Error, Error> {
    Ok(cannot_select_property(&to_s(key, cx)?.to_string_lossy()))
}

/// Ruby's `FloatDomainError` from a float that has no integer part.
fn not_a_number(f: f64) -> Error {
    crate::error::float_domain(&float_to_s(f))
}

/// Ruby's `String#[]`: the character at an index, the characters of a range, or the argument
/// itself when the string holds it.
fn str_subscript(text: &Str, key: &Value, cx: &mut Context) -> Result<Value, Error> {
    let chars = |from: usize, count: usize| {
        let bytes = text.chars().into_iter().skip(from).take(count).collect::<Vec<_>>().concat();
        Value::Str(text.derive(bytes))
    };
    Ok(match Subscript::of(key, cx)? {
        Subscript::Index(index) => {
            let place = index.as_i64().and_then(|index| position(text.char_len(), index));
            place.map_or(Value::Nil, |place| chars(place, 1))
        }
        Subscript::Span(range) => {
            span(range, text.char_len())?.map_or(Value::Nil, |(from, count)| chars(from, count))
        }
        Subscript::Text(wanted) => match text.find(wanted)? {
            Some(_) => Value::Str(wanted.clone()),
            None => Value::Nil,
        },
    })
}

/// Where a range used as a subscript starts in a sequence of `len` items and how many items
/// it covers, as Ruby's `rb_range_beg_len` works it out. `None` when it starts outside.
fn span(range: &Range, len: usize) -> Result<Option<(usize, usize)>, Error> {
    let len = i64::try_from(len).unwrap_or(i64::MAX);
    let mut begin = c_long(&range.begin)?;
    if begin < 0 {
        begin = begin.saturating_add(len);
    }
    if begin < 0 || begin > len {
        return Ok(None);
    }
    let end = match &range.end {
        None => len,
        Some(end) => {
            let end = c_long(end)?;
            let end = if end < 0 { end.saturating_add(len) } else { end };
            if range.exclusive { end } else { end.saturating_add(1) }
        }
    };
    let count = end.min(len).saturating_sub(begin).max(0);
    Ok(Some((usize::try_from(begin).unwrap_or(0), usize::try_from(count).unwrap_or(0))))
}

/// A count of bits as far as one can matter: beyond any size is beyond every bit.
fn bit_count(n: &Int) -> usize {
    n.as_usize().unwrap_or(usize::MAX)
}

/// Ruby's `Integer#[]` with one index: that bit of the two's complement, and 0 below bit zero.
fn bit(n: &Int, index: &Int) -> Result<Value, Error> {
    if index.is_negative() {
        return Ok(Value::Int(Int::ZERO));
    }
    Ok(Value::Int(n.shift_right(bit_count(index))?.low_bits(1)?))
}

/// Ruby's `Integer#[]` with a range: the integer shifted down to the range's first bit, or up
/// when that is below zero, and cut to the range's length when the range runs upward.
fn bit_span(n: &Int, range: &Range) -> Result<Value, Error> {
    let shifted = if range.begin.is_negative() {
        n.shift_left(bit_count(&range.begin.neg()))?
    } else {
        n.shift_right(bit_count(&range.begin))?
    };
    Ok(Value::Int(match &range.end {
        None => shifted,
        Some(end) => match range.begin.cmp(end) {
            std::cmp::Ordering::Less => {
                let length = end.sub(&range.begin)?;
                let length = if range.exclusive { length } else { length.add(&Int::ONE)? };
                shifted.low_bits(bit_count(&length))?
            }
            std::cmp::Ordering::Equal if range.exclusive => Int::ZERO,
            std::cmp::Ordering::Equal => shifted.low_bits(1)?,
            std::cmp::Ordering::Greater => shifted,
        },
    }))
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
        Value::Object(host) => host.method("size", cx)?.unwrap_or(Value::from(0usize)),
        _ => Value::from(0usize),
    })
}

/// What the `first` filter gives. A string gives its first character, cut out of it as Ruby's
/// `[]` does, or a new empty string. A hash gives its first pair.
pub fn first(value: &Value, cx: &mut Context) -> Result<Value, Error> {
    Ok(match value {
        Value::Str(s) => Value::Str(s.first_char().map_or_else(Str::empty, |c| s.piece(c))),
        Value::Array(items) => items.first().cloned().unwrap_or(Value::Nil),
        Value::Hash(hash) => match hash.first() {
            Some((key, value)) => Value::array([key.clone(), value.clone()]),
            None => Value::Nil,
        },
        Value::Range(range) => Value::Int(range.begin.clone()),
        Value::Object(_) if is_self(value) => Value::Nil,
        Value::Object(host) => host.method("first", cx)?.unwrap_or(Value::Nil),
        _ => Value::Nil,
    })
}

/// What the `last` filter gives. A hash has no last.
pub fn last(value: &Value, cx: &mut Context) -> Result<Value, Error> {
    Ok(match value {
        Value::Str(s) => Value::Str(s.last_char().map_or_else(Str::empty, |c| s.piece(c))),
        Value::Array(items) => items.last().cloned().unwrap_or(Value::Nil),
        Value::Range(range) => range.end.clone().map_or(Value::Nil, Value::Int),
        Value::Object(_) if is_self(value) => Value::Nil,
        Value::Object(host) => host.method("last", cx)?.unwrap_or(Value::Nil),
        _ => Value::Nil,
    })
}

/// Ruby's `Array#flatten`: every item that is no array, in order, however deep the arrays
/// nest. Nothing recurses.
fn flatten(items: &[Value]) -> Vec<Value> {
    let mut flat = Vec::with_capacity(items.len());
    // The arrays being read, the innermost last, each where it was left for one inside it.
    let mut open = vec![items.iter()];
    while let Some(array) = open.last_mut() {
        match array.next() {
            Some(Value::Array(inner)) => open.push(inner.iter()),
            Some(other) => flat.push(other.clone()),
            None => {
                open.pop();
            }
        }
    }
    flat
}

/// The items a filter works on, before `to_liquid`: the reference's `InputIterator`. An array
/// is flattened, a hash is one item, a range and a host collection give their items, a time
/// its ten fields, nil gives none and anything else is one item.
fn raw_items(value: &Value, cx: &mut Context) -> Result<Vec<Value>, Error> {
    Ok(match value {
        Value::Nil => Vec::new(),
        Value::Array(items) => flatten(items),
        Value::Range(range) => {
            let len = range.len().filter(|&len| len <= MAX_EXPANSION).ok_or_else(memory_limits)?;
            (0..len).map(|index| range.at(index)).collect()
        }
        Value::Object(host) => match host.slice(0, None, cx)? {
            Some(items) => items,
            None => time_to_a(value).unwrap_or_else(|| vec![value.clone()]),
        },
        other => vec![other.clone()],
    })
}

/// The items a filter works on. An array is flattened, a hash is one item, a range and a host
/// collection give their items, nil gives none and anything else is one item. Each item has
/// been through `to_liquid`.
pub fn items(value: &Value, cx: &mut Context) -> Result<Vec<Value>, Error> {
    raw_items(value, cx)?.into_iter().map(|item| to_liquid(item, cx)).collect()
}

/// [`items`] one at a time, for a filter that may stop early: `visit` is given each item when
/// it is reached, converted then and not before, and ends the walk by answering `Some`. That
/// is how Ruby's `find` and `any?` read an `InputIterator`, so an item after the one that
/// ends the walk is never converted.
pub fn find_item<T>(
    value: &Value,
    cx: &mut Context,
    mut visit: impl FnMut(usize, Value, &mut Context) -> Result<Option<T>, Error>,
) -> Result<Option<T>, Error> {
    for (index, item) in raw_items(value, cx)?.into_iter().enumerate() {
        let item = to_liquid(item, cx)?;
        if let Some(found) = visit(index, item, cx)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// What a loop walks: a list, or a stretch of integers that is never built.
#[derive(Clone, Debug)]
pub enum Items {
    List(Vec<Value>),
    /// `paid` is set for a stretch of a range without an end: the reference reads such a
    /// stretch into a list before the loop starts, so its render score was charged in whole
    /// when it was cut, and walking it costs nothing more.
    Span {
        first: Int,
        len: usize,
        descending: bool,
        paid: bool,
    },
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

    /// Whether the items come from a range and are not paid for yet: each then costs one
    /// point of render score when a loop reaches it.
    pub fn is_span(&self) -> bool {
        matches!(self, Items::Span { paid: false, .. })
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
            Items::Span { first, len, descending, .. } => {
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

/// A tag keeps a shared collection alive and clones only the items its body reaches.
/// Host slices and integer spans already have their own representation in [`Items`].
pub(crate) enum LoopItems {
    Array(Arc<Vec<Value>>, Window),
    Pairs(Arc<Hash>, Window),
    Other(Items),
}

pub(crate) struct Window {
    indices: std::ops::Range<usize>,
    reversed: bool,
}

impl Window {
    fn at(&self, index: usize) -> Option<usize> {
        let mut indices = self.indices.clone();
        if self.reversed { indices.nth_back(index) } else { indices.nth(index) }
    }
}

impl LoopItems {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Array(_, window) | Self::Pairs(_, window) => window.indices.len(),
            Self::Other(items) => items.len(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub(crate) fn is_span(&self) -> bool {
        matches!(self, Self::Other(items) if items.is_span())
    }

    pub(crate) fn get(&self, index: usize) -> Option<Value> {
        match self {
            Self::Array(items, window) => items.get(window.at(index)?).cloned(),
            Self::Pairs(hash, window) => {
                let (key, value) = hash.entry_at(window.at(index)?)?;
                Some(Value::array([key.clone(), value.clone()]))
            }
            Self::Other(items) => items.get(index),
        }
    }

    pub(crate) fn reverse(&mut self) {
        match self {
            Self::Array(_, window) | Self::Pairs(_, window) => window.reversed = !window.reversed,
            Self::Other(items) => items.reverse(),
        }
    }
}

/// The items `from..to` that `for` or `tablerow` walks. A range is not built, a string is one
/// item whatever the window, a hash gives its pairs, and what is not a collection gives none.
///
/// Only `tablerow` may walk an endless range, and then only with a limit. Its stretch is paid
/// for here, skipped items included, unless the window is empty.
pub fn for_items(
    value: &Value,
    from: usize,
    to: Option<usize>,
    allow_endless: bool,
    cx: &mut Context,
) -> Result<Items, Error> {
    let items = loop_items(value, from, to, allow_endless, cx)?;
    if let LoopItems::Other(items) = items {
        return Ok(items);
    }
    let mut list = Vec::with_capacity(items.len());
    list.extend((0..items.len()).map_while(|index| items.get(index)));
    Ok(Items::List(list))
}

/// [`for_items`] for built-in tags, without materializing a list for arrays and hashes.
pub(crate) fn loop_items(
    value: &Value,
    from: usize,
    to: Option<usize>,
    allow_endless: bool,
    cx: &mut Context,
) -> Result<LoopItems, Error> {
    if let Some(items) = collection_items(value, from, to, allow_endless, cx)? {
        return Ok(items);
    }
    let list = match value {
        Value::Str(s) if !s.is_empty() => vec![value.clone()],
        _ => Vec::new(),
    };
    Ok(LoopItems::Other(Items::List(list)))
}

/// `render ... for` walks collections, even empty ones, but renders a non-collection once.
pub(crate) fn collection_items(
    value: &Value,
    from: usize,
    to: Option<usize>,
    allow_endless: bool,
    cx: &mut Context,
) -> Result<Option<LoopItems>, Error> {
    let window = |len| Window { indices: from..to.unwrap_or(len).min(len), reversed: false };
    Ok(Some(match value {
        Value::Array(items) => LoopItems::Array(items.clone(), window(items.len())),
        Value::Hash(hash) => LoopItems::Pairs(hash.clone(), window(hash.len())),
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
            let paid = range.end.is_none();
            if paid && finish > from {
                cx.charge_render(finish)?;
            }
            let first = range.begin.add(&Int::from(from)).map_err(Error::from)?;
            LoopItems::Other(Items::Span {
                first,
                len: finish.saturating_sub(from),
                descending: false,
                paid,
            })
        }
        Value::Object(host) => {
            let Some(items) = host.slice(from, to, cx)? else { return Ok(None) };
            LoopItems::Other(Items::List(items))
        }
        _ => return Ok(None),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::inspect;
    use crate::{Environment, ParseOptions, RenderOptions};

    #[test]
    fn shared_windows_clip_both_directions_and_preserve_public_lists() {
        let env = Environment::builder().build();
        let mut cx =
            Context::new(env, ParseOptions::default(), Value::Nil, RenderOptions::default());
        let array = Value::array([1, 2, 3].map(Value::from));
        let hash = Value::hash((1..=3).map(|n| (n, Value::from(n))));
        for source in [array, hash] {
            for (from, to, len) in [(1, usize::MAX, 2), (2, 1, 0), (usize::MAX, 3, 0)] {
                let mut items = loop_items(&source, from, Some(to), false, &mut cx).unwrap();
                let public = for_items(&source, from, Some(to), false, &mut cx).unwrap();
                assert!(matches!(public, Items::List(_)));
                assert_eq!(public.len(), len);
                assert_eq!(items.len(), len);
                for _ in 0..2 {
                    assert!(items.get(len).is_none());
                    assert!(items.get(usize::MAX).is_none());
                    items.reverse();
                }
            }
        }
    }

    /// What Ruby 4.0 answers for `item[key]`, as `p` prints it.
    #[test]
    fn a_property_is_the_subscript_of_the_items_ruby_class() {
        let env = Environment::builder().build();
        let mut cx =
            Context::new(env, ParseOptions::default(), Value::Nil, RenderOptions::default());
        let mut show = |item: Value, key: Value| match property(&item, &key, &mut cx) {
            Ok(Some(found)) => inspect(&found, &mut cx).unwrap().to_string_lossy().into_owned(),
            Ok(None) => "no []".to_string(),
            Err(error) => match error.cause_class() {
                Some(class) => format!("{class}: {}", error.cause().unwrap_or_default()),
                None => error.message().to_string(),
            },
        };
        let text = || Value::str("abcabc");
        let range = |begin: i64, end: i64| Value::range(begin, end);
        let list = || Value::array([10, 20, 30].map(Value::from));
        let big = || Value::Int(Int::pow2(70).unwrap());

        assert_eq!(show(Value::hash([("a", Value::from(1))]), Value::str("a")), "1");
        assert_eq!(show(Value::hash([("a", Value::from(1))]), Value::from(0)), "nil");

        assert_eq!(show(text(), Value::str("bc")), "\"bc\"");
        assert_eq!(show(text(), Value::str("zz")), "nil");
        assert_eq!(show(text(), Value::from(1)), "\"b\"");
        assert_eq!(show(text(), Value::from(-1)), "\"c\"");
        assert_eq!(show(text(), Value::from(99)), "nil");
        assert_eq!(show(text(), Value::from(1.7)), "\"b\"");
        assert_eq!(show(text(), range(1, 2)), "\"bc\"");
        assert_eq!(show(Value::str("abc"), range(3, 5)), "\"\"");
        assert_eq!(show(Value::str("abc"), range(4, 5)), "nil");
        assert_eq!(show(Value::str("abc"), range(-2, -1)), "\"bc\"");
        assert_eq!(show(Value::str("abc"), range(2, 1)), "\"\"");
        assert_eq!(show(text(), Value::Nil), "cannot select the property ''");
        assert_eq!(show(text(), Value::from(true)), "cannot select the property 'true'");
        assert_eq!(show(text(), big()), "RangeError: bignum too big to convert into 'long'");
        assert_eq!(
            show(text(), Value::from(1e30)),
            "RangeError: float 1e+30 out of range of integer"
        );
        assert_eq!(
            show(text(), Value::from(f64::NAN)),
            "RangeError: float NaN out of range of integer"
        );

        assert_eq!(show(list(), Value::from(-1)), "30");
        assert_eq!(show(list(), Value::from(99)), "nil");
        assert_eq!(show(list(), range(1, 2)), "[20, 30]");
        assert_eq!(show(list(), range(3, 5)), "[]");
        assert_eq!(show(list(), range(4, 5)), "nil");
        assert_eq!(show(list(), Value::str("a")), "cannot select the property 'a'");

        assert_eq!(show(Value::from(5), Value::from(0)), "1");
        assert_eq!(show(Value::from(5), Value::from(1)), "0");
        assert_eq!(show(Value::from(5), Value::from(-1)), "0");
        assert_eq!(show(Value::from(-3), Value::from(99)), "1");
        assert_eq!(show(Value::from(-3), big()), "1");
        assert_eq!(show(Value::from(5), Value::from(0.5)), "1");
        assert_eq!(show(Value::from(5), Value::from(f64::NAN)), "FloatDomainError: NaN");
        assert_eq!(show(Value::from(13), range(1, 3)), "6");
        assert_eq!(show(Value::from(13), range(3, 1)), "1");
        assert_eq!(show(Value::from(5), range(-1, 2)), "10");
        assert_eq!(show(Value::from(-3), range(0, 3)), "13");
        assert_eq!(show(Value::from(5), range(0, 0)), "1");
        assert_eq!(show(big(), range(60, 72)), "1024");
        assert_eq!(show(Value::from(5), Value::str("a")), "cannot select the property 'a'");

        let time = Value::from(crate::value::Time::utc(0, 0));
        let date = Value::from(crate::value::Date::new(2001, 2, 3).unwrap());
        for item in [Value::Nil, Value::from(true), Value::from(1.5), range(1, 3), time, date] {
            assert!(!has_subscript(&item));
            assert_eq!(show(item, Value::str("a")), "no []");
        }
        for item in [text(), list(), big(), Value::hash([("a", Value::Nil)]), Value::symbol("a")] {
            assert!(has_subscript(&item));
        }
    }
}
