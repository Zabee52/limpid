//! The legacy pattern grammar: what Ruby Liquid's regular expressions match, written out by
//! hand. `strict` reads most tags with these, and `lax` will read all of them.
//!
//! Each scanner names the pattern it stands for. A pattern that is not anchored matches at the
//! leftmost place it can, and the scanners search the same way.
//!
//! A scanner reads its text once, however long. One that tries a start, scans a run and fails
//! after it goes on at the end of that run and not at the next character: every start inside
//! the run reaches the same end and fails there too, and trying each would take time that
//! grows with the square of the run. `tests/never_panics.rs` holds them to it.

use crate::value::is_space_byte;

fn byte(text: &str, at: usize) -> Option<u8> {
    text.as_bytes().get(at).copied()
}

fn slice(text: &str, from: usize, to: usize) -> &str {
    text.get(from..to).unwrap_or_default()
}

fn skip_spaces(text: &str, mut at: usize) -> usize {
    while byte(text, at).is_some_and(is_space_byte) {
        at = at.saturating_add(1);
    }
    at
}

/// The byte positions a pattern may start at: every character boundary.
fn starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    text.char_indices().map(|(at, _)| at).chain(std::iter::once(text.len()))
}

/// The start after `at`: the next character boundary.
fn next_start(text: &str, at: usize) -> usize {
    let width = text.get(at..).and_then(|rest| rest.chars().next()).map_or(1, char::len_utf8);
    at.saturating_add(width)
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// `QuotedString`: `"[^"]*"|'[^']*'`. The end of the string that starts at `at`.
fn quoted_string(text: &str, at: usize) -> Option<usize> {
    let quote = byte(text, at).filter(|b| matches!(b, b'"' | b'\''))?;
    let inside = at.saturating_add(1);
    let rest = text.as_bytes().get(inside..)?;
    let close = rest.iter().position(|&b| b == quote)?;
    Some(inside.saturating_add(close).saturating_add(1))
}

/// One step of the second branch of `QuotedFragment`: a quoted string, or one character that
/// is not whitespace, a comma, a pipe or a quote.
fn fragment_step(text: &str, at: usize) -> Option<usize> {
    match byte(text, at)? {
        b'"' | b'\'' => quoted_string(text, at),
        b if is_space_byte(b) || b == b',' || b == b'|' => None,
        _ => {
            let width = text.get(at..)?.chars().next()?.len_utf8();
            Some(at.saturating_add(width))
        }
    }
}

/// The longest run of fragment steps from `at`: `QuotedFragment+`. `None` when there is none.
fn fragment_run(text: &str, at: usize) -> Option<usize> {
    let mut end = at;
    while let Some(next) = fragment_step(text, end) {
        end = next;
    }
    (end > at).then_some(end)
}

/// `QuotedFragment` on its own: a quoted string when one starts here, else the longest run.
fn quoted_fragment(text: &str, at: usize) -> Option<usize> {
    quoted_string(text, at).or_else(|| fragment_run(text, at))
}

/// `/(QuotedFragment)/`: the first quoted fragment anywhere in the text.
pub fn first_fragment(text: &str) -> Option<&str> {
    starts(text).find_map(|at| quoted_fragment(text, at).map(|end| slice(text, at, end)))
}

/// `VariableSignature`: `\(?[\w\-\.\[\]]\)?`.
fn signature(text: &str, at: usize) -> Option<usize> {
    let is_signature = |b: u8| is_word(b) || matches!(b, b'-' | b'.' | b'[' | b']');
    let after_paren = at.saturating_add(1);
    let mut end =
        if byte(text, at) == Some(b'(') && byte(text, after_paren).is_some_and(is_signature) {
            after_paren.saturating_add(1)
        } else if byte(text, at).is_some_and(is_signature) {
            after_paren
        } else {
            return None;
        };
    if byte(text, end) == Some(b')') {
        end = end.saturating_add(1);
    }
    Some(end)
}

fn signature_run(text: &str, at: usize) -> Option<usize> {
    let mut end = at;
    while let Some(next) = signature(text, end) {
        end = next;
    }
    (end > at).then_some(end)
}

/// `/(VariableSignature+)/`, the target of `capture`: the first run of signature characters.
pub fn first_signature(text: &str) -> Option<&str> {
    starts(text).find_map(|at| signature_run(text, at).map(|end| slice(text, at, end)))
}

/// `/(VariableSignature+)\s*=\s*(.*)\s*/m`, the markup of `assign`: the target and the source.
pub fn assignment(text: &str) -> Option<(&str, &str)> {
    let mut at = 0usize;
    while at < text.len() {
        let Some(end) = signature_run(text, at) else {
            at = next_start(text, at);
            continue;
        };
        let equals = skip_spaces(text, end);
        if byte(text, equals) == Some(b'=') {
            let source = skip_spaces(text, equals.saturating_add(1));
            return Some((slice(text, at, end), slice(text, source, text.len())));
        }
        // No `=` follows this run, from whichever of its characters the target starts.
        at = end;
    }
    None
}

/// `/(\w[\w-]*)\s*\:\s*(QuotedFragment)/` scanned over the text: every `key: value` pair.
pub fn attributes(text: &str) -> Vec<(&str, &str)> {
    let mut found = Vec::new();
    let mut at = 0usize;
    while at < text.len() {
        let Some(key_end) = attribute_key(text, at) else {
            at = at.saturating_add(1);
            continue;
        };
        at = match attribute_value(text, key_end) {
            Some((value, end)) => {
                found.push((slice(text, at, key_end), value));
                end
            }
            // No `: value` follows this key, from whichever of its characters it starts.
            None => key_end,
        };
    }
    found
}

/// The end of the key that starts at `at`: `\w[\w-]*`.
fn attribute_key(text: &str, at: usize) -> Option<usize> {
    if !byte(text, at).is_some_and(is_word) {
        return None;
    }
    let mut key_end = at.saturating_add(1);
    while byte(text, key_end).is_some_and(|b| is_word(b) || b == b'-') {
        key_end = key_end.saturating_add(1);
    }
    Some(key_end)
}

/// What follows a key: `\s*\:\s*(QuotedFragment)`. The value and where it ends.
fn attribute_value(text: &str, key_end: usize) -> Option<(&str, usize)> {
    let colon = skip_spaces(text, key_end);
    if byte(text, colon) != Some(b':') {
        return None;
    }
    let value = skip_spaces(text, colon.saturating_add(1));
    let end = quoted_fragment(text, value)?;
    Some((slice(text, value, end), end))
}

/// `/\A(\w[\w-]*)\s*\:\s*(QuotedFragment)\z/`: the whole text as one `key: value` pair.
pub fn just_attribute(text: &str) -> Option<(&str, &str)> {
    let key_end = attribute_key(text, 0)?;
    let (value, end) = attribute_value(text, key_end)?;
    (end == text.len()).then_some((slice(text, 0, key_end), value))
}

/// The `when` pattern, `/(QuotedFragment)(?:(?:\s+or\s+|\s*\,\s*)(QuotedFragment.*))?/m`: the
/// first value, and the rest of the markup when another value follows a separator.
pub fn when_value(text: &str) -> Option<(&str, Option<&str>)> {
    starts(text).find_map(|at| {
        let end = quoted_fragment(text, at)?;
        Some((slice(text, at, end), when_rest(text, end)))
    })
}

fn when_rest(text: &str, at: usize) -> Option<&str> {
    let spaces_end = skip_spaces(text, at);
    let after_or = (spaces_end > at && slice(text, spaces_end, text.len()).starts_with("or"))
        .then(|| spaces_end.saturating_add(2))
        .filter(|&end| byte(text, end).is_some_and(is_space_byte))
        .map(|end| skip_spaces(text, end));
    let after_comma = (byte(text, spaces_end) == Some(b','))
        .then(|| skip_spaces(text, spaces_end.saturating_add(1)));
    let next = after_or.or(after_comma)?;
    quoted_fragment(text, next).map(|_| slice(text, next, text.len()))
}

/// The named form of `cycle`, `/\A(QuotedFragment)\s*\:\s*(.*)/m`: the name and the values.
pub fn named_cycle(text: &str) -> Option<(&str, &str)> {
    let after = |end: usize| {
        let colon = skip_spaces(text, end);
        (byte(text, colon) == Some(b':'))
            .then(|| slice(text, skip_spaces(text, colon.saturating_add(1)), text.len()))
    };
    // A quoted string first, as the pattern's first branch has it.
    if let Some(end) = quoted_string(text, 0)
        && let Some(values) = after(end)
    {
        return Some((slice(text, 0, end), values));
    }
    // Then the longest run that a colon follows. The run may itself hold colons, and the
    // pattern gives them back one step at a time.
    let mut ends = Vec::new();
    let mut end = 0usize;
    while let Some(next) = fragment_step(text, end) {
        end = next;
        ends.push(end);
    }
    ends.into_iter().rev().find_map(|end| after(end).map(|values| (slice(text, 0, end), values)))
}

/// Whether the text starts with a quoted fragment, `/\A(QuotedFragment)+/`.
pub fn starts_with_fragment(text: &str) -> bool {
    quoted_fragment(text, 0).is_some()
}

/// What `include` and `render` read from their markup.
#[derive(Debug, PartialEq, Eq)]
pub struct PartialMarkup<'a> {
    pub template: &'a str,
    /// `with` or `for`, and the expression after it.
    pub with: Option<(&'a str, &'a str)>,
    pub alias: Option<&'a str>,
}

