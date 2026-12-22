//! HTML filters: `escape` and its alias `h`, `escape_once`, `strip_html`.

use crate::error::{Error, invalid_byte_sequence};
use crate::filters::Arity;
use crate::value::{self, Str, Value};
use crate::{Context, EnvironmentBuilder};

pub(super) fn register(env: EnvironmentBuilder) -> EnvironmentBuilder {
    env.filter_fn("escape", Arity::exactly(0), escape)
        .filter_fn("h", Arity::exactly(0), escape)
        .filter_fn("escape_once", Arity::exactly(0), escape_once)
        .filter_fn("strip_html", Arity::exactly(0), strip_html)
}

/// The entity that stands for a character HTML reads as markup.
fn entity(byte: u8) -> Option<&'static [u8]> {
    match byte {
        b'&' => Some(b"&amp;"),
        b'<' => Some(b"&lt;"),
        b'>' => Some(b"&gt;"),
        b'"' => Some(b"&quot;"),
        b'\'' => Some(b"&#39;"),
        _ => None,
    }
}

fn push_escaped(escaped: &mut Vec<u8>, byte: u8) {
    match entity(byte) {
        Some(entity) => escaped.extend_from_slice(entity),
        None => escaped.push(byte),
    }
}

/// Ruby's `CGI.escapeHTML`, which works on bytes and so takes a string that is not valid text.
fn escape(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    if input.is_nil() {
        return Ok(Value::Nil);
    }
    let text = value::to_s(&input, cx)?;
    let mut escaped = Vec::with_capacity(text.byte_len());
    text.as_bytes().iter().for_each(|&byte| push_escaped(&mut escaped, byte));
    Ok(Value::Str(text.derive(escaped)))
}

/// The bytes of a string a Ruby regular expression is about to read. Ruby refuses to match
/// against a string that is not valid in its encoding, whether or not anything would match.
fn regexp_subject(text: &Str) -> Result<&[u8], Error> {
    if text.is_valid() {
        Ok(text.as_bytes())
    } else {
        Err(invalid_byte_sequence(text.encoding().name()))
    }
}

/// Whether what follows an `&` makes it an entity already: letters or `#` and digits, then
/// `;`. Hexadecimal references are not among them, as in the reference's pattern.
fn completes_entity(after: &[u8]) -> bool {
    let (body, belongs): (&[u8], fn(&u8) -> bool) = match after.split_first() {
        Some((b'#', digits)) => (digits, u8::is_ascii_digit),
        _ => (after, u8::is_ascii_alphabetic),
    };
    let run = body.iter().take_while(|byte| belongs(byte)).count();
    run > 0 && body.get(run) == Some(&b';')
}

/// `escape` that leaves an `&` alone when it already starts an entity.
fn escape_once(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    let mut rest = regexp_subject(&text)?;
    let mut escaped = Vec::with_capacity(rest.len());
    while let Some((&byte, after)) = rest.split_first() {
        if byte == b'&' && completes_entity(after) {
            escaped.push(byte);
        } else {
            push_escaped(&mut escaped, byte);
        }
        rest = after;
    }
    Ok(Value::Str(text.derive(escaped)))
}

/// What `strip_html` removes first, with everything inside: scripts, comments and styles.
const BLOCKS: [(&[u8], &[u8]); 3] =
    [(b"<script", b"</script>"), (b"<!--", b"-->"), (b"<style", b"</style>")];

/// What it removes next: anything between `<` and the nearest `>`.
const TAGS: [(&[u8], &[u8]); 1] = [(b"<", b">")];

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// Removes every span that starts with one of the openers and runs to the nearest closer after
/// it, lines included: Ruby's `gsub` with `/open.*?close/m`. Every opener starts with `<`.
fn remove_spans(bytes: &[u8], spans: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut kept = Vec::with_capacity(bytes.len());
    // A closer that was looked for once and not found is not there for a later opener
    // either, so each is searched to the end of the input at most once.
    let mut absent = vec![false; spans.len()];
    let mut rest = bytes;
    while let Some(start) = rest.iter().position(|&byte| byte == b'<') {
        let (before, from) = rest.split_at_checked(start).unwrap_or((rest, &[]));
        kept.extend_from_slice(before);
        let mut after_span = None;
        for ((open, close), absent) in spans.iter().zip(absent.iter_mut()) {
            let Some(inside) = from.strip_prefix(*open) else { continue };
            if *absent {
                continue;
            }
            match find(inside, close) {
                Some(at) => {
                    after_span = inside.get(at.saturating_add(close.len())..);
                    break;
                }
                None => *absent = true,
            }
        }
        rest = match after_span {
            Some(after) => after,
            None => {
                kept.push(b'<');
                from.get(1..).unwrap_or_default()
            }
        };
    }
    kept.extend_from_slice(rest);
    kept
}

fn strip_html(input: Value, _args: &[Value], cx: &mut Context) -> Result<Value, Error> {
    let text = value::to_s(&input, cx)?;
    let without_blocks = remove_spans(regexp_subject(&text)?, &BLOCKS);
    Ok(Value::Str(text.derive(remove_spans(&without_blocks, &TAGS))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stripped(html: &str) -> String {
        let without_blocks = remove_spans(html.as_bytes(), &BLOCKS);
        String::from_utf8(remove_spans(&without_blocks, &TAGS)).unwrap()
    }

    #[test]
    fn spans_run_to_the_nearest_closer() {
        assert_eq!(stripped("a<b>c</b>d"), "acd");
        assert_eq!(stripped("<script>x</script>y<script>z</script>"), "y");
        assert_eq!(stripped("<!-- a <b> --><i>t</i>"), "t");
        assert_eq!(stripped("<<<script </script>script>foo;</script>"), "foo;");
        // Without its closer a block is only a tag, and an unclosed tag stays.
        assert_eq!(stripped("<script>x"), "x");
        assert_eq!(stripped("a < b"), "a < b");
        assert_eq!(stripped("<!-->x"), "x");
    }

    #[test]
    fn an_entity_is_letters_or_digits_and_a_semicolon() {
        for entity in ["amp;", "#39;", "x;"] {
            assert!(completes_entity(entity.as_bytes()), "{entity}");
        }
        for other in ["", ";", "#;", "#x51;", "amp", "a1;", "#1a;", " amp;"] {
            assert!(!completes_entity(other.as_bytes()), "{other}");
        }
    }
}
