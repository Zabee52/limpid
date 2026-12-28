//! The wire format `spec/adapter.rb` and this server share.
//!
//! JSON cannot carry every value a spec holds, so both sides mark the ones it cannot with a
//! `_ruby_type` key:
//!
//! | `_ruby_type` | Fields | Stands for |
//! |---|---|---|
//! | `Symbol` | `value` | a symbol |
//! | `Integer` | `value`: digits | an integer outside 64 bits |
//! | `Float` | `value`: `NaN`, `Infinity`, `-Infinity` | a float JSON has no number for |
//! | `String` | `base64`, `encoding` | a string that is not valid UTF-8 text |
//! | `Hash` | `pairs`: `[[key, value], ...]` | a hash, in its order, with keys of any type |
//! | `Range` | `begin`, `end`, `exclude_end` | a range |
//! | `Time` | `iso8601`: to the nanosecond, `utc_offset`: seconds | a time and its zone |
//! | `Date` | `iso8601` | a day of the calendar |
//! | `Object` | `class`, `ivars`, `base` | any other object: [`crate::drops`] rebuilds it |
//! | `Class` | `name` | a class or module itself, such as `Liquid::Drop` |
//! | `BigDecimal` | `value`: `to_s("E")`, `plain`: `to_s("F")` | a `BigDecimal` |
//! | `Circular` | `up` | the array, hash or object that many levels around the marker |
//!
//! `ivars` holds `[name, value]` pairs without the `@`, and `base` the plain value of a subclass
//! of String, Array or Hash. `up` counts the arrays, hashes and objects that enclose the marker,
//! 1 for the one it stands in: a String subclass is not counted, and an object with a `base`
//! counts once. [`crate::markers`] holds the values of `Class`, `BigDecimal` and `Circular`.
//!
//! Every other marker, and an object of a class nobody registered, becomes a value that fails
//! when a template touches it, so only the specs that use it fail.
//!
//! The way back: a render answers `output`, or `output_base64` and `encoding` when the bytes
//! are not UTF-8 text, and an error is `{ class, message }` with the message as Ruby prints it.

use std::sync::Arc;

use limpid::value::Date;
use limpid::{Encoding, Error, ErrorKind, Hash, Int, Range, Str, Value};
use serde_json::{Map, Value as Json, json};

use crate::drops;
use crate::markers::{Backref, BigDecimal, RubyClass};

const MARK: &str = "_ruby_type";

/// The arrays, hashes and objects being rebuilt, outermost first, each with the `Circular`
/// references that wait for it.
type Open = Vec<Vec<Arc<Backref>>>;

/// Rebuilds the value a JSON document stands for.
pub fn value(json: &Json) -> Value {
    rebuild(json, &mut Open::new())
}

fn rebuild(json: &Json, open: &mut Open) -> Value {
    match json {
        Json::Null => Value::Nil,
        Json::Bool(flag) => Value::Bool(*flag),
        Json::Number(number) => match number.as_i64() {
            Some(int) => Value::from(int),
            None if number.is_u64() => integer(&number.to_string()),
            None => Value::Float(number.as_f64().unwrap_or(f64::NAN)),
        },
        Json::String(text) => Value::str(text),
        Json::Array(items) => enclosing(open, |open| array(items, open)),
        Json::Object(fields) => match fields.get(MARK).and_then(Json::as_str) {
            Some(kind) => marked(kind, fields, open),
            None => enclosing(open, |open| {
                let entries: Vec<_> =
                    fields.iter().map(|(key, item)| (key.as_str(), rebuild(item, open))).collect();
                Value::hash(entries)
            }),
        },
    }
}

/// Rebuilds an array, a hash or an object, and then points at it the references that waited
/// for it.
fn enclosing(open: &mut Open, build: impl FnOnce(&mut Open) -> Value) -> Value {
    open.push(Vec::new());
    let built = build(open);
    let waiting = open.pop().unwrap_or_default();
    waiting.iter().for_each(|reference| reference.point_at(&built));
    built
}

fn array(items: &[Json], open: &mut Open) -> Value {
    let items: Vec<_> = items.iter().map(|item| rebuild(item, open)).collect();
    Value::array(items)
}

/// A string, plain or marked. `None` when the document holds something else.
pub fn text(json: &Json) -> Option<Str> {
    match value(json) {
        Value::Str(text) => Some(text),
        _ => None,
    }
}

