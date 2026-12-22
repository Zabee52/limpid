//! The `forloop` object of `for`, and of `render ... for`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::Context;
use crate::error::Error;
use crate::value::{Int, Object, Str, Value};

/// Liquid's `forloop`: where a loop stands. The loop that owns it moves it on with
/// [`ForLoop::increment`] after each pass.
#[derive(Debug)]
pub struct ForLoop {
    name: Str,
    length: usize,
    parent: Value,
    index: AtomicUsize,
}

impl ForLoop {
    /// `parent` is the `forloop` of the enclosing loop, or nil.
    pub fn new(name: impl Into<Str>, length: usize, parent: Value) -> Arc<ForLoop> {
        Arc::new(ForLoop { name: name.into(), length, parent, index: AtomicUsize::new(0) })
    }

    /// Moves to the next pass.
    pub fn increment(&self) {
        self.index.fetch_add(1, Ordering::Relaxed);
    }

    fn index(&self) -> Int {
        Int::from(self.index.load(Ordering::Relaxed))
    }

    fn property(&self, name: &[u8]) -> Option<Result<Value, Error>> {
        let length = Int::from(self.length);
        let int = |result: Result<Int, crate::value::MathError>| {
            result.map(Value::Int).map_err(Error::from)
        };
        Some(match name {
            b"length" => Ok(Value::Int(length)),
            b"parentloop" => Ok(self.parent.clone()),
            b"name" => Ok(Value::Str(self.name.clone())),
            b"index" => int(self.index().add(&Int::ONE)),
            b"index0" => Ok(Value::Int(self.index())),
            b"rindex" => int(length.sub(&self.index())),
            b"rindex0" => int(length.sub(&self.index()).and_then(|rest| rest.sub(&Int::ONE))),
            b"first" => Ok(Value::Bool(self.index().is_zero())),
            b"last" => int(self.index().add(&Int::ONE))
                .map(|next| Value::Bool(matches!(next, Value::Int(n) if n == length))),
            _ => return None,
        })
    }
}

impl Object for ForLoop {
    fn get(&self, key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        match key {
            Value::Str(name) => self.property(name.as_bytes()).transpose(),
            _ => Ok(None),
        }
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("Liquid::ForloopDrop"))
    }
}