/// The `include` pattern, and with `quoted_only` the `render` pattern, whose template name is
/// a run of quoted strings:
/// `/(NAME+)(\s+(with|for)\s+(QuotedFragment+))?(\s+(?:as)\s+(VariableSegment+))?/`.
pub fn partial_markup(text: &str, quoted_only: bool) -> Option<PartialMarkup<'_>> {
    let name_run = |at: usize| {
        if quoted_only {
            let mut end = at;
            while let Some(next) = quoted_string(text, end) {
                end = next;
            }
            (end > at).then_some(end)
        } else {
            fragment_run(text, at)
        }
    };
    let (start, name_end) = starts(text).find_map(|at| name_run(at).map(|end| (at, end)))?;
    let mut at = name_end;
    let mut with = None;
    let keyword_start = skip_spaces(text, at);
    if keyword_start > at {
        let rest = slice(text, keyword_start, text.len());
        let keyword = ["with", "for"].into_iter().find(|keyword| rest.starts_with(keyword));
        if let Some(keyword) = keyword {
            let after_keyword = keyword_start.saturating_add(keyword.len());
            let value_start = skip_spaces(text, after_keyword);
            if value_start > after_keyword
                && let Some(value_end) = fragment_run(text, value_start)
            {
                with = Some((keyword, slice(text, value_start, value_end)));
                at = value_end;
            }
        }
    }
    let mut alias = None;
    let as_start = skip_spaces(text, at);
    if as_start > at && slice(text, as_start, text.len()).starts_with("as") {
        let after_as = as_start.saturating_add(2);
        let name_start = skip_spaces(text, after_as);
        let mut name_end = name_start;
        while byte(text, name_end).is_some_and(|b| is_word(b) || b == b'-') {
            name_end = name_end.saturating_add(1);
        }
        if name_start > after_as && name_end > name_start {
            alias = Some(slice(text, name_start, name_end));
        }
    }
    Some(PartialMarkup { template: slice(text, start, name_end), with, alias })
}

