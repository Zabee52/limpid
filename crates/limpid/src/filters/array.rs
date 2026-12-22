//! Array filters: `size`, `first`, `last`, `join`, `map`, `reverse`, `concat`, `compact`,
//! `uniq`, `sort`, `sort_natural`, `where`, `reject`, `has`, `find`, `find_index` and `sum`.
//!
//! Each filter turns its input into a list once, with `value::items`: the reference's
//! `InputIterator`. A host collection is therefore asked for its items once per call.

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::error::Error;
use crate::filters::{Arity, arg};
use crate::value::{self, Encoding, Int, Number, Str, Value};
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

/// How `sort` or `sort_natural` orders two values. `None` is a comparison without an answer,
/// which Ruby's `sort` refuses, naming the two items it was comparing.
type Compare = fn(&Value, &Value, &mut Context) -> Result<Option<Ordering>, Error>;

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
    let by_property = !property.is_nil();
    if by_property && !items.iter().all(value::has_subscript) {
        return Ok(Value::Nil);
    }
    let sorted = merge_sort(items, &mut |a, b| {
        let ordering = if by_property {
            // The property is read when two items are compared, as the reference's block
            // does, so a single item is never asked for it.
            let left = value::property(a, property, cx)?.unwrap_or(Value::Nil);
            let right = value::property(b, property, cx)?.unwrap_or(Value::Nil);
            compare(&left, &right, cx)?
        } else {
            compare(a, b, cx)?
        };
        ordering.ok_or_else(|| value::cannot_compare(a, b))
    })?;
    Ok(Value::from(sorted))
}

/// A stable merge sort whose comparison may fail: the first error ends the sort. The standard
/// library's sort takes no fallible comparison, and it may panic on an order that is not
/// total, which a NaN or a host object can give.
///
/// Ruby's `sort` is the C library's `qsort_r`, so where it leaves items that compare equal
/// depends on the platform. glibc's is this merge sort: halve, sort both halves, and merge
/// taking the left item unless it is greater. Apple's is not stable for longer lists. This
/// follows glibc, the library of the Linux servers Liquid runs on: equal items keep their
/// places, and the comparisons happen in the same order. The recursion is as deep as the
/// logarithm of the length.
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
fn nil_safe_compare(a: &Value, b: &Value, cx: &mut Context) -> Result<Option<Ordering>, Error> {
    match value::compare(a, b, cx)? {
        Some(ordering) => Ok(Some(ordering)),
        None if a.is_nil() => Ok(Some(Ordering::Greater)),
        None if b.is_nil() => Ok(Some(Ordering::Less)),
        None => Err(Error::argument("cannot sort values of incompatible types")),
    }
}

/// `sort_natural`'s order: the two values as strings, compared without regard to the case of
/// ASCII letters, with nil after everything else. Two strings whose encodings cannot be
/// compared have no answer.
fn nil_safe_casecmp(a: &Value, b: &Value, cx: &mut Context) -> Result<Option<Ordering>, Error> {
    Ok(match (a.is_nil(), b.is_nil()) {
        (true, true) => Some(Ordering::Equal),
        (true, false) => Some(Ordering::Greater),
        (false, true) => Some(Ordering::Less),
        (false, false) => casecmp(&value::to_s(a, cx)?, &value::to_s(b, cx)?),
    })
}

/// Ruby's `String#casecmp`: character by character, two ASCII characters by their lowercase
/// and any other pair by their bytes, and the shorter string first when one is the start of
/// the other. `None` when the encodings of the two cannot be compared.
fn casecmp(left: &Str, right: &Str) -> Option<Ordering> {
    left.compatible(right)?;
    let broken = |text: &Str| text.encoding() == Encoding::Utf8 && text.as_str().is_none();
    if broken(left) || broken(right) {
        return Some(casecmp_chars(&left.chars(), &right.chars()));
    }
    // Where every character is one byte or valid UTF-8, the characters order as their bytes
    // do, so the bytes are compared in place, without being split into characters first.
    let left = left.as_bytes().iter().map(u8::to_ascii_lowercase);
    let right = right.as_bytes().iter().map(u8::to_ascii_lowercase);
    Some(left.cmp(right))
}

/// [`casecmp`] for a string that is not valid UTF-8, in which a byte that belongs to no
/// character is a character of its own.
fn casecmp_chars(left: &[&[u8]], right: &[&[u8]]) -> Ordering {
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
            return ordering;
        }
    }
    left.len().cmp(&right.len())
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

