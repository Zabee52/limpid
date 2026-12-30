//! A host can defer conversion of each top-level value until a template needs it.

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;

use super::{Encoding, Object, Str, Value, record_capacity};
use crate::{Context, Error};

impl Value {
    /// Builds the globals for [a render](crate::Template::render) from an immutable snapshot.
    /// Only the listed UTF-8 names exist. The first lookup of each distinct name calls
    /// `resolve`, even if it returns nil. A missing name never calls it.
    ///
    /// Clones, partials and subsequent renders using these globals share the resolved values.
    /// Build fresh globals for each new input. The resolver must not depend on render state
    /// or look up a name on these globals while it is being resolved. For dynamic or fallible
    /// lookups implement [`Object`] instead. Use this object only as the root globals.
    ///
    /// ```
    /// use limpid::{Environment, ParseOptions, RenderOptions, Value};
    /// let records = std::collections::HashMap::from([("title", "Sale"), ("note", "Later")]);
    /// let names = records.keys().copied().collect::<Vec<_>>();
    /// let globals = Value::lazy_globals(names, move |name| {
    ///     records.get(name).map(Value::str).unwrap_or_default()
    /// });
    /// let t = Environment::builder().build().parse("{{ title }}", &ParseOptions::default())?;
    /// assert_eq!(t.render(&globals, RenderOptions::default())?.output, b"Sale");
    /// # Ok::<(), limpid::Error>(())
    /// ```
    pub fn lazy_globals(
        names: impl IntoIterator<Item = impl Into<String>>,
        resolve: impl Fn(&str) -> Value + Send + Sync + 'static,
    ) -> Value {
        let names = names.into_iter();
        let mut fields = HashMap::with_capacity(record_capacity(names.size_hint()));
        for name in names {
            fields.entry(name.into()).or_default();
        }
        Value::object(Globals { fields, resolve })
    }
}

struct Globals<F> {
    fields: HashMap<String, OnceLock<Value>>,
    resolve: F,
}

impl<F> fmt::Debug for Globals<F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Globals").finish_non_exhaustive()
    }
}

impl<F: Fn(&str) -> Value + Send + Sync + 'static> Object for Globals<F> {
    fn get(&self, key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        let Some(text) = key.as_str() else { return Ok(None) };
        if !text.matches_encoding(Encoding::Utf8) {
            return Ok(None);
        }
        let Some((name, cell)) = text.as_str().and_then(|name| self.fields.get_key_value(name))
        else {
            return Ok(None);
        };
        Ok(Some(cell.get_or_init(|| (self.resolve)(name)).clone()))
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::empty())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::{Environment, ParseOptions, RenderMode, RenderOptions};

    #[test]
    fn duplicate_names_avoid_speculative_cache_capacity() {
        let count = 50_000;
        let resolve: fn(&str) -> Value = |_| Value::Nil;
        let input = Value::lazy_globals(std::iter::repeat_n("title", count), resolve);
        let fields = &input.downcast::<Globals<fn(&str) -> Value>>().unwrap().fields;
        assert_eq!(fields.len(), 1);
        assert!(fields.capacity() < count);
    }

    #[test]
    fn a_snapshot_only_builds_used_names_once_even_across_partials() -> Result<(), Error> {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let globals = Value::lazy_globals(["title", "title", "nothing", "unused"], move |name| {
            counter.fetch_add(1, Ordering::Relaxed);
            match name {
                "title" => Value::str("a"),
                _ => Value::Nil,
            }
        });
        let env = Environment::builder().build();
        let tpl = env.parse(
            "{{ title }}{{ nothing }}{{ nothing }}{% render 'p' %}{{ self.title }}",
            &ParseOptions::default(),
        )?;
        let options = || RenderOptions {
            strict_variables: true,
            mode: RenderMode::Raise,
            partials: Some(Arc::new(HashMap::from([("p".to_string(), "{{ title }}".to_string())]))),
            ..RenderOptions::default()
        };
        for input in [globals.clone(), globals.clone()] {
            assert_eq!(tpl.render(&input, options())?.output, b"aaa");
        }
        let missing = env.parse("{{ absent }}", &ParseOptions::default())?;
        assert!(missing.render(&globals, options()).is_err());
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        let other = Value::lazy_globals(["title", "nothing"], |_| Value::str("b"));
        assert_eq!(tpl.render(&other, options())?.output, b"bbbbb");
        Ok(())
    }
}
