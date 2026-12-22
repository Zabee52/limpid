//! Liquid's hash: insertion order, any value as a key, keys matched by key equality.

use std::collections::HashMap;

use super::relate::key_eq_at;
use super::{Str, Value, key_hash};

/// A Ruby hash. Under key equality `1`, `1.0` and `"1"` are three different keys.
#[derive(Clone, Debug, Default)]
pub struct Hash {
    entries: Vec<(Value, Value)>,
    /// From a key's hash to the positions in `entries` that share it.
    index: HashMap<u64, Vec<usize>>,
}

impl Hash {
    pub fn new() -> Hash {
        Hash::default()
    }

    /// `depth` is how many hashes are being compared around this lookup: 0 for a lookup of
    /// its own.
    fn position(&self, key: &Value, depth: usize) -> Option<usize> {
        let candidates = self.index.get(&key_hash(key))?;
        candidates.iter().copied().find(|&at| {
            self.entries.get(at).is_some_and(|(stored, _)| key_eq_at(stored, key, depth))
        })
    }

    /// Sets `key`. A key that is already present keeps its place.
    pub fn insert(&mut self, key: impl Into<Value>, value: Value) {
        let key = key.into();
        match self.position(&key, 0).and_then(|at| self.entries.get_mut(at)) {
            Some(entry) => entry.1 = value,
            None => {
                self.index.entry(key_hash(&key)).or_default().push(self.entries.len());
                self.entries.push((key, value));
            }
        }
    }

    pub fn get(&self, key: &Value) -> Option<&Value> {
        self.get_at(key, 0)
    }

    /// [`Hash::get`] while two hashes are compared, `depth` hashes down.
    pub(super) fn get_at(&self, key: &Value, depth: usize) -> Option<&Value> {
        self.position(key, depth).and_then(|at| self.entries.get(at)).map(|(_, value)| value)
    }

    /// The value under a string key.
    pub fn get_str(&self, key: &str) -> Option<&Value> {
        self.get(&Value::Str(Str::new(key)))
    }

    pub fn contains_key(&self, key: &Value) -> bool {
        self.position(key, 0).is_some()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entries in insertion order.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&Value, &Value)> + ExactSizeIterator {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    pub fn first(&self) -> Option<(&Value, &Value)> {
        self.iter().next()
    }
}

impl<K: Into<Value>> FromIterator<(K, Value)> for Hash {
    fn from_iter<I: IntoIterator<Item = (K, Value)>>(entries: I) -> Hash {
        let mut hash = Hash::new();
        for (key, value) in entries {
            hash.insert(key, value);
        }
        hash
    }
}
