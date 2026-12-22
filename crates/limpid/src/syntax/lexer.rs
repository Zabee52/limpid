//! The template lexer: text, `{% %}` and `{{ }}` tokens as exact slices of the source. It
//! trims nothing and knows no tag name. A `liquid` tag's markup is lexed into its lines.

use std::ops::Range;
use std::sync::Arc;

/// The tokens of one source, handed out one at a time with the line the next one starts on.
#[derive(Debug)]
pub(crate) struct Tokenizer {
    source: Arc<str>,
    spans: Vec<Range<usize>>,
    next: usize,
    line: Option<u32>,
    for_liquid_tag: bool,
}

impl Tokenizer {
    /// Lexes a template.
    pub(crate) fn document(source: Arc<str>, line: Option<u32>) -> Tokenizer {
        let spans = document_spans(source.as_bytes());
        Tokenizer { source, spans, next: 0, line, for_liquid_tag: false }
    }

    /// Lexes the markup of a `liquid` tag: one token a line.
    pub(crate) fn liquid_tag(markup: &str, line: Option<u32>) -> Tokenizer {
        let mut spans = Vec::new();
        let mut start = 0usize;
        for (at, byte) in markup.bytes().enumerate() {
            if byte == b'\n' {
                spans.push(start..at);
                start = at.saturating_add(1);
            }
        }
        spans.push(start..markup.len());
        // Ruby's `split` drops the empty strings at the end.
        while spans.last().is_some_and(Range::is_empty) {
            spans.pop();
        }
        Tokenizer { source: Arc::from(markup), spans, next: 0, line, for_liquid_tag: true }
    }

    pub(crate) fn for_liquid_tag(&self) -> bool {
        self.for_liquid_tag
    }

    /// The line the next token starts on, when lines are tracked.
    pub(crate) fn line(&self) -> Option<u32> {
        self.line
    }

    /// The next token.
    pub(crate) fn shift(&mut self) -> Option<&str> {
        let span = self.spans.get(self.next)?.clone();
        self.next = self.next.saturating_add(1);
        let token = self.source.get(span).unwrap_or_default();
        if let Some(line) = self.line {
            let newlines = if self.for_liquid_tag {
                1
            } else {
                u32::try_from(token.bytes().filter(|&b| b == b'\n').count()).unwrap_or(u32::MAX)
            };
            self.line = Some(line.saturating_add(newlines));
        }
        Some(token)
    }
}

fn find(bytes: &[u8], from: usize, found: impl Fn(u8, u8) -> bool) -> Option<usize> {
    let rest = bytes.get(from..)?;
    rest.windows(2)
        .position(|pair| matches!(pair, [a, b] if found(*a, *b)))
        .map(|offset| from.saturating_add(offset))
}

/// Finds the `%}` that closes a tag. The lexer only moves forward, so once a search has run to
/// the end of the source without finding one, no later search can, and none reads the source
/// again. Without this, a source of unclosed `{%` would be read once for each of them.
#[derive(Default)]
struct TagCloser {
    none_left: bool,
}

impl TagCloser {
    fn find(&mut self, bytes: &[u8], from: usize) -> Option<usize> {
        if self.none_left {
            return None;
        }
        let close = find(bytes, from, |a, b| a == b'%' && b == b'}');
        self.none_left = close.is_none();
        close
    }
}

/// The reference's tokenizer, byte for byte. An unclosed `{%` is the token `{%`, and the text
/// goes on after it. An unclosed `{{` is the token `{{` and swallows the rest of the source.
fn document_spans(bytes: &[u8]) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut at = 0usize;
    let mut closer = TagCloser::default();
    while at < bytes.len() {
        let start = at;
        let opener = (bytes.get(at).copied(), bytes.get(at.saturating_add(1)).copied());
        let end = match opener {
            (Some(b'{'), Some(b'%')) => tag_end(bytes, start, &mut closer),
            (Some(b'{'), Some(b'{')) => variable_end(bytes, start, &mut closer),
            _ => {
                let search_from = if opener.0 == Some(b'{') { at.saturating_add(1) } else { at };
                let end = find(bytes, search_from, |a, b| a == b'{' && (b == b'{' || b == b'%'))
                    .unwrap_or(bytes.len());
                (end, end)
            }
        };
        let (token_end, resume) = end;
        spans.push(start..token_end);
        // Every branch moves forward, so the loop ends.
        at = resume.max(start.saturating_add(1));
    }
    spans
}

