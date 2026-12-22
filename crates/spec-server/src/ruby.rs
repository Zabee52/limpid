//! Ruby, as far as liquid-spec's test classes and test filters lean on it.
//!
//! A [`Class`] lists what its Ruby source defines and nothing more, and [`Instance`] answers the
//! engine's hooks the way Ruby Liquid treats such an object. The rules are those of Ruby
//! Liquid's `drop.rb`, `variable_lookup.rb`, `condition.rb`, `utils.rb` and `standardfilters.rb`:
//!
//! - A lookup, `object.key` or `object[key]`, is the class's own `[]` when it has one. Otherwise
//!   a drop answers its invokable methods: the public methods the class itself defines,
//!   `to_liquid`, and for an `Enumerable` drop `first`, `count`, `min`, `max` and `sort`. Any
//!   other key goes to `liquid_method_missing`, which gives nil unless the class has its own.
//!   An object that is no drop has no keys.
//! - The `size`, `first` and `last` filters call the Ruby method of that name, never `[]`.
//! - `for` walks `each`, or `load_slice` when the class has one and the loop has an offset or
//!   a limit. Only an `Enumerable` has `include?`, which `contains` asks.
//! - `to_s` and `inspect` are the class's own. A drop without them prints its class name.
//! - `to_liquid` is the class's own. A drop without one stays itself, and an object that is no
//!   drop and has none fails with Ruby's `NoMethodError`.
//!
//! [`HashSubclass`] is an object of a subclass of Hash. The functions at the end are Ruby's own
//! where Liquid's differ or the engine has none: `to_s` and `inspect` as Ruby 3.4 and later
//! write them, `[]`, a block's `|key, value|`, and `NoMethodError`.

use std::cmp::Ordering;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use limpid::error::undefined_variable;
use limpid::value::{self, float_to_s, inspect_str};
use limpid::{Context, Error, Hash, Object, Str, Value};

use crate::markers::BigDecimal;

/// How deep [`ruby_inspect`] follows nested arrays and hashes, as deep as the engine's own.
const MAX_DEPTH: usize = 256;

/// A Ruby method that takes no argument and gives a `T`.
pub type Getter<T> = fn(&Instance, &mut Context) -> Result<T, Error>;

/// A Ruby method that takes one value and gives a `T`.
pub type With<T> = fn(&Instance, &Value, &mut Context) -> Result<T, Error>;

/// A method a template may call by its name.
pub type Method = Getter<Value>;

/// `load_slice(from, to)`, where `to` is nil when the loop has no limit.
pub type Window = fn(&Instance, usize, Option<usize>, &mut Context) -> Result<Vec<Value>, Error>;

/// What kind of Ruby object a class makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A `Liquid::Drop`.
    Drop,
    /// A `Liquid::Drop` that includes `Enumerable`.
    EnumerableDrop,
    /// An object that is no drop: it has only what its class defines.
    Plain,
}

/// What a Ruby class defines. A field left as [`Class::drop`], [`Class::enumerable_drop`] or
/// [`Class::plain`] set it is a method the class does not have.
#[derive(Clone, Copy)]
pub struct Class {
    pub name: &'static str,
    pub kind: Kind,
    /// The public methods without arguments the class defines itself, by name. A template may
    /// call each one by its name, and the hooks find `to_liquid_value`, `to_number`, `size`,
    /// `first` and `last` here.
    pub methods: &'static [(&'static str, Method)],
    /// The class's own `[]`. `None` from it means there is no such key.
    pub index: Option<With<Option<Value>>>,
    /// The class's own `liquid_method_missing`.
    pub method_missing: Option<With<Value>>,
    pub to_s: Option<Getter<Str>>,
    pub inspect: Option<Getter<Str>>,
    /// The class's own `to_liquid`. `None` from it means `self`.
    pub to_liquid: Option<Getter<Option<Value>>>,
    pub each: Option<Getter<Vec<Value>>>,
    pub load_slice: Option<Window>,
    /// `==`
    pub equals: Option<With<bool>>,
    /// `<=>`, for a class that includes `Comparable`.
    pub compare: Option<With<Option<Ordering>>>,
}

impl Class {
    /// A subclass of `Liquid::Drop` that defines nothing.
    pub const fn drop(name: &'static str) -> Class {
        Class {
            name,
            kind: Kind::Drop,
            methods: &[],
            index: None,
            method_missing: None,
            to_s: None,
            inspect: None,
            to_liquid: None,
            each: None,
            load_slice: None,
            equals: None,
            compare: None,
        }
    }