/// The `tablerow` pattern, `/(\w+)\s+in\s+(QuotedFragment+)/`: the variable and the collection.
pub fn tablerow_markup(text: &str) -> Option<(&str, &str)> {
    let mut at = 0usize;
    while at < text.len() {
        let mut name_end = at;
        while byte(text, name_end).is_some_and(is_word) {
            name_end = name_end.saturating_add(1);
        }
        if name_end == at {
            at = next_start(text, at);
            continue;
        }
        if let Some(collection) = tablerow_collection(text, name_end) {
            return Some((slice(text, at, name_end), collection));
        }
        // No ` in collection` follows this name, from whichever of its characters it starts.
        at = name_end;
    }
    None
}

/// What follows the variable of `tablerow`: `\s+in\s+(QuotedFragment+)`.
fn tablerow_collection(text: &str, name_end: usize) -> Option<&str> {
    let in_start = skip_spaces(text, name_end);
    if in_start == name_end || !slice(text, in_start, text.len()).starts_with("in") {
        return None;
    }
    let after_in = in_start.saturating_add(2);
    let collection = skip_spaces(text, after_in);
    if collection == after_in {
        return None;
    }
    let end = fragment_run(text, collection)?;
    Some(slice(text, collection, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragments() {
        assert_eq!(first_fragment("  'a b' c"), Some("'a b'"));
        assert_eq!(first_fragment(", x.y['k'] | z"), Some("x.y['k']"));
        assert_eq!(first_fragment(" , | "), None);
    }

    #[test]
    fn assignments() {
        assert_eq!(assignment("x = 1 | plus: 2 "), Some(("x", "1 | plus: 2 ")));
        assert_eq!(assignment("foo bar = 'a'"), Some(("bar", "'a'")));
        assert_eq!(assignment("a.b=c"), Some(("a.b", "c")));
        assert_eq!(assignment("x 1"), None);
        assert_eq!(first_signature(" 'var' "), Some("var"));
    }

    #[test]
    fn attribute_pairs() {
        assert_eq!(
            attributes("a: 1, b-c : 'x y', d:e.f"),
            [("a", "1"), ("b-c", "'x y'"), ("d", "e.f")]
        );
        assert_eq!(just_attribute("key: 'v'"), Some(("key", "'v'")));
        assert_eq!(just_attribute("key: 'v' x"), None);
    }

    #[test]
    fn when_values() {
        assert_eq!(when_value("1 or 2, 3"), Some(("1", Some("2, 3"))));
        assert_eq!(when_value("'a' , 'b'"), Some(("'a'", Some("'b'"))));
        assert_eq!(when_value("x"), Some(("x", None)));
        assert_eq!(when_value("x or"), Some(("x", None)));
        assert_eq!(when_value(" "), None);
    }

    #[test]
    fn cycles() {
        assert_eq!(named_cycle("name: 'a', 'b'"), Some(("name", "'a', 'b'")));
        assert_eq!(named_cycle("'g' : 1, 2"), Some(("'g'", "1, 2")));
        assert_eq!(named_cycle("a:b: c"), Some(("a:b", "c")));
        assert_eq!(named_cycle("'a', 'b'"), None);
    }

    #[test]
    fn partial_tags() {
        let markup = partial_markup("'card' with products[0] as item, a: 1", false).unwrap();
        assert_eq!(markup.template, "'card'");
        assert_eq!(markup.with, Some(("with", "products[0]")));
        assert_eq!(markup.alias, Some("item"));
        let render = partial_markup("name 'x' for list", true).unwrap();
        assert_eq!((render.template, render.with), ("'x'", Some(("for", "list"))));
        assert!(partial_markup("name", true).is_none());
        assert_eq!(tablerow_markup("a b in list cols:2"), Some(("b", "list")));
    }
}
