//! Liquid's hash: insertion order, any value as a key, keys matched by key equality.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::{DefaultHasher, Hash as _, Hasher};

use super::relate::key_eq_at;
use super::{Encoding, Value, key_eq, key_hash};

/// Small records from the host usually have a handful of string fields. Scan those in place,
/// but bound the scan and never use it for keys that can themselves be collections.
const LINEAR_LIMIT: usize = 16;
/// Bound the number of byte comparisons on every probe, even for a large sorted input.
const SORTED_LIMIT: usize = 64;

/// A Ruby hash. Under key equality `1`, `1.0` and `"1"` are three different keys.
#[derive(Clone, Debug, Default)]
pub struct Hash {
    entries: Vec<(Value, Value)>,
    /// Without an index, keys are strings. Above LINEAR_LIMIT their bytes must also be
    /// strictly increasing, so a lookup by bytes can have at most one candidate.
    index: Option<HashMap<u64, Positions>>,
}

/// Only a collision needs storage beyond the slot in the index.
#[derive(Clone, Debug)]
enum Positions {
    One(usize),
    Many(Vec<usize>),
}

impl Positions {
    fn push(&mut self, at: usize) {
        match self {
            Self::One(first) => *self = Self::Many(vec![*first, at]),
            Self::Many(positions) => positions.push(at),
        }
    }

    fn find(&self, entries: &[(Value, Value)], matches: impl Fn(&Value) -> bool) -> Option<usize> {
        let positions = match self {
            Self::One(at) => std::slice::from_ref(at),
            Self::Many(positions) => positions.as_slice(),
        };
        positions.iter().copied().find(|&at| entries.get(at).is_some_and(|(k, _)| matches(k)))
    }
}

