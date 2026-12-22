use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::Arc;

use crate::legacy::Error;

pub type Map = BTreeMap<Arc<str>, Value>;

#[derive(Clone, Debug, Default)]
pub enum Value {
    #[default]
    Nil,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Arc<str>),
    /// Text that is already HTML, so output does not escape it.
    Safe(Arc<str>),
    Array(Arc<Vec<Value>>),
    Object(Arc<Map>),
}

impl Value {
    pub fn str(s: impl AsRef<str>) -> Value {
        Value::Str(s.as_ref().into())
    }
    pub fn array(v: Vec<Value>) -> Value {
        Value::Array(Arc::new(v))
    }
    pub fn object<K: Into<Arc<str>>>(entries: impl IntoIterator<Item = (K, Value)>) -> Value {
        Value::Object(Arc::new(entries.into_iter().map(|(k, v)| (k.into(), v)).collect()))
    }

    pub fn truthy(&self) -> bool {
        !matches!(self, Value::Nil | Value::Bool(false))
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) | Value::Safe(s) => Some(s),
            _ => None,
        }
    }
    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Value::Str(s) | Value::Safe(s) => s.is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Object(o) => o.is_empty(),
            _ => false,
        }
    }
    pub(crate) fn is_blank(&self) -> bool {
        match self {
            Value::Nil | Value::Bool(false) => true,
            Value::Str(s) | Value::Safe(s) => s.trim().is_empty(),
            other => other.is_empty(),
        }
    }

    pub(crate) fn same(&self, other: &Value) -> bool {
        match (self, other) {
            (Value::Nil, Value::Nil) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.same(y))
            }
            (Value::Object(a), Value::Object(b)) => Arc::ptr_eq(a, b),
            _ => self.order(other) == Some(Ordering::Equal),
        }
    }

    /// `None` when the two values have no order, such as a number and a string.
    pub(crate) fn order(&self, other: &Value) -> Option<Ordering> {
        match (self, other) {
            (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
            (Value::Int(a), Value::Float(b)) => (*a as f64).partial_cmp(b),
            (Value::Float(a), Value::Int(b)) => a.partial_cmp(&(*b as f64)),
            (Value::Float(a), Value::Float(b)) => a.partial_cmp(b),
            _ => Some(self.as_str()?.cmp(other.as_str()?)),
        }
    }

    /// Appends the text form. Fails before `out` grows past `cap` bytes.
    pub(crate) fn write_text(&self, out: &mut String, cap: usize) -> Result<(), Error> {
        match self {
            Value::Nil | Value::Object(_) => {}
            Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Value::Int(n) => _ = write!(out, "{n}"),
            Value::Float(n) => _ = write!(out, "{n:?}"),
            Value::Str(s) | Value::Safe(s) => {
                if out.len() + s.len() > cap {
                    return Err(Error::limit("size"));
                }
                out.push_str(s);
            }
            Value::Array(a) => {
                for v in a.iter() {
                    v.write_text(out, cap)?;
                }
            }
        }
        if out.len() > cap { Err(Error::limit("size")) } else { Ok(()) }
    }
}

impl From<serde_json::Value> for Value {
    fn from(v: serde_json::Value) -> Value {
        use serde_json::Value as J;
        match v {
            J::Null => Value::Nil,
            J::Bool(b) => Value::Bool(b),
            J::Number(n) => match n.as_i64() {
                Some(i) => Value::Int(i),
                None => Value::Float(n.as_f64().unwrap_or(0.0)),
            },
            J::String(s) => Value::Str(s.into()),
            J::Array(a) => Value::array(a.into_iter().map(Value::from).collect()),
            J::Object(o) => Value::object(o.into_iter().map(|(k, v)| (k, Value::from(v)))),
        }
    }
}

/// Appends `s` escaped for HTML text and for quoted attributes.
pub fn escape_html(s: &str, out: &mut String) {
    let mut from = 0;
    for (i, b) in s.bytes().enumerate() {
        let rep = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#39;",
            _ => continue,
        };
        out.push_str(&s[from..i]);
        out.push_str(rep);
        from = i + 1;
    }
    out.push_str(&s[from..]);
}
