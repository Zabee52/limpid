//! String filters. Each one is the Ruby string method the reference calls, down to what that
//! method does with a string that is not text in its encoding: one raises, the next reads the
//! bytes, and the answer differs from method to method.

use std::ops::Range;

use crate::error::{Error, broken_string, incompatible_encodings, invalid_byte_sequence};
use crate::filters::{Arity, arg};
use crate::value::{self, Encoding, Int, Str, Value};
use crate::{Context, EnvironmentBuilder, Output};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("upcase", Arity::exactly(0), upcase)
        .filter_fn("downcase", Arity::exactly(0), downcase)
        .filter_fn("capitalize", Arity::exactly(0), capitalize)
        .filter_fn("append", Arity::exactly(1), append)
        .filter_fn("prepend", Arity::exactly(1), prepend)
        .filter_fn("strip", Arity::exactly(0), strip)
        .filter_fn("lstrip", Arity::exactly(0), lstrip)
        .filter_fn("rstrip", Arity::exactly(0), rstrip)
        .filter_fn("squish", Arity::exactly(0), squish)
        .filter_fn("strip_newlines", Arity::exactly(0), strip_newlines)
        .filter_fn("newline_to_br", Arity::exactly(0), newline_to_br)
        .filter_fn("replace", Arity::between(1, 2), replace)
        .filter_fn("replace_first", Arity::between(1, 2), replace_first)
        .filter_fn("replace_last", Arity::exactly(2), replace_last)
        // Removing is replacing with nothing, which is what a missing replacement prints as.
        .filter_fn("remove", Arity::exactly(1), replace)
        .filter_fn("remove_first", Arity::exactly(1), replace_first)
        .filter_fn("remove_last", Arity::exactly(1), replace_last)
        .filter_fn("slice", Arity::between(1, 2), slice)
        .filter_fn("split", Arity::exactly(1), split)
        .filter_fn("truncate", Arity::between(0, 2), truncate)
        .filter_fn("truncatewords", Arity::between(0, 2), truncatewords)
}

/// What Ruby's methods that read every character say to a string with a byte that is not text
/// in its encoding: `split`, and whatever matches a regular expression.
fn must_be_text(text: &Str) -> Result<(), Error> {
    if text.is_valid() { Ok(()) } else { Err(invalid_byte_sequence(text.encoding().name())) }
}

/// Where the first byte that is not text in the string's encoding stands.
fn first_broken_byte(text: &Str) -> Option<usize> {
    match text.encoding() {
        Encoding::Utf8 => std::str::from_utf8(text.as_bytes()).err().map(|e| e.valid_up_to()),
        Encoding::UsAscii => text.as_bytes().iter().position(|byte| !byte.is_ascii()),
        Encoding::Binary => None,
    }
}

/// Where character `index` starts, or the string's end when it has no such character.
fn char_offset(text: &Str, index: usize) -> usize {
    if text.encoding() != Encoding::Utf8 {
        return index.min(text.byte_len());
    }
    match text.as_str() {
        Some(valid) => valid.char_indices().nth(index).map_or(valid.len(), |(at, _)| at),
        None => text.chars().iter().take(index).map(|bytes| bytes.len()).sum(),
    }
}

/// A part of the string, in the string's encoding.
fn part(text: &Str, range: Range<usize>) -> Str {
    text.derive(text.as_bytes().get(range).unwrap_or_default())
}

// Case.

/// Maps the case of a string as Ruby's `upcase`, `downcase` and `capitalize` do. In UTF-8 the
/// mapping is Unicode's, and a string that is not valid text is refused. In the other
/// encodings only the ASCII letters change, whatever the other bytes are.
fn map_case(
    input: &Value,
    cx: &mut Context,
    unicode: fn(&str) -> String,
    ascii: fn(&mut [u8]),
) -> Result<Value, Error> {
    let text = value::to_s(input, cx)?;
    let mapped = match text.encoding() {
        Encoding::Utf8 => match text.as_str() {
            Some(valid) => unicode(valid).into_bytes(),
            // Ruby's own `ArgumentError`, which Liquid hands on as its own.
            None => return Err(Error::argument("input string invalid")),
        },
        Encoding::UsAscii | Encoding::Binary => {
            let mut bytes = text.as_bytes().to_vec();
            ascii(&mut bytes);
            bytes
        }
    };
    Ok(Value::Str(text.derive(mapped)))
}

