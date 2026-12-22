//! The relations between values: truth, the three equalities, ordering, containment, and the
//! two tests behind the `empty` and `blank` literals.

use std::cmp::Ordering;
use std::hash::{Hash as _, Hasher};
use std::sync::Arc;

use super::{Int, Value, compare_int_float, float_to_s, to_s};
use crate::error::{Error, comparison_failed};
use crate::render::Context;

/// How deep the relations follow nested arrays and hashes before they give up.
const MAX_DEPTH: usize = 256;

/// Liquid's truth: everything but nil and false.
pub fn truthy(value: &Value) -> bool {
    !matches!(value, Value::Nil | Value::Bool(false))
}

/// Ruby's `==`, which conditions, `where` and `contains` use. `1 == 1.0` holds.
pub fn loose_eq(left: &Value, right: &Value, cx: &mut Context) -> Result<bool, Error> {
    loose_eq_at(left, right, cx, 0)
}

fn loose_eq_at(left: &Value, right: &Value, cx: &mut Context, depth: usize) -> Result<bool, Error> {
    if depth > MAX_DEPTH {
        return Ok(false);
    }
    let deeper = depth.saturating_add(1);
    Ok(match (left, right) {
        (Value::Object(a), _) => match a.equals(right, cx)? {
            Some(equal) => equal,
            None => matches!(right, Value::Object(b) if Arc::ptr_eq(a, b)),
        },
        // Ruby's numbers and strings hand `==` to an operand they do not know.
        (Value::Int(_) | Value::Float(_) | Value::Str(_), Value::Object(b)) => {
            b.equals(left, cx)?.unwrap_or(false)
        }
        (Value::Nil, Value::Nil) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a == b,
        (Value::Int(a), Value::Float(b)) | (Value::Float(b), Value::Int(a)) => {
            compare_int_float(a, *b) == Some(Ordering::Equal)
        }
        (Value::Str(a), Value::Str(b)) => a.equals(b),
        (Value::Symbol(a), Value::Symbol(b)) => a == b,
        (Value::Range(a), Value::Range(b)) => a == b,
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Ok(false);
            }
            for (x, y) in a.iter().zip(b.iter()) {
                if !loose_eq_at(x, y, cx, deeper)? {
                    return Ok(false);
                }
            }
            true
        }
        (Value::Hash(a), Value::Hash(b)) => {
            if a.len() != b.len() {
                return Ok(false);
            }
            for (key, x) in a.iter() {
                match b.get(key) {
                    Some(y) if loose_eq_at(x, y, cx, deeper)? => {}
                    _ => return Ok(false),
                }
            }
            true
        }
        _ => false,
    })
}

/// Ruby's `eql?`, which hash keys and `uniq` use. `1`, `1.0` and `"1"` all differ, and an
/// object equals only itself.
pub fn key_eq(left: &Value, right: &Value) -> bool {
    key_eq_at(left, right, 0)
}

