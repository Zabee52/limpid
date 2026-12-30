//! Liquid's string: bytes with Ruby's encoding tag.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

use crate::error::{Error, broken_string, incompatible_encodings, invalid_byte_sequence};

/// The encodings Ruby Liquid's behaviour depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Encoding {
    Utf8,
    UsAscii,
    /// Ruby's `ASCII-8BIT`: each byte is one character.
    Binary,
}

impl Encoding {
    /// The name Ruby prints in an error message.
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::UsAscii => "US-ASCII",
            Encoding::Binary => "BINARY (ASCII-8BIT)",
        }
    }

    /// The encoding's place in Ruby's table, which orders two strings nothing else does.
    fn index(self) -> u8 {
        match self {
            Encoding::Binary => 0,
            Encoding::Utf8 => 1,
            Encoding::UsAscii => 2,
        }
    }
}

// Leave room for the length, encoding, HTML mark and discriminant in three words.
const INLINE_BYTES: usize = 3 * size_of::<usize>() - 4;

#[derive(Clone)]
enum Storage {
    Inline { bytes: [u8; INLINE_BYTES], len: u8, encoding: Encoding, html_safe: bool },
    Shared { bytes: Arc<[u8]>, encoding: Encoding, html_safe: bool },
}

/// A string as Ruby holds it: any bytes, and the encoding they are meant in. Cloning is cheap.
///
/// A string may also be marked html safe, see [`Str::html_safe`]. The mark is no part of what
/// the string equals, orders as or prints as.
#[derive(Clone)]
pub struct Str(Storage);

impl Str {
    pub fn new(text: impl AsRef<str>) -> Str {
        Self::from_text(text.as_ref(), Encoding::Utf8)
    }

    fn from_text(text: &str, encoding: Encoding) -> Str {
        let mut bytes = [0; INLINE_BYTES];
        if let Some(dest) = bytes.get_mut(..text.len()) {
            dest.copy_from_slice(text.as_bytes());
            Str(Storage::Inline { bytes, len: text.len() as u8, encoding, html_safe: false })
        } else {
            Self::from_bytes(text.as_bytes(), encoding)
        }
    }

    pub fn from_bytes(bytes: impl Into<Arc<[u8]>>, encoding: Encoding) -> Str {
        Str(Storage::Shared { bytes: bytes.into(), encoding, html_safe: false })
    }

    pub fn empty() -> Str {
        Str::new("")
    }

    /// Text as Ruby tags what `to_s` gives for a value that is not a string, such as a
    /// number, `nil`, a boolean, a range or a symbol: US-ASCII while every byte is ASCII, and
    /// UTF-8 otherwise. The tag shows where a filter reads it, as `base64_decode` does.
    pub fn ascii_or_utf8(text: impl AsRef<str>) -> Str {
        let text = text.as_ref();
        let encoding = if text.is_ascii() { Encoding::UsAscii } else { Encoding::Utf8 };
        Self::from_text(text, encoding)
    }

    pub fn as_bytes(&self) -> &[u8] {
        match &self.0 {
            Storage::Inline { bytes, len, .. } => {
                bytes.get(..usize::from(*len)).unwrap_or_default()
            }
            Storage::Shared { bytes, .. } => bytes,
        }
    }

    pub fn encoding(&self) -> Encoding {
        match self.0 {
            Storage::Inline { encoding, .. } | Storage::Shared { encoding, .. } => encoding,
        }
    }

    fn tagged(&self, encoding: Encoding, html_safe: bool) -> Str {
        Str(match &self.0 {
            Storage::Inline { bytes, len, .. } => {
                Storage::Inline { bytes: *bytes, len: *len, encoding, html_safe }
            }
            Storage::Shared { bytes, .. } => {
                Storage::Shared { bytes: bytes.clone(), encoding, html_safe }
            }
        })
    }

    /// The same bytes under another encoding tag, like Ruby's `force_encoding`.
    pub fn with_encoding(&self, encoding: Encoding) -> Str {
        self.tagged(encoding, false)
    }

    /// This string marked as HTML already, which is what ActiveSupport's `SafeBuffer` is: the
    /// string a Rails application gets from `html_safe`. Liquid prints it as any other string.
    /// The mark shows where Ruby builds on the string itself: text joined to it by `append`
    /// or by `truncate`, or put into it by `replace_last`, is escaped first unless it carries
    /// the mark too, and the result carries it. So does a piece cut out of the string, by
    /// `slice`, `truncate`, `first` or `last`, and the string a filter hands back as it took
    /// it. Every other filter makes a new string, which is unmarked.
    pub fn html_safe(&self) -> Str {
        self.tagged(self.encoding(), true)
    }