fn upcase(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    map_case(&input, cx, str::to_uppercase, <[u8]>::make_ascii_uppercase)
}

/// Ruby maps each character on its own, so a sigma at the end of a word stays medial.
fn lowercase(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

fn downcase(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    map_case(&input, cx, lowercase, <[u8]>::make_ascii_lowercase)
}

fn capitalize(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let unicode = |text: &str| {
        let mut chars = text.chars();
        let mut mapped = String::with_capacity(text.len());
        if let Some(first) = chars.next() {
            push_titlecase(first, &mut mapped);
        }
        mapped.push_str(&lowercase(chars.as_str()));
        mapped
    };
    let ascii = |bytes: &mut [u8]| {
        if let Some((first, rest)) = bytes.split_first_mut() {
            first.make_ascii_uppercase();
            rest.make_ascii_lowercase();
        }
    };
    map_case(&input, cx, unicode, ascii)
}

/// What Ruby's `capitalize` makes of a first character: its titlecase, which is its uppercase
/// except for the characters written out here. The standard library has no titlecase.
fn push_titlecase(c: char, out: &mut String) {
    let special = match u32::from(c) {
        0xDF => "Ss",
        // The digraphs have a form with only the first letter raised.
        0x1C4..=0x1C6 => "\u{1C5}",
        0x1C7..=0x1C9 => "\u{1C8}",
        0x1CA..=0x1CC => "\u{1CB}",
        0x1F1..=0x1F3 => "\u{1F2}",
        0x587 => "\u{535}\u{582}",
        // Georgian titles a word in Mkhedruli, its lowercase.
        0x10D0..=0x10FA | 0x10FD..=0x10FF | 0x1C90..=0x1CBA | 0x1CBD..=0x1CBF => {
            return out.extend(c.to_lowercase());
        }
        // Greek with a iota below: the capital keeps the iota as a mark, in one character
        // eight places up where Unicode has one.
        code @ 0x1F80..=0x1FAF => return out.extend(char::from_u32(code | 8)),
        0x1FB3 | 0x1FBC => "\u{1FBC}",
        0x1FC3 | 0x1FCC => "\u{1FCC}",
        0x1FF3 | 0x1FFC => "\u{1FFC}",
        0x1FB2 => "\u{1FBA}\u{345}",
        0x1FB4 => "\u{386}\u{345}",
        0x1FB7 => "\u{391}\u{342}\u{345}",
        0x1FC2 => "\u{1FCA}\u{345}",
        0x1FC4 => "\u{389}\u{345}",
        0x1FC7 => "\u{397}\u{342}\u{345}",
        0x1FF2 => "\u{1FFA}\u{345}",
        0x1FF4 => "\u{38F}\u{345}",
        0x1FF7 => "\u{3A9}\u{342}\u{345}",
        // Ligatures.
        0xFB00 => "Ff",
        0xFB01 => "Fi",
        0xFB02 => "Fl",
        0xFB03 => "Ffi",
        0xFB04 => "Ffl",
        0xFB05 | 0xFB06 => "St",
        0xFB13 => "\u{544}\u{576}",
        0xFB14 => "\u{544}\u{565}",
        0xFB15 => "\u{544}\u{56B}",
        0xFB16 => "\u{54E}\u{576}",
        0xFB17 => "\u{544}\u{56D}",
        _ => return out.extend(c.to_uppercase()),
    };
    out.push_str(special);
}

// Joining.

fn append(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    let suffix = value::to_s(arg(args, 0), cx)?;
    value::concat(&text, &suffix).map(Value::Str)
}

fn prepend(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    let prefix = value::to_s(arg(args, 0), cx)?;
    value::concat(&prefix, &text).map(Value::Str)
}

// Whitespace.

/// Ruby's `lstrip` reads characters from the start, so in UTF-8 it fails when the first
/// character it would keep is not text, and never looks further.
fn without_leading_space(text: &Str) -> Result<&[u8], Error> {
    let kept = value::lstrip(text.as_bytes());
    let starts_broken = std::str::from_utf8(kept).is_err_and(|error| error.valid_up_to() == 0);
    if text.encoding() == Encoding::Utf8 && starts_broken {
        return Err(invalid_byte_sequence(text.encoding().name()));
    }
    Ok(kept)
}

/// Ruby's `rstrip` refuses a string with any byte that is not text in its encoding.
fn without_trailing_space<'a>(text: &Str, bytes: &'a [u8]) -> Result<&'a [u8], Error> {
    if !text.is_valid() {
        return Err(broken_string(text.encoding().name()));
    }
    Ok(value::rstrip(bytes))
}

