//! Printing: `to_s`, `inspect`, and what `{{ }}` writes.

use super::{Encoding, Hash, Range, Str, Value, float_digits};
use crate::error::Error;
use crate::render::{Context, Output};

/// How deep printing follows nested arrays and hashes. Deeper levels print as Ruby prints a
/// structure that contains itself.
const MAX_DEPTH: usize = 256;

/// The one conversion to a string, for output and filters alike.
pub fn to_s(value: &Value, cx: &mut Context) -> Result<Str, Error> {
    Ok(match value {
        Value::Nil => Str::ascii_or_utf8(""),
        Value::Str(s) => s.clone(),
        Value::Object(object) => object.to_s(cx)?,
        Value::Symbol(name) => Str::ascii_or_utf8(name),
        other => {
            let mut bytes = Vec::new();
            print(other, cx, &mut bytes, false, 0)?;
            // Liquid builds the text of an array or a hash itself, as UTF-8. Ruby prints a
            // boolean, a number and a range of integers as US-ASCII.
            let nested = matches!(other, Value::Array(_) | Value::Hash(_));
            Str::from_bytes(bytes, if nested { Encoding::Utf8 } else { Encoding::UsAscii })
        }
    })
}

/// The form of a value nested in an array or hash: a string in quotes, nil as `nil`.
pub fn inspect(value: &Value, cx: &mut Context) -> Result<Str, Error> {
    let mut bytes = Vec::new();
    print(value, cx, &mut bytes, true, 0)?;
    Ok(Str::from_bytes(bytes, Encoding::Utf8))
}

/// What `{{ value }}` writes. An array is written item by item, with nothing between.
pub fn write(value: &Value, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
    write_at(value, cx, out, 0)
}

fn write_at(value: &Value, cx: &mut Context, out: &mut Output, depth: usize) -> Result<(), Error> {
    match value {
        Value::Nil => Ok(()),
        Value::Str(text) => out.write(text),
        Value::Array(items) if depth <= MAX_DEPTH => {
            items.iter().try_for_each(|item| write_at(item, cx, out, depth.saturating_add(1)))
        }
        other => {
            let text = to_s(other, cx)?;
            out.write(&text)
        }
    }
}

/// Ruby's own `to_s`, where [`to_s`] is Liquid's. They differ for a hash, which Ruby prints as
/// `{"a" => 1, key: 2}`, wherever it is nested. `cycle` writes its values with this one.
pub fn ruby_to_s(value: &Value, cx: &mut Context) -> Result<Str, Error> {
    match value {
        Value::Array(_) | Value::Hash(_) => ruby_inspect(value, cx),
        other => to_s(other, cx),
    }
}

/// Ruby's own `inspect`, where [`inspect`] is Liquid's: an array or a hash as Ruby 3.4 and
/// later print it, and everything else as Liquid does.
pub fn ruby_inspect(value: &Value, cx: &mut Context) -> Result<Str, Error> {
    let mut bytes = Vec::new();
    ruby_inspect_into(value, cx, &mut bytes, 0)?;
    Ok(Str::from_bytes(bytes, Encoding::Utf8))
}

/// Ruby's `Array#join` without a separator: a nested array is joined in turn, and every other
/// item is written through [`ruby_to_s`], so that nil adds nothing.
pub fn ruby_join(items: &[Value], cx: &mut Context) -> Result<Str, Error> {
    let mut out = Output::new();
    join_into(items, cx, &mut out, 0)?;
    Ok(out.into_str())
}

fn join_into(
    items: &[Value],
    cx: &mut Context,
    out: &mut Output,
    depth: usize,
) -> Result<(), Error> {
    if depth > MAX_DEPTH {
        // Ruby nests without end only in an array that holds itself, and refuses to join it.
        return Err(Error::internal_with_class("ArgumentError", "recursive array join"));
    }
    for item in items {
        match item {
            Value::Array(nested) => join_into(nested, cx, out, depth.saturating_add(1))?,
            other => out.write(&ruby_to_s(other, cx)?)?,
        }
    }
    Ok(())
}