/// Where a tag token that opened at `start` ends and where lexing resumes.
fn tag_end(bytes: &[u8], start: usize, closer: &mut TagCloser) -> (usize, usize) {
    let after_opener = start.saturating_add(2);
    match closer.find(bytes, after_opener) {
        Some(close) => {
            let end = close.saturating_add(2);
            (end, end)
        }
        None => (after_opener, after_opener),
    }
}

fn variable_end(bytes: &[u8], start: usize, closer: &mut TagCloser) -> (usize, usize) {
    let unclosed = (start.saturating_add(2), bytes.len());
    let mut at = start.saturating_add(2);
    loop {
        // The next brace decides.
        let Some(offset) =
            bytes.get(at..).and_then(|rest| rest.iter().position(|b| matches!(b, b'{' | b'}')))
        else {
            return unclosed;
        };
        let brace_at = at.saturating_add(offset);
        let brace = bytes.get(brace_at).copied();
        let after = brace_at.saturating_add(1);
        let Some(&next) = bytes.get(after) else {
            // The source ends on the brace.
            return if brace == Some(b'}') { (after, after) } else { unclosed };
        };
        match (brace, next) {
            (Some(b'}'), b'}') => {
                let end = after.saturating_add(1);
                return (end, end);
            }
            // One closing brace ends the token too. What follows is read again.
            (Some(b'}'), _) => return (after, after),
            (Some(b'{'), b'%') => {
                // A tag opens inside: the token runs to the end of that tag.
                return match closer.find(bytes, after.saturating_add(1)) {
                    Some(close) => {
                        let end = close.saturating_add(2);
                        (end, end)
                    }
                    None => {
                        let end = after.saturating_add(1);
                        (end, end)
                    }
                };
            }
            // The byte after an opening brace is looked at again, as the reference does.
            _ => at = after,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(source: &str) -> Vec<String> {
        let mut tokenizer = Tokenizer::document(Arc::from(source), Some(1));
        let mut out = Vec::new();
        while let Some(token) = tokenizer.shift() {
            out.push(token.to_string());
        }
        out
    }

    #[test]
    fn splits_text_tags_and_output() {
        assert_eq!(tokens("a {{ b }} c {% d %}e"), ["a ", "{{ b }}", " c ", "{% d %}", "e"]);
        assert_eq!(tokens("{a}{ {{x}}"), ["{a}{ ", "{{x}}"]);
        assert_eq!(tokens(""), Vec::<String>::new());
    }

    #[test]
    fn unclosed_tokens() {
        assert_eq!(tokens("a {% b"), ["a ", "{%", " b"]);
        assert_eq!(tokens("a {{ b"), ["a ", "{{"]);
        assert_eq!(tokens("{{ a } b"), ["{{ a }", " b"]);
        assert_eq!(tokens("{{ a {% b %} c"), ["{{ a {% b %}", " c"]);
        assert_eq!(tokens("{{ a }"), ["{{ a }"]);
        assert_eq!(tokens("{{ a {"), ["{{"]);
    }

    #[test]
    fn counts_lines() {
        let mut tokenizer = Tokenizer::document(Arc::from("a\n{{ b\n }}\n"), Some(1));
        assert_eq!(tokenizer.line(), Some(1));
        tokenizer.shift();
        assert_eq!(tokenizer.line(), Some(2));
        tokenizer.shift();
        assert_eq!(tokenizer.line(), Some(3));
        let mut lines = Tokenizer::liquid_tag("a\n\nb\n\n", Some(4));
        assert_eq!(lines.shift(), Some("a"));
        assert_eq!(lines.shift(), Some(""));
        assert_eq!(lines.shift(), Some("b"));
        assert_eq!(lines.line(), Some(7));
        assert_eq!(lines.shift(), None);
    }
}