fn without_surrounding_space(text: &Str) -> Result<&[u8], Error> {
    without_trailing_space(text, without_leading_space(text)?)
}

fn strip(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    Ok(Value::Str(text.derive(without_surrounding_space(&text)?)))
}

fn lstrip(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    Ok(Value::Str(text.derive(without_leading_space(&text)?)))
}

fn rstrip(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    Ok(Value::Str(text.derive(without_trailing_space(&text, text.as_bytes())?)))
}

/// `strip`, then every run of whitespace inside becomes one space. Nil stays nil.
fn squish(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    if input.is_nil() {
        return Ok(Value::Nil);
    }
    let text = value::to_s(&input, cx)?;
    let kept = without_surrounding_space(&text)?;
    let mut squished = Vec::with_capacity(kept.len());
    let mut in_space = false;
    for &byte in kept {
        let space = value::is_space_byte(byte);
        if !space {
            squished.push(byte);
        } else if !in_space {
            squished.push(b' ');
        }
        in_space = space;
    }
    Ok(Value::Str(text.derive(squished)))
}

/// Puts `with` in the place of every line end, `\n` or `\r\n`. The reference matches a
/// regular expression here, which refuses a string that is not text.
fn replace_line_ends(input: &Value, cx: &mut Context, with: &[u8]) -> Result<Value, Error> {
    let text = value::to_s(input, cx)?;
    must_be_text(&text)?;
    if !text.as_bytes().contains(&b'\n') {
        return Ok(Value::Str(text));
    }
    let mut replaced = Vec::with_capacity(text.byte_len());
    let mut bytes = text.as_bytes().iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        match byte {
            // Part of the line end that follows.
            b'\r' if bytes.peek() == Some(&b'\n') => {}
            b'\n' => replaced.extend_from_slice(with),
            other => replaced.push(other),
        }
    }
    Ok(Value::Str(text.derive(replaced)))
}

fn strip_newlines(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    replace_line_ends(&input, cx, b"")
}

fn newline_to_br(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    replace_line_ends(&input, cx, b"<br />\n")
}

// Searching.

/// Every place `needle` occurs in `haystack`, overlapping ones included, from the left. The
/// search reads the haystack once whatever the two hold (Knuth, Morris and Pratt): after a
/// mismatch it goes on from the longest start of the needle that the bytes just read end with.
struct Occurrences<'a> {
    haystack: &'a [u8],
    needle: &'a [u8],
    /// For each length of the needle's start, the longest shorter start it ends with.
    fallback: Vec<usize>,
    /// The next byte of the haystack to read.
    at: usize,
    /// How many bytes of the needle the bytes just read match.
    matched: usize,
}

impl<'a> Occurrences<'a> {
    /// An empty needle occurs nowhere here: each caller says what it means for it.
    fn new(haystack: &'a [u8], needle: &'a [u8]) -> Occurrences<'a> {
        let mut fallback = vec![0usize; needle.len().saturating_add(1)];
        let mut matched = 0usize;
        for (index, byte) in needle.iter().enumerate().skip(1) {
            matched = extend_match(needle, &fallback, matched, *byte);
            if let Some(slot) = fallback.get_mut(index.saturating_add(1)) {
                *slot = matched;
            }
        }
        Occurrences { haystack, needle, fallback, at: 0, matched: 0 }
    }
}

/// How much of the needle's start is matched once `byte` follows a match of `matched` bytes.
fn extend_match(needle: &[u8], fallback: &[usize], matched: usize, byte: u8) -> usize {
    let mut matched = matched;
    loop {
        if needle.get(matched) == Some(&byte) {
            return matched.saturating_add(1);
        }
        if matched == 0 {
            return 0;
        }
        matched = fallback.get(matched).copied().unwrap_or(0);
    }
}

impl Iterator for Occurrences<'_> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.needle.is_empty() {
            return None;
        }
        while let Some(&byte) = self.haystack.get(self.at) {
            self.at = self.at.saturating_add(1);
            self.matched = extend_match(self.needle, &self.fallback, self.matched, byte);
            if self.matched == self.needle.len() {
                self.matched = self.fallback.get(self.matched).copied().unwrap_or(0);
                return Some(self.at.saturating_sub(self.needle.len()));
            }
        }
        None
    }
}

