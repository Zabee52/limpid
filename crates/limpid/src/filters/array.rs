//! Array filters: `size`, `first`, `last`, `join`, `map`, `reverse`, `concat`, `compact`,
//! `uniq`, `sort`, `sort_natural`, `where`, `reject`, `has`, `find`, `find_index` and `sum`.
//!
//! Each filter turns its input into a list once, with `value::items`: the reference's
//! `InputIterator`. A host collection is therefore asked for its items once per call.

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::error::Error;
use crate::filters::{Arity, arg};
use crate::value::{self, Int, Number, Str, Value};
use crate::{Context, EnvironmentBuilder, Output};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("size", Arity::exactly(0), |input, _, cx| value::size(&input, cx))
        .filter_fn("first", Arity::exactly(0), |input, _, cx| value::first(&input, cx))
        .filter_fn("last", Arity::exactly(0), |input, _, cx| value::last(&input, cx))
        .filter_fn("join", Arity::between(0, 1), join)
        .filter_fn("map", Arity::exactly(1), map)
        .filter_fn("reverse", Arity::exactly(0), reverse)
        .filter_fn("concat", Arity::exactly(1), concat)
        .filter_fn("compact", Arity::between(0, 1), compact)
        .filter_fn("uniq", Arity::between(0, 1), uniq)
        .filter_fn("sort", Arity::between(0, 1), sort)
        .filter_fn("sort_natural", Arity::between(0, 1), sort_natural)
        .filter_fn("where", Arity::between(1, 2), where_)
        .filter_fn("reject", Arity::between(1, 2), reject)
        .filter_fn("has", Arity::between(1, 2), has)
        .filter_fn("find", Arity::between(1, 2), find)
        .filter_fn("find_index", Arity::between(1, 2), find_index)
        .filter_fn("sum", Arity::between(0, 1), sum)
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

fn reverse(input: Value, _: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let mut items = value::items(&input, cx)?;
    items.reverse();
    Ok(Value::from(items))
}

/// `{{ a | concat: b }}`: the items of the input, then those of the argument as they are. Only
/// the input is flattened.
fn concat(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let Some(tail) = arg(args, 0).as_array() else {
        return Err(Error::argument("concat filter requires an array argument"));
    };
    let mut items = value::items(&input, cx)?;
    items.extend(tail.iter().cloned());
    Ok(Value::from(items))
}

/// What a filter that reads a property of every item does with one item.
enum Step<T> {
    Next(T),
    /// The item has no `[]`, and then the reference's filter answers nil, whatever it had
    /// gathered from the items before.
    NoSubscript,
}

/// The property a filter was asked to read from `item`.
fn read(item: &Value, property: &Value, cx: &mut Context) -> Result<Step<Value>, Error> {
    Ok(value::property(item, property, cx)?.map_or(Step::NoSubscript, Step::Next))
}

/// `{{ items | compact }}` drops the nil items, and `compact: 'key'` the items whose property
/// is nil.
fn compact(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let property = arg(args, 0);
    let mut kept = Vec::new();
    for item in value::items(&input, cx)? {
        let is_nil = if property.is_nil() {
            item.is_nil()
        } else {
            match read(&item, property, cx)? {
                Step::Next(found) => found.is_nil(),
                Step::NoSubscript => return Ok(Value::Nil),
            }
        };
        if !is_nil {
            kept.push(item);
        }
    }
    Ok(Value::from(kept))
}

/// `{{ items | uniq }}` keeps the first of the items that are the same hash key, and
/// `uniq: 'key'` the first of those whose property is. The reference compares what an item
/// stands for (`to_liquid_value`), and reads the property from that as well.
fn uniq(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let property = arg(args, 0);
    let items = value::items(&input, cx)?;
    // Ruby's `uniq` hands back a list of one item without asking its block about the item,
    // so nothing is converted and no property is read.
    if items.len() <= 1 {
        return Ok(Value::from(items));
    }
    let mut seen: HashMap<u64, Vec<Value>> = HashMap::new();
    let mut kept = Vec::new();
    for item in items {
        let plain = value::to_liquid_value(item.clone(), cx)?;
        let key = if property.is_nil() {
            plain
        } else {
            match read(&plain, property, cx)? {
                Step::Next(found) => found,
                Step::NoSubscript => return Ok(Value::Nil),
            }
        };
        let known = seen.entry(value::key_hash(&key)).or_default();
        if !known.iter().any(|other| value::key_eq(other, &key)) {
            known.push(key);
            kept.push(item);
        }
    }
    Ok(Value::from(kept))
}