fn marked(kind: &str, fields: &Map<String, Json>, open: &mut Open) -> Value {
    let field = |name: &str| fields.get(name).unwrap_or(&Json::Null);
    let rebuilt = match kind {
        "Symbol" => field("value").as_str().map(Value::symbol),
        "Integer" => field("value").as_str().map(integer),
        "Float" => match field("value").as_str() {
            Some("NaN") => Some(Value::Float(f64::NAN)),
            Some("Infinity") => Some(Value::Float(f64::INFINITY)),
            Some("-Infinity") => Some(Value::Float(f64::NEG_INFINITY)),
            _ => None,
        },
        "String" => string(field("base64"), field("encoding")),
        "Hash" => Some(enclosing(open, |open| hash(field("pairs"), open))),
        "Range" => range(field("begin"), field("end"), field("exclude_end")),
        "Time" => time(field("iso8601"), field("utc_offset"), field("zone")),
        "Date" => date(field("iso8601")),
        "Object" => {
            let class = field("class").as_str().unwrap_or("Object");
            let base = fields.get("base");
            let build = |open: &mut Open| {
                let ivars = pairs(field("ivars"), open).unwrap_or_default();
                drops::build(class, ivars, base.map(|base| base_value(base, open)))
            };
            // The adapter does not count a String subclass among the enclosing values.
            Some(if base.is_some_and(is_string) { build(open) } else { enclosing(open, build) })
        }
        "Class" => field("name").as_str().map(RubyClass::build),
        "BigDecimal" => match (field("plain").as_str(), field("value").as_str()) {
            (Some(plain), Some(scientific)) => Some(BigDecimal::build(plain, scientific)),
            _ => None,
        },
        "Circular" => circular(field("up"), open),
        _ => None,
    };
    rebuilt.unwrap_or_else(|| drops::unbuildable(kind))
}

fn integer(digits: &str) -> Value {
    Int::parse(digits).map_or_else(|| drops::unbuildable("Integer"), Value::Int)
}

fn string(base64: &Json, encoding: &Json) -> Option<Value> {
    let bytes = decode_base64(base64.as_str()?)?;
    let encoding = match encoding.as_str()? {
        "UTF-8" => Encoding::Utf8,
        "US-ASCII" => Encoding::UsAscii,
        "ASCII-8BIT" | "BINARY" => Encoding::Binary,
        _ => return None,
    };
    Some(Value::Str(Str::from_bytes(bytes, encoding)))
}

fn pairs(json: &Json, open: &mut Open) -> Option<Hash> {
    let mut hash = Hash::new();
    for pair in json.as_array()? {
        match pair.as_array()?.as_slice() {
            [key, item] => {
                let key = rebuild(key, open);
                hash.insert(key, rebuild(item, open));
            }
            _ => return None,
        }
    }
    Some(hash)
}

/// A hash from its `[[key, value], ...]` pairs.
fn hash(pairs_json: &Json, open: &mut Open) -> Value {
    pairs(pairs_json, open).map_or_else(|| drops::unbuildable("Hash"), Value::from)
}

/// The plain value of a subclass of String, Array or Hash. It is the object itself, so it is
/// rebuilt as part of the object and not as a value the object encloses.
fn base_value(json: &Json, open: &mut Open) -> Value {
    match json {
        Json::Array(items) => array(items, open),
        Json::Object(fields) if fields.get(MARK).and_then(Json::as_str) == Some("Hash") => {
            hash(fields.get("pairs").unwrap_or(&Json::Null), open)
        }
        other => rebuild(other, open),
    }
}

/// Whether a document holds a string, plain or marked.
fn is_string(json: &Json) -> bool {
    match json {
        Json::String(_) => true,
        Json::Object(fields) => fields.get(MARK).and_then(Json::as_str) == Some("String"),
        _ => false,
    }
}

/// A reference to the value `up` levels around it, which gets its target when that value is
/// rebuilt. `None` when there is no such level.
fn circular(up: &Json, open: &mut Open) -> Option<Value> {
    let up = usize::try_from(up.as_u64()?).ok()?;
    let waiting = open.len().checked_sub(up)?;
    let reference = Arc::new(Backref::default());
    open.get_mut(waiting)?.push(reference.clone());
    Some(Value::Object(reference))
}

fn range(begin: &Json, end: &Json, exclude_end: &Json) -> Option<Value> {
    let Value::Int(begin) = value(begin) else { return None };
    let end = match value(end) {
        Value::Int(end) => Some(end),
        Value::Nil => None,
        _ => return None,
    };
    let exclusive = exclude_end.as_bool().unwrap_or(false);
    Some(Value::from(Range { begin, end, exclusive }))
}