/// Where a pattern matches a string, from the left and without overlap. An empty pattern
/// matches before every character and at the end.
enum Matches<'a> {
    Between { chars: std::vec::IntoIter<&'a [u8]>, at: usize, ended: bool },
    Of { found: Occurrences<'a>, len: usize, free_from: usize },
}

impl<'a> Matches<'a> {
    fn new(text: &'a Str, pattern: &'a Str) -> Matches<'a> {
        if pattern.is_empty() {
            return Matches::Between { chars: text.chars().into_iter(), at: 0, ended: false };
        }
        let found = Occurrences::new(text.as_bytes(), pattern.as_bytes());
        Matches::Of { found, len: pattern.byte_len(), free_from: 0 }
    }
}

impl Iterator for Matches<'_> {
    type Item = Range<usize>;

    fn next(&mut self) -> Option<Range<usize>> {
        match self {
            Matches::Between { chars, at, ended } => {
                if *ended {
                    return None;
                }
                let here = *at;
                match chars.next() {
                    Some(bytes) => *at = here.saturating_add(bytes.len()),
                    None => *ended = true,
                }
                Some(here..here)
            }
            Matches::Of { found, len, free_from } => {
                let from = *free_from;
                let start = found.find(|&start| start >= from)?;
                *free_from = start.saturating_add(*len);
                Some(start..*free_from)
            }
        }
    }
}

// Replacing.

/// Where the pattern of `replace` and `replace_first` matches, as Ruby's `gsub` and `sub` take
/// a pattern that is a string. They refuse one that is not text the way a regular expression
/// is refused, and then a string whose encoding cannot be searched for it.
fn matches<'a>(text: &'a Str, pattern: &'a Str) -> Result<Matches<'a>, Error> {
    if !pattern.is_valid() {
        let message = format!("invalid multibyte character: /{}/", regexp_source(pattern));
        return Err(Error::internal_with_class("RegexpError", message));
    }
    searchable(text, pattern)?;
    Ok(Matches::new(text, pattern))
}

/// Ruby searches a string for another only when their encodings can be joined.
fn searchable(text: &Str, pattern: &Str) -> Result<(), Error> {
    match text.compatible(pattern) {
        Some(_) => Ok(()),
        None => Err(incompatible_encodings(text.encoding().name(), pattern.encoding().name())),
    }
}

/// How Ruby prints the source of a regular expression in an error message: what is not
/// printable is written as an escape.
fn regexp_source(pattern: &Str) -> String {
    let mut source = String::new();
    let mut chars = pattern.chars().into_iter();
    while let Some(bytes) = chars.next() {
        let decoded = std::str::from_utf8(bytes).ok().and_then(|text| text.chars().next());
        match decoded {
            // A backslash keeps the character after it as it is.
            Some('\\') => {
                source.push('\\');
                if let Some(next) = chars.next() {
                    source.push_str(&String::from_utf8_lossy(next));
                }
            }
            Some('/') => source.push_str("\\/"),
            Some(c) if c.is_ascii_graphic() || c == ' ' => source.push(c),
            Some(c) if c.is_ascii() && value::is_space_byte(c as u8) => source.push(c),
            Some(c) if c.is_ascii() => source.push_str(&format!("\\x{:02X}", u32::from(c))),
            Some(c) if u32::from(c) <= 0xFFFF => {
                source.push_str(&format!("\\u{:04X}", u32::from(c)));
            }
            Some(c) => source.push_str(&format!("\\u{{{:X}}}", u32::from(c))),
            None => bytes.iter().for_each(|byte| source.push_str(&format!("\\x{byte:02X}"))),
        }
    }
    source
}

