//! Liquid's string: bytes with Ruby's encoding tag.

use std::borrow::Cow;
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
}

/// A string as Ruby holds it: any bytes, and the encoding they are meant in. Cloning is cheap.
#[derive(Clone)]
pub struct Str {
    bytes: Arc<[u8]>,
    encoding: Encoding,
}

impl Str {
    pub fn new(text: impl AsRef<str>) -> Str {
        Str { bytes: Arc::from(text.as_ref().as_bytes()), encoding: Encoding::Utf8 }
    }

    pub fn from_bytes(bytes: impl Into<Arc<[u8]>>, encoding: Encoding) -> Str {
        Str { bytes: bytes.into(), encoding }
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
        Str { bytes: Arc::from(text.as_bytes()), encoding }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// The same bytes under another encoding tag, like Ruby's `force_encoding`.
    pub fn with_encoding(&self, encoding: Encoding) -> Str {
        Str { bytes: self.bytes.clone(), encoding }
    }

    /// The text, when the bytes are valid UTF-8.
    pub fn as_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.bytes).ok()
    }

    /// The text, with each byte that is not UTF-8 replaced.
    pub fn to_string_lossy(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.bytes)
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn byte_len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_ascii(&self) -> bool {
        self.bytes.is_ascii()
    }

    /// Whether the bytes are valid in the string's encoding, Ruby's `valid_encoding?`.
    pub fn is_valid(&self) -> bool {
        match self.encoding {
            Encoding::Utf8 => self.as_str().is_some(),
            Encoding::UsAscii => self.is_ascii(),
            Encoding::Binary => true,
        }
    }

    /// The characters, as slices of the bytes. In UTF-8 a byte that is part of no valid
    /// sequence is a character of its own, and in the other encodings every byte is.
    pub fn chars(&self) -> Vec<&[u8]> {
        if self.encoding != Encoding::Utf8 {
            return self.bytes.chunks(1).collect();
        }
        let mut out = Vec::new();
        let mut rest: &[u8] = &self.bytes;
        for chunk in self.bytes.utf8_chunks() {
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

    /// Ruby's `String#length`.
    pub fn char_len(&self) -> usize {
        match self.as_str() {
            Some(text) if self.encoding == Encoding::Utf8 => text.chars().count(),
            _ => self.chars().len(),
        }
    }

    /// The encoding of this string joined with `other`, or `None` when Ruby refuses to join
    /// them: both hold bytes beyond ASCII and their encodings differ. The left side's encoding
    /// stays while the right side is ASCII, and an empty string counts as ASCII on either
    /// side.
    pub fn compatible(&self, other: &Str) -> Option<Encoding> {
        if self.encoding == other.encoding || other.is_ascii() {
            Some(self.encoding)
        } else if self.is_ascii() {
            Some(other.encoding)
        } else {
            None
        }
    }

    /// Both strings' bytes in order. `None` when the encodings cannot be joined.
    pub fn concat(&self, other: &Str) -> Option<Str> {
        let encoding = self.compatible(other)?;
        let mut bytes = Vec::with_capacity(self.byte_len().saturating_add(other.byte_len()));
        bytes.extend_from_slice(&self.bytes);
        bytes.extend_from_slice(&other.bytes);
        Some(Str::from_bytes(bytes, encoding))
    }

    /// A string of new bytes that keeps this one's encoding, for a filter that rewrites its
    /// input.
    pub fn derive(&self, bytes: impl Into<Arc<[u8]>>) -> Str {
        Str { bytes: bytes.into(), encoding: self.encoding }
    }

    /// Ruby's `==` on strings: the same bytes, in encodings that can be compared.
    pub fn equals(&self, other: &Str) -> bool {
        self.bytes == other.bytes
            && (self.encoding == other.encoding || (self.is_ascii() && other.is_ascii()))
    }
}

impl From<&str> for Str {
    fn from(text: &str) -> Str {
        Str::new(text)
    }
}

impl From<String> for Str {
    fn from(text: String) -> Str {
        Str { bytes: Arc::from(text.into_bytes()), encoding: Encoding::Utf8 }
    }
}

impl fmt::Debug for Str {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.to_string_lossy(), f)
    }
}

/// Ruby's `+` on strings: both strings' bytes in order, or the error Ruby raises when their
/// encodings cannot be joined.
pub fn concat(left: &Str, right: &Str) -> Result<Str, Error> {
    left.concat(right)
        .ok_or_else(|| incompatible_encodings(left.encoding().name(), right.encoding().name()))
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