/// A time as Ruby's `iso8601(9)` writes it, `2006-07-05T10:00:00.000000000-04:00`, with its
/// zone's offset to the second and its zone's name beside it.
///
/// Ruby writes `Z` for a time in UTC and an offset for every other. The name is Ruby's
/// `Time#zone`, which `%Z` prints: the local zone's for a local time, and nil for a time made
/// with an offset alone, for which `%Z` prints nothing.
fn time(iso8601: &Json, utc_offset: &Json, zone_name: &Json) -> Option<Value> {
    let (day, clock) = iso8601.as_str()?.split_once('T')?;
    let day = calendar_day(day)?;
    let (clock, zone) = clock.split_at(clock.find(['Z', '+', '-'])?);
    let (clock, fraction) = clock.split_once('.').unwrap_or((clock, ""));
    let mut parts = clock.splitn(3, ':').map(|part| part.parse::<u32>().ok());
    let (hour, minute, second) = (parts.next()??, parts.next()??, parts.next()??);
    let nanos = format!("{fraction:0<9}").get(..9)?.parse().ok()?;
    if zone == "Z" {
        return day.at_utc(hour, minute, second, nanos).map(Value::object);
    }
    let offset = i32::try_from(utc_offset.as_i64()?).ok()?;
    let time = day.at(hour, minute, second, nanos, offset)?;
    Some(Value::object(match zone_name.as_str() {
        Some(name) => time.with_zone(name),
        None => time,
    }))
}

/// A date as Ruby's `iso8601` writes it: `2001-02-03`, and `-0044-03-15` for a year before 0.
fn date(iso8601: &Json) -> Option<Value> {
    calendar_day(iso8601.as_str()?).map(Value::object)
}

fn calendar_day(text: &str) -> Option<Date> {
    let mut parts = text.rsplitn(3, '-');
    let (day, month, year) = (parts.next()?, parts.next()?, parts.next()?);
    Date::new(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
}

/// The fields a render's output travels in.
pub fn output(bytes: &[u8], encoding: Encoding) -> Map<String, Json> {
    let mut fields = Map::new();
    match (encoding, std::str::from_utf8(bytes)) {
        (Encoding::Utf8, Ok(text)) => {
            fields.insert("output".to_string(), Json::from(text));
        }
        _ => {
            fields.insert("output_base64".to_string(), Json::from(encode_base64(bytes)));
            fields.insert("encoding".to_string(), Json::from(ruby_encoding(encoding)));
        }
    }
    fields
}

/// The name Ruby's `force_encoding` takes.
fn ruby_encoding(encoding: Encoding) -> &'static str {
    match encoding {
        Encoding::Utf8 => "UTF-8",
        Encoding::UsAscii => "US-ASCII",
        Encoding::Binary => "ASCII-8BIT",
    }
}