/// What the replacement of `replace` and `replace_first` stands for at one match. Ruby's `sub`
/// and `gsub` read a backslash in it: `\0` and `\&` are the match, `` \` `` and `\'` the text
/// before and after it, `\\` one backslash, and `\1` to `\9` and `\+` the groups a pattern
/// that is a string does not have. `\k<name>` names such a group, which is an error.
fn expand(replacement: &Str, text: &Str, found: &Range<usize>) -> Result<Str, Error> {
    let source = replacement.as_bytes();
    let (theirs, ours) = (replacement.encoding(), text.encoding());
    let whole = text.as_bytes();
    let mut expanded = Output::new();
    let mut changed = false;
    // What is copied as it stands starts here, and the search for a backslash goes on there.
    let mut literal_from = 0usize;
    let mut search_from = 0usize;
    while let Some(slash) = position_from(source, search_from, b'\\') {
        let after = slash.saturating_add(1);
        let Some(&escaped) = source.get(after) else { break };
        search_from = after.saturating_add(1);
        let literal = source.get(literal_from..slash).unwrap_or_default();
        let stands_for: &[u8] = match escaped {
            b'0' | b'&' => whole.get(found.clone()).unwrap_or_default(),
            b'`' => whole.get(..found.start).unwrap_or_default(),
            b'\'' => whole.get(found.end..).unwrap_or_default(),
            b'1'..=b'9' | b'+' => b"",
            b'\\' => {
                // The second backslash is the one that stays.
                expanded.write_bytes(literal, theirs)?;
                literal_from = after;
                changed = true;
                continue;
            }
            b'k' if source.get(search_from) == Some(&b'<') => {
                expanded.write_bytes(literal, theirs)?;
                let name_from = search_from.saturating_add(1);
                return Err(match position_from(source, name_from, b'>') {
                    Some(name_end) => {
                        let name = part(replacement, name_from..name_end);
                        let name = name.to_string_lossy();
                        let message = format!("undefined group name reference: {name}");
                        Error::internal_with_class("IndexError", message)
                    }
                    None => Error::internal_with_class(
                        "RuntimeError",
                        "invalid group name reference format",
                    ),
                });
            }
            // Any other character keeps its backslash.
            _ => continue,
        };
        expanded.write_bytes(literal, theirs)?;
        expanded.write_bytes(stands_for, ours)?;
        literal_from = search_from;
        changed = true;
    }
    if !changed {
        return Ok(replacement.clone());
    }
    expanded.write_bytes(source.get(literal_from..).unwrap_or_default(), theirs)?;
    Ok(expanded.into_str())
}

/// Where `byte` first stands in `bytes` at or after `from`.
fn position_from(bytes: &[u8], from: usize, byte: u8) -> Option<usize> {
    let found = bytes.get(from..)?.iter().position(|&other| other == byte)?;
    Some(from.saturating_add(found))
}

/// The string a filter built from parts of `text`, in the encoding Ruby's buffer ends with:
/// the text's own until a part beyond ASCII brings another.
fn built(out: Output, text: &Str) -> Str {
    let built = out.into_str();
    if built.is_ascii() { built.with_encoding(text.encoding()) } else { built }
}

/// `{{ text | replace: 'a', 'b' }}`: Ruby's `gsub` with a pattern that is a string.
fn replace(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let pattern = value::to_s(arg(args, 0), cx)?;
    let replacement = value::to_s(arg(args, 1), cx)?;
    let text = value::to_s(&input, cx)?;
    let bytes = text.as_bytes();
    let mut replaced = Output::new();
    let mut copied = 0usize;
    let mut any = false;
    for found in matches(&text, &pattern)? {
        let with = expand(&replacement, &text, &found)?;
        let before = bytes.get(copied..found.start).unwrap_or_default();
        replaced.write_bytes(before, text.encoding())?;
        replaced.write(&with)?;
        copied = found.end;
        any = true;
    }
    if !any {
        return Ok(Value::Str(text));
    }
    replaced.write_bytes(bytes.get(copied..).unwrap_or_default(), text.encoding())?;
    Ok(Value::Str(built(replaced, &text)))
}

/// `{{ text | replace_first: 'a', 'b' }}`: Ruby's `sub` with a pattern that is a string.
fn replace_first(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let pattern = value::to_s(arg(args, 0), cx)?;
    let replacement = value::to_s(arg(args, 1), cx)?;
    let text = value::to_s(&input, cx)?;
    let Some(found) = matches(&text, &pattern)?.next() else {
        return Ok(Value::Str(text));
    };
    let with = expand(&replacement, &text, &found)?;
    let bytes = text.as_bytes();
    let before = bytes.get(..found.start).unwrap_or_default();
    let after = bytes.get(found.end..).unwrap_or_default();
    let encoding = match text.compatible(&with) {
        Some(encoding) => encoding,
        // What the match leaves of the string can take the replacement's encoding.
        None if before.is_ascii() && after.is_ascii() => with.encoding(),
        None => {
            return Err(incompatible_encodings(text.encoding().name(), with.encoding().name()));
        }
    };
    Ok(Value::Str(Str::from_bytes([before, with.as_bytes(), after].concat(), encoding)))
}