    /// A subclass of `Liquid::Drop` that includes `Enumerable` and defines nothing else.
    pub const fn enumerable_drop(name: &'static str) -> Class {
        Class { kind: Kind::EnumerableDrop, ..Class::drop(name) }
    }

    /// A class that inherits from `Object` alone and defines nothing.
    pub const fn plain(name: &'static str) -> Class {
        Class { kind: Kind::Plain, ..Class::drop(name) }
    }

    fn method(&self, name: &str) -> Option<Method> {
        self.methods.iter().find(|(known, _)| *known == name).map(|(_, method)| *method)
    }
}

/// One object of a [`Class`], with its instance variables.
pub struct Instance {
    class: &'static Class,
    /// Under their names without the `@`. A method may change them, as Ruby's may.
    ivars: Mutex<Hash>,
    /// The object itself, for a method that returns `self`.
    me: Weak<Instance>,
}

impl Instance {
    pub fn build(class: &'static Class, ivars: Hash) -> Value {
        let instance =
            Arc::new_cyclic(|me| Instance { class, ivars: Mutex::new(ivars), me: me.clone() });
        Value::Object(instance)
    }

    pub fn class(&self) -> &'static Class {
        self.class
    }

    /// An instance variable, nil when it was never set.
    pub fn ivar(&self, name: &str) -> Value {
        let ivars = self.ivars.lock().unwrap_or_else(PoisonError::into_inner);
        ivars.get_str(name).cloned().unwrap_or(Value::Nil)
    }

    pub fn set_ivar(&self, name: &str, value: Value) {
        self.ivars.lock().unwrap_or_else(PoisonError::into_inner).insert(name, value);
    }

    /// Ruby's `self`.
    pub fn itself(&self) -> Value {
        match self.me.upgrade() {
            Some(me) => Value::Object(me),
            None => Value::Nil,
        }
    }

    /// Whether `value` is this very object.
    fn is(&self, value: &Value) -> bool {
        match value {
            Value::Object(other) => std::ptr::addr_eq(Arc::as_ptr(other), self),
            _ => false,
        }
    }

    /// `Liquid::Drop#invoke_drop`: the invokable method `key` names, or `liquid_method_missing`.
    /// `None` is the nil of a drop that has neither, which strict variables turn into an error.
    pub fn invoke(&self, key: &Value, cx: &mut Context) -> Result<Option<Value>, Error> {
        let name = match key {
            Value::Str(name) => name.as_str(),
            Value::Symbol(name) => Some(&**name),
            _ => None,
        };
        if let Some(found) = name.map(|name| self.send(name, cx)).transpose()?.flatten() {
            return Ok(Some(found));
        }
        match self.class.method_missing {
            Some(missing) => missing(self, key, cx).map(Some),
            None => Ok(None),
        }
    }

    /// Calls the invokable method `name`. `None` when the drop has no such method.
    fn send(&self, name: &str, cx: &mut Context) -> Result<Option<Value>, Error> {
        if let Some(method) = self.class.method(name) {
            return method(self, cx).map(Some);
        }
        if name == "to_liquid" {
            return Ok(Some(self.to_liquid(cx)?.unwrap_or_else(|| self.itself())));
        }
        match (self.class.kind, self.class.each) {
            (Kind::EnumerableDrop, Some(each)) => enumerable(name, each(self, cx)?, cx),
            _ => Ok(None),
        }
    }

    /// What the object is called when its class has no `to_s` or `inspect` of its own. Ruby
    /// adds an address to a plain object's, which no two runs share.
    fn default_name(&self) -> Str {
        match self.class.kind {
            Kind::Plain => Str::new(format!("#<{}>", self.class.name)),
            Kind::Drop | Kind::EnumerableDrop => Str::new(self.class.name),
        }
    }
}

impl fmt::Debug for Instance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#<{}>", self.class.name)
    }
}

impl Object for Instance {
    fn get(&self, key: &Value, cx: &mut Context) -> Result<Option<Value>, Error> {
        if self.class.kind == Kind::Plain {
            // No `[]` that a lookup would call. Ruby then names the key as the missing variable.
            if cx.strict_variables() {
                let key = value::to_s(key, cx)?;
                return Err(undefined_variable(&key.to_string_lossy()));
            }
            return Ok(None);
        }
        match self.class.index {
            Some(index) => index(self, key, cx),
            None => self.invoke(key, cx),
        }
    }

    fn method(&self, name: &str, cx: &mut Context) -> Result<Option<Value>, Error> {
        if let Some(method) = self.class.method(name) {
            return method(self, cx).map(Some);
        }
        match (name, self.class.kind, self.class.each) {
            // `Enumerable` has `first`, and neither `size` nor `last`.
            ("first", Kind::EnumerableDrop, Some(each)) => enumerable(name, each(self, cx)?, cx),
            _ => Ok(None),
        }
    }