// String probes can come from a borrowed &str, without constructing a Value.
fn string_hash(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

fn index_hash(key: &Value) -> u64 {
    match key {
        Value::Str(s) => string_hash(s.as_bytes()),
        _ => key_hash(key),
    }
}

fn build_index(entries: &[(Value, Value)], capacity: usize) -> HashMap<u64, Positions> {
    let mut index = HashMap::<u64, Positions>::with_capacity(capacity);
    for (at, (stored, _)) in entries.iter().enumerate() {
        index.entry(index_hash(stored)).and_modify(|p| p.push(at)).or_insert(Positions::One(at));
    }
    index
}

impl Hash {
    pub fn new() -> Hash {
        Hash::default()
    }

    fn string_position(&self, bytes: &[u8], encoding: Encoding) -> Option<usize> {
        let matches = |key: &Value| key.as_str().is_some_and(|s| s.equals_bytes(bytes, encoding));
        match &self.index {
            None if self.len() <= LINEAR_LIMIT => {
                self.entries.iter().position(|(key, _)| matches(key))
            }
            None => {
                let at = self
                    .entries
                    .binary_search_by(|(key, _)| {
                        key.as_str().map(|s| s.as_bytes()).cmp(&Some(bytes))
                    })
                    .ok()?;
                self.entries.get(at)?.0.as_str()?.matches_encoding(encoding).then_some(at)
            }
            Some(index) => index.get(&string_hash(bytes))?.find(&self.entries, matches),
        }
    }

    /// `depth` is how many hashes are being compared around this lookup: 0 for a lookup of
    /// its own.
    fn position(&self, key: &Value, depth: usize) -> Option<usize> {
        if let Value::Str(s) = key {
            return self.string_position(s.as_bytes(), s.encoding());
        }
        let positions = self.index.as_ref()?.get(&key_hash(key))?;
        positions.find(&self.entries, |stored| key_eq_at(stored, key, depth))
    }

    /// Sets `key`. A key that is already present keeps its place.
    pub fn insert(&mut self, key: impl Into<Value>, value: Value) {
        let key = key.into();
        if self.index.is_none()
            && let Value::Str(s) = &key
        {
            if let Some(entry) = self
                .string_position(s.as_bytes(), s.encoding())
                .and_then(|at| self.entries.get_mut(at))
            {
                entry.1 = value;
                return;
            }
            if self.len() < LINEAR_LIMIT {
                self.entries.push((key, value));
                return;
            }
        }

        let index = self.index.get_or_insert_with(|| {
            build_index(&self.entries, self.entries.len().saturating_add(1))
        });
        let at = self.entries.len();
        match index.entry(index_hash(&key)) {
            Entry::Vacant(slot) => {
                slot.insert(Positions::One(at));
            }
            Entry::Occupied(mut slot) => {
                if let Some(entry) = slot
                    .get()
                    .find(&self.entries, |stored| key_eq(stored, &key))
                    .and_then(|pos| self.entries.get_mut(pos))
                {
                    entry.1 = value;
                    return;
                }
                slot.get_mut().push(at);
            }
        }
        self.entries.push((key, value));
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
        let at = self.string_position(key.as_bytes(), Encoding::Utf8)?;
        self.entries.get(at).map(|(_, value)| value)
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

    /// A loop can start anywhere in insertion order, including at the last pair.
    pub(super) fn entry_at(&self, index: usize) -> Option<&(Value, Value)> {
        self.entries.get(index)
    }

    /// The entries in insertion order.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&Value, &Value)> + ExactSizeIterator {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    pub fn first(&self) -> Option<(&Value, &Value)> {
        self.iter().next()
    }
}

/// Host iterators can overstate their size or supply the same name repeatedly.
pub(super) fn record_capacity((lower, upper): (usize, Option<usize>)) -> usize {
    if upper == Some(lower) { lower.min(1024) } else { 0 }
}

impl<K: Into<Value>> FromIterator<(K, Value)> for Hash {
    fn from_iter<I: IntoIterator<Item = (K, Value)>>(entries: I) -> Hash {
        let entries = entries.into_iter();
        let capacity = record_capacity(entries.size_hint());
        let mut ordered = capacity <= SORTED_LIMIT;
        let mut hash = Hash {
            entries: Vec::with_capacity(capacity),
            index: (!ordered).then(|| HashMap::with_capacity(capacity)),
        };
        // Increasing bytes prove each new string key is unique, as in a sorted JSON map.
        // Fall back permanently at the first exception, including another encoding of a key.
        for (key, value) in entries {
            let key = key.into();
            if ordered {
                if hash.len() < SORTED_LIMIT
                    && let Value::Str(s) = &key
                    && hash.entries.last().is_none_or(|(last, _)| {
                        last.as_str().is_some_and(|prev| prev.as_bytes() < s.as_bytes())
                    })
                {
                    hash.entries.push((key, value));
                    continue;
                }
                ordered = false;
                if capacity > LINEAR_LIMIT {
                    hash.index = Some(build_index(&hash.entries, capacity));
                }
            }
            hash.insert(key, value);
        }
        hash
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Str;

    #[test]
    fn indexing_keeps_the_first_key_and_last_value_across_encodings() {
        let mut hash = Hash::new();
        let binary = Value::from(Str::new("é").with_encoding(Encoding::Binary));
        let ascii = Str::new("name").with_encoding(Encoding::UsAscii);
        hash.insert(ascii, Value::Nil);
        hash.insert(binary.clone(), Value::Bool(false));
        assert!(hash.get_str("é").is_none());
        hash.insert("é", Value::Bool(true));
        for indexed in [false, true] {
            if indexed {
                for n in 0..LINEAR_LIMIT {
                    hash.insert(n.to_string(), Value::from(n));
                }
            }
            hash.insert("name", Value::Bool(indexed));
            assert_eq!(hash.first().unwrap().0.as_str().unwrap().encoding(), Encoding::UsAscii);
            assert!(matches!(hash.get_str("name"), Some(Value::Bool(b)) if *b == indexed));
            assert!(matches!(hash.get_str("é"), Some(Value::Bool(true))));
            assert!(matches!(hash.get(&binary), Some(Value::Bool(false))));
        }
        hash.insert(binary.clone(), Value::Nil);
        assert!(matches!(hash.get(&binary), Some(Value::Nil)));
        assert!(matches!(hash.get_str("é"), Some(Value::Bool(true))));
        assert_eq!(hash.len(), LINEAR_LIMIT + 3);
    }

    #[test]
    fn replacing_a_key_at_the_threshold_keeps_the_record_small() {
        let mut hash: Hash = (0..LINEAR_LIMIT).map(|n| (n.to_string(), Value::Nil)).collect();
        hash.insert("0", Value::Bool(true));
        assert!(hash.index.is_none());
        assert!(matches!(hash.get_str("0"), Some(Value::Bool(true))));
    }

    #[test]
    fn a_non_string_key_can_trigger_indexing_before_the_limit() {
        let mut hash: Hash = [("1", Value::Bool(true))].into_iter().collect();
        for key in [Value::symbol("1"), Value::from(1), Value::from(1.0)] {
            hash.insert(key.clone(), Value::Nil);
            assert!(hash.contains_key(&key));
        }
        assert_eq!(hash.len(), 4);
        assert!(matches!(hash.get_str("1"), Some(Value::Bool(true))));
    }

    #[test]
    fn a_sorted_prefix_stops_at_the_first_end_of_input() {
        let mut source = [Some(("a", Value::Nil)), None, Some(("b", Value::Nil))].into_iter();
        let hash: Hash = std::iter::from_fn(|| source.next().flatten()).collect();
        assert_eq!(hash.len(), 1);
        assert!(hash.get_str("a").is_some());
        assert!(hash.get_str("b").is_none());
    }

    #[test]
    fn a_sorted_stream_with_no_size_hint_still_builds_an_index_above_the_limit() {
        let hash: Hash = (0..=SORTED_LIMIT)
            .filter(|_| true)
            .map(|i| (format!("{i:05}"), Value::from(i)))
            .collect();
        assert!(hash.index.is_some());
        assert_eq!(hash.len(), SORTED_LIMIT + 1);
        assert!(hash.get_str("00000").is_some());
    }

    #[test]
    fn sorted_keys_survive_replacement_and_promotion() {
        let mut hash: Hash = (0..64).map(|i| (format!("field_{i:02}"), Value::from(i))).collect();
        assert!(hash.index.is_none());
        for i in 0..64 {
            assert!(
                matches!(hash.get_str(&format!("field_{i:02}")), Some(Value::Int(n)) if *n == i.into())
            );
        }
        assert!(hash.get_str("field").is_none());
        hash.insert("field_16", Value::Nil);
        assert!(hash.index.is_none());
        hash.insert("a", Value::Bool(true));
        assert!(hash.index.is_some());
        assert!(matches!(hash.get_str("field_16"), Some(Value::Nil)));
        assert_eq!(hash.len(), 65);
        assert_eq!(hash.iter().last().unwrap().0.as_str().unwrap().as_str(), Some("a"));
    }

    #[test]
    fn sorted_prefix_then_a_duplicate_or_another_encoding() {
        let binary = Str::new("é").with_encoding(Encoding::Binary);
        let prefix = (0..32).map(|i| (Str::new(format!("{i:02}")), Value::Nil));
        let mut hash: Hash = prefix
            .chain([(binary.clone(), Value::Bool(false)), (Str::new("00"), Value::Bool(true))])
            .collect();
        assert!(matches!(hash.get_str("00"), Some(Value::Bool(true))));
        assert!(hash.get_str("é").is_none());
        hash.insert("é", Value::Bool(true));
        assert!(matches!(hash.get_str("é"), Some(Value::Bool(true))));
        assert!(matches!(hash.get(&binary.into()), Some(Value::Bool(false))));
        assert_eq!(hash.len(), 34);
    }

    #[test]
    fn large_records_collected_in_one_pass_preserve_their_order() {
        let value = Value::hash((0..64).map(|n| (format!("field_{n}"), Value::from(n))));
        let hash = value.as_hash().unwrap();
        for (n, (key, value)) in hash.iter().enumerate() {
            let name = format!("field_{n}");
            assert_eq!(key.as_str().unwrap().as_bytes(), name.as_bytes());
            assert!(std::ptr::eq(hash.get_str(&name).unwrap(), value));
        }
    }
}