/// `{{ text | replace_last: 'a', 'b' }}`: the reference finds the place with Ruby's `rindex`
/// and assigns the replacement there. So a backslash in it means nothing, a pattern that is
/// not text is found nowhere, and the whole string must take the replacement's encoding.
fn replace_last(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    let pattern = value::to_s(arg(args, 0), cx)?;
    let replacement = value::to_s(arg(args, 1), cx)?;
    searchable(&text, &pattern)?;
    let bytes = text.as_bytes();
    let start = if pattern.is_empty() {
        Some(bytes.len())
    } else if pattern.is_valid() {
        Occurrences::new(bytes, pattern.as_bytes()).last()
    } else {
        None
    };
    let Some(start) = start else {
        return Ok(Value::Str(text));
    };
    let Some(encoding) = text.compatible(&replacement) else {
        return Err(incompatible_encodings(text.encoding().name(), replacement.encoding().name()));
    };
    let before = bytes.get(..start).unwrap_or_default();
    let after = bytes.get(start.saturating_add(pattern.byte_len())..).unwrap_or_default();
    Ok(Value::Str(Str::from_bytes([before, replacement.as_bytes(), after].concat(), encoding)))
}

// Cutting.

/// Ruby's `[offset, length]` on a string or an array of `len` items: the items it selects, or
/// `None` where Ruby answers nil. Either number may be of any size, and the window never is
/// larger than what is there.
fn window(len: usize, offset: &Int, length: &Int) -> Option<Range<usize>> {
    if length.is_negative() {
        return None;
    }
    let start = if offset.is_negative() {
        len.checked_sub(offset.neg().as_usize()?)?
    } else {
        offset.as_usize().filter(|&start| start <= len)?
    };
    let count = length.as_usize().unwrap_or(usize::MAX).min(len.saturating_sub(start));
    Some(start..start.saturating_add(count))
}

/// `{{ text | slice: 1, 3 }}` and `{{ array | slice: 1, 3 }}`: characters of a string or items
/// of an array, one when no length is given. Anything that is not an array is sliced as the
/// string it prints as.
fn slice(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let offset = value::to_integer(arg(args, 0), cx)?;
    let length = match arg(args, 1) {
        length if value::truthy(length) => value::to_integer(length, cx)?,
        _ => Int::ONE,
    };
    if let Some(items) = input.as_array() {
        let found = window(items.len(), &offset, &length).and_then(|found| items.get(found));
        return Ok(Value::from(found.unwrap_or_default().to_vec()));
    }
    let text = value::to_s(&input, cx)?;
    let Some(found) = window(text.char_len(), &offset, &length) else {
        return Ok(Value::Str(Str::empty()));
    };
    let bytes = char_offset(&text, found.start)..char_offset(&text, found.end);
    Ok(Value::Str(part(&text, bytes)))
}

/// `{{ text | truncate: 20, '...' }}`: at most that many characters, the ellipsis counted
/// among them. Nil stays nil.
fn truncate(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    if input.is_nil() {
        return Ok(Value::Nil);
    }
    let text = value::to_s(&input, cx)?;
    let length = match args.first() {
        Some(length) => value::to_integer(length, cx)?,
        None => Int::from(50),
    };
    let ellipsis = match args.get(1) {
        Some(ellipsis) => value::to_s(ellipsis, cx)?,
        None => Str::new("..."),
    };
    // A length below zero is shorter than any string, the empty one too, and a length beyond a
    // machine word is longer than any.
    let kept = if length.is_negative() {
        0
    } else {
        match length.as_usize() {
            Some(length) if text.char_len() > length => length.saturating_sub(ellipsis.char_len()),
            _ => return Ok(Value::Str(text)),
        }
    };
    value::concat(&part(&text, 0..char_offset(&text, kept)), &ellipsis).map(Value::Str)
}

/// The largest limit Ruby's `split` takes, a C `int`.
const MAX_SPLIT_LIMIT: usize = i32::MAX as usize;