/// The first item that matches and its place. No item after it is read, and none is converted
/// before it is reached. `Step::Next(None)` when none matches.
fn first_match(
    input: Value,
    args: &[Value],
    cx: &mut Context,
) -> Result<Step<Option<(usize, Value)>>, Error> {
    let (property, target) = (arg(args, 0), arg(args, 1));
    let found = value::find_item(&input, cx, |index, item, cx| {
        Ok(match matches(&item, property, target, cx)? {
            Step::Next(true) => Some(Step::Next(Some((index, item)))),
            Step::Next(false) => None,
            Step::NoSubscript => Some(Step::NoSubscript),
        })
    })?;
    Ok(found.unwrap_or(Step::Next(None)))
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering as Atomic};

    use super::*;
    use crate::value::Object;
    use crate::{Environment, ParseOptions, RenderOptions};

    fn book(rank: i64, title: &str) -> Value {
        Value::hash([("rank", Value::from(rank)), ("title", Value::str(title))])
    }

    /// A host collection that counts how often it is asked for its items.
    #[derive(Debug)]
    struct Shelf {
        asked: Arc<AtomicUsize>,
        items: Vec<Value>,
    }

    impl Object for Shelf {
        fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
            Ok(None)
        }

        fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
            Ok(Str::new("Shelf"))
        }

        fn slice(
            &self,
            from: usize,
            to: Option<usize>,
            _cx: &mut Context,
        ) -> Result<Option<Vec<Value>>, Error> {
            assert_eq!((from, to), (0, None), "a filter asks for every item");
            self.asked.fetch_add(1, Atomic::SeqCst);
            Ok(Some(self.items.clone()))
        }
    }

    fn render(source: &str, globals: &Value) -> String {
        let env = Environment::builder().build();
        let template = env.parse(source, &ParseOptions::default()).unwrap();
        String::from_utf8(template.render(globals, RenderOptions::default()).unwrap().output)
            .unwrap()
    }

    #[test]
    fn a_host_collection_is_listed_once_per_filter_call() {
        let cases = [
            ("{{ shelf | reverse | map: 'title' | join }}", "c a b"),
            ("{{ shelf | concat: more | size }}", "5"),
            ("{{ shelf | compact | size }}", "3"),
            ("{{ shelf | compact: 'title' | size }}", "3"),
            ("{{ shelf | uniq | size }}", "3"),
            ("{{ shelf | uniq: 'rank' | map: 'title' | join }}", "b a"),
            ("{{ shelf | sort: 'rank' | map: 'title' | join }}", "a b c"),
            ("{{ shelf | sort_natural: 'title' | map: 'title' | join }}", "a b c"),
            ("{{ shelf | sort_natural | size }}", "3"),
            ("{{ shelf | map: 'title' | join: ',' }}", "b,a,c"),
            ("{{ shelf | sum: 'rank' }}", "5"),
            ("{{ shelf | join: '/' | size }}", "77"),
            ("{{ shelf | where: 'rank', 2 | map: 'title' | join }}", "b c"),
            ("{{ shelf | reject: 'rank', 2 | map: 'title' | join }}", "a"),
            ("{{ shelf | find: 'rank', 1 | map: 'title' }}", "a"),
            ("{{ shelf | find_index: 'rank', 1 }}", "1"),
            ("{{ shelf | has: 'rank', 1 }}", "true"),
            ("{{ shelf | has: 'rank', 7 }}", "false"),
        ];
        for (source, expected) in cases {
            let asked = Arc::new(AtomicUsize::new(0));
            let items = vec![book(2, "b"), book(1, "a"), book(2, "c")];
            let globals = Value::hash([
                ("shelf", Value::object(Shelf { asked: asked.clone(), items })),
                ("more", Value::array([Value::from(1), Value::from(2)])),
            ]);
            assert_eq!(render(source, &globals), expected, "{source}");
            assert_eq!(asked.load(Atomic::SeqCst), 1, "{source}");
        }
    }

    #[test]
    fn an_item_without_a_subscript_ends_a_filter_when_it_is_reached() {
        let globals = Value::hash([(
            "items",
            Value::array([book(1, "a"), book(2, "b"), Value::Nil, book(3, "c")]),
        )]);
        let cases = [
            // `find`, `find_index` and `has` stop at the first match and never see the nil.
            ("{{ items | find: 'rank', 2 | map: 'title' }}", "b"),
            ("{{ items | find_index: 'rank', 2 }}", "1"),
            ("{{ items | has: 'rank', 2 }}", "true"),
            // Past it they answer nil, as the filters that read every item do.
            ("[{{ items | find: 'rank', 3 | map: 'title' }}]", "[]"),
            ("[{{ items | find_index: 'rank', 3 }}]", "[]"),
            ("[{{ items | has: 'rank', 3 }}]", "[]"),
            ("[{{ items | where: 'rank', 1 | size }}]", "[0]"),
            ("[{{ items | reject: 'rank', 1 | size }}]", "[0]"),
            ("[{{ items | uniq: 'rank' | size }}]", "[0]"),
            ("[{{ items | compact: 'rank' | size }}]", "[0]"),
            ("[{{ items | sort: 'rank' | size }}]", "[0]"),
            ("[{{ items | sort_natural: 'rank' | size }}]", "[0]"),
            // `map` gives nil for the item and `sum` counts it as 0.
            ("{{ items | map: 'rank' | join: ',' }}", "1,2,,3"),
            ("{{ items | sum: 'rank' }}", "6"),
        ];
        for (source, expected) in cases {
            assert_eq!(render(source, &globals), expected, "{source}");
        }
    }

    #[test]
    fn a_single_item_is_never_compared_or_keyed() {
        // An integer refuses a name as a subscript, which only a comparison or a key would ask.
        let globals = Value::hash([("one", Value::array([Value::from(5)]))]);
        for filter in ["sort: 'a'", "sort_natural: 'a'", "uniq: 'a'"] {
            assert_eq!(render(&format!("{{{{ one | {filter} }}}}"), &globals), "5", "{filter}");
        }
        let error = "Liquid error: cannot select the property 'a'";
        for filter in ["compact: 'a'", "where: 'a'", "sum: 'a'", "map: 'a'"] {
            assert_eq!(render(&format!("{{{{ one | {filter} }}}}"), &globals), error, "{filter}");
        }
    }

    #[test]
    fn the_sort_is_stable_and_stops_at_the_first_error() {
        let items: Vec<Value> = [3, 1, 2, 1, 3, 2, 1].into_iter().map(Value::from).collect();
        // Odd and even numbers compare equal, so each kind keeps its order.
        let parity = |value: &Value| value.as_int().and_then(Int::as_i64).unwrap() % 2;
        let sorted = merge_sort(items.clone(), &mut |a, b| Ok(parity(a).cmp(&parity(b)))).unwrap();
        let sorted: Vec<i64> =
            sorted.iter().map(|v| v.as_int().unwrap().as_i64().unwrap()).collect();
        assert_eq!(sorted, [2, 2, 3, 1, 1, 3, 1]);

        let mut asked = 0;
        let failed = merge_sort(items.clone(), &mut |_, _| {
            asked += 1;
            if asked == 3 { Err(Error::argument("stop")) } else { Ok(Ordering::Less) }
        });
        assert_eq!(failed.unwrap_err().message(), "stop");
        assert_eq!(asked, 3);

        // An order that contradicts itself still ends, with every item kept.
        let mut flip = false;
        let shuffled = merge_sort(items, &mut |_, _| {
            flip = !flip;
            Ok(if flip { Ordering::Greater } else { Ordering::Less })
        });
        assert_eq!(shuffled.unwrap().len(), 7);
    }

    #[test]
    fn casecmp_folds_ascii_letters_only() {
        let utf8 = |text: &str| Str::new(text);
        let binary = |bytes: &[u8]| Str::from_bytes(bytes.to_vec(), Encoding::Binary);
        assert_eq!(casecmp(&utf8("aBc"), &utf8("AbC")), Some(Ordering::Equal));
        assert_eq!(casecmp(&utf8("a"), &utf8("B")), Some(Ordering::Less));
        assert_eq!(casecmp(&utf8("ab"), &utf8("A")), Some(Ordering::Greater));
        // `É` and `é` differ, and both sort after every ASCII letter.
        assert_eq!(casecmp(&utf8("É"), &utf8("é")), Some(Ordering::Less));
        assert_eq!(casecmp(&utf8("z"), &utf8("É")), Some(Ordering::Less));
        assert_eq!(casecmp(&binary(b"a\xff"), &binary(b"A\xfe")), Some(Ordering::Greater));
        // Text beyond ASCII in two encodings cannot be compared, and ASCII can with anything.
        assert_eq!(casecmp(&utf8("é"), &binary(b"\xff")), None);
        assert_eq!(casecmp(&utf8("a"), &binary(b"\xff")), Some(Ordering::Less));

        // Comparing bytes and comparing characters agree on text that is valid.
        let texts =
            ["", "a", "A", "ab", "aB", "Z", "é", "É", "ée", "éE", "e", "日本", "日", "🚀a", "z🚀"];
        for a in texts {
            for b in texts {
                let by_chars = casecmp_chars(&utf8(a).chars(), &utf8(b).chars());
                assert_eq!(casecmp(&utf8(a), &utf8(b)), Some(by_chars), "{a:?} {b:?}");
            }
        }
        // A broken byte is a character of its own: one byte against the three of `あ`.
        let broken = Str::from_bytes(b"\xe3".to_vec(), Encoding::Utf8);
        assert_eq!(casecmp(&broken, &utf8("あ")), Some(Ordering::Less));
        assert_eq!(casecmp(&utf8("あ"), &broken), Some(Ordering::Greater));
    }
}
