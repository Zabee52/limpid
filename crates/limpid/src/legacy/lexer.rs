use crate::legacy::{Error, Kind};

#[derive(Debug, PartialEq)]
pub(crate) enum Piece<'a> {
    Text(&'a str),
    Output(&'a str),
    Tag(&'a str, &'a str),
    /// `{% raw %}`, `{% comment %}` or `{% schema %}` with its untouched body.
    Verbatim(&'a str, &'a str),
}

pub(crate) struct Token<'a> {
    pub piece: Piece<'a>,
    pub line: u32,
}

const VERBATIM: [&str; 3] = ["raw", "comment", "schema"];

pub(crate) fn split(src: &str) -> Result<Vec<Token<'_>>, Error> {
    let mut out = Vec::new();
    let mut pos = 0;
    let mut counted = 0;
    let mut line = 1;
    let mut trim_next = false;
    loop {
        let open = next_open(src, pos);
        let mut text = &src[pos..open.unwrap_or(src.len())];
        if trim_next {
            text = text.trim_start();
        }
        let Some(open) = open else {
            if !text.is_empty() {
                out.push(Token { piece: Piece::Text(text), line });
            }
            return Ok(out);
        };
        let is_tag = src.as_bytes()[open + 1] == b'%';
        let mut start = open + 2;
        if src[start..].starts_with('-') {
            text = text.trim_end();
            start += 1;
        }
        if !text.is_empty() {
            out.push(Token { piece: Piece::Text(text), line });
        }
        line += newlines(&src[counted..open]);
        counted = open;
        let close = if is_tag { "%}" } else { "}}" };
        let end = start + src[start..].find(close).ok_or_else(|| unclosed(line, close))?;
        let mut body = &src[start..end];
        trim_next = body.ends_with('-');
        if trim_next {
            body = &body[..body.len() - 1];
        }
        let body = body.trim();
        pos = end + 2;
        if !is_tag {
            out.push(Token { piece: Piece::Output(body), line });
            continue;
        }
        let name_len = body.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(body.len());
        let (name, args) = (&body[..name_len], body[name_len..].trim());
        if VERBATIM.contains(&name) {
            let (inner_end, after, trim) =
                find_end(src, pos, name).ok_or_else(|| unclosed(line, &format!("end{name}")))?;
            out.push(Token { piece: Piece::Verbatim(name, &src[pos..inner_end]), line });
            pos = after;
            trim_next = trim;
        } else {
            out.push(Token { piece: Piece::Tag(name, args), line });
        }
    }
}

fn next_open(src: &str, from: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut at = from;
    while let Some(i) = src[at..].find('{') {
        at += i;
        if matches!(bytes.get(at + 1), Some(b'{' | b'%')) {
            return Some(at);
        }
        at += 1;
    }
    None
}

/// Where the body ends, where the text after `{% end<name> %}` starts, and whether to trim it.
fn find_end(src: &str, from: usize, name: &str) -> Option<(usize, usize, bool)> {
    let mut at = from;
    loop {
        let open = at + src[at..].find("{%")?;
        let end = open + 2 + src[open + 2..].find("%}")?;
        let inner = &src[open + 2..end];
        let bare = inner.trim_start_matches('-').trim_end_matches('-').trim();
        if bare.strip_prefix("end") == Some(name) {
            return Some((open, end + 2, inner.ends_with('-')));
        }
        at = open + 2;
    }
}

fn newlines(s: &str) -> u32 {
    s.bytes().filter(|b| *b == b'\n').count() as u32
}

fn unclosed(line: u32, what: &str) -> Error {
    let mut e = Error::new(Kind::Syntax, format!("missing `{what}`"));
    e.line = line;
    e
}