    /// Whether the string carries the mark [`Str::html_safe`] sets.
    pub fn is_html_safe(&self) -> bool {
        match self.0 {
            Storage::Inline { html_safe, .. } | Storage::Shared { html_safe, .. } => html_safe,
        }
    }

    /// The text, when the bytes are valid UTF-8.
    pub fn as_str(&self) -> Option<&str> {
        std::str::from_utf8(self.as_bytes()).ok()
    }

    /// The text, with each byte that is not UTF-8 replaced.
    pub fn to_string_lossy(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(self.as_bytes())
    }

    pub fn is_empty(&self) -> bool {
        self.as_bytes().is_empty()
    }

    pub fn byte_len(&self) -> usize {
        self.as_bytes().len()
    }

    pub fn is_ascii(&self) -> bool {
        self.as_bytes().is_ascii()
    }

    /// Whether the bytes are valid in the string's encoding, Ruby's `valid_encoding?`.
    pub fn is_valid(&self) -> bool {
        match self.encoding() {
            Encoding::Utf8 => self.as_str().is_some(),
            Encoding::UsAscii => self.is_ascii(),
            Encoding::Binary => true,
        }
    }

    /// The characters, as slices of the bytes. In UTF-8 a byte that is part of no valid
    /// sequence is a character of its own, and in the other encodings every byte is.
    pub fn chars(&self) -> Vec<&[u8]> {
        if self.encoding() != Encoding::Utf8 {
            return self.as_bytes().chunks(1).collect();
        }
        let mut out = Vec::new();
        let mut rest: &[u8] = self.as_bytes();
        for chunk in self.as_bytes().utf8_chunks() {
            for (start, c) in chunk.valid().char_indices() {
                let end = start.saturating_add(c.len_utf8());
                out.extend(rest.get(start..end));
            }
            let valid_len = chunk.valid().len();
            let invalid_len = chunk.invalid().len();
            let invalid = rest.get(valid_len..valid_len.saturating_add(invalid_len));
            out.extend(invalid.into_iter().flat_map(|bytes| bytes.chunks(1)));
            rest = rest.get(valid_len.saturating_add(invalid_len)..).unwrap_or_default();
        }
        out
    }

    /// The first of [`Str::chars`], found without reading the rest of the string.
    pub fn first_char(&self) -> Option<&[u8]> {
        let first = *self.as_bytes().first()?;
        let whole = match first {
            _ if self.encoding() != Encoding::Utf8 => 1,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 1,
        };
        let valid = self.as_bytes().get(..whole).filter(|bytes| std::str::from_utf8(bytes).is_ok());
        valid.or_else(|| self.as_bytes().get(..1))
    }

    /// The last of [`Str::chars`], found without reading the rest of the string. A sequence
    /// can only start on its lead byte, so the bytes that end the string are one character
    /// when they are a whole sequence, and the last byte is one otherwise.
    pub fn last_char(&self) -> Option<&[u8]> {
        let len = self.as_bytes().len();
        let last = self.as_bytes().get(len.checked_sub(1)?..)?;
        if self.encoding() != Encoding::Utf8 {
            return Some(last);
        }
        let sequence = (2..=4usize).find_map(|width| {
            let bytes = self.as_bytes().get(len.checked_sub(width)?..)?;
            std::str::from_utf8(bytes).ok().filter(|text| text.chars().count() == 1)?;
            Some(bytes)
        });
        Some(sequence.unwrap_or(last))
    }

    /// Ruby's `String#length`.
    pub fn char_len(&self) -> usize {
        match self.as_str() {
            Some(text) if self.encoding() == Encoding::Utf8 => text.chars().count(),
            _ => self.chars().len(),
        }
    }

    /// The encoding of this string joined with `other`, or `None` when Ruby refuses to join
    /// them: both hold bytes beyond ASCII and their encodings differ. The left side's encoding
    /// stays while the right side is ASCII, and an empty string counts as ASCII on either
    /// side.
    pub fn compatible(&self, other: &Str) -> Option<Encoding> {
        if self.encoding() == other.encoding() || other.is_ascii() {
            Some(self.encoding())
        } else if self.is_ascii() {
            Some(other.encoding())
        } else {
            None
        }
    }

