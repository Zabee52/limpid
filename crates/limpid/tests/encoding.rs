//! Ruby's encoding rules as a template sees them: which encoding a filter's result carries, and
//! what joins the output. Every expectation here is what Ruby Liquid answers (`scripts/versus`).

// Tests assert with unwrap and index what they just built.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use std::time::{Duration, Instant};

use limpid::{
    Encoding, Environment, Error, ErrorKind, ParseOptions, RenderOptions, Rendered, Str, Value,
};

fn binary(bytes: &[u8]) -> Value {
    Value::Str(Str::from_bytes(bytes.to_vec(), Encoding::Binary))
}

fn us_ascii(bytes: &[u8]) -> Value {
    Value::Str(Str::from_bytes(bytes.to_vec(), Encoding::UsAscii))
}

fn globals() -> Value {
    Value::hash([
        ("bin", binary(b"\xff")),
        ("bin_text", binary("é".as_bytes())),
        ("ascii_broken", us_ascii(b"a\xffb")),
        ("broken", Value::Str(Str::from_bytes(b"a\xffb".to_vec(), Encoding::Utf8))),
        ("b64", Value::str("w6lh")),
        ("b64_bin", binary(b"w6lh")),
        ("b64_ascii", us_ascii(b"w6lh")),
        ("pct_bin", binary(b"%C3%A9")),
        ("pct_bad_bin", binary(b"%ff")),
        ("pct_bad_ascii", us_ascii(b"%ff")),
        ("number", Value::from(4462)),
        ("empty", Value::str("")),
        ("empty_ascii", us_ascii(b"")),
    ])
}

fn try_render(source: &str) -> Result<Rendered, Error> {
    let template = Environment::builder().build().parse(source, &ParseOptions::default()).unwrap();
    template.render(&globals(), RenderOptions::default())
}

fn render(source: &str) -> Vec<u8> {
    try_render(source).unwrap().output
}

fn text(source: &str) -> String {
    String::from_utf8(render(source)).unwrap()
}

#[test]
fn base64_text_is_us_ascii_and_what_it_decodes_to_follows_it() {
    // The decoded bytes take the encoding of the Base64 text when they are valid in it.
    assert_eq!(text("{{ 'é' | base64_encode | base64_decode | size }}"), "2");
    assert_eq!(text("{{ b64 | base64_decode | size }}"), "2");
    assert_eq!(text("{{ b64_bin | base64_decode | size }}"), "3");
    assert_eq!(text("{{ b64_ascii | base64_decode | size }}"), "3");
    assert_eq!(text("{{ b64_ascii | base64_url_safe_decode | size }}"), "3");
    assert_eq!(text("{{ 'abc' | base64_encode | base64_decode | append: 'é' }}"), "abcé");
    assert_eq!(render("{{ bin | base64_encode | base64_decode }}"), b"\xff");
}

#[test]
fn what_is_not_a_string_prints_as_us_ascii() {
    // `4462` is Base64 for three bytes that are one character in UTF-8.
    assert_eq!(text("{{ '4462' | base64_decode | size }}"), "1");
    assert_eq!(text("{{ number | base64_decode | size }}"), "3");
    assert_eq!(text("{{ number | escape | url_encode | strip_html | base64_decode | size }}"), "3");
    // The left side's encoding stays while the right side is ASCII, an empty left side too.
    assert_eq!(text("{{ empty | append: number | base64_decode | size }}"), "1");
    assert_eq!(text("{{ empty_ascii | append: '4462' | base64_decode | size }}"), "3");
    assert_eq!(text("{{ nope | append: '4462' | base64_decode | size }}"), "3");
}