/// `{{ text | truncatewords: 15, '...' }}`: at most that many words, joined by single spaces,
/// then the ellipsis. A string with no more words is returned untouched, whitespace and all.
/// Nil stays nil.
fn truncatewords(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    if input.is_nil() {
        return Ok(Value::Nil);
    }
    let text = value::to_s(&input, cx)?;
    let words = match args.first() {
        Some(words) => value::to_integer(words, cx)?,
        None => Int::from(15),
    };
    let words = if words.is_negative() { 1 } else { words.as_usize().unwrap_or(usize::MAX).max(1) };
    // The reference splits with a limit of one more word, and does not read the string at all
    // when Ruby cannot take that limit.
    let limit = words.saturating_add(1);
    if limit > MAX_SPLIT_LIMIT {
        return Ok(Value::Str(text));
    }
    let mut wordlist = split_words(&text, Some(limit))?;
    if wordlist.len() <= words {
        return Ok(Value::Str(text));
    }
    wordlist.pop();
    let ellipsis = match args.get(1) {
        Some(ellipsis) => value::to_s(ellipsis, cx)?,
        None => Str::new("..."),
    };
    value::concat(&text.derive(wordlist.join(&b' ')), &ellipsis).map(Value::Str)
}

/// Ruby's `split(" ")`: the words between runs of whitespace, with none before the first. With
/// a limit, the last piece is the rest of the string from its first word on, and is there even
/// when it is empty. Ruby reads character by character and fails at the first one that is not
/// text, if it gets that far.
fn split_words(text: &Str, limit: Option<usize>) -> Result<Vec<&[u8]>, Error> {
    let bytes = text.as_bytes();
    let broken_at = first_broken_byte(text);
    let mut pieces = Vec::new();
    let mut begin = 0usize;
    let mut end = 0usize;
    let mut between_words = true;
    for (at, &byte) in bytes.iter().enumerate() {
        if broken_at == Some(at) {
            return Err(invalid_byte_sequence(text.encoding().name()));
        }
        let next = at.saturating_add(1);
        let space = value::is_space_byte(byte);
        if between_words {
            if space {
                begin = next;
            } else {
                between_words = false;
                if limit.is_some_and(|limit| limit <= pieces.len().saturating_add(1)) {
                    break;
                }
                end = next;
            }
        } else if space {
            pieces.extend(bytes.get(begin..end));
            between_words = true;
            begin = next;
        } else {
            end = next;
        }
    }
    if !bytes.is_empty() && (limit.is_some() || begin < bytes.len()) {
        pieces.extend(bytes.get(begin..));
    }
    Ok(pieces)
}