fn key_eq_at(left: &Value, right: &Value, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    let deeper = depth.saturating_add(1);
    match (left, right) {
        (Value::Nil, Value::Nil) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a.to_bits() == b.to_bits(),
        (Value::Str(a), Value::Str(b)) => a.equals(b),
        (Value::Symbol(a), Value::Symbol(b)) => a == b,
        (Value::Range(a), Value::Range(b)) => a == b,
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| key_eq_at(x, y, deeper))
        }
        (Value::Hash(a), Value::Hash(b)) => {
            a.len() == b.len()
                && a.iter().all(|(key, x)| b.get(key).is_some_and(|y| key_eq_at(x, y, deeper)))
        }
        (Value::Object(a), Value::Object(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// The hash that goes with [`key_eq`]: values that are key-equal hash alike.
pub fn key_hash(value: &Value) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    feed(value, &mut hasher, 0);
    hasher.finish()
}

fn feed(value: &Value, hasher: &mut impl Hasher, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    let deeper = depth.saturating_add(1);
    std::mem::discriminant(value).hash(hasher);
    match value {
        Value::Nil => {}
        Value::Bool(b) => b.hash(hasher),
        Value::Int(n) => n.hash(hasher),
        Value::Float(f) => f.to_bits().hash(hasher),
        Value::Str(s) => s.as_bytes().hash(hasher),
        Value::Symbol(name) => name.hash(hasher),
        Value::Range(range) => {
            range.begin.hash(hasher);
            range.end.hash(hasher);
            range.exclusive.hash(hasher);
        }
        Value::Array(items) => items.iter().for_each(|item| feed(item, hasher, deeper)),
        // Entry order does not matter to hash equality, so it must not matter here: each entry
        // is hashed on its own and the sum is fed. Hashes that differ must still hash apart,
        // or `uniq` over many of them compares every pair.
        Value::Hash(hash) => {
            let mut entries = 0u64;
            for (key, value) in hash.iter() {
                let mut entry = std::collections::hash_map::DefaultHasher::new();
                feed(key, &mut entry, deeper);
                feed(value, &mut entry, deeper);
                entries = entries.wrapping_add(entry.finish());
            }
            hash.len().hash(hasher);
            entries.hash(hasher);
        }
        Value::Object(object) => (Arc::as_ptr(object) as *const () as usize).hash(hasher),
    }
}

/// Ruby's `<=>`, which `sort` and the ordering operators use. `None` when the two values have
/// no order.
pub fn compare(left: &Value, right: &Value, cx: &mut Context) -> Result<Option<Ordering>, Error> {
    compare_at(left, right, cx, 0)
}

fn compare_at(
    left: &Value,
    right: &Value,
    cx: &mut Context,
    depth: usize,
) -> Result<Option<Ordering>, Error> {
    if depth > MAX_DEPTH {
        return Ok(None);
    }
    Ok(match (left, right) {
        (Value::Object(a), _) => a.compare(right, cx)?,
        (_, Value::Object(b)) => b.compare(left, cx)?.map(Ordering::reverse),
        (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
        (Value::Int(a), Value::Float(b)) => compare_int_float(a, *b),
        (Value::Float(a), Value::Int(b)) => compare_int_float(b, *a).map(Ordering::reverse),
        (Value::Str(a), Value::Str(b)) => Some(a.as_bytes().cmp(b.as_bytes())),
        (Value::Symbol(a), Value::Symbol(b)) => Some(a.cmp(b)),
        (Value::Nil, Value::Nil) => Some(Ordering::Equal),
        (Value::Bool(a), Value::Bool(b)) => (a == b).then_some(Ordering::Equal),
        (Value::Array(a), Value::Array(b)) => {
            for (x, y) in a.iter().zip(b.iter()) {
                match compare_at(x, y, cx, depth.saturating_add(1))? {
                    Some(Ordering::Equal) => {}
                    other => return Ok(other),
                }
            }
            Some(a.len().cmp(&b.len()))
        }
        (Value::Hash(_), Value::Hash(_)) | (Value::Range(_), Value::Range(_)) => {
            loose_eq_at(left, right, cx, depth)?.then_some(Ordering::Equal)
        }
        _ => None,
    })
}

/// The ordering operators of a condition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderOp {
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

impl OrderOp {
    fn holds(self, ordering: Ordering) -> bool {
        match self {
            OrderOp::Less => ordering == Ordering::Less,
            OrderOp::LessOrEqual => ordering != Ordering::Greater,
            OrderOp::Greater => ordering == Ordering::Greater,
            OrderOp::GreaterOrEqual => ordering != Ordering::Less,
        }
    }
}

/// `<`, `<=`, `>` and `>=` as a condition applies them. Ruby sends the operator only when both
/// sides have it, which leaves out nil, booleans, arrays and (by Liquid's own rule) hashes:
/// with one of those the answer is false. A number against a string is an error.
pub fn order(left: &Value, right: &Value, op: OrderOp, cx: &mut Context) -> Result<bool, Error> {
    let comparable = |value: &Value| {
        matches!(value, Value::Int(_) | Value::Float(_) | Value::Str(_) | Value::Object(_))
    };
    if !comparable(left) || !comparable(right) {
        return Ok(false);
    }
    match compare(left, right, cx)? {
        Some(ordering) => Ok(op.holds(ordering)),
        None if matches!(left, Value::Object(_)) || matches!(right, Value::Object(_)) => Ok(false),
        // A NaN compares false with everything, and raises nothing.
        None if is_number(left) && is_number(right) => Ok(false),
        None => Err(cannot_compare(left, right)),
    }
}

/// The error Ruby raises when it is asked to order two values that have no order: by `<` and
/// its relatives in a condition, and by a sort whose block has no answer for two items.
pub(crate) fn cannot_compare(left: &Value, right: &Value) -> Error {
    comparison_failed(left.class_name(), &comparison_operand(right))
}

fn is_number(value: &Value) -> bool {
    matches!(value, Value::Int(_) | Value::Float(_))
}

/// How Ruby names the right operand of a failed comparison: a number that fits a machine word
/// by its text, anything else by its class.
fn comparison_operand(value: &Value) -> String {
    const FIXNUM_MAX: i64 = (1 << 62) - 1;
    match value {
        Value::Int(n)
            if n.as_i64().is_some_and(|n| (-FIXNUM_MAX - 1..=FIXNUM_MAX).contains(&n)) =>
        {
            n.to_string()
        }
        Value::Float(f) => float_to_s(*f),
        other => other.class_name().to_string(),
    }
}

/// The `contains` operator. False unless both sides are truthy and the left is a string, an
/// array, a hash, a range, or an object that answers `contains` or is a collection.
pub fn contains(left: &Value, right: &Value, cx: &mut Context) -> Result<bool, Error> {
    if !truthy(left) || !truthy(right) {
        return Ok(false);
    }
    match left {
        Value::Str(haystack) => {
            let needle = to_s(right, cx)?;
            Ok(find_bytes(haystack.as_bytes(), needle.as_bytes()).is_some())
        }
        Value::Array(items) => {
            for item in items.iter() {
                if loose_eq(item, right, cx)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Value::Hash(hash) => Ok(hash.contains_key(right)),
        Value::Range(range) => {
            let within = |n: &Int| {
                *n >= range.begin
                    && range
                        .end
                        .as_ref()
                        .is_none_or(|end| if range.exclusive { n < end } else { n <= end })
            };
            Ok(match right {
                Value::Int(n) => within(n),
                Value::Float(f) => Int::from_f64(f.floor()).is_some_and(|floor| {
                    let ceil = Int::from_f64(f.ceil()).unwrap_or_else(|| floor.clone());
                    floor >= range.begin
                        && range.end.as_ref().is_none_or(|end| {
                            if range.exclusive {
                                compare_int_float(end, *f) == Some(Ordering::Greater)
                            } else {
                                ceil <= *end
                            }
                        })
                }),
                _ => false,
            })
        }
        Value::Object(host) => {
            if let Some(found) = host.contains(right, cx)? {
                return Ok(found);
            }
            // Ruby's `Enumerable#include?`: each item against the right side, with `==`.
            for item in host.slice(0, None, cx)?.unwrap_or_default() {
                if loose_eq(&item, right, cx)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        _ => Ok(false),
    }
}

/// The first place `needle` occurs in `haystack`.
pub fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// What `== empty` and the `default` filter test: a string, array or hash with nothing in it, or
/// an object that says it is empty. Nil is not empty.
pub fn is_empty(value: &Value, cx: &mut Context) -> Result<bool, Error> {
    Ok(match value {
        Value::Str(s) => s.is_empty(),
        Value::Array(items) => items.is_empty(),
        Value::Hash(hash) => hash.is_empty(),
        Value::Object(host) => host.is_empty(cx)?.unwrap_or(false),
        _ => false,
    })
}

/// What `== blank` tests: nil, false, a string of only whitespace, an empty array or hash, or
/// an object that says it is blank or, when it does not say, empty.
pub fn is_blank(value: &Value, cx: &mut Context) -> Result<bool, Error> {
    Ok(match value {
        Value::Nil | Value::Bool(false) => true,
        Value::Str(s) => match s.as_str() {
            Some(text) => text.chars().all(char::is_whitespace),
            None => s.as_bytes().iter().all(|&b| super::is_space_byte(b)),
        },
        Value::Array(items) => items.is_empty(),
        Value::Hash(hash) => hash.is_empty(),
        Value::Object(host) => match host.is_blank(cx)? {
            Some(blank) => blank,
            None => host.is_empty(cx)?.unwrap_or(false),
        },
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_hashes_by_its_entries_in_any_order() {
        let ab = Value::hash([("a", Value::from(1)), ("b", Value::from(2))]);
        let ba = Value::hash([("b", Value::from(2)), ("a", Value::from(1))]);
        let other = Value::hash([("a", Value::from(1)), ("b", Value::from(3))]);
        assert!(key_eq(&ab, &ba));
        assert_eq!(key_hash(&ab), key_hash(&ba));
        assert!(!key_eq(&ab, &other));
        assert_ne!(key_hash(&ab), key_hash(&other));
    }
}