    /// Both strings' bytes in order. `None` when the encodings cannot be joined.
    pub fn concat(&self, other: &Str) -> Option<Str> {
        let encoding = self.compatible(other)?;
        let mut bytes = Vec::with_capacity(self.byte_len().saturating_add(other.byte_len()));
        bytes.extend_from_slice(self.as_bytes());
        bytes.extend_from_slice(other.as_bytes());
        Some(Str::from_bytes(bytes, encoding))
    }

    /// A string of new bytes that keeps this one's encoding, for a filter that rewrites its
    /// input. It is a new string, so it is not marked html safe.
    pub fn derive(&self, bytes: impl Into<Arc<[u8]>>) -> Str {
        Self::from_bytes(bytes, self.encoding())
    }

    /// The same text as a string of its own, which is what a Ruby method that rewrites a
    /// string returns when it found nothing to change. It is not marked html safe.
    pub fn rewritten(&self) -> Str {
        self.tagged(self.encoding(), false)
    }

    /// A piece cut out of this string, Ruby's `[]`: the encoding stays, and a piece of an html
    /// safe string is html safe.
    pub fn piece(&self, bytes: impl Into<Arc<[u8]>>) -> Str {
        Str(Storage::Shared {
            bytes: bytes.into(),
            encoding: self.encoding(),
            html_safe: self.is_html_safe(),
        })
    }

    /// What Ruby builds when it writes `inserted` into a copy of this string, as `concat` and
    /// `[]=` do: `bytes` are the result, in which `inserted` stands as [`Str::insertable`]
    /// gave it. The result is marked as this string is. The error is Ruby's when the two
    /// encodings cannot be joined.
    pub fn rebuilt(&self, bytes: impl Into<Arc<[u8]>>, inserted: &Str) -> Result<Str, Error> {
        match self.compatible(inserted) {
            Some(encoding) => Ok(Str(Storage::Shared {
                bytes: bytes.into(),
                encoding,
                html_safe: self.is_html_safe(),
            })),
            None => Err(incompatible_encodings(self.encoding().name(), inserted.encoding().name())),
        }
    }

    /// `other` as it goes into this string: escaped for HTML when this string is html safe
    /// and `other` is not, which is what `SafeBuffer` does to what is joined to it.
    pub fn insertable<'a>(&self, other: &'a Str) -> Cow<'a, [u8]> {
        if self.is_html_safe() && !other.is_html_safe() {
            Cow::Owned(escape_html(other.as_bytes()))
        } else {
            Cow::Borrowed(other.as_bytes())
        }
    }

    /// The bytes, for what reads every character as Ruby does: a regular expression, and
    /// `split`. Ruby refuses a string that is not valid in its encoding there, whether or not
    /// anything would match.
    pub fn text(&self) -> Result<&[u8], Error> {
        if self.is_valid() {
            Ok(self.as_bytes())
        } else {
            Err(invalid_byte_sequence(self.encoding().name()))
        }
    }

    /// Ruby's `String#index`: where `needle` first occurs, in bytes. Ruby looks for no needle
    /// that is not text in its encoding, and refuses two strings whose encodings cannot be
    /// joined, which is the error.
    pub fn find(&self, needle: &Str) -> Result<Option<usize>, Error> {
        if self.compatible(needle).is_none() {
            return Err(incompatible_encodings(self.encoding().name(), needle.encoding().name()));
        }
        if !needle.is_valid() {
            return Ok(None);
        }
        Ok(find_bytes(self.as_bytes(), needle.as_bytes()))
    }

    /// Ruby's `<=>` on strings: by their bytes. Two strings of the same bytes that are not
    /// equal, because their encodings cannot be compared, are ordered by their encodings.
    pub fn compare(&self, other: &Str) -> Ordering {
        self.as_bytes().cmp(other.as_bytes()).then_with(|| match self.equals(other) {
            true => Ordering::Equal,
            false => self.encoding().index().cmp(&other.encoding().index()),
        })
    }

    /// Ruby's `==` on strings: the same bytes, in encodings that can be compared.
    pub fn equals(&self, other: &Str) -> bool {
        self.equals_bytes(other.as_bytes(), other.encoding())
    }

    pub(super) fn equals_bytes(&self, bytes: &[u8], encoding: Encoding) -> bool {
        self.as_bytes() == bytes && self.matches_encoding(encoding)
    }

    /// After the bytes match, ASCII is the only case where the encodings may differ.
    pub(super) fn matches_encoding(&self, encoding: Encoding) -> bool {
        self.encoding() == encoding || self.is_ascii()
    }
}