fn ruby_inspect_into(
    value: &Value,
    cx: &mut Context,
    out: &mut Vec<u8>,
    depth: usize,
) -> Result<(), Error> {
    let deeper = depth.saturating_add(1);
    match value {
        Value::Array(_) if depth > MAX_DEPTH => out.extend_from_slice(b"[...]"),
        Value::Hash(_) if depth > MAX_DEPTH => out.extend_from_slice(b"{...}"),
        Value::Array(items) => {
            out.push(b'[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.extend_from_slice(b", ");
                }
                ruby_inspect_into(item, cx, out, deeper)?;
            }
            out.push(b']');
        }
        Value::Hash(hash) => {
            out.push(b'{');
            for (at, (key, item)) in hash.iter().enumerate() {
                if at > 0 {
                    out.extend_from_slice(b", ");
                }
                match key {
                    Value::Symbol(name) => {
                        out.extend_from_slice(symbol_key(name).as_bytes());
                        out.extend_from_slice(b": ");
                    }
                    key => {
                        ruby_inspect_into(key, cx, out, deeper)?;
                        out.extend_from_slice(b" => ");
                    }
                }
                ruby_inspect_into(item, cx, out, deeper)?;
            }
            out.push(b'}');
        }
        other => print(other, cx, out, true, depth)?,
    }
    Ok(())
}

/// A symbol that is a hash key, as Ruby writes it before the colon: bare when it reads as a
/// label, such as `key` or `empty?`, and in quotes otherwise. A label is a name Ruby writes
/// bare as a symbol, less the ones that start a variable or end as an operator does.
fn symbol_key(name: &str) -> String {
    let operator = |c: char| "+-*/`%^&|]<=>~@".contains(c);
    let label =
        is_symbol_name(name) && !name.starts_with(['@', '$', '!']) && !name.ends_with(operator);
    if label { name.to_string() } else { inspect_str(&Str::new(name)) }
}

fn print(
    value: &Value,
    cx: &mut Context,
    out: &mut Vec<u8>,
    nested: bool,
    depth: usize,
) -> Result<(), Error> {
    match value {
        Value::Nil => out.extend_from_slice(if nested { b"nil" } else { b"" }),
        Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
        Value::Int(n) => out.extend_from_slice(n.to_string().as_bytes()),
        Value::Float(f) => out.extend_from_slice(float_to_s(*f).as_bytes()),
        Value::Str(s) if nested => out.extend_from_slice(inspect_str(s).as_bytes()),
        Value::Str(s) => out.extend_from_slice(s.as_bytes()),
        Value::Symbol(name) if nested => out.extend_from_slice(inspect_symbol(name).as_bytes()),
        Value::Symbol(name) => out.extend_from_slice(name.as_bytes()),
        Value::Range(range) => out.extend_from_slice(range_to_s(range).as_bytes()),
        Value::Object(object) if nested => out.extend_from_slice(object.inspect(cx)?.as_bytes()),
        Value::Object(object) => out.extend_from_slice(object.to_s(cx)?.as_bytes()),
        Value::Array(items) => {
            if depth > MAX_DEPTH {
                out.extend_from_slice(b"[...]");
                return Ok(());
            }
            out.push(b'[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.extend_from_slice(b", ");
                }
                print(item, cx, out, true, depth.saturating_add(1))?;
            }
            out.push(b']');
        }
        Value::Hash(hash) => print_hash(hash, cx, out, depth)?,
    }
    Ok(())
}

fn print_hash(hash: &Hash, cx: &mut Context, out: &mut Vec<u8>, depth: usize) -> Result<(), Error> {
    if depth > MAX_DEPTH {
        out.extend_from_slice(b"{...}");
        return Ok(());
    }
    out.push(b'{');
    for (at, (key, value)) in hash.iter().enumerate() {
        if at > 0 {
            out.extend_from_slice(b", ");
        }
        print(key, cx, out, true, depth.saturating_add(1))?;
        out.extend_from_slice(b"=>");
        print(value, cx, out, true, depth.saturating_add(1))?;
    }
    out.push(b'}');
    Ok(())
}

fn range_to_s(range: &Range) -> String {
    let dots = if range.exclusive { "..." } else { ".." };
    match &range.end {
        Some(end) => format!("{}{dots}{end}", range.begin),
        None => format!("{}{dots}", range.begin),
    }
}

