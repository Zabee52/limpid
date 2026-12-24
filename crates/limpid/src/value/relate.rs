//! The relations between values: truth, the three equalities, ordering, containment, and the
//! two tests behind the `empty` and `blank` literals.

use std::cmp::Ordering;
use std::hash::{Hash as _, Hasher};
use std::sync::Arc;

use super::print::inspect_symbol;
use super::{
    Encoding, Int, Value, compare_int_float, find_bytes, float_to_s, is_temporal, temporal_key_eq,
    temporal_key_hash, to_s,
};
use crate::error::{Error, comparison_failed, nesting_too_deep, unmatchable_string};
use crate::render::Context;

/// How deep `==` and `<=>` follow nested arrays and hashes. Two collections that are not one
/// object and differ only below this are an error, `Nesting too deep`, where Ruby would go on
/// until its own stack ran out.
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
        // Ruby asks whether two collections are one object before it reads either.
        (Value::Array(a), Value::Array(b)) if Arc::ptr_eq(a, b) => true,
        (Value::Hash(a), Value::Hash(b)) if Arc::ptr_eq(a, b) => true,
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Ok(false);
            }
            if deeper > MAX_DEPTH {
                return Err(nesting_too_deep());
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
            if deeper > MAX_DEPTH {
                return Err(nesting_too_deep());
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

/// Ruby's `eql?`, which hash keys and `uniq` use. `1`, `1.0` and `"1"` all differ. An object
/// equals only itself, except a time or a date, which is equal to another of the same instant
/// or day.
///
/// Ruby asks whether the two are one object before it looks inside either, so a value is its
/// own key however deep it nests, in one step. Two values that are not one object are compared
/// item by item, without recursion: a list a thousand levels deep is a key like any other.
pub fn key_eq(left: &Value, right: &Value) -> bool {
    key_eq_at(left, right, 0)
}

/// [`key_eq`] for a key looked up while two hashes are compared. `depth` counts hashes used as
/// keys inside hash keys, the one nesting that still recurses, through that lookup. Past the
/// cap such a key equals only itself.
pub(super) fn key_eq_at(left: &Value, right: &Value, depth: usize) -> bool {
    // The pairs still to compare. Most keys are no collection, and then nothing is put here.
    let mut pending = Vec::new();
    let mut pair = Some((left, right));
    while let Some((left, right)) = pair {
        if !key_eq_step(left, right, depth, &mut pending) {
            return false;
        }
        pair = pending.pop();
    }
    true
}

/// Compares one pair, leaving the items of two collections in `pending`.
fn key_eq_step<'a>(
    left: &'a Value,
    right: &'a Value,
    depth: usize,
    pending: &mut Vec<(&'a Value, &'a Value)>,
) -> bool {
    match (left, right) {
        (Value::Nil, Value::Nil) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Int(a), Value::Int(b)) => a == b,
        // `-0.0` is the key `0.0` is. A NaN equals nothing, itself included, and Ruby finds
        // one again only as the same object, which here is the same bits.
        (Value::Float(a), Value::Float(b)) => a == b || a.to_bits() == b.to_bits(),
        (Value::Str(a), Value::Str(b)) => a.equals(b),
        (Value::Symbol(a), Value::Symbol(b)) => a == b,
        (Value::Range(a), Value::Range(b)) => a == b,
        (Value::Array(a), Value::Array(b)) if Arc::ptr_eq(a, b) => true,
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return false;
            }
            pending.extend(a.iter().zip(b.iter()));
            true
        }
        (Value::Hash(a), Value::Hash(b)) if Arc::ptr_eq(a, b) => true,
        (Value::Hash(a), Value::Hash(b)) => {
            if a.len() != b.len() || depth >= MAX_DEPTH {
                return false;
            }
            for (key, x) in a.iter() {
                match b.get_at(key, depth.saturating_add(1)) {
                    Some(y) => pending.push((x, y)),
                    None => return false,
                }
            }
            true
        }
        (Value::Object(a), Value::Object(b)) => Arc::ptr_eq(a, b) || temporal_key_eq(left, right),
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
        // The two zeros are one key.
        Value::Float(f) => (if *f == 0.0 { 0.0 } else { *f }).to_bits().hash(hasher),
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
        Value::Object(object) => {
            if !temporal_key_hash(value, hasher) {
                (Arc::as_ptr(object) as *const () as usize).hash(hasher);
            }
        }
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
    Ok(match (left, right) {
        (Value::Object(a), _) => a.compare(right, cx)?,
        // Ruby's numbers and strings ask an operand they do not know to coerce them, which a
        // time and a date refuse: `5 <=> date` is nil where `date <=> 5` is not.
        (_, Value::Object(_)) if is_temporal(right) => None,
        (_, Value::Object(b)) => b.compare(left, cx)?.map(Ordering::reverse),
        (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
        (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
        (Value::Int(a), Value::Float(b)) => compare_int_float(a, *b),
        (Value::Float(a), Value::Int(b)) => compare_int_float(b, *a).map(Ordering::reverse),
        (Value::Str(a), Value::Str(b)) => Some(a.compare(b)),
        (Value::Symbol(a), Value::Symbol(b)) => Some(a.cmp(b)),
        (Value::Nil, Value::Nil) => Some(Ordering::Equal),
        (Value::Bool(a), Value::Bool(b)) => (a == b).then_some(Ordering::Equal),
        (Value::Array(a), Value::Array(b)) if Arc::ptr_eq(a, b) => Some(Ordering::Equal),
        (Value::Array(a), Value::Array(b)) => {
            if depth >= MAX_DEPTH {
                return Err(nesting_too_deep());
            }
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
/// with one of those the answer is false, as it is with a host's object that has no order
/// with the other side. Numbers, strings, times and dates all have the operator, and two of
/// them without an order are an error: a number against a string, a number against a time.
pub fn order(left: &Value, right: &Value, op: OrderOp, cx: &mut Context) -> Result<bool, Error> {
    let comparable = |value: &Value| {
        matches!(value, Value::Int(_) | Value::Float(_) | Value::Str(_) | Value::Object(_))
    };
    if !comparable(left) || !comparable(right) {
        return Ok(false);
    }
    let drop = |value: &Value| matches!(value, Value::Object(_)) && !is_temporal(value);
    // Liquid makes its own argument error of a Ruby one raised by the operator, where `==`
    // lets it through as it is.
    let ordering = compare(left, right, cx).map_err(Error::liquid_argument)?;
    match ordering {
        Some(ordering) => Ok(op.holds(ordering)),
        None if drop(left) || drop(right) => Ok(false),
        // A NaN compares false with everything, and raises nothing.
        None if is_number(left) && is_number(right) => Ok(false),
        None => Err(cannot_compare(left, right)),
    }
}

/// The error Ruby raises when it is asked to order two values that have no order: by `<` and
/// its relatives in a condition, and by a sort whose block has no answer for two items.
pub fn cannot_compare(left: &Value, right: &Value) -> Error {
    comparison_failed(left.class_name(), &comparison_operand(right))
}

/// Ruby's `sort` with a block: a stable merge sort whose comparison may fail: the first error ends the sort. The standard
/// library's sort takes no fallible comparison, and it may panic on an order that is not
/// total, which a NaN or a host object can give.
///
/// Ruby's `sort` is the C library's `qsort_r`, so where it leaves items that compare equal
/// depends on the platform. glibc's is this merge sort: halve, sort both halves, and merge
/// taking the left item unless it is greater. Apple's is not stable for longer lists. This
/// follows glibc, the library of the Linux servers Liquid runs on: equal items keep their
/// places, and the comparisons happen in the same order. The recursion is as deep as the
/// logarithm of the length.
pub fn sort_by<F>(mut items: Vec<Value>, compare: &mut F) -> Result<Vec<Value>, Error>
where
    F: FnMut(&Value, &Value) -> Result<Ordering, Error>,
{
    if items.len() <= 1 {
        return Ok(items);
    }
    let right = items.split_off(items.len() / 2);
    let left = sort_by(items, compare)?;
    let right = sort_by(right, compare)?;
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

fn is_number(value: &Value) -> bool {
    matches!(value, Value::Int(_) | Value::Float(_))
}

/// How Ruby names the right operand of a failed comparison: by its `inspect` when Ruby keeps
/// the value in the reference itself, which is nil, a boolean, a symbol, a float and an
/// integer that fits a machine word less two bits, and by its class otherwise.
fn comparison_operand(value: &Value) -> String {
    const FIXNUM_MAX: i64 = (1 << 62) - 1;
    match value {
        Value::Nil => "nil".to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Symbol(name) => inspect_symbol(name),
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
/// array, a hash, a range, or an object that answers `contains` or is a collection. A range
/// contains a number within it and, under `RenderOptions::active_support`, a range within it.
pub fn contains(left: &Value, right: &Value, cx: &mut Context) -> Result<bool, Error> {
    if !truthy(left) || !truthy(right) {
        return Ok(false);
    }
    match left {
        Value::Str(haystack) => {
            let needle = to_s(right, cx)?;
            // Ruby's `include?`. Two strings whose encodings cannot be joined are searched
            // as bytes, broken or not: the reference falls back to that.
            Ok(match haystack.find(&needle) {
                Ok(found) => found.is_some(),
                Err(_) => find_bytes(haystack.as_bytes(), needle.as_bytes()).is_some(),
            })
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
                // ActiveSupport's `Range#include?` takes a range and answers Ruby's `cover?`:
                // one that does not run backwards, starts within this one and does not end
                // past it. Ruby's own `include?` finds no range in a range.
                Value::Range(inner) if cx.active_support() => {
                    let Some(last) = &inner.end else {
                        // Only an endless range holds an endless one, and one that leaves its
                        // end out does not hold one that keeps it.
                        return Ok(range.end.is_none()
                            && within(&inner.begin)
                            && (inner.exclusive || !range.exclusive));
                    };
                    let backwards =
                        if inner.exclusive { inner.begin >= *last } else { inner.begin > *last };
                    // What the inner range ends on, and whether that may be this one's end:
                    // `1...10` holds `1..9` and not `1..10`, `1..10` holds `1...11`.
                    let last = if inner.exclusive && !range.exclusive {
                        last.sub(&Int::ONE).unwrap_or_else(|_| last.clone())
                    } else {
                        last.clone()
                    };
                    let ends_within = range.end.as_ref().is_none_or(|end| {
                        if range.exclusive && !inner.exclusive { last < *end } else { last <= *end }
                    });
                    !backwards && within(&inner.begin) && ends_within
                }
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
///
/// Liquid's own test of a string is `/\A\s*\z/`, whose white space is ASCII's in every
/// encoding. Under `RenderOptions::active_support` it is ActiveSupport's `blank?`,
/// `/\A[[:space:]]*\z/`, which in UTF-8 is Unicode's: a no-break space and an ideographic
/// space are blank, and a zero-width space is not. Either expression refuses a string that is
/// not text in its encoding, with an error no filter stands by to make Liquid's.
pub fn is_blank(value: &Value, cx: &mut Context) -> Result<bool, Error> {
    Ok(match value {
        Value::Nil | Value::Bool(false) => true,
        // One pass says both that the bytes are text and what the text is. Unicode's white
        // space is the standard library's, which a test below holds to Ruby's `[[:space:]]`.
        Value::Str(s) if cx.active_support() && s.encoding() == Encoding::Utf8 => {
            match s.as_str() {
                Some(text) => text.chars().all(char::is_whitespace),
                None => return Err(unmatchable_string(s.encoding().name())),
            }
        }
        Value::Str(s) if s.is_valid() => s.as_bytes().iter().all(|&b| super::is_space_byte(b)),
        Value::Str(s) => return Err(unmatchable_string(s.encoding().name())),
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
    fn the_sort_is_stable_and_stops_at_the_first_error() {
        let items: Vec<Value> = [3, 1, 2, 1, 3, 2, 1].into_iter().map(Value::from).collect();
        // Odd and even numbers compare equal, so each kind keeps its order.
        let parity = |value: &Value| value.as_int().and_then(Int::as_i64).unwrap() % 2;
        let sorted = sort_by(items.clone(), &mut |a, b| Ok(parity(a).cmp(&parity(b)))).unwrap();
        let sorted: Vec<i64> =
            sorted.iter().map(|v| v.as_int().unwrap().as_i64().unwrap()).collect();
        assert_eq!(sorted, [2, 2, 3, 1, 1, 3, 1]);

        let mut asked = 0;
        let failed = sort_by(items.clone(), &mut |_, _| {
            asked += 1;
            if asked == 3 { Err(Error::argument("stop")) } else { Ok(Ordering::Less) }
        });
        assert_eq!(failed.unwrap_err().message(), "stop");
        assert_eq!(asked, 3);

        // An order that contradicts itself still ends, with every item kept.
        let mut flip = false;
        let shuffled = sort_by(items, &mut |_, _| {
            flip = !flip;
            Ok(if flip { Ordering::Greater } else { Ordering::Less })
        });
        assert_eq!(shuffled.unwrap().len(), 7);
    }
    use crate::{Environment, ParseOptions, RenderOptions};

    /// `leaf` wrapped in `levels` arrays, each a new allocation.
    fn nested(leaf: i64, levels: usize) -> Value {
        (0..levels).fold(Value::from(leaf), |inner, _| Value::array([inner]))
    }

    #[test]
    fn a_key_is_compared_however_deep_it_nests() {
        let deep = nested(1, 5000);
        assert!(key_eq(&deep, &deep));
        assert!(key_eq(&deep, &nested(1, 5000)));
        assert!(!key_eq(&deep, &nested(2, 5000)));
        assert!(!key_eq(&deep, &nested(1, 4999)));
        assert_eq!(key_hash(&deep), key_hash(&nested(1, 5000)));
        // A hash finds such a key, and keeps one entry for two that are equal.
        let mut hash = super::super::Hash::new();
        hash.insert(deep.clone(), Value::from(1));
        hash.insert(nested(1, 5000), Value::from(2));
        assert_eq!(hash.len(), 1);
        assert!(hash.contains_key(&deep));
        let inside = Value::hash([("k", nested(1, 5000))]);
        assert!(key_eq(&inside, &Value::hash([("k", nested(1, 5000))])));
        assert!(!key_eq(&inside, &Value::hash([("k", nested(2, 5000))])));
    }

    #[test]
    fn the_two_zeros_are_one_key_and_a_nan_is_its_own() {
        let (zero, negative) = (Value::from(0.0), Value::from(-0.0));
        assert!(key_eq(&zero, &negative));
        assert_eq!(key_hash(&zero), key_hash(&negative));
        assert!(key_eq(&Value::from(f64::NAN), &Value::from(f64::NAN)));
        assert!(!key_eq(&zero, &Value::from(0)));
    }

    #[test]
    fn equality_and_order_past_the_depth_cap_are_one_object_or_an_error() {
        let env = Environment::builder().build();
        let mut cx =
            Context::new(env, ParseOptions::default(), Value::Nil, RenderOptions::default());
        let deep = nested(1, MAX_DEPTH + 10);
        assert!(loose_eq(&deep, &deep, &mut cx).unwrap());
        assert_eq!(compare(&deep, &deep, &mut cx).unwrap(), Some(Ordering::Equal));
        let other = nested(1, MAX_DEPTH + 10);
        assert_eq!(loose_eq(&deep, &other, &mut cx).unwrap_err().message(), "Nesting too deep");
        assert_eq!(compare(&deep, &other, &mut cx).unwrap_err().message(), "Nesting too deep");
        // Within the cap two lists are compared item by item.
        let (a, b) = (nested(1, MAX_DEPTH), nested(1, MAX_DEPTH));
        assert!(loose_eq(&a, &b, &mut cx).unwrap());
        assert_eq!(compare(&a, &nested(2, MAX_DEPTH), &mut cx).unwrap(), Some(Ordering::Less));
    }

    #[test]
    fn blank_is_white_space_and_refuses_what_is_not_text() {
        let env = Environment::builder().build();
        let context = |active_support| {
            let options = RenderOptions { active_support, ..RenderOptions::default() };
            Context::new(env.clone(), ParseOptions::default(), Value::Nil, options)
        };
        let unicode = ["\u{a0}", "\u{85}", "\u{2028}", "\u{3000}", " \u{1680}\u{200a}\u{205f}"];
        let bytes = |text: &[u8], encoding| Value::Str(crate::Str::from_bytes(text, encoding));
        for active_support in [false, true] {
            let mut cx = context(active_support);
            assert!(is_blank(&Value::str(" \t\r\n\u{b}\u{c}"), &mut cx).unwrap());
            // Liquid's own test knows ASCII's white space alone, and ActiveSupport's knows
            // Unicode's in a UTF-8 string.
            for space in unicode {
                let blank = is_blank(&Value::str(space), &mut cx).unwrap();
                assert_eq!(blank, active_support, "{space:?}");
            }
            for other in [" \0", "\u{200b}", "\u{180e}", "\u{feff}", "\u{1c}"] {
                assert!(!is_blank(&Value::str(other), &mut cx).unwrap(), "{other:?}");
            }
            // In a string of bytes only ASCII's white space is, either way.
            let no_break_space = bytes("\u{a0}".as_bytes(), crate::Encoding::Binary);
            assert!(!is_blank(&no_break_space, &mut cx).unwrap());
            assert!(is_blank(&bytes(b" \t", crate::Encoding::Binary), &mut cx).unwrap());
            assert!(!is_blank(&bytes(b" \xff", crate::Encoding::Binary), &mut cx).unwrap());
            // A string that is not text in its encoding is refused, either way.
            let error = is_blank(&bytes(b" \xff", crate::Encoding::Utf8), &mut cx).unwrap_err();
            assert_eq!(error.cause_class(), Some("ArgumentError"));
            assert_eq!(error.cause(), Some("invalid byte sequence in UTF-8"));
            let error = is_blank(&bytes(b" \xff", crate::Encoding::UsAscii), &mut cx).unwrap_err();
            assert_eq!(error.cause(), Some("invalid byte sequence in US-ASCII"));
        }
        // Unicode's white space is the standard library's list, which has to be the 25
        // characters of Ruby's `[[:space:]]`: a toolchain whose list differs fails here.
        let spaces: Vec<char> = ('\0'..=char::MAX).filter(|c| c.is_whitespace()).collect();
        let ruby = "\t\n\u{b}\u{c}\r \u{85}\u{a0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\
            \u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200a}\u{2028}\u{2029}\u{202f}\
            \u{205f}\u{3000}";
        assert_eq!(spaces, ruby.chars().collect::<Vec<char>>());
    }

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
