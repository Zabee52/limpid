//! liquid-spec's test drops, rebuilt as host objects.
//!
//! The adapter sends an object as its Ruby class name, its instance variables and, for a
//! subclass of String, Array or Hash, the plain value underneath. [`build`] is the registry.
//! To support a class, describe it as a [`Class`] the way its Ruby source reads and add it to
//! [`CLASSES`]: [`crate::ruby`] turns the description into the object's behaviour. The classes
//! are defined in liquid-spec's `lib/liquid/spec/deps/` and described in `docs/test_drops.md`.
//! Their constructors ran in Ruby, so a method here reads the instance variables they set.
//!
//! A class that is not listed becomes an [`Unbuildable`], which fails when a template touches
//! it, so only the specs that use it fail.

use std::cmp::Ordering;

use limpid::value::{self, Number, to_liquid_value, to_number, truthy};
use limpid::{Context, Error, ErrorKind, Hash, Int, Object, Range, Str, Value};

use crate::ruby::{Class, HashSubclass, Instance, no_method, ruby_inspect, ruby_to_s};

/// Rebuilds the object of Ruby class `class` from its instance variables, whose names come
/// without the `@`. `base` is the plain value of a String, Array or Hash subclass.
pub fn build(class: &str, ivars: Hash, base: Option<Value>) -> Value {
    if let Some(known) = CLASSES.iter().find(|known| known.name == class) {
        return Instance::build(known, ivars);
    }
    match (class, base) {
        // ActiveSupport's SafeBuffer is the string it holds, marked html safe unless it has
        // an `@html_unsafe`, which is how one says that it stopped being safe. liquid-spec's
        // stand-in for it, which the process that runs the specs sends because it has not
        // loaded ActiveSupport, stands for one that is safe: the reference of those specs
        // built a SafeBuffer.
        ("ActiveSupport::SafeBuffer", Some(Value::Str(text))) => {
            let unsafe_now = ivars.get(&Value::from("html_unsafe")).is_some_and(|v| !v.is_nil());
            Value::Str(if unsafe_now { text } else { text.html_safe() })
        }
        ("SafeString", Some(Value::Str(text))) => Value::Str(text.html_safe()),
        // A hash subclass that overrides nothing: Liquid treats it as the hash it is.
        ("HashWithoutCustomToS", Some(base)) => base,
        ("HashWithCustomToS", Some(hash @ Value::Hash(_))) => HashSubclass::build(hash, "kewl"),
        _ => unbuildable(class),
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

/// The classes of liquid-spec's `deps/liquid_ruby.rb`, `deps/security_objects.rb` and
/// `deps/standard_drops.rb`, in the order of those files. The registry's names `BooleanDrop`,
/// `NumberDrop`, `StringDrop`, `ErrorDrop` and the like make the `Standard` classes, and the
/// adapter sends the class a spec really got.
const CLASSES: &[Class] = &[
    VALUE_DROP,
    COUNTING_DROP,
    TO_S_DROP,
    TEST_DROP,
    TEST_ENUMERABLE,
    NUMBER_LIKE_THING,
    THING_WITH_TO_LIQUID,
    LOADER_DROP,
    ARRAY_DROP,
    INTEGER_DROP,
    THING_WITH_VALUE,
    BOOLEAN_DROP,
    CUSTOM_TO_LIQUID_DROP,
    STRING_DROP,
    ERROR_DROP,
    SETTINGS_DROP,
    SECURITY_VICTIM_DROP,
    SECURITY_NESTED_DROP,
    SECURITY_ENUMERABLE_DROP,
    Class::plain("WideOpenObject"),
    // Its `[]` is never reached: without `to_liquid` the object fails when it is found.
    Class::plain("UnsafeHashLikeObject"),
    SAFE_PROXY_OBJECT,
    FAKE_DROP_OBJECT,
    TO_LIQUID_HASH_OBJECT,
    TO_LIQUID_STRING_OBJECT,
    TO_LIQUID_ARRAY_OBJECT,
    TO_LIQUID_NIL_OBJECT,
    STANDARD_BOOLEAN_DROP,
    STANDARD_NUMBER_DROP,
    STANDARD_STRING_DROP,
    STANDARD_METHOD_DROP,
    STANDARD_INDEX_DROP,
    STANDARD_SEQUENCE_DROP,
    STANDARD_NIL_DROP,
    STANDARD_OPAQUE_DROP,
    STANDARD_ERROR_DROP,
    STANDARD_NESTED_DROP,
];

/// `@value`, which most of the classes wrap.
fn held(me: &Instance, _cx: &mut Context) -> Result<Value, Error> {
    Ok(me.ivar("value"))
}

/// `@value.to_s`
fn held_to_s(me: &Instance, cx: &mut Context) -> Result<Str, Error> {
    ruby_to_s(&me.ivar("value"), cx)
}

/// A `to_s` that hands `@value` back as it is. Ruby cannot write one that is no string.
fn held_as_text(me: &Instance, _cx: &mut Context) -> Result<Str, Error> {
    match me.ivar("value") {
        Value::Str(text) => Ok(text),
        Value::Nil => Err(not_a_string("nil")),
        other => Err(not_a_string(other.class_name())),
    }
}

fn not_a_string(what: &str) -> Error {
    let cause = format!("no implicit conversion of {what} into String");
    Error::internal_with_class("TypeError", cause)
}

/// `@value == other`, which a condition asks after `to_liquid_value` on both sides.
fn held_equals(me: &Instance, rhs: &Value, cx: &mut Context) -> Result<bool, Error> {
    let rhs = to_liquid_value(rhs.clone(), cx)?;
    value::loose_eq(&me.ivar("value"), &rhs, cx)
}

/// The items Ruby's `each` yields for a value a class holds.
fn each_of(held: &Value, cx: &mut Context) -> Result<Vec<Value>, Error> {
    match held {
        Value::Array(items) => Ok(items.to_vec()),
        // The engine refuses a range too long to spread.
        Value::Range(_) => value::items(held, cx),
        Value::Hash(_) | Value::Object(_) => {
            let items = value::for_items(held, 0, None, false, cx)?;
            Ok((0..items.len()).filter_map(|index| items.get(index)).collect())
        }
        other => Err(no_method("each", other)),
    }
}

/// A value interpolated into a Ruby string, `"#{value}"`.
fn interpolated(value: &Value, cx: &mut Context) -> Result<String, Error> {
    Ok(ruby_to_s(value, cx)?.to_string_lossy().into_owned())
}

/// `value + 1`
fn successor(value: &Value, cx: &mut Context) -> Result<Value, Error> {
    Ok(Value::from(to_number(value, cx)?.add(&Number::Int(Int::ONE))?))
}

const VALUE_DROP: Class = Class {
    methods: &[("to_liquid_value", held)],
    to_s: Some(held_to_s),
    index: Some(|_, key, cx| {
        let key = interpolated(key, cx)?;
        let message = format!("ValueDrop does not support key access '{key}'");
        Err(Error::new(ErrorKind::UndefinedDropMethod, message))
    }),
    method_missing: Some(|_, method, cx| {
        let method = interpolated(method, cx)?;
        let message = format!("ValueDrop does not support method '{method}'");
        Err(Error::new(ErrorKind::UndefinedDropMethod, message))
    }),
    ..Class::drop("ValueDrop")
};

/// `"#{@access_count} accesses"`
fn accesses(me: &Instance, cx: &mut Context) -> Result<Str, Error> {
    Ok(Str::new(format!("{} accesses", interpolated(&me.ivar("access_count"), cx)?)))
}

const COUNTING_DROP: Class = Class {
    methods: &[("access_count", |me, _| Ok(me.ivar("access_count")))],
    to_s: Some(accesses),
    index: Some(|me, _, cx| {
        me.set_ivar("access_count", successor(&me.ivar("access_count"), cx)?);
        accesses(me, cx).map(|text| Some(Value::Str(text)))
    }),
    to_liquid: Some(|_, _| Ok(None)),
    ..Class::drop("CountingDrop")
};

/// `"woot: #{@initial_foo + @call_count}"` when `@initial_foo` is set, else `@to_s_value.to_s`.
fn woot(me: &Instance, cx: &mut Context) -> Result<Str, Error> {
    let start = me.ivar("initial_foo");
    if !truthy(&start) {
        return ruby_to_s(&me.ivar("to_s_value"), cx);
    }
    let sum = to_number(&start, cx)?.add(&to_number(&me.ivar("call_count"), cx)?)?;
    Ok(Str::new(format!("woot: {}", interpolated(&Value::from(sum), cx)?)))
}

const TO_S_DROP: Class = Class {
    to_s: Some(woot),
    index: Some(|me, _, cx| woot(me, cx).map(|text| Some(Value::Str(text)))),
    to_liquid: Some(|me, cx| {
        if truthy(&me.ivar("initial_foo")) {
            me.set_ivar("call_count", successor(&me.ivar("call_count"), cx)?);
        }
        Ok(None)
    }),
    ..Class::drop("ToSDrop")
};

const TEST_DROP: Class = Class {
    methods: &[
        ("value", held),
        // `{ @value => @context.registers[@value] }`: the server keeps no register a spec
        // could name, so the lookup finds nothing.
        ("registers", |me, _| Ok(Value::hash([(me.ivar("value"), Value::Nil)]))),
    ],
    ..Class::drop("TestDrop")
};

const TEST_ENUMERABLE: Class = Class {
    each: Some(|_, _| {
        let row = |first: i64, second: i64| {
            Value::hash([("foo", Value::from(first)), ("bar", Value::from(second))])
        };
        Ok(vec![row(1, 2), row(2, 1), row(3, 3)])
    }),
    ..Class::enumerable_drop("TestEnumerable")
};

fn amount(me: &Instance, _cx: &mut Context) -> Result<Value, Error> {
    Ok(me.ivar("amount"))
}

const NUMBER_LIKE_THING: Class = Class {
    methods: &[("to_number", amount), ("to_liquid_value", amount)],
    ..Class::drop("NumberLikeThing")
};

const THING_WITH_TO_LIQUID: Class = Class {
    to_liquid: Some(|_, _| Ok(Some(Value::str("foobar")))),
    ..Class::plain("ThingWithToLiquid")
};

/// Ruby's `ArgumentError` from a method that takes arguments and was called by name alone.
fn needs_arguments(expected: usize) -> Error {
    let cause = format!("wrong number of arguments (given 0, expected {expected})");
    Error::internal_with_class("ArgumentError", cause)
}

const LOADER_DROP: Class = Class {
    methods: &[
        ("each_called", |me, _| Ok(me.ivar("each_called"))),
        ("load_slice_called", |me, _| Ok(me.ivar("load_slice_called"))),
        ("each_called=", |_, _| Err(needs_arguments(1))),
        ("load_slice_called=", |_, _| Err(needs_arguments(1))),
        ("load_slice", |_, _| Err(needs_arguments(2))),
    ],
    each: Some(|me, cx| {
        me.set_ivar("each_called", Value::Bool(true));
        each_of(&me.ivar("data"), cx)
    }),
    // `@data[(from..to - 1)]`
    load_slice: Some(|me, from, to, cx| {
        me.set_ivar("load_slice_called", Value::Bool(true));
        let Some(to) = to else { return Err(no_method("-", &Value::Nil)) };
        let last = Int::from(to).sub(&Int::ONE)?;
        let window = Range { begin: Int::from(from), end: Some(last), exclusive: false };
        match value::property(&me.ivar("data"), &Value::from(window), cx)? {
            Some(Value::Array(items)) => Ok(items.to_vec()),
            // What `for` then asks of a slice that is no array.
            Some(other) => Err(no_method("length", &other)),
            None => Err(no_method("[]", &me.ivar("data"))),
        }
    }),
    ..Class::drop("LoaderDrop")
};

const ARRAY_DROP: Class = Class {
    each: Some(|me, cx| each_of(&me.ivar("array"), cx)),
    ..Class::enumerable_drop("ArrayDrop")
};

const INTEGER_DROP: Class = Class {
    methods: &[("to_liquid_value", held)],
    to_s: Some(held_to_s),
    equals: Some(held_equals),
    ..Class::drop("IntegerDrop")
};

const THING_WITH_VALUE: Class =
    Class { methods: &[("value", |_, _| Ok(Value::from(3)))], ..Class::drop("ThingWithValue") };

const BOOLEAN_DROP: Class = Class {
    methods: &[("to_liquid_value", held)],
    to_s: Some(|me, _| Ok(Str::new(if truthy(&me.ivar("value")) { "Yay" } else { "Nay" }))),
    equals: Some(held_equals),
    ..Class::drop("BooleanDrop")
};

const CUSTOM_TO_LIQUID_DROP: Class = Class {
    to_liquid: Some(|me, _| Ok(Some(me.ivar("value")))),
    ..Class::drop("CustomToLiquidDrop")
};

const STRING_DROP: Class = Class {
    methods: &[("to_liquid_value", held), ("to_str", held)],
    to_s: Some(held_as_text),
    inspect: Some(|me, cx| {
        Ok(Str::new(format!("#<StringDrop @value={}>", ruby_inspect(&me.ivar("value"), cx)?)))
    }),
    // `to_liquid_value <=> Liquid::Utils.to_liquid_value(other)`
    compare: Some(|me, rhs, cx| {
        let rhs = to_liquid_value(rhs.clone(), cx)?;
        value::compare(&me.ivar("value"), &rhs, cx)
    }),
    ..Class::drop("StringDrop")
};

const ERROR_DROP: Class = Class {
    methods: &[
        ("standard_error", |_, _| Err(Error::new(ErrorKind::Standard, "standard error"))),
        ("argument_error", |_, _| Err(Error::argument("argument error"))),
        ("syntax_error", |_, _| Err(Error::syntax("syntax error"))),
        ("runtime_error", |_, _| Err(Error::internal_with_class("RuntimeError", "runtime error"))),
        ("exception", |_, _| Err(Error::internal_with_class("Exception", "exception"))),
    ],
    ..Class::drop("ErrorDrop")
};

const SETTINGS_DROP: Class = Class {
    // `@settings[key.to_s] || @settings[key.to_sym]`
    method_missing: Some(|me, key, cx| {
        let settings = me.ivar("settings");
        let read = |key: Value, cx: &mut Context| match value::property(&settings, &key, cx)? {
            Some(found) => Ok(found),
            None => Err(no_method("[]", &settings)),
        };
        let found = read(Value::Str(ruby_to_s(key, cx)?), cx)?;
        if truthy(&found) {
            return Ok(found);
        }
        match key {
            Value::Str(name) => read(Value::symbol(name.to_string_lossy()), cx),
            Value::Symbol(_) => read(key.clone(), cx),
            other => Err(no_method("to_sym", other)),
        }
    }),
    ..Class::drop("SettingsDrop")
};

const SECURITY_VICTIM_DROP: Class = Class {
    methods: &[("name", |me, _| Ok(me.ivar("name"))), ("price", |_, _| Ok(Value::from(42)))],
    ..Class::drop("SecurityVictimDrop")
};

/// `SecurityVictimDrop.new("name" => name)`. The constructor's other instance variables are
/// left out: no method reads them, which is what the security specs are about.
fn victim(name: &str) -> Value {
    build("SecurityVictimDrop", Hash::from_iter([("name", Value::str(name))]), None)
}

const SECURITY_NESTED_DROP: Class = Class {
    methods: &[
        ("child", |_, _| Ok(victim("nested_child"))),
        ("items", |_, _| Ok(Value::array([victim("a"), victim("b")]))),
    ],
    ..Class::drop("SecurityNestedDrop")
};

const SECURITY_ENUMERABLE_DROP: Class = Class {
    methods: &[("title", |_, _| Ok(Value::str("my list")))],
    each: Some(|_, _| Ok([1, 2, 3].map(Value::from).to_vec())),
    ..Class::enumerable_drop("SecurityEnumerableDrop")
};

const SAFE_PROXY_OBJECT: Class = Class {
    to_liquid: Some(|_, _| {
        Ok(Some(Value::hash([("name", Value::str("proxied")), ("safe", Value::Bool(true))])))
    }),
    ..Class::plain("SafeProxyObject")
};

const FAKE_DROP_OBJECT: Class =
    Class { to_liquid: Some(|_, _| Ok(None)), ..Class::plain("FakeDropObject") };

const TO_LIQUID_HASH_OBJECT: Class = Class {
    to_liquid: Some(|_, _| {
        let hash = [("name", Value::str("from_to_liquid")), ("status", Value::str("ok"))];
        Ok(Some(Value::hash(hash)))
    }),
    ..Class::plain("ToLiquidHashObject")
};

const TO_LIQUID_STRING_OBJECT: Class = Class {
    to_liquid: Some(|_, _| Ok(Some(Value::str("i_am_a_string")))),
    ..Class::plain("ToLiquidStringObject")
};

const TO_LIQUID_ARRAY_OBJECT: Class = Class {
    to_liquid: Some(|_, _| Ok(Some(Value::array([10, 20, 30].map(Value::from))))),
    ..Class::plain("ToLiquidArrayObject")
};

const TO_LIQUID_NIL_OBJECT: Class =
    Class { to_liquid: Some(|_, _| Ok(Some(Value::Nil))), ..Class::plain("ToLiquidNilObject") };

const STANDARD_BOOLEAN_DROP: Class = Class {
    methods: &[("to_liquid_value", held)],
    to_s: Some(|me, _| Ok(Str::new(if truthy(&me.ivar("value")) { "true" } else { "false" }))),
    ..Class::drop("StandardBooleanDrop")
};

const STANDARD_NUMBER_DROP: Class = Class {
    methods: &[("to_liquid_value", held), ("to_number", held)],
    to_s: Some(held_to_s),
    ..Class::drop("StandardNumberDrop")
};

const STANDARD_STRING_DROP: Class = Class {
    methods: &[("to_liquid_value", held)],
    to_s: Some(held_as_text),
    // `@value <=> other.to_s`
    compare: Some(|me, rhs, cx| {
        let rhs = Value::Str(ruby_to_s(rhs, cx)?);
        value::compare(&me.ivar("value"), &rhs, cx)
    }),
    ..Class::drop("StandardStringDrop")
};

/// What `StandardMethodDrop` computes for a key such as `square_5`: the regular expression
/// `/^(echo|square|double)_(\d+)$/`, whose anchors match at every line of the key.
fn computed(key: &str) -> Option<Result<Value, Error>> {
    let (operation, number) = key.split('\n').find_map(|line| {
        let (operation, digits) = line.split_once('_')?;
        let number = digits.bytes().all(|byte| byte.is_ascii_digit()).then_some(digits);
        let number = number.and_then(Int::parse)?;
        matches!(operation, "echo" | "square" | "double").then_some((operation, number))
    })?;
    let result = match operation {
        "square" => number.mul(&number),
        "double" => number.mul(&Int::from(2)),
        _ => Ok(number),
    };
    Some(result.map(|result| Value::str(result.to_string())).map_err(Error::from))
}

const STANDARD_METHOD_DROP: Class = Class {
    index: Some(|me, key, cx| match computed(&interpolated(key, cx)?) {
        Some(result) => result.map(Some),
        None => me.invoke(key, cx),
    }),
    ..Class::drop("StandardMethodDrop")
};

const STANDARD_INDEX_DROP: Class = Class {
    index: Some(|_, key, cx| {
        let unknown = || Value::str("unknown");
        Ok(Some(match key {
            Value::Int(_) => {
                let words = ["zero", "one", "two", "three", "four", "five"].map(Value::str);
                match value::property(&Value::array(words), key, cx)? {
                    Some(Value::Nil) | None => unknown(),
                    Some(word) => word,
                }
            }
            Value::Str(_) => key.clone(),
            _ => unknown(),
        }))
    }),
    ..Class::drop("StandardIndexDrop")
};

const SEQUENCE: [&str; 3] = ["first", "second", "third"];

const STANDARD_SEQUENCE_DROP: Class = Class {
    methods: &[
        ("size", |_, _| Ok(Value::from(SEQUENCE.len()))),
        ("first", |_, _| Ok(Value::from(SEQUENCE.first().copied()))),
        ("last", |_, _| Ok(Value::from(SEQUENCE.last().copied()))),
    ],
    each: Some(|_, _| Ok(SEQUENCE.map(Value::str).to_vec())),
    ..Class::enumerable_drop("StandardSequenceDrop")
};

const STANDARD_NIL_DROP: Class =
    Class { to_liquid: Some(|_, _| Ok(Some(Value::Nil))), ..Class::drop("StandardNilDrop") };

const STANDARD_OPAQUE_DROP: Class =
    Class { to_s: Some(|_, _| Ok(Str::new("opaque"))), ..Class::drop("StandardOpaqueDrop") };

const STANDARD_ERROR_DROP: Class = Class {
    // `raise Liquid::Error`. The engine has no kind for the base class, and `Standard` prints
    // the same message.
    index: Some(|_, _, _| {
        Err(Error::new(ErrorKind::Standard, "ErrorDrop: access triggered an error"))
    }),
    ..Class::drop("StandardErrorDrop")
};

const STANDARD_NESTED_DROP: Class = Class {
    methods: &[
        ("to_liquid_value", held),
        ("nested", |me, _| Ok(me.itself())),
        ("square", |me, cx| {
            let value = to_number(&me.ivar("value"), cx)?;
            let ivars = Hash::from_iter([("value", Value::from(value.mul(&value)?))]);
            Ok(Instance::build(me.class(), ivars))
        }),
    ],
    to_s: Some(held_to_s),
    ..Class::drop("StandardNestedDrop")
};
