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
//! | `Class` | `name` | a class or module itself, such as `Liquid::Drop` |
//! | `BigDecimal` | `value`: `to_s`, `plain`: `to_s("F")` | a `BigDecimal` |
//! | `Circular` | `up` | the array, hash or object that many levels around the marker |
//! | `Object` | `class`, `ivars`, `base` | any other object: [`crate::drops`] rebuilds it |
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

use limpid::{Encoding, Error, ErrorKind, Hash, Int, Range, Str, Value};
use serde_json::{Map, Value as Json, json};

use crate::drops;
use crate::markers::{Backref, BigDecimal, RubyClass};

const MARK: &str = "_ruby_type";

/// Rebuilds the value a JSON document stands for.
pub fn value(json: &Json) -> Value {
    Decoder::default().value(json)
}

/// A string, plain or marked. `None` when the document holds something else.
pub fn text(json: &Json) -> Option<Str> {
    match value(json) {
        Value::Str(text) => Some(text),
        _ => None,
    }
}

/// Rebuilds one document, keeping track of the values a `Circular` marker may point at.
#[derive(Default)]
struct Decoder {
    /// One entry for each array, hash and object being rebuilt, outermost first: the
    /// references that wait for it.
    open: Vec<Vec<Arc<Backref>>>,
}

impl Decoder {
    fn value(&mut self, json: &Json) -> Value {
        match json {
            Json::Null => Value::Nil,
            Json::Bool(flag) => Value::Bool(*flag),
            Json::Number(number) => match number.as_i64() {
                Some(int) => Value::from(int),
                None if number.is_u64() => integer(&number.to_string()),
                None => Value::Float(number.as_f64().unwrap_or(f64::NAN)),
            },
            Json::String(text) => Value::str(text),
            Json::Array(items) => self.enclosing(|decoder| decoder.items(items)),
            Json::Object(fields) => match fields.get(MARK).and_then(Json::as_str) {
                Some(kind) => self.marked(kind, fields).unwrap_or_else(|| drops::unbuildable(kind)),
                None => self.enclosing(|decoder| {
                    let entries: Vec<_> = fields
                        .iter()
                        .map(|(key, item)| (key.as_str(), decoder.value(item)))
                        .collect();
                    Value::hash(entries)
                }),
            },
        }
    }

    /// Rebuilds an array, a hash or an object, and then points at it the references that
    /// waited for it.
    fn enclosing(&mut self, build: impl FnOnce(&mut Decoder) -> Value) -> Value {
        self.open.push(Vec::new());
        let built = build(self);
        let waiting = self.open.pop().unwrap_or_default();
        waiting.iter().for_each(|reference| reference.point_at(&built));
        built
    }

    fn items(&mut self, items: &[Json]) -> Value {
        let items: Vec<_> = items.iter().map(|item| self.value(item)).collect();
        Value::array(items)
    }

    fn pairs(&mut self, json: &Json) -> Option<Hash> {
        let mut hash = Hash::new();
        for pair in json.as_array()? {
            match pair.as_array()?.as_slice() {
                [key, item] => {
                    let key = self.value(key);
                    hash.insert(key, self.value(item));
                }
                _ => return None,
            }
        }
        Some(hash)
    }

    /// A hash from its `[[key, value], ...]` pairs.
    fn hash(&mut self, pairs: &Json) -> Value {
        self.pairs(pairs).map_or_else(|| drops::unbuildable("Hash"), Value::from)
    }

    fn marked(&mut self, kind: &str, fields: &Map<String, Json>) -> Option<Value> {
        let field = |name: &str| fields.get(name).unwrap_or(&Json::Null);
        match kind {
            "Symbol" => field("value").as_str().map(Value::symbol),
            "Integer" => field("value").as_str().map(integer),
            "Float" => match field("value").as_str() {
                Some("NaN") => Some(Value::Float(f64::NAN)),
                Some("Infinity") => Some(Value::Float(f64::INFINITY)),
                Some("-Infinity") => Some(Value::Float(f64::NEG_INFINITY)),
                _ => None,
            },
            "String" => string(field("base64"), field("encoding")),
            "Hash" => Some(self.enclosing(|decoder| decoder.hash(field("pairs")))),
            "Range" => {
                let (begin, end) = (self.value(field("begin")), self.value(field("end")));
                range(begin, end, field("exclude_end"))
            }
            "Class" => field("name").as_str().map(RubyClass::build),
            "BigDecimal" => {
                Some(BigDecimal::build(field("plain").as_str()?, field("value").as_str()?))
            }
            "Circular" => {
                let up = usize::try_from(field("up").as_u64()?).ok()?;
                let waiting = self.open.len().checked_sub(up)?;
                let reference = Arc::new(Backref::default());
                self.open.get_mut(waiting)?.push(reference.clone());
                Some(Value::Object(reference))
            }
            "Object" => {
                let class = field("class").as_str().unwrap_or("Object");
                let base = fields.get("base");
                let build = |decoder: &mut Decoder| {
                    let ivars = decoder.pairs(field("ivars")).unwrap_or_default();
                    let base = base.map(|base| decoder.base(base));
                    drops::build(class, ivars, base)
                };
                // The adapter counts a String subclass as no enclosing value.
                Some(if base.is_some_and(is_string) { build(self) } else { self.enclosing(build) })
            }
            _ => None,
        }
    }

    /// The plain value of a subclass of String, Array or Hash. It is the object itself, so it
    /// is rebuilt as part of the object and not as a value the object encloses.
    fn base(&mut self, json: &Json) -> Value {
        match json {
            Json::Array(items) => self.items(items),
            Json::Object(fields) if fields.get(MARK).and_then(Json::as_str) == Some("Hash") => {
                self.hash(fields.get("pairs").unwrap_or(&Json::Null))
            }
            other => self.value(other),
        }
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

fn range(begin: Value, end: Value, exclude_end: &Json) -> Option<Value> {
    let Value::Int(begin) = begin else { return None };
    let end = match end {
        Value::Int(end) => Some(end),
        Value::Nil => None,
        _ => return None,
    };
    let exclusive = exclude_end.as_bool().unwrap_or(false);
    Some(Value::from(Range { begin, end, exclusive }))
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

fn decode_base64(text: &str) -> Option<Vec<u8>> {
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

    #[test]
    fn output_that_is_not_text_travels_as_base64() {
        assert_eq!(Json::Object(output(b"hi", Encoding::Utf8)), json!({ "output": "hi" }));
        assert_eq!(
            Json::Object(output(&[0xff], Encoding::Binary)),
            json!({ "output_base64": "/w==", "encoding": "ASCII-8BIT" })
        );
    }
}
