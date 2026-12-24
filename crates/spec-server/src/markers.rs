//! The values behind three wire markers the engine has no value of its own for: a Ruby class, a
//! `BigDecimal`, and a reference from inside an array or hash to one that encloses it.

use std::cmp::Ordering;
use std::sync::atomic::{AtomicBool, Ordering as Atomic};
use std::sync::{Arc, OnceLock, Weak};

use limpid::value::{self, Decimal, NonFinite, Number};
use limpid::{Context, Error, Hash, Object, Str, Value};

use crate::ruby::no_method_for;

/// A Ruby class or module as a value, such as `Liquid::Drop` itself. It has no `to_liquid`, so
/// Liquid fails where it finds one, and it prints its name where nothing asks for `to_liquid`.
#[derive(Debug)]
pub struct RubyClass {
    name: String,
}

impl RubyClass {
    pub fn build(name: &str) -> Value {
        Value::object(RubyClass { name: name.to_string() })
    }
}

impl Object for RubyClass {
    fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(None)
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new(&self.name))
    }

    fn to_liquid(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Err(no_method_for("to_liquid", &format!("class {}", self.name)))
    }
}

/// Ruby's `BigDecimal`. Liquid prints one in plain notation, Ruby's `inspect` prints it in
/// scientific notation, and it computes and compares as the number it is.
#[derive(Debug)]
pub struct BigDecimal {
    /// `to_s("F")`, as in `1.5`.
    plain: String,
    /// `to_s("E")`, as in `0.15e1`.
    scientific: String,
}

impl BigDecimal {
    pub fn build(plain: &str, scientific: &str) -> Value {
        Value::object(BigDecimal { plain: plain.to_string(), scientific: scientific.to_string() })
    }

    /// Ruby's own `to_s`, as in `0.15e1`. ActiveSupport makes the plain notation the default.
    pub fn scientific(&self) -> &str {
        &self.scientific
    }

    /// Whether it is a number, and neither a NaN nor an infinity.
    pub fn is_finite(&self) -> bool {
        matches!(self.number(), Number::Decimal(_))
    }

    fn number(&self) -> Number {
        match Decimal::parse(&self.plain) {
            Some(decimal) => Number::Decimal(decimal),
            None => Number::NonFinite(match self.plain.as_str() {
                "Infinity" => NonFinite::Infinity,
                "-Infinity" => NonFinite::NegativeInfinity,
                _ => NonFinite::NaN,
            }),
        }
    }

    /// `<=>` against a number. `None` when `rhs` is not one.
    fn order(&self, rhs: &Value) -> Option<Ordering> {
        let rhs = match rhs {
            Value::Int(n) => Number::Int(n.clone()),
            Value::Float(f) => Number::from_f64(*f),
            other => other.downcast::<BigDecimal>()?.number(),
        };
        self.number().compare(&rhs)
    }
}

impl Object for BigDecimal {
    fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(None)
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new(&self.plain))
    }

    fn inspect(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new(&self.scientific))
    }

    fn to_number(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(Some(Value::Float(self.number().to_f64())))
    }

    fn equals(&self, rhs: &Value, _cx: &mut Context) -> Result<Option<bool>, Error> {
        Ok(Some(self.order(rhs) == Some(Ordering::Equal)))
    }

    fn compare(&self, rhs: &Value, _cx: &mut Context) -> Result<Option<Ordering>, Error> {
        Ok(self.order(rhs))
    }
}

/// A reference from inside an array, a hash or an object to one that encloses it, which JSON
/// cannot hold. A lookup, a loop and a filter get the enclosing value itself, through
/// `to_liquid`. Printed inside it, the reference is Ruby's `{...}` or `[...]`.
///
/// Ruby writes `{...}` for a hash that is already being printed. That is the same thing when
/// the printing starts at the referenced value or above it. Started at a hash between the two,
/// Ruby goes once more around the cycle and this stops where the reference stands.
#[derive(Debug, Default)]
pub struct Backref {
    target: OnceLock<Target>,
    /// Set while an object the reference points at prints itself, so that it cannot recurse.
    printing: AtomicBool,
}

/// Weak, because the target owns the reference.
#[derive(Debug)]
enum Target {
    Array(Weak<Vec<Value>>),
    Hash(Weak<Hash>),
    Object(Weak<dyn Object>),
}

impl Backref {
    /// Points the reference at the finished value. Only the first call counts.
    pub fn point_at(&self, target: &Value) {
        let target = match target {
            Value::Array(items) => Target::Array(Arc::downgrade(items)),
            Value::Hash(hash) => Target::Hash(Arc::downgrade(hash)),
            Value::Object(object) => Target::Object(Arc::downgrade(object)),
            _ => return,
        };
        // A second call finds the first one's target and changes nothing.
        let _ = self.target.set(target);
    }

    /// The value the reference stands for, while it is alive.
    fn target(&self) -> Option<Value> {
        match self.target.get()? {
            Target::Array(items) => items.upgrade().map(Value::Array),
            Target::Hash(hash) => hash.upgrade().map(Value::Hash),
            Target::Object(object) => object.upgrade().map(Value::Object),
        }
    }
}

impl Object for Backref {
    fn get(&self, key: &Value, cx: &mut Context) -> Result<Option<Value>, Error> {
        match self.target() {
            Some(target) => value::lookup(&target, key, true, cx),
            None => Ok(None),
        }
    }

    /// Reached where nothing asked for `to_liquid` first, as for an item of an array that is
    /// written out: the value referenced, printed whole.
    fn to_s(&self, cx: &mut Context) -> Result<Str, Error> {
        match self.target() {
            Some(Value::Hash(hash)) => value::to_s(&Value::Hash(hash), cx),
            // Ruby runs out of stack writing an array that holds itself. This writes it once.
            Some(array @ Value::Array(_)) if !self.printing.swap(true, Atomic::Relaxed) => {
                let printed = value::to_s(&array, cx);
                self.printing.store(false, Atomic::Relaxed);
                printed
            }
            _ => self.inspect(cx),
        }
    }

    fn inspect(&self, cx: &mut Context) -> Result<Str, Error> {
        match self.target() {
            Some(Value::Array(_)) => Ok(Str::new("[...]")),
            Some(Value::Object(object)) if !self.printing.swap(true, Atomic::Relaxed) => {
                let printed = object.inspect(cx);
                self.printing.store(false, Atomic::Relaxed);
                printed
            }
            _ => Ok(Str::new("{...}")),
        }
    }

    fn to_liquid(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(self.target())
    }
}
