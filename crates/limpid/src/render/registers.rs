//! Host values a render carries for filters, tags and objects. Templates cannot see them.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;

/// Values the host hands to a render, found again by their type with
/// [`Context::register`](super::Context::register). They are not Liquid values, and no template
/// can read them.
#[derive(Default)]
pub struct Registers {
    values: HashMap<TypeId, Box<dyn Any + Send + Sync>>,
}

impl Registers {
    pub fn new() -> Registers {
        Registers::default()
    }

    /// Stores `value`, replacing an earlier one of the same type.
    pub fn insert<T: Any + Send + Sync>(&mut self, value: T) -> &mut Registers {
        self.values.insert(TypeId::of::<T>(), Box::new(value));
        self
    }

    /// Like [`Registers::insert`], for building in one expression.
    pub fn with<T: Any + Send + Sync>(mut self, value: T) -> Registers {
        self.insert(value);
        self
    }

    pub fn get<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.values.get(&TypeId::of::<T>()).and_then(|value| value.downcast_ref())
    }
}

impl fmt::Debug for Registers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Registers({} values)", self.values.len())
    }
}