/// An error as Ruby would raise it: the exception's class and its message.
///
/// A host failure that is not a Liquid error is raised as it was, and Liquid's own print as
/// `Liquid error (line 1): message`.
pub fn error(error: &Error) -> Json {
    let kind = if error.kind() == ErrorKind::Syntax { "syntax_error" } else { "render_error" };
    let (class, message) = match (error.kind(), error.cause()) {
        (ErrorKind::Internal, Some(cause)) => {
            (error.cause_class().unwrap_or("RuntimeError").to_string(), cause.to_string())
        }
        _ => (error.kind().class_name().to_string(), error.to_string()),
    };
    json!({ "type": kind, "class": class, "message": message, "line": error.line() })
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn encode_base64(bytes: &[u8]) -> String {
    let symbol =
        |index: u32| ALPHABET.get((index & 63) as usize).map_or('=', |byte| char::from(*byte));
    let mut text = String::with_capacity(bytes.len().div_ceil(3).saturating_mul(4));
    for chunk in bytes.chunks(3) {
        let byte = |at: usize| chunk.get(at).copied().map_or(0, u32::from);
        let group = (byte(0) << 16) | (byte(1) << 8) | byte(2);
        text.push(symbol(group >> 18));
        text.push(symbol(group >> 12));
        text.push(if chunk.len() > 1 { symbol(group >> 6) } else { '=' });
        text.push(if chunk.len() > 2 { symbol(group) } else { '=' });
    }
    text
}

pub(crate) fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(text.len());
    // The bits read and not yet written out, and how many of them there are.
    let mut group = 0u32;
    let mut pending = 0u32;
    for symbol in text.bytes().filter(|byte| !byte.is_ascii_whitespace() && *byte != b'=') {
        let index = ALPHABET.iter().position(|byte| *byte == symbol)?;
        group = (group << 6) | u32::try_from(index).ok()?;
        pending = pending.saturating_add(6);
        if let Some(rest) = pending.checked_sub(8) {
            pending = rest;
            bytes.push(u8::try_from((group >> pending) & 0xff).ok()?);
        }
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trips_every_length() {
        let bytes: Vec<u8> = (0..=255).collect();
        for length in 0..bytes.len() {
            let slice = &bytes[..length];
            assert_eq!(decode_base64(&encode_base64(slice)).as_deref(), Some(slice));
        }
        assert_eq!(encode_base64(b"hi"), "aGk=");
        assert_eq!(decode_base64("not base64!"), None);
    }

    #[test]
    fn marked_values_are_rebuilt() {
        let hash = value(
            &json!({ "_ruby_type": "Hash", "pairs": [[1, "one"], [{ "_ruby_type": "Symbol", "value": "b" }, 2]] }),
        );
        let hash = hash.as_hash().expect("a hash");
        assert_eq!(hash.len(), 2);
        assert!(hash.get(&Value::from(1)).is_some());
        assert!(hash.get(&Value::symbol("b")).is_some());

        let binary =
            value(&json!({ "_ruby_type": "String", "base64": "/w==", "encoding": "ASCII-8BIT" }));
        let binary = binary.as_str().expect("a string");
        assert_eq!((binary.as_bytes(), binary.encoding()), (&[0xff][..], Encoding::Binary));

        let big =
            value(&json!({ "_ruby_type": "Integer", "value": "123456789012345678901234567890" }));
        assert_eq!(
            big.as_int().map(ToString::to_string).as_deref(),
            Some("123456789012345678901234567890")
        );
    }

    /// What `{{ value }}` prints.
    fn printed(value: Value) -> String {
        shown("{{ value }}", value)
    }

    /// What `source` prints with `value` under that name.
    fn shown(source: &str, value: Value) -> String {
        let env = limpid::Environment::builder().build();
        let template = env.parse(source, &Default::default()).expect("a template");
        let globals = Value::hash([("value", value)]);
        let rendered = template.render(&globals, Default::default()).expect("a render");
        String::from_utf8(rendered.output).expect("text")
    }

    #[test]
    fn times_and_dates_are_rebuilt() {
        let time = |iso8601: &str, utc_offset: i64| {
            printed(value(
                &json!({ "_ruby_type": "Time", "iso8601": iso8601, "utc_offset": utc_offset }),
            ))
        };
        assert_eq!(
            time("2006-07-05T10:00:00.000000000-04:00", -14400),
            "2006-07-05 10:00:00 -0400"
        );
        assert_eq!(time("2024-01-01T00:01:58.500000000Z", 0), "2024-01-01 00:01:58 UTC");
        assert_eq!(time("2024-01-01T00:01:58.000000000+00:00", 0), "2024-01-01 00:01:58 +0000");
        // Ruby writes an offset to the minute, and the seconds are in the other field.
        assert_eq!(time("2024-01-01T09:30:15.000000000+09:30", 34215), "2024-01-01 09:30:15 +0930");

        // The zone has the name Ruby gives it, and a time made with an offset alone has none.
        let zone = |zone: Json, utc_offset: i64| {
            let iso8601 = "2024-01-01T00:00:00.000000000+00:00";
            let time = json!({ "_ruby_type": "Time", "iso8601": iso8601, "utc_offset": utc_offset, "zone": zone });
            shown("{{ value | date: '[%Z]' }}", value(&time))
        };
        assert_eq!(zone(Json::Null, 0), "[]");
        assert_eq!(zone(json!("UTC"), 0), "[UTC]");
        assert_eq!(zone(json!("KST"), 32400), "[KST]");

        let date =
            |iso8601: &str| printed(value(&json!({ "_ruby_type": "Date", "iso8601": iso8601 })));
        assert_eq!(date("2001-02-03"), "2001-02-03");
        assert_eq!(date("-0044-03-15"), "-0044-03-15");
        assert_eq!(time("-0005-02-03T04:05:06.000000000Z", 0), "-0005-02-03 04:05:06 UTC");
        assert_eq!(
            time("12345-06-07T08:09:10.000000000+09:00", 32400),
            "12345-06-07 08:09:10 +0900"
        );
        assert!(matches!(
            value(&json!({ "_ruby_type": "Date", "iso8601": "2001-02-30" })),
            Value::Object(_)
        ));
    }

    #[test]
    fn output_that_is_not_text_travels_as_base64() {
        assert_eq!(Json::Object(output(b"hi", Encoding::Utf8)), json!({ "output": "hi" }));
        assert_eq!(
            Json::Object(output(&[0xff], Encoding::Binary)),
            json!({ "output_base64": "/w==", "encoding": "ASCII-8BIT" })
        );
    }
}
