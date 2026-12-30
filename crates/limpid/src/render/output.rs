//! The buffer a render writes into.

use crate::error::{Error, incompatible_encodings};
use crate::value::{Encoding, Str};

/// What a render has written so far: an in-memory string with Ruby's encoding tag, not a
/// streaming sink. The root may discard it, `capture` renders into its own, and its byte length
/// is what the resource limits measure.
#[derive(Clone, Debug)]
pub struct Output {
    bytes: Vec<u8>,
    encoding: Encoding,
    /// Whether a byte beyond ASCII has been written, which is when the encoding starts to matter.
    non_ascii: bool,
}

impl Default for Output {
    fn default() -> Output {
        Output::new()
    }
}

impl Output {
    pub fn new() -> Output {
        Self::with_capacity(0)
    }

    pub(crate) fn with_capacity(capacity: usize) -> Output {
        Output { bytes: Vec::with_capacity(capacity), encoding: Encoding::Utf8, non_ascii: false }
    }

    /// Appends text the engine itself wrote, such as a counter's digits, without looking at
    /// encodings. Text that came from a template goes through [`Output::write_text`].
    pub fn push_str(&mut self, text: &str) {
        self.non_ascii |= !text.is_ascii();
        self.bytes.extend_from_slice(text.as_bytes());
    }

    /// Appends a value's text the way Ruby's `<<` does. It fails when both sides hold bytes
    /// beyond ASCII in different encodings.
    pub fn write(&mut self, text: &Str) -> Result<(), Error> {
        self.write_bytes(text.as_bytes(), text.encoding())
    }

    /// Appends text of a template, which is UTF-8, by the same rule as [`Output::write`]: it
    /// fails once a value has turned the output into another encoding and the text holds a
    /// byte beyond ASCII.
    pub fn write_text(&mut self, text: &str) -> Result<(), Error> {
        self.write_bytes(text.as_bytes(), Encoding::Utf8)
    }

    /// [`Output::write`] for a part of a string: `bytes` are meant in `encoding`.
    pub fn write_bytes(&mut self, bytes: &[u8], encoding: Encoding) -> Result<(), Error> {
        if bytes.is_empty() {
            return Ok(());
        }
        let ascii = bytes.is_ascii();
        if self.encoding != encoding && !ascii {
            if self.non_ascii {
                return Err(incompatible_encodings(self.encoding.name(), encoding.name()));
            }
            self.encoding = encoding;
        }
        self.non_ascii |= !ascii;
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    /// How many bytes have been written.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// The written text as a Liquid string, which is what `capture` assigns.
    pub fn into_str(self) -> Str {
        Str::from_bytes(self.bytes, self.encoding)
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_encoding_follows_what_is_written() {
        let mut out = Output::new();
        out.push_str("abc");
        out.write(&Str::from_bytes(vec![0xff], Encoding::Binary)).unwrap();
        assert_eq!(out.encoding(), Encoding::Binary);
        let error = out.write(&Str::new("é")).unwrap_err();
        assert_eq!(
            error.cause(),
            Some("incompatible character encodings: BINARY (ASCII-8BIT) and UTF-8")
        );
        assert_eq!(out.as_bytes(), b"abc\xff");
    }

    #[test]
    fn template_text_follows_the_same_rule() {
        let mut out = Output::new();
        out.write(&Str::from_bytes(vec![0xff], Encoding::Binary)).unwrap();
        out.write_text("plain").unwrap();
        let error = out.write_text("né").unwrap_err();
        assert_eq!(
            error.cause(),
            Some("incompatible character encodings: BINARY (ASCII-8BIT) and UTF-8")
        );
        assert_eq!(out.as_bytes(), b"\xffplain");
    }
}