fn sort(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    sorted(input, arg(args, 0), cx, nil_safe_compare)
}

fn sort_natural(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    sorted(input, arg(args, 0), cx, nil_safe_casecmp)
}

/// How `sort` or `sort_natural` orders two values.
type Compare = fn(&Value, &Value, &mut Context) -> Result<Ordering, Error>;

/// The items in the order of `compare`, or in the order of their `property` when one is
/// given. With a property the reference answers nil unless every item has a `[]`, and it asks
/// that before it reads a property of any.
fn sorted(
    input: Value,
    property: &Value,
    cx: &mut Context,
    compare: Compare,
) -> Result<Value, Error> {
    let items = value::items(&input, cx)?;
    if property.is_nil() {
        return merge_sort(items, &mut |a, b| compare(a, b, cx)).map(Value::from);
    }
    if !items.iter().all(value::has_subscript) {
        return Ok(Value::Nil);
    }
    // The property is read when two items are compared, as the reference's block does, so a
    // single item is never asked for it.
    let sorted = merge_sort(items, &mut |a, b| {
        let left = value::property(a, property, cx)?.unwrap_or(Value::Nil);
        let right = value::property(b, property, cx)?.unwrap_or(Value::Nil);
        compare(&left, &right, cx)
    })?;
    Ok(Value::from(sorted))
}

/// A stable merge sort whose comparison may fail: the first error ends the sort. The standard
/// library's sort takes no fallible comparison, and it may panic on an order that is not
/// total, which a NaN or a host object can give.
///
/// It halves the items and merges as glibc's `qsort` does, which Ruby's `sort` runs on where
/// Liquid is served, so the comparisons happen in the reference's order and items that compare
/// equal keep their places. The recursion is as deep as the logarithm of the length.
fn merge_sort<F>(mut items: Vec<Value>, compare: &mut F) -> Result<Vec<Value>, Error>
where
    F: FnMut(&Value, &Value) -> Result<Ordering, Error>,
{
    if items.len() <= 1 {
        return Ok(items);
    }
    let right = items.split_off(items.len() / 2);
    let left = merge_sort(items, compare)?;
    let right = merge_sort(right, compare)?;
    let mut merged = Vec::with_capacity(left.len().saturating_add(right.len()));
    let (mut left, mut right) = (left.into_iter().peekable(), right.into_iter().peekable());
    while let (Some(a), Some(b)) = (left.peek(), right.peek()) {
        let next = if compare(a, b)? == Ordering::Greater { right.next() } else { left.next() };
        merged.extend(next);
    }
    merged.extend(left);
    merged.extend(right);
    Ok(merged)
}

/// `sort`'s order: Ruby's `<=>`, with nil after everything else. Two values `<=>` has no
/// answer for cannot be sorted.
fn nil_safe_compare(a: &Value, b: &Value, cx: &mut Context) -> Result<Ordering, Error> {
    match value::compare(a, b, cx)? {
        Some(ordering) => Ok(ordering),
        None if a.is_nil() => Ok(Ordering::Greater),
        None if b.is_nil() => Ok(Ordering::Less),
        None => Err(Error::argument("cannot sort values of incompatible types")),
    }
}

/// `sort_natural`'s order: the two values as strings, compared without regard to the case of
/// ASCII letters, with nil after everything else.
fn nil_safe_casecmp(a: &Value, b: &Value, cx: &mut Context) -> Result<Ordering, Error> {
    match (a.is_nil(), b.is_nil()) {
        (true, true) => Ok(Ordering::Equal),
        (true, false) => Ok(Ordering::Greater),
        (false, true) => Ok(Ordering::Less),
        (false, false) => {
            let (left, right) = (value::to_s(a, cx)?, value::to_s(b, cx)?);
            // Ruby's `sort` raises this when its block answers nil, which `casecmp` does for
            // two strings whose encodings cannot be compared.
            casecmp(&left, &right).ok_or_else(|| {
                Error::argument(format!(
                    "comparison of {} with {} failed",
                    a.class_name(),
                    b.class_name()
                ))
            })
        }
    }
}