/// `{{ text | split: ',' }}`: Ruby's `split` with a pattern that is a string. One space splits
/// into words, an empty pattern into characters, and empty pieces at the end are dropped.
fn split(input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let pattern = value::to_s(arg(args, 0), cx)?;
    let text = value::to_s(&input, cx)?;
    must_be_text(&pattern)?;
    let bytes = text.as_bytes();
    let mut pieces = if pattern.is_empty() {
        must_be_text(&text)?;
        text.chars()
    } else if pattern.as_bytes() == b" " {
        split_words(&text, None)?
    } else {
        must_be_text(&text)?;
        searchable(&text, &pattern)?;
        let mut pieces = Vec::new();
        let mut begin = 0usize;
        for found in Matches::new(&text, &pattern) {
            pieces.extend(bytes.get(begin..found.start));
            begin = found.end;
        }
        pieces.extend(bytes.get(begin..).filter(|rest| !rest.is_empty()));
        pieces
    };
    while pieces.last().is_some_and(|piece| piece.is_empty()) {
        pieces.pop();
    }
    Ok(Value::array(pieces.into_iter().map(|piece| Value::Str(text.derive(piece)))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn occurrences(haystack: &str, needle: &str) -> Vec<usize> {
        Occurrences::new(haystack.as_bytes(), needle.as_bytes()).collect()
    }

    #[test]
    fn occurrences_overlap_and_read_once() {
        assert_eq!(occurrences("aaaa", "aa"), [0, 1, 2]);
        assert_eq!(occurrences("abababc", "ababc"), [2]);
        assert_eq!(occurrences("aabaabaaab", "aab"), [0, 3, 7]);
        assert_eq!(occurrences("abc", "abcd"), [] as [usize; 0]);
        assert_eq!(occurrences("abc", ""), [] as [usize; 0]);
        // The worst case of a search that starts again one byte later.
        let haystack = "a".repeat(200_000);
        let needle = format!("{}b", "a".repeat(100_000));
        assert_eq!(occurrences(&haystack, &needle), [] as [usize; 0]);
    }

    #[test]
    fn matches_do_not_overlap() {
        let found = |text: &str, pattern: &str| {
            let (text, pattern) = (Str::new(text), Str::new(pattern));
            let matches = Matches::new(&text, &pattern);
            matches.map(|found| (found.start, found.end)).collect::<Vec<_>>()
        };
        assert_eq!(found("aaaa", "aa"), [(0, 2), (2, 4)]);
        assert_eq!(found("aaa", "aa"), [(0, 2)]);
        assert_eq!(found("hé", ""), [(0, 0), (1, 1), (3, 3)]);
        assert_eq!(found("", ""), [(0, 0)]);
    }

    #[test]
    fn windows_follow_ruby() {
        let window = |len, offset: i64, length: i64| {
            super::window(len, &Int::from(offset), &Int::from(length))
        };
        assert_eq!(window(5, 1, 3), Some(1..4));
        assert_eq!(window(5, -2, 5), Some(3..5));
        assert_eq!(window(5, 5, 1), Some(5..5));
        assert_eq!(window(5, 6, 1), None);
        assert_eq!(window(5, -6, 1), None);
        assert_eq!(window(5, 0, -1), None);
        assert_eq!(window(5, i64::MIN, i64::MAX), None);
        assert_eq!(window(5, 1, i64::MAX), Some(1..5));
    }

    #[test]
    fn words_split_like_ruby() {
        let words = |text: &str, limit| -> Vec<String> {
            let text = Str::new(text);
            let pieces = split_words(&text, limit).unwrap();
            pieces.into_iter().map(|piece| String::from_utf8_lossy(piece).into_owned()).collect()
        };
        let none: Vec<String> = Vec::new();
        assert_eq!(words(" a  b\tc ", None), ["a", "b", "c"]);
        assert_eq!(words("   ", None), none);
        assert_eq!(words("a b  c ", Some(2)), ["a", "b  c "]);
        assert_eq!(words("a b ", Some(3)), ["a", "b", ""]);
        assert_eq!(words("   ", Some(3)), [""]);
        assert_eq!(words("", Some(3)), none);
    }

    #[test]
    fn a_word_split_fails_only_where_it_reads() {
        let text = Str::from_bytes(b"\xc3\xa9 b \xff c".to_vec(), Encoding::Utf8);
        assert_eq!(split_words(&text, Some(2)).unwrap(), [&b"\xc3\xa9"[..], &b"b \xff c"[..]]);
        assert!(split_words(&text, Some(3)).is_err());
        assert!(split_words(&text.with_encoding(Encoding::Binary), None).is_ok());
    }

    #[test]
    fn the_first_character_takes_its_titlecase() {
        let title = |c| {
            let mut out = String::new();
            push_titlecase(c, &mut out);
            out
        };
        assert_eq!(title('a'), "A");
        assert_eq!(title('ß'), "Ss");
        assert_eq!(title('ǆ'), "ǅ");
        assert_eq!(title('ﬁ'), "Fi");
        assert_eq!(title('\u{1F80}'), "\u{1F88}");
        assert_eq!(title('\u{1C90}'), "\u{10D0}");
    }

    #[test]
    fn a_replacement_reads_its_backslashes() {
        let expand = |replacement: &str| {
            super::expand(&Str::new(replacement), &Str::new("abc"), &(1..2))
                .map(|text| text.to_string_lossy().into_owned())
                .map_err(|error| error.cause_class().map(str::to_string))
        };
        assert_eq!(expand(r"[\0\&]").unwrap(), "[bb]");
        assert_eq!(expand(r"[\`|\']").unwrap(), "[a|c]");
        assert_eq!(expand(r"[\1\9\+]").unwrap(), "[]");
        assert_eq!(expand(r"[\\0]").unwrap(), r"[\0]");
        assert_eq!(expand(r"[\x\k]\").unwrap(), r"[\x\k]\");
        assert_eq!(expand(r"\k<x>").unwrap_err().as_deref(), Some("IndexError"));
        assert_eq!(expand(r"\k<x").unwrap_err().as_deref(), Some("RuntimeError"));
    }

    #[test]
    fn a_broken_pattern_prints_as_a_regexp() {
        let source = |bytes: &[u8]| regexp_source(&Str::from_bytes(bytes.to_vec(), Encoding::Utf8));
        assert_eq!(source(b"\xc3\xa9\xff"), r"\u00E9\xFF");
        assert_eq!(source(b"/\xff"), r"\/\xFF");
        assert_eq!(source(b"\0 \xe3\x81"), r"\x00 \xE3\x81");
        assert_eq!(source("\u{1F600}\u{ff}".as_bytes()), r"\u{1F600}\u00FF");
    }
}