impl From<&str> for Str {
    fn from(text: &str) -> Str {
        Str::new(text)
    }
}

impl From<String> for Str {
    fn from(text: String) -> Str {
        Str::new(text)
    }
}

impl fmt::Debug for Str {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.to_string_lossy(), f)
    }
}

/// Every place `needle` occurs in `haystack`, overlapping ones included, from the left. The
/// search reads the haystack once whatever the two hold (Knuth, Morris and Pratt): after a
/// mismatch it goes on from the longest start of the needle that the bytes just read end with.
pub(crate) struct Occurrences<'a> {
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
    pub(crate) fn new(haystack: &'a [u8], needle: &'a [u8]) -> Occurrences<'a> {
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

/// The first place `needle` occurs in `haystack`: at the start when it is empty. The one
/// substring search of the engine, which reads the haystack once (`Occurrences`).
pub fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    match needle {
        [] => Some(0),
        [byte] => haystack.iter().position(|other| other == byte),
        _ => Occurrences::new(haystack, needle).next(),
    }
}

/// Ruby's `+` on strings: both strings' bytes in order, or the error Ruby raises when their
/// encodings cannot be joined. Joined to an html safe string, the right side is escaped
/// unless it is html safe too, and the result is html safe: `SafeBuffer#+`.
pub fn concat(left: &Str, right: &Str) -> Result<Str, Error> {
    let joined = [left.as_bytes(), &left.insertable(right)].concat();
    left.rebuilt(joined, right)
}

/// The entity that stands for a character HTML reads as markup.
pub fn html_entity(byte: u8) -> Option<&'static [u8]> {
    match byte {
        b'&' => Some(b"&amp;"),
        b'<' => Some(b"&lt;"),
        b'>' => Some(b"&gt;"),
        b'"' => Some(b"&quot;"),
        b'\'' => Some(b"&#39;"),
        _ => None,
    }
}

/// Ruby's `CGI.escapeHTML`, which works on bytes and so takes what is not valid text.
pub fn escape_html(bytes: &[u8]) -> Vec<u8> {
    let mut escaped = Vec::with_capacity(bytes.len());
    for &byte in bytes {
        match html_entity(byte) {
            Some(entity) => escaped.extend_from_slice(entity),
            None => escaped.push(byte),
        }
    }
    escaped
}

/// Ruby's whitespace for `strip`, `lstrip` and `rstrip`: the ASCII blanks and NUL.
pub fn is_strip_byte(byte: u8) -> bool {
    matches!(byte, 0 | b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ')
}

/// Ruby's `\s` in a regular expression, which leaves NUL out.
pub fn is_space_byte(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ')
}

pub fn lstrip(bytes: &[u8]) -> &[u8] {
    let start = bytes.iter().position(|&b| !is_strip_byte(b)).unwrap_or(bytes.len());
    bytes.get(start..).unwrap_or_default()
}

pub fn rstrip(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().rposition(|&b| !is_strip_byte(b)).map_or(0, |i| i.saturating_add(1));
    bytes.get(..end).unwrap_or_default()
}

pub fn strip(bytes: &[u8]) -> &[u8] {
    rstrip(lstrip(bytes))
}

/// Ruby's `String#lstrip` on a string as it is. It reads characters from the start, so in
/// UTF-8 it fails when the first character it would keep is not text, and never looks further.
pub(crate) fn lstrip_checked(text: &Str) -> Result<&[u8], Error> {
    let kept = lstrip(text.as_bytes());
    let starts_broken = std::str::from_utf8(kept).is_err_and(|error| error.valid_up_to() == 0);
    if text.encoding() == Encoding::Utf8 && starts_broken {
        return Err(invalid_byte_sequence(text.encoding().name()));
    }
    Ok(kept)
}

/// Ruby's `String#rstrip` on `bytes` of `text`. It refuses a string with any byte that is not
/// text in its encoding.
pub(crate) fn rstrip_checked<'a>(text: &Str, bytes: &'a [u8]) -> Result<&'a [u8], Error> {
    if !text.is_valid() {
        return Err(broken_string(text.encoding().name()));
    }
    Ok(rstrip(bytes))
}

/// Ruby's `String#strip` on a string as it is, with its two failures: the one of `lstrip`,
/// then the one of `rstrip`.
pub(crate) fn strip_checked(text: &Str) -> Result<&[u8], Error> {
    rstrip_checked(text, lstrip_checked(text)?)
}