    fn to_s(&self, cx: &mut Context) -> Result<Str, Error> {
        match self.class.to_s {
            Some(to_s) => to_s(self, cx),
            None => Ok(self.default_name()),
        }
    }

    fn inspect(&self, cx: &mut Context) -> Result<Str, Error> {
        match self.class.inspect {
            Some(inspect) => inspect(self, cx),
            None => Ok(self.default_name()),
        }
    }

    fn to_liquid(&self, cx: &mut Context) -> Result<Option<Value>, Error> {
        match (self.class.to_liquid, self.class.kind) {
            (Some(to_liquid), _) => to_liquid(self, cx),
            (None, Kind::Plain) => {
                let receiver = format!("an instance of {}", self.class.name);
                Err(no_method_for("to_liquid", &receiver))
            }
            (None, Kind::Drop | Kind::EnumerableDrop) => Ok(None),
        }
    }

    fn to_liquid_value(&self, cx: &mut Context) -> Result<Option<Value>, Error> {
        self.class.method("to_liquid_value").map(|method| method(self, cx)).transpose()
    }

    fn to_number(&self, cx: &mut Context) -> Result<Option<Value>, Error> {
        self.class.method("to_number").map(|method| method(self, cx)).transpose()
    }

    fn equals(&self, rhs: &Value, cx: &mut Context) -> Result<Option<bool>, Error> {
        match (self.class.equals, self.class.compare) {
            (Some(equals), _) => equals(self, rhs, cx).map(Some),
            // `Comparable#==`: the same object, or one that `<=>` calls equal.
            (None, Some(compare)) => {
                Ok(Some(self.is(rhs) || compare(self, rhs, cx)? == Some(Ordering::Equal)))
            }
            (None, None) => Ok(None),
        }
    }

    fn compare(&self, rhs: &Value, cx: &mut Context) -> Result<Option<Ordering>, Error> {
        match self.class.compare {
            Some(compare) => compare(self, rhs, cx),
            None => Ok(None),
        }
    }

    fn slice(
        &self,
        from: usize,
        to: Option<usize>,
        cx: &mut Context,
    ) -> Result<Option<Vec<Value>>, Error> {
        match (self.class.load_slice, self.class.each) {
            (Some(load_slice), _) if from != 0 || to.is_some() => {
                load_slice(self, from, to, cx).map(Some)
            }
            (_, Some(each)) => {
                let count = to.map_or(usize::MAX, |to| to.saturating_sub(from));
                Ok(Some(each(self, cx)?.into_iter().skip(from).take(count).collect()))
            }
            (_, None) => Ok(None),
        }
    }

    fn contains(&self, _item: &Value, _cx: &mut Context) -> Result<Option<bool>, Error> {
        match self.class.kind {
            // `Enumerable#include?` walks `each`, as the engine does with `slice`.
            Kind::EnumerableDrop => Ok(None),
            Kind::Drop | Kind::Plain => Ok(Some(false)),
        }
    }
}

/// The methods of `Enumerable` a drop may be asked for by name, over the items its `each`
/// yields. `None` when `name` is not one of them.
fn enumerable(name: &str, items: Vec<Value>, cx: &mut Context) -> Result<Option<Value>, Error> {
    Ok(Some(match name {
        "first" => items.into_iter().next().unwrap_or(Value::Nil),
        "count" => Value::from(items.len()),
        "min" => extreme(items, Ordering::Less, cx)?,
        "max" => extreme(items, Ordering::Greater, cx)?,
        "sort" => Value::from(sort(items, cx)?),
        _ => return Ok(None),
    }))
}

/// Ruby's `<=>` between two items a method of `Enumerable` orders, or its `ArgumentError`.
fn order(left: &Value, right: &Value, cx: &mut Context) -> Result<Ordering, Error> {
    match value::compare(left, right, cx)? {
        Some(ordering) => Ok(ordering),
        None => {
            let operand = match right {
                Value::Nil => "nil".to_string(),
                Value::Bool(flag) => flag.to_string(),
                Value::Int(n) => n.to_string(),
                Value::Float(f) => float_to_s(*f),
                other => other.class_name().to_string(),
            };
            let cause = format!("comparison of {} with {operand} failed", left.class_name());
            Err(Error::internal_with_class("ArgumentError", cause))
        }
    }
}