/// Ruby's `String#casecmp`: character by character, two ASCII characters by their lowercase
/// and any other pair by their bytes, and the shorter string first when one is the start of
/// the other. `None` when the encodings of the two cannot be compared.
fn casecmp(left: &Str, right: &Str) -> Option<Ordering> {
    left.compatible(right)?;
    let (left, right) = (left.chars(), right.chars());
    for (a, b) in left.iter().zip(right.iter()) {
        let ordering = match (a, b) {
            ([a], [b]) if a.is_ascii() && b.is_ascii() => {
                a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase())
            }
            _ => {
                let shared = a.len().min(b.len());
                a.get(..shared).cmp(&b.get(..shared)).then(a.len().cmp(&b.len()))
            }
        };
        if ordering != Ordering::Equal {
            return Some(ordering);
        }
    }
    Some(left.len().cmp(&right.len()))
}

/// What `where`, `reject`, `has`, `find` and `find_index` ask of an item: whether its property
/// is truthy, or equal to the target when one is given.
fn matches(
    item: &Value,
    property: &Value,
    target: &Value,
    cx: &mut Context,
) -> Result<Step<bool>, Error> {
    Ok(match read(item, property, cx)? {
        Step::Next(found) if target.is_nil() => Step::Next(value::truthy(&found)),
        Step::Next(found) => Step::Next(value::loose_eq(&found, target, cx)?),
        Step::NoSubscript => Step::NoSubscript,
    })
}

/// The items that match when `keep` is true, and the others when it is false.
fn select(input: Value, args: &[Value], cx: &mut Context, keep: bool) -> Result<Value, Error> {
    let (property, target) = (arg(args, 0), arg(args, 1));
    let mut selected = Vec::new();
    for item in value::items(&input, cx)? {
        match matches(&item, property, target, cx)? {
            Step::Next(matched) if matched == keep => selected.push(item),
            Step::Next(_) => {}
            Step::NoSubscript => return Ok(Value::Nil),
        }
    }
    Ok(Value::from(selected))
}

fn where_(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    select(input, args, cx, true)
}

fn reject(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    select(input, args, cx, false)
}

/// The first item that matches and its place, reading no item after it. `Step::Next(None)`
/// when none matches.
fn first_match(
    input: Value,
    args: &[Value],
    cx: &mut Context,
) -> Result<Step<Option<(usize, Value)>>, Error> {
    let (property, target) = (arg(args, 0), arg(args, 1));
    for (index, item) in value::items(&input, cx)?.into_iter().enumerate() {
        match matches(&item, property, target, cx)? {
            Step::Next(true) => return Ok(Step::Next(Some((index, item)))),
            Step::Next(false) => {}
            Step::NoSubscript => return Ok(Step::NoSubscript),
        }
    }
    Ok(Step::Next(None))
}

fn has(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    Ok(match first_match(input, args, cx)? {
        Step::Next(found) => Value::Bool(found.is_some()),
        Step::NoSubscript => Value::Nil,
    })
}

fn find(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    Ok(match first_match(input, args, cx)? {
        Step::Next(Some((_, item))) => item,
        Step::Next(None) | Step::NoSubscript => Value::Nil,
    })
}

fn find_index(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    Ok(match first_match(input, args, cx)? {
        Step::Next(Some((index, _))) => Value::from(index),
        Step::Next(None) | Step::NoSubscript => Value::Nil,
    })
}

/// `{{ items | sum }}` adds the items as numbers, and `sum: 'key'` their properties. An item
/// that has no `[]` counts as 0. Integers add exactly, and a float or a decimal string anywhere
/// makes the total a float.
fn sum(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let property = arg(args, 0);
    let mut values = Vec::new();
    for item in value::items(&input, cx)? {
        values.push(if property.is_nil() {
            item
        } else {
            value::property(&item, property, cx)?.unwrap_or(Value::Int(Int::ZERO))
        });
    }
    // The reference iterates what it gathered through a second iterator, which flattens a
    // property that is an array and converts every value once more.
    let mut total = Number::Int(Int::ZERO);
    for value in value::items(&Value::from(values), cx)? {
        total = total.add(&value::to_number(&value, cx)?)?;
    }
    Ok(Value::from(total))
}