/// Ruby's `Float#to_s`: the shortest digits that read back as the same float, in plain
/// notation from 0.0001 up to 16 digits before the point and in scientific notation beyond.
pub fn float_to_s(f: f64) -> String {
    if f.is_nan() {
        return "NaN".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let sign = if f.is_sign_negative() { "-" } else { "" };
    if f == 0.0 {
        return format!("{sign}0.0");
    }
    let (digits, exponent) = float_digits(f);
    // The value is 0.DIGITS times ten to this power.
    let point = exponent.saturating_add(1);
    // Ruby writes up to fifteen digits before the point in full, and a sixteenth only when a
    // fraction follows it.
    if (1..=15).contains(&point) || (point == 16 && digits.len() > 16) {
        let point = point as usize;
        let (whole, fraction) = match digits.split_at_checked(point) {
            Some((whole, fraction)) => (whole.to_string(), fraction.to_string()),
            None => (format!("{digits:0<point$}"), String::new()),
        };
        let fraction = if fraction.is_empty() { "0" } else { &fraction };
        format!("{sign}{whole}.{fraction}")
    } else if (-3..=0).contains(&point) {
        format!("{sign}0.{}{digits}", "0".repeat(point.unsigned_abs() as usize))
    } else {
        let (first, rest) = digits.split_at_checked(1).unwrap_or((&digits, ""));
        let rest = if rest.is_empty() { "0" } else { rest };
        format!("{sign}{first}.{rest}e{exponent:+03}")
    }
}

/// Ruby's `String#inspect`.
pub fn inspect_str(s: &Str) -> String {
    let mut out = String::from("\"");
    let unicode = s.encoding() == Encoding::Utf8;
    let chars = s.chars();
    let mut iter = chars.iter().peekable();
    while let Some(bytes) = iter.next() {
        let decoded = std::str::from_utf8(bytes).ok().and_then(|text| text.chars().next());
        match decoded {
            Some('"') => out.push_str("\\\""),
            Some('\\') => out.push_str("\\\\"),
            Some('\n') => out.push_str("\\n"),
            Some('\r') => out.push_str("\\r"),
            Some('\t') => out.push_str("\\t"),
            Some('\x0c') => out.push_str("\\f"),
            Some('\x0b') => out.push_str("\\v"),
            Some('\x08') => out.push_str("\\b"),
            Some('\x07') => out.push_str("\\a"),
            Some('\x1b') => out.push_str("\\e"),
            Some('#') => {
                let interpolates = iter
                    .peek()
                    .is_some_and(|next| matches!(next.first(), Some(b'{' | b'$' | b'@')));
                out.push_str(if interpolates { "\\#" } else { "#" });
            }
            Some(c) if unicode && !c.is_control() && !is_unprintable(c) => out.push(c),
            Some(c) if c.is_ascii() && !c.is_control() => out.push(c),
            Some(c) if unicode && (c as u32) <= 0xffff => {
                out.push_str(&format!("\\u{:04X}", c as u32))
            }
            Some(c) if unicode => out.push_str(&format!("\\u{{{:X}}}", c as u32)),
            _ => bytes.iter().for_each(|byte| out.push_str(&format!("\\x{byte:02X}"))),
        }
    }
    out.push('"');
    out
}

/// A character that is no control character and that Ruby still escapes, because Unicode
/// gives it nothing to print: the line and paragraph separators, and the code points that
/// are set aside as no character at all. Ruby escapes every unassigned code point, which
/// takes a table of Unicode that this does not carry.
fn is_unprintable(c: char) -> bool {
    let point = u32::from(c);
    matches!(c, '\u{2028}' | '\u{2029}')
        || (0xfdd0..=0xfdef).contains(&point)
        || point & 0xfffe == 0xfffe
}

/// Ruby's `Symbol#inspect`: the name after a colon, in quotes unless Ruby's parser reads it
/// as a symbol without them.
pub(super) fn inspect_symbol(name: &str) -> String {
    if is_symbol_name(name) {
        format!(":{name}")
    } else {
        format!(":{}", inspect_str(&Str::new(name)))
    }
}

/// Whether Ruby writes a symbol of this name without quotes, which is `rb_enc_symname_type`
/// of its `symbol.c`: an operator a class may define, an identifier that may end in one of
/// `?`, `!` and `=`, or a global, instance or class variable. A character outside ASCII is a
/// letter to Ruby, whatever it is.
fn is_symbol_name(name: &str) -> bool {
    const OPERATORS: &[&str] = &[
        "|", "^", "&", "<=>", "==", "===", "=~", ">", ">=", "<", "<=", "<<", ">>", "+", "-", "*",
        "/", "%", "**", "~", "+@", "-@", "[]", "[]=", "`", "!", "!=", "!~",
    ];
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii();
    // An identifier, and after it nothing or one of `endings`.
    let identifier = |text: &str, endings: &[&str]| {
        let body = text.trim_end_matches(|c: char| !word(c));
        let ending = text.strip_prefix(body).unwrap_or_default();
        body.starts_with(|c: char| word(c) && !c.is_ascii_digit())
            && body.chars().all(word)
            && (ending.is_empty() || endings.contains(&ending))
    };
    // `$~` and its kin, `$-w`, and `$1`.
    let special = |text: &str| {
        let mut rest = text.chars();
        match rest.next() {
            Some(c) if "~*$?!@/\\;,.=:<>\"&`'+0".contains(c) => rest.next().is_none(),
            Some('-') => rest.next().is_some_and(word) && rest.next().is_none(),
            Some(c) => c.is_ascii_digit() && rest.all(|c| c.is_ascii_digit()),
            None => false,
        }
    };
    if name.chars().any(char::is_control) {
        return false;
    }
    if OPERATORS.contains(&name) {
        return true;
    }
    if let Some(global) = name.strip_prefix('$') {
        return special(global) || identifier(global, &[]);
    }
    if let Some(variable) = name.strip_prefix("@@").or_else(|| name.strip_prefix('@')) {
        return identifier(variable, &[]);
    }
    identifier(name, &["?", "!", "="])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floats_print_like_ruby() {
        let cases = [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (1234567.0, "1234567.0"),
            (999999999999999.9, "999999999999999.9"),
            (1e15, "1.0e+15"),
            (3000000000000000.5, "3000000000000000.5"),
            (9007199254740992.0, "9.007199254740992e+15"),
            (1e16, "1.0e+16"),
            (1.5e20, "1.5e+20"),
            (0.0001, "0.0001"),
            (0.00001, "1.0e-05"),
            (-2.5, "-2.5"),
            (-0.0, "-0.0"),
            (2.75, "2.75"),
            (123_456_789.123_456_79, "123456789.12345679"),
            // Quarters that lie halfway between two shortest forms: the even last digit wins.
            (3_999_999_999_999_985.0 / 4.0, "999999999999996.2"),
            (3_999_999_999_999_987.0 / 4.0, "999999999999996.8"),
            (-3_602_879_701_896_397.0 / 4.0, "-900719925474099.2"),
            (f64::NAN, "NaN"),
            (f64::NEG_INFINITY, "-Infinity"),
        ];
        for (float, text) in cases {
            assert_eq!(float_to_s(float), text);
        }
    }

    #[test]
    fn strings_inspect_like_ruby() {
        assert_eq!(inspect_str(&Str::new("a\"b\\c\n")), r#""a\"b\\c\n""#);
        assert_eq!(inspect_str(&Str::new("#{x} # é")), r##""\#{x} # é""##);
        assert_eq!(inspect_str(&Str::new("\u{1}")), r#""\u0001""#);
        assert_eq!(inspect_str(&Str::from_bytes(vec![0xff, b'a'], Encoding::Binary)), r#""\xFFa""#);
        // The separators and the code points that are no character are escaped. A space of
        // another width and a character of no width are not.
        let odd = Str::new("a\u{2028}\u{2029}\u{ffff}\u{fdd0}\u{1fffe}\u{200b}\u{a0}");
        assert_eq!(inspect_str(&odd), "\"a\\u2028\\u2029\\uFFFF\\uFDD0\\u{1FFFE}\u{200b}\u{a0}\"");
    }

    #[test]
    fn symbols_inspect_like_ruby() {
        let bare = [
            "foo", "A", "a?", "a!", "a=", "_", "é", "→", "+", "[]", "[]=", "<=>", "===", "!", "+@",
            "<<", "`", "$a", "$1", "$~", "$-w", "@a", "@@a",
        ];
        for name in bare {
            assert_eq!(inspect_symbol(name), format!(":{name}"));
        }
        let quoted = [
            "foo bar", "a?=", "&&", "=", "", "9", "$-", "$01", "@", "@1", "@a=", "a\tb", "!a",
            "a.b", "[a",
        ];
        for name in quoted {
            assert_eq!(inspect_symbol(name), format!(":{}", inspect_str(&Str::new(name))));
        }
    }

    #[test]
    fn symbol_keys_print_like_ruby() {
        let cases = [
            ("key", "key"),
            ("a?", "a?"),
            ("a!", "a!"),
            ("_x", "_x"),
            ("A1", "A1"),
            ("é", "é"),
            ("a=", "\"a=\""),
            ("1a", "\"1a\""),
            ("a b", "\"a b\""),
            ("a-b", "\"a-b\""),
            ("@a", "\"@a\""),
            ("+", "\"+\""),
            ("$a", "\"$a\""),
            ("!", "\"!\""),
            ("🚀", "🚀"),
            ("", "\"\""),
        ];
        for (name, text) in cases {
            assert_eq!(symbol_key(name), text);
        }
    }
}