/// `min` when `wanted` is `Less` and `max` when it is `Greater`. Nil for no items.
fn extreme(items: Vec<Value>, wanted: Ordering, cx: &mut Context) -> Result<Value, Error> {
    let mut items = items.into_iter();
    let Some(mut best) = items.next() else { return Ok(Value::Nil) };
    for item in items {
        if order(&item, &best, cx)? == wanted {
            best = item;
        }
    }
    Ok(best)
}

/// A merge sort, because the order may fail and the standard sort may not.
fn sort(mut items: Vec<Value>, cx: &mut Context) -> Result<Vec<Value>, Error> {
    if items.len() < 2 {
        return Ok(items);
    }
    let right = sort(items.split_off(items.len() / 2), cx)?;
    let left = sort(items, cx)?;
    let mut merged = Vec::with_capacity(left.len().saturating_add(right.len()));
    let (mut left, mut right) = (left.into_iter().peekable(), right.into_iter().peekable());
    while let (Some(a), Some(b)) = (left.peek(), right.peek()) {
        let next = if order(b, a, cx)? == Ordering::Less { right.next() } else { left.next() };
        merged.extend(next);
    }
    merged.extend(left);
    merged.extend(right);
    Ok(merged)
}

/// An object of a subclass of Hash that defines `to_s`. Liquid prints it with that `to_s`, and
/// to every other rule it is the hash underneath.
#[derive(Debug)]
pub struct HashSubclass {
    hash: Value,
    to_s: &'static str,
}

impl HashSubclass {
    /// `hash` is the hash underneath, and `to_s` what the subclass's `to_s` returns.
    pub fn build(hash: Value, to_s: &'static str) -> Value {
        Value::object(HashSubclass { hash, to_s })
    }
}

impl Object for HashSubclass {
    /// A key of the hash, or its `size` or `first` as a lookup after a dot finds them.
    fn get(&self, key: &Value, cx: &mut Context) -> Result<Option<Value>, Error> {
        value::lookup(&self.hash, key, true, cx)
    }

    fn method(&self, name: &str, cx: &mut Context) -> Result<Option<Value>, Error> {
        match name {
            "size" => value::size(&self.hash, cx).map(Some),
            "first" => value::first(&self.hash, cx).map(Some),
            _ => Ok(None),
        }
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new(self.to_s))
    }

    fn inspect(&self, cx: &mut Context) -> Result<Str, Error> {
        value::inspect(&self.hash, cx)
    }

    fn equals(&self, rhs: &Value, cx: &mut Context) -> Result<Option<bool>, Error> {
        let rhs = rhs.downcast::<HashSubclass>().map_or(rhs, |other| &other.hash);
        value::loose_eq(&self.hash, rhs, cx).map(Some)
    }

    fn slice(
        &self,
        from: usize,
        to: Option<usize>,
        cx: &mut Context,
    ) -> Result<Option<Vec<Value>>, Error> {
        let pairs = value::for_items(&self.hash, from, to, false, cx)?;
        Ok(Some((0..pairs.len()).filter_map(|index| pairs.get(index)).collect()))
    }

    fn contains(&self, item: &Value, cx: &mut Context) -> Result<Option<bool>, Error> {
        value::contains(&self.hash, item, cx).map(Some)
    }

    fn is_empty(&self, cx: &mut Context) -> Result<Option<bool>, Error> {
        value::is_empty(&self.hash, cx).map(Some)
    }
}

/// The hash a value is to Ruby's `is_a?(Hash)`: a hash, or an object of a subclass of Hash.
pub fn as_hash(value: &Value) -> Option<&Hash> {
    match value {
        Value::Hash(hash) => Some(hash),
        other => other.downcast::<HashSubclass>().and_then(|sub| sub.hash.as_hash()),
    }
}

/// Ruby's `NoMethodError` for a method called on `receiver`, a value.
pub fn no_method(name: &str, receiver: &Value) -> Error {
    let receiver = match receiver {
        Value::Nil => "nil".to_string(),
        Value::Bool(flag) => flag.to_string(),
        other => {
            let class = other.downcast::<Instance>().map(|instance| instance.class.name);
            format!("an instance of {}", class.unwrap_or_else(|| other.class_name()))
        }
    };
    no_method_for(name, &receiver)
}

/// Ruby's `NoMethodError` with the receiver as Ruby words it, such as `class Liquid::Drop`.
pub fn no_method_for(name: &str, receiver: &str) -> Error {
    Error::internal_with_class("NoMethodError", format!("undefined method '{name}' for {receiver}"))
}