/// [`strip`] for text, such as a tag's markup.
pub fn strip_text(text: &str) -> &str {
    // Only ASCII bytes are cut from either end, so what is left is text too.
    std::str::from_utf8(strip(text.as_bytes())).unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_text_is_inline_without_enlarging_values() {
        assert_eq!(size_of::<Str>(), 3 * size_of::<usize>());
        #[cfg(target_pointer_width = "64")]
        assert_eq!(size_of::<crate::Value>(), 3 * size_of::<usize>());

        for len in [0, 1, INLINE_BYTES, INLINE_BYTES + 1] {
            let text = "x".repeat(len);
            for string in [Str::new(&text), Str::from(text.clone()), Str::ascii_or_utf8(&text)] {
                assert_eq!(matches!(string.0, Storage::Inline { .. }), len <= INLINE_BYTES);
                assert_eq!(string.clone().as_bytes(), text.as_bytes());
            }
        }
    }

    #[test]
    fn equality_and_marks_are_independent_of_storage() {
        for text in ["a\0b", "né"] {
            let inline = Str::new(text).html_safe();
            let shared = Str::from_bytes(text.as_bytes(), Encoding::Utf8);
            assert!(inline.equals(&shared));
            assert_eq!(shared.compare(&inline), Ordering::Equal);
            assert!(inline.is_html_safe());
            assert!(!inline.rewritten().is_html_safe());
            assert!(inline.piece(text.as_bytes()).is_html_safe());
            let binary = inline.with_encoding(Encoding::Binary);
            assert!(!binary.is_html_safe());
            assert_eq!(binary.equals(&shared), text.is_ascii());
            assert_eq!(shared.equals(&binary), text.is_ascii());
        }
    }

    #[test]
    fn the_first_and_last_character_are_those_of_the_whole_reading() {
        // Every string of up to four of these bytes: ASCII, continuations, leads of each
        // width, and bytes that start nothing.
        let alphabet =
            [b'a', 0x80, 0xA9, 0xBF, 0xC3, 0xE2, 0x82, 0xAC, 0xED, 0xF0, 0x9F, 0x98, 0xFF];
        let mut texts: Vec<Vec<u8>> = vec![Vec::new()];
        for _ in 0..4 {
            let longer: Vec<Vec<u8>> = texts
                .iter()
                .flat_map(|text| {
                    alphabet.iter().map(move |&byte| [text.as_slice(), &[byte]].concat())
                })
                .collect();
            texts.extend(longer);
        }
        for bytes in texts {
            for encoding in [Encoding::Utf8, Encoding::Binary] {
                let text = Str::from_bytes(bytes.clone(), encoding);
                let chars = text.chars();
                assert_eq!(text.first_char(), chars.first().copied(), "{bytes:x?}");
                assert_eq!(text.last_char(), chars.last().copied(), "{bytes:x?}");
            }
        }
    }

    #[test]
    fn length_follows_the_encoding() {
        let text = Str::new("né");
        assert_eq!(text.char_len(), 2);
        assert_eq!(text.with_encoding(Encoding::Binary).char_len(), 3);
        let broken = Str::from_bytes(vec![b'a', 0xe3, 0x81, b'b', 0xff], Encoding::Utf8);
        assert_eq!(broken.char_len(), 5);
        assert!(!broken.is_valid());
    }

    #[test]
    fn joining_follows_ruby() {
        let utf8 = Str::new("é");
        let binary = Str::from_bytes(vec![0xff], Encoding::Binary);
        assert!(utf8.concat(&binary).is_none());
        let joined = Str::new("a").concat(&binary).unwrap();
        assert_eq!(joined.encoding(), Encoding::Binary);
        // The left side's encoding stays while the right side is ASCII, even when the left
        // side is empty.
        let ascii = Str::from_bytes(*b"abc", Encoding::UsAscii);
        assert_eq!(Str::empty().concat(&ascii).unwrap().encoding(), Encoding::Utf8);
        assert_eq!(ascii.concat(&Str::new("d")).unwrap().encoding(), Encoding::UsAscii);
        assert_eq!(Str::empty().concat(&binary).unwrap().encoding(), Encoding::Binary);
    }

    #[test]
    fn what_is_not_a_string_prints_as_us_ascii() {
        assert_eq!(Str::ascii_or_utf8("12").encoding(), Encoding::UsAscii);
        assert_eq!(Str::ascii_or_utf8("").encoding(), Encoding::UsAscii);
        assert_eq!(Str::ascii_or_utf8("né").encoding(), Encoding::Utf8);
    }
}