#[test]
fn url_filters_work_on_bytes_and_decoding_prefers_utf8() {
    assert_eq!(text("{{ bin | url_encode }}{{ broken | url_encode }}"), "%FFa%FFb");
    assert_eq!(text("{{ pct_bin | url_decode | size }}"), "1");
    assert_eq!(render("{{ pct_bad_bin | url_decode }}"), b"\xff");
    assert_eq!(
        text("{{ '%ff' | url_decode }}|{{ pct_bad_ascii | url_decode }}"),
        "Liquid error: invalid byte sequence in UTF-8|\
         Liquid error: invalid byte sequence in US-ASCII"
    );
}

#[test]
fn a_pattern_refuses_a_string_that_is_not_valid_text() {
    assert_eq!(render("{{ broken | escape }}"), b"a\xffb");
    assert_eq!(
        text("{{ broken | escape_once }}|{{ ascii_broken | strip_html }}"),
        "Liquid error: invalid byte sequence in UTF-8|\
         Liquid error: invalid byte sequence in US-ASCII"
    );
    assert_eq!(render("{{ bin | escape_once }}{{ bin | strip_html }}"), b"\xff\xff");
}

#[test]
fn values_of_different_encodings_join_while_one_side_is_ascii() {
    let rendered = try_render("a{{ bin }}b").unwrap();
    assert_eq!((rendered.output.as_slice(), rendered.encoding), (&b"a\xffb"[..], Encoding::Binary));
    assert_eq!(
        text("é{{ bin }}|{{ bin_text | append: 'é' }}"),
        "éLiquid error: internal|Liquid error: internal"
    );
}

#[test]
fn template_text_that_cannot_join_the_output_fails_its_body() {
    const CAUSE: &str = "incompatible character encodings: BINARY (ASCII-8BIT) and UTF-8";
    // Inside a tag the tag's node gets the error, and what its body wrote before stays.
    assert_eq!(render("{% if true %}{{ bin }}é{% endif %}z"), b"\xffLiquid error: internalz");
    assert_eq!(render("{{ bin }}{% raw %}é{% endraw %}z"), b"\xffLiquid error: internalz");
    // `capture` is blank, so its error is recorded only, and nothing is assigned.
    let captured = try_render("{% capture c %}{{ bin }}é{% endcapture %}[{{ c }}]").unwrap();
    assert_eq!(captured.output, b"[]");
    assert_eq!(captured.errors.first().and_then(Error::cause), Some(CAUSE));
    // At the root nothing catches it, in inline mode either.
    let error = try_render("{{ bin }}é").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Internal);
    assert_eq!(error.cause_class(), Some("Encoding::CompatibilityError"));
    assert_eq!(error.cause(), Some(CAUSE));
    // ASCII text joins anything.
    assert_eq!(render("{{ bin }} plain"), b"\xff plain");
}

/// How long every filter of the family may take over all the shapes below together. Reading
/// each input once takes a small part of it, and starting again at each opener takes minutes.
const LONG_ENOUGH: Duration = Duration::from_secs(20);

#[test]
fn the_filters_read_long_input_once() {
    // What is worst for a scanner that looks ahead: openers whose closer never comes, entities
    // that never end, and escapes cut short.
    let shapes = [
        "<script",
        "<!--",
        "<style",
        "<",
        "<a",
        "<script></script",
        "<!---",
        "<style><!--",
        "&",
        "&a",
        "&#1",
        "&#",
        "%",
        "%4",
        "%%4",
        "+%",
        "A",
        "A=",
    ];
    let filters = [
        "strip_html",
        "escape_once",
        "escape",
        "url_encode",
        "url_decode",
        "base64_encode",
        "base64_decode",
        "base64_url_safe_decode",
    ];
    let env = Environment::builder().build();
    let started = Instant::now();
    for shape in shapes {
        let globals = Value::hash([("input", Value::str(shape.repeat(100_000)))]);
        for filter in filters {
            let source = format!("{{{{ input | {filter} | size }}}}");
            let template = env.parse(&source, &ParseOptions::default()).unwrap();
            template.render(&globals, RenderOptions::default()).unwrap();
        }
    }
    assert!(started.elapsed() < LONG_ENOUGH, "took {:?}", started.elapsed());
}