/// Ruby's own `to_s`, which string interpolation calls. Liquid's differs for an array, which it
/// writes item after item, for a hash, which it writes in the older form, and for a
/// `BigDecimal`, which it writes in plain notation.
pub fn ruby_to_s(value: &Value, cx: &mut Context) -> Result<Str, Error> {
    match value {
        Value::Array(_) | Value::Hash(_) => ruby_inspect(value, cx).map(Str::from),
        Value::Object(_) if value.downcast::<BigDecimal>().is_some() => value::inspect(value, cx),
        other => value::to_s(other, cx),
    }
}

/// Ruby's own `inspect`. Since Ruby 3.4 it writes a hash as `{"a" => 1, b: 2}`. Liquid prints
/// a hash it finds in the older form, `{"a"=>1, :b=>2}`, and that one is the engine's.
pub fn ruby_inspect(value: &Value, cx: &mut Context) -> Result<String, Error> {
    let mut out = String::new();
    write_inspect(value, cx, &mut out, 0)?;
    Ok(out)
}

fn write_inspect(
    value: &Value,
    cx: &mut Context,
    out: &mut String,
    depth: usize,
) -> Result<(), Error> {
    let inner = depth.saturating_add(1);
    match (value, as_hash(value)) {
        (_, Some(hash)) if depth < MAX_DEPTH => {
            out.push('{');
            for (index, (key, item)) in hash.iter().enumerate() {
                out.push_str(if index == 0 { "" } else { ", " });
                match key {
                    Value::Symbol(name) if is_plain_symbol(name) => out.push_str(name),
                    Value::Symbol(name) => out.push_str(&inspect_str(&Str::new(name))),
                    other => write_inspect(other, cx, out, inner)?,
                }
                out.push_str(if matches!(key, Value::Symbol(_)) { ": " } else { " => " });
                write_inspect(item, cx, out, inner)?;
            }
            out.push('}');
        }
        (Value::Array(items), _) if depth < MAX_DEPTH => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                out.push_str(if index == 0 { "" } else { ", " });
                write_inspect(item, cx, out, inner)?;
            }
            out.push(']');
        }
        _ => out.push_str(&value::inspect(value, cx)?.to_string_lossy()),
    }
    Ok(())
}

/// Whether Ruby writes a symbol key of a hash bare, as in `{name: 1}`: a name a method could
/// have, without the `=` of a setter.
fn is_plain_symbol(name: &str) -> bool {
    let word = name.strip_suffix(['?', '!']).unwrap_or(name);
    !word.starts_with(|first: char| first.is_ascii_digit())
        && !word.is_empty()
        && word.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Ruby's `receiver[key]` with a string for the key, which each class answers in its own way:
/// a hash looks it up, a string gives the key back when it holds it, a drop is asked, an
/// integer and an array refuse a string, and the rest have no `[]`.
pub fn index(receiver: &Value, key: &str, cx: &mut Context) -> Result<Value, Error> {
    if let Some(hash) = as_hash(receiver) {
        return Ok(hash.get_str(key).cloned().unwrap_or(Value::Nil));
    }
    match receiver {
        Value::Str(text) => {
            let found = text.as_bytes().windows(key.len().max(1)).any(|at| at == key.as_bytes());
            Ok(if found { Value::str(key) } else { Value::Nil })
        }
        Value::Int(_) | Value::Array(_) => Err(Error::internal_with_class(
            "TypeError",
            "no implicit conversion of String into Integer",
        )),
        Value::Object(object) => Ok(object.get(&Value::str(key), cx)?.unwrap_or(Value::Nil)),
        other => Err(no_method("[]", other)),
    }
}

/// What a block `|key, value|` gets from each item that `receiver.each` or `receiver.map`
/// yields. A hash yields its pairs. Anything else yields its items: one that is an array is
/// spread over the two names, and any other is the key alone. `method` is the method Ruby
/// misses on a receiver that has no items.
pub fn each_pair(
    receiver: &Value,
    method: &str,
    cx: &mut Context,
) -> Result<Vec<(Value, Value)>, Error> {
    if let Some(hash) = as_hash(receiver) {
        return Ok(hash.iter().map(|(key, item)| (key.clone(), item.clone())).collect());
    }
    let items = match receiver {
        Value::Array(items) => items.to_vec(),
        Value::Range(_) => value::items(receiver, cx)?,
        Value::Object(object) => {
            object.slice(0, None, cx)?.ok_or_else(|| no_method(method, receiver))?
        }
        other => return Err(no_method(method, other)),
    };
    let spread = |item: Value| match &item {
        Value::Array(pair) => {
            let at = |index: usize| pair.get(index).cloned().unwrap_or(Value::Nil);
            (at(0), at(1))
        }
        _ => (item, Value::Nil),
    };
    Ok(items.into_iter().map(spread).collect())
}
