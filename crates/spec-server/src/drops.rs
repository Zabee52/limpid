//! liquid-spec's test drops, rebuilt as host objects.
//!
//! The adapter sends an object as its Ruby class name, its instance variables and, for a
//! subclass of String, Array or Hash, the plain value underneath. [`build`] is the registry:
//! to support a class, write its [`Object`] here and add its name to the `match`. The classes
//! are defined in liquid-spec's `lib/liquid/spec/deps/` and described in `docs/test_drops.md`.
//!
//! A class that is not listed becomes an [`Unbuildable`], which fails when a template touches
//! it, so only the specs that use it fail.

use std::cmp::Ordering;

use limpid::value::{self, to_liquid_value};
use limpid::{Context, Error, Hash, Object, Str, Value};

/// Rebuilds the object of Ruby class `class` from its instance variables, whose names come
/// without the `@`. `base` is the plain value of a String, Array or Hash subclass.
pub fn build(class: &str, ivars: &Hash, base: Option<Value>) -> Value {
    let ivar = |name: &str| ivars.get_str(name).cloned().unwrap_or(Value::Nil);
    match class {
        "BooleanDrop" => {
            Value::object(Wrapper::new(class, ivar("value"), ["Yay", "Nay"]).equal_to_its_value())
        }
        "StandardBooleanDrop" => {
            Value::object(Wrapper::new(class, ivar("value"), ["true", "false"]))
        }
        "IntegerDrop" => {
            Value::object(Wrapper::printing_value(class, ivar("value")).equal_to_its_value())
        }
        "StandardNumberDrop" => {
            Value::object(Wrapper::printing_value(class, ivar("value")).with_to_number())
        }
        "StringDrop" | "StandardStringDrop" => {
            Value::object(Wrapper::printing_value(class, ivar("value")).ordered())
        }
        _ => {
            let _ = base;
            unbuildable(class)
        }
    }
}

/// A value the server cannot rebuild. Every use of it is an error that names the class.
pub fn unbuildable(class: &str) -> Value {
    Value::object(Unbuildable { class: class.to_string() })
}

#[derive(Debug)]
struct Unbuildable {
    class: String,
}

impl Unbuildable {
    fn fail<T>(&self) -> Result<T, Error> {
        let cause = format!("the spec server cannot rebuild a {}", self.class);
        Err(Error::internal_with_class("NotImplementedError", cause))
    }
}

impl Object for Unbuildable {
    fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        self.fail()
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        self.fail()
    }

    fn to_liquid(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        self.fail()
    }

    fn to_liquid_value(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        self.fail()
    }

    fn to_number(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        self.fail()
    }

    fn equals(&self, _rhs: &Value, _cx: &mut Context) -> Result<Option<bool>, Error> {
        self.fail()
    }

    fn compare(&self, _rhs: &Value, _cx: &mut Context) -> Result<Option<Ordering>, Error> {
        self.fail()
    }

    fn slice(
        &self,
        _from: usize,
        _to: Option<usize>,
        _cx: &mut Context,
    ) -> Result<Option<Vec<Value>>, Error> {
        self.fail()
    }
}

/// A drop around one value, which it hands out as its `to_liquid_value`: `BooleanDrop`,
/// `IntegerDrop`, `StringDrop` and their `Standard` counterparts differ in what they print and
/// in which of Ruby's operators they define.
#[derive(Clone, Debug)]
struct Wrapper {
    class: String,
    value: Value,
    /// What `to_s` gives when the value is truthy and when it is not. `None`: the value's own.
    prints: Option<[&'static str; 2]>,
    /// The class defines `==` against its value.
    equal_to_its_value: bool,
    /// The class defines `<=>` against its value.
    ordered: bool,
    /// The class defines `to_number`.
    number: bool,
}

impl Wrapper {
    fn new(class: &str, value: Value, prints: [&'static str; 2]) -> Wrapper {
        Wrapper { prints: Some(prints), ..Wrapper::printing_value(class, value) }
    }

    fn printing_value(class: &str, value: Value) -> Wrapper {
        Wrapper {
            class: class.to_string(),
            value,
            prints: None,
            equal_to_its_value: false,
            ordered: false,
            number: false,
        }
    }

    fn equal_to_its_value(self) -> Wrapper {
        Wrapper { equal_to_its_value: true, ..self }
    }

    fn ordered(self) -> Wrapper {
        Wrapper { ordered: true, ..self }
    }

    fn with_to_number(self) -> Wrapper {
        Wrapper { number: true, ..self }
    }
}

impl Object for Wrapper {
    /// A drop answers its public methods, and these define `to_liquid_value` alone.
    fn get(&self, key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(match key.as_str().and_then(Str::as_str) {
            Some("to_liquid_value") => Some(self.value.clone()),
            Some("to_liquid") => Some(Value::object(self.clone())),
            _ => None,
        })
    }

    fn to_s(&self, cx: &mut Context) -> Result<Str, Error> {
        match self.prints {
            Some([yes, no]) => Ok(Str::new(if value::truthy(&self.value) { yes } else { no })),
            None => value::to_s(&self.value, cx),
        }
    }

    fn inspect(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new(format!("#<{}>", self.class)))
    }

    fn to_liquid_value(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(Some(self.value.clone()))
    }

    fn to_number(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(self.number.then(|| self.value.clone()))
    }

    fn equals(&self, rhs: &Value, cx: &mut Context) -> Result<Option<bool>, Error> {
        if !self.equal_to_its_value && !self.ordered {
            return Ok(None);
        }
        let rhs = to_liquid_value(rhs.clone(), cx)?;
        value::loose_eq(&self.value, &rhs, cx).map(Some)
    }

    fn compare(&self, rhs: &Value, cx: &mut Context) -> Result<Option<Ordering>, Error> {
        if !self.ordered {
            return Ok(None);
        }
        let rhs = to_liquid_value(rhs.clone(), cx)?;
        value::compare(&self.value, &rhs, cx)
    }
}
