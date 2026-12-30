//! What the standard tags do where no spec of the acceptance suite looks. Every expectation
//! here is what Ruby Liquid answered through `scripts/versus`.

// Tests assert with unwrap what they just built.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::sync::Arc;

use limpid::{Environment, Limits, ParseMode, ParseOptions, RenderMode, RenderOptions, Value};

const BOTH: [ParseMode; 2] = [ParseMode::Strict2, ParseMode::Strict];

struct Case<'a> {
    source: &'a str,
    globals: Value,
    partials: &'a [(&'a str, &'a str)],
    limits: Limits,
}

fn case(source: &str) -> Case<'_> {
    Case { source, globals: Value::hash::<&str>([]), partials: &[], limits: Limits::default() }
}

impl Case<'_> {
    /// The output in inline mode, or the error the parse raised.
    fn render(&self, mode: ParseMode) -> String {
        let env = Environment::builder().build();
        let options = ParseOptions { mode, line_numbers: true, ..ParseOptions::default() };
        let template = match env.parse(self.source, &options) {
            Ok(template) => template,
            Err(error) => return error.to_string(),
        };
        let partials: HashMap<String, String> = self
            .partials
            .iter()
            .map(|(name, source)| (name.to_string(), source.to_string()))
            .collect();
        let options = RenderOptions {
            mode: RenderMode::Inline,
            limits: self.limits,
            partials: Some(Arc::new(partials)),
            ..RenderOptions::default()
        };
        let rendered = template.render(&self.globals, options).unwrap();
        String::from_utf8(rendered.output).unwrap()
    }
}

/// Renders in both parse modes and expects the same output from each.
#[track_caller]
fn same(source: &str, expected: &str) {
    for mode in BOTH {
        assert_eq!(case(source).render(mode), expected, "{source} in {}", mode.name());
    }
}

/// Renders in `strict2` and in `strict`, which answer differently.
#[track_caller]
fn each(source: &str, strict2: &str, strict: &str) {
    assert_eq!(case(source).render(ParseMode::Strict2), strict2, "{source} in strict2");
    assert_eq!(case(source).render(ParseMode::Strict), strict, "{source} in strict");
}

#[track_caller]
fn with(source: &str, globals: Value, expected: &str) {
    for mode in BOTH {
        let case = Case { globals: globals.clone(), ..case(source) };
        assert_eq!(case.render(mode), expected, "{source} in {}", mode.name());
    }
}

#[track_caller]
fn with_partial(source: &str, partial: &str, expected: &str) {
    for mode in BOTH {
        let case = Case { partials: &[("p", partial)], ..case(source) };
        assert_eq!(case.render(mode), expected, "{source} in {}", mode.name());
    }
}

#[track_caller]
fn limited(source: &str, limits: Limits, expected: &str) {
    for mode in BOTH {
        let case = Case { limits, ..case(source) };
        assert_eq!(case.render(mode), expected, "{source} in {}", mode.name());
    }
}

const MEMORY: &str = "Liquid error: Memory limits exceeded";

#[test]
fn unnamed_cycles_through_the_same_literals_are_one_group() {
    same("{% cycle 'a', 'b' %}{% cycle 'a',  'b' %}{% cycle \"a\", \"b\" %}", "aba");
    same("{% cycle 1.0, 2 %}{% cycle 1.00, 2 %}{% cycle 1, 2 %}", "1.021");
    same("{% cycle 'a' %}{% cycle 'a' %}", "aa");
    same("{% cycle 'a\"b', 'c' %}{% cycle 'a\"b', 'c' %}", "a\"bc");
}

#[test]
fn an_unnamed_cycle_with_a_variable_has_its_own_turn() {
    same("{% assign x = 'a' %}{% cycle x, 'b' %}{% cycle x, 'b' %}", "aa");
    with_partial(
        "{% assign x = 'a' %}{% cycle x,'b' %}{% include 'p' %}{% include 'p' %}{% include 'p' %}{% cycle x,'b' %}",
        "{% cycle x,'b' %}",
        "aabaa",
    );
}

#[test]
fn unnamed_cycles_share_a_range_that_is_looked_up_by_its_text() {
    let n = "{% assign n = 2 %}";
    same(
        &format!("{n}{{% cycle (1..n), 'a' %}}{{% cycle (1..n), 'a' %}}{{% cycle (1..n), 'a' %}}"),
        "1..2a1..2",
    );
    same(
        &format!("{n}{{% cycle (1..n), 'a' %}}{{% cycle (1..n), 'b' %}}{{% cycle (1..n), 'a' %}}"),
        "1..21..2a",
    );
    same(
        &format!("{n}{{% cycle (1..n), n %}}{{% cycle (1..n), n %}}{{% cycle (1..n), n %}}"),
        "1..21..21..2",
    );
    // The token grammar reads `( 1..n)` as the same range, and the patterns stop at the space.
    each(
        &format!("{n}{{% cycle (1..n), 'a' %}}{{% cycle ( 1..n), 'a' %}}{{% cycle (1..n), 'a' %}}"),
        "1..2a1..2",
        "1..2a",
    );
    with_partial(
        &format!("{n}{{% cycle (1..n), 'a' %}}{{% include 'p' %}}{{% cycle (1..n), 'a' %}}"),
        "{% cycle (1..n), 'a' %}",
        "1..2a1..2",
    );
}

#[test]
fn a_named_cycle_is_grouped_by_the_value_of_its_name() {
    same(
        "{% cycle 1: 'x', 'y' %}{% cycle 1.0: 'x', 'y' %}{% cycle '1': 'x', 'y' %}{% cycle 1: 'x', 'y' %}",
        "xxxy",
    );
    same("{% cycle nil: 'x', 'y' %}{% cycle nobody: 'x', 'y' %}{% cycle nil: 'x', 'y' %}", "xyx");
    same("{% cycle (1..3): 'x', 'y' %}{% cycle (1..3): 'x', 'y' %}", "xy");
    let globals = Value::hash([
        ("a", Value::array([Value::from(1), Value::from(2)])),
        ("b", Value::array([Value::from(1), Value::from(2)])),
        ("h", Value::hash([("k", Value::from(1))])),
        ("i", Value::hash([("k", Value::from(1))])),
    ]);
    with(
        "{% cycle a: 'x', 'y' %}{% cycle b: 'x', 'y' %}{% cycle h: 'x', 'y' %}{% cycle i: 'x', 'y' %}",
        globals,
        "xyxy",
    );
}

#[test]
fn a_name_that_is_the_printed_list_joins_the_unnamed_group() {
    same("{% cycle 'x', 'y' %}{% cycle '[\"x\", \"y\"]': 1, 2 %}{% cycle 'x', 'y' %}", "x2x");
    same("{% cycle 1, 2 %}{% cycle '[1, 2]': 'a', 'b' %}{% cycle 1, 2 %}", "1b1");
}

#[test]
fn a_turn_beyond_the_last_value_writes_nothing_and_starts_over() {
    same(
        "{% cycle 'a': 1, 2, 3 %}{% cycle 'a': 'x' %}{% cycle 'a': 1, 2, 3 %}{% cycle 'a': 1, 2, 3 %}",
        "112",
    );
    same(
        "{% cycle 'a': 1, 2, 3 %}{% cycle 'a': 1, 2, 3 %}{% cycle 'a': 'x', 'y' %}|{% cycle 'a': 1, 2, 3 %}{% cycle 'a': 1, 2, 3 %}",
        "12|12",
    );
}

#[test]
fn the_two_grammars_read_cycle_markup_differently() {
    let invalid = |token: &str, markup: &str| {
        format!("Liquid syntax error (line 1): {token} is not a valid expression in \"{markup}\"")
    };
    let trailing = |found: &str, markup: &str| {
        format!(
            "Liquid syntax error (line 1): Expected end_of_string but found {found} in \"{markup}\""
        )
    };
    let usage = |markup: &str| {
        format!(
            "Liquid syntax error (line 1): Syntax Error in 'cycle' - Valid syntax: cycle [name :] var [, var2, var3 ...] in \"{markup}\""
        )
    };
    same("{% cycle %}", &usage(""));
    same("{% cycle 'a', %}", "a");
    same("{% cycle a: 'x', %}{% cycle a: 'x', %}", "xx");
    each("{% cycle , %}", &invalid("[:comma, \",\"]", ","), &usage(","));
    each(
        "{% cycle 'a',, 'b' %}{% cycle 'a',, 'b' %}",
        &invalid("[:comma, \",\"]", "'a',, 'b'"),
        "ab",
    );
    each("{% cycle 'a' 'b' %}{% cycle 'a' 'b' %}", &trailing("string", "'a' 'b'"), "aa");
    each(
        "{% cycle 'a', 'b' | upcase %}{% cycle 'a', 'b' | upcase %}",
        &trailing("pipe", "'a', 'b' | upcase"),
        "ab",
    );
    each("{% cycle a: %}", &invalid("[:end_of_string]", "a:"), "");
    each(
        "{% cycle a:b: 'x', 'y' %}{% cycle a:b: 'x', 'y' %}",
        &trailing("colon", "a:b: 'x', 'y'"),
        "xy",
    );
    each(
        "{% cycle 'a', 'b': 'x', 'y' %}{% cycle 'a', 'b': 'x', 'y' %}{% cycle 'a', 'b': 'x', 'y' %}",
        &trailing("colon", "'a', 'b': 'x', 'y'"),
        "aby",
    );
    // The patterns drop a literal nil from the list.
    let six = "{% cycle 1, true, 1.5, (1..3), nil, 'a' %}|".repeat(6);
    each(&six, "1|true|1.5|1..3||a|", "1|true|1.5|1..3|a|1|");
}

#[test]
fn cycle_joins_an_array_and_prints_a_hash_as_ruby_does() {
    let globals = Value::hash([
        (
            "arr",
            Value::array([
                Value::from(1),
                Value::Nil,
                Value::from("a"),
                Value::array([Value::from(2), Value::array([Value::from(3)])]),
            ]),
        ),
        (
            "h",
            Value::Hash(Arc::new(
                [
                    (Value::from("a"), Value::from(1)),
                    (Value::from("c"), Value::Nil),
                    (Value::from(1), Value::array([Value::from(1), Value::from("s")])),
                    (Value::symbol("sym"), Value::symbol("val")),
                    (Value::from(1.5), Value::hash([("n", Value::from(true))])),
                ]
                .into_iter()
                .collect(),
            )),
        ),
        (
            "nested",
            Value::array([
                Value::hash([("a", Value::array([Value::from(1), Value::from("b")]))]),
                Value::from(1.0),
            ]),
        ),
        ("bare", Value::hash::<&str>([])),
    ]);
    with("[{% cycle arr %}]", globals.clone(), "[1a23]");
    with(
        "[{% cycle h %}]",
        globals.clone(),
        "[{\"a\" => 1, \"c\" => nil, 1 => [1, \"s\"], sym: :val, 1.5 => {\"n\" => true}}]",
    );
    with(
        "[{{ h }}]",
        globals.clone(),
        "[{\"a\"=>1, \"c\"=>nil, 1=>[1, \"s\"], :sym=>:val, 1.5=>{\"n\"=>true}}]",
    );
    with("[{% cycle nested %}]", globals.clone(), "[{\"a\" => [1, \"b\"]}1.0]");
    with("[{% cycle bare %}][{% cycle nobody %}]", globals, "[{}][]");
}

#[test]
fn cycle_keeps_its_turn_when_a_value_fails() {
    with(
        "{% for i in (1..3) %}{% cycle (1..f), 'a' %}{% endfor %}",
        Value::hash([("f", Value::from(1.5))]),
        &"Liquid error (line 1): invalid integer".repeat(3),
    );
}

#[test]
fn render_gives_cycle_and_ifchanged_a_frame_of_their_own() {
    with_partial(
        "{% cycle 'a','b' %}{% render 'p' %}{% render 'p' %}{% cycle 'a','b' %}",
        "{% cycle 'a','b' %}",
        "aaab",
    );
    with_partial(
        "{% cycle 'a','b' %}{% include 'p' %}{% include 'p' %}{% cycle 'a','b' %}",
        "{% cycle 'a','b' %}",
        "abab",
    );
    let partial = "[{% ifchanged %}a{% endifchanged %}]";
    with_partial(
        "{% ifchanged %}a{% endifchanged %}{% render 'p' %}{% ifchanged %}a{% endifchanged %}",
        partial,
        "a[a]",
    );
    with_partial(
        "{% ifchanged %}a{% endifchanged %}{% include 'p' %}{% ifchanged %}a{% endifchanged %}",
        partial,
        "a[]",
    );
}

#[test]
fn every_ifchanged_shares_one_memory() {
    same(
        "[{% ifchanged %}{% endifchanged %}][{% ifchanged %}a{% endifchanged %}][{% ifchanged %}{% endifchanged %}][{% ifchanged %}{% endifchanged %}]",
        "[][a][][]",
    );
    same(
        "{% ifchanged %}{% ifchanged %}hello{% endifchanged %}{% endifchanged %}|{% for x in (1..3) %}[{% ifchanged %}{% ifchanged %}{{ x }}{% endifchanged %}!{% endifchanged %}]{% endfor %}",
        "|[1!][2!][3!]",
    );
    same("{% ifchanged %}{{ 'x' }}{% endifchanged %}{% ifchanged %}x{% endifchanged %}y", "xy");
    same("{% ifchanged anything | at: all %}a{% endifchanged x %}", "a");
}

#[test]
fn ifchanged_writes_what_its_body_wrote_before_an_interrupt() {
    same("a{% ifchanged %}b{% break %}c{% endifchanged %}d", "ab");
    same(
        "a{% ifchanged %}b{% ifchanged %}c{% continue %}d{% endifchanged %}e{% endifchanged %}f",
        "abc",
    );
}

#[test]
fn a_blank_ifchanged_keeps_its_whitespace() {
    same(
        "{% if true %} {% ifchanged %} {% endifchanged %} {% endif %}|{% ifchanged %}  {% endifchanged %}|",
        " |  |",
    );
    // Its errors are those of a blank tag, which inline mode does not write.
    same(
        "{% if true %}{% ifchanged %}{% assign x = 1 | divided_by: 0 %}{% endifchanged %}{% endif %}|",
        "|",
    );
}

#[test]
fn ifchanged_counts_as_output_and_not_as_assigned() {
    let body = "{% ifchanged %}aaaaaaaaaaaaaaaaaaaa{% endifchanged %}";
    limited(body, Limits { assign_score: Some(5), ..Limits::default() }, "aaaaaaaaaaaaaaaaaaaa");
    limited(body, Limits { render_length: Some(5), ..Limits::default() }, MEMORY);
    limited(body, Limits { render_length: Some(20), ..Limits::default() }, "aaaaaaaaaaaaaaaaaaaa");
    let captured =
        "{% capture x %}0123456789{% ifchanged %}ab{% endifchanged %}{% endcapture %}{{ x }}";
    limited(captured, Limits { assign_score: Some(11), ..Limits::default() }, MEMORY);
    limited(captured, Limits { assign_score: Some(12), ..Limits::default() }, "0123456789ab");
    let looped = "{% capture x %}0123456789{% for i in (1..5) %}{% ifchanged %}ab{{ i }}{% endifchanged %}{% endfor %}{% endcapture %}{{ x }}";
    limited(looped, Limits { assign_score: Some(24), ..Limits::default() }, MEMORY);
    limited(
        looped,
        Limits { assign_score: Some(25), ..Limits::default() },
        "0123456789ab1ab2ab3ab4ab5",
    );
}

#[test]
fn doc_reads_its_body_without_parsing_it() {
    same("{% doc %}\n  {% if x %}{{ y }}\n {% raw %}{% {{ {%- enddoc %}ok", "ok");
    same("{% doc %}{{ a {%- enddoc %}b", "b");
    same(
        "{% doc %}{% comment %}{% enddoc %}{% endcomment %}x",
        "Liquid syntax error (line 1): Unknown tag 'endcomment'",
    );
    same("{% doc %}123{% enddoc\n   xyz  enddoc %}|{%doc%}a{%enddoc%}z", "|z");
    same("{% doc %}{% enddocx %}{% end doc %}{% DOC %}{% docs %}{% enddoc %}y", "y");
    same("      {%- doc -%}123{%- enddoc -%}     Hello!", "Hello!");
}

#[test]
fn doc_refuses_arguments_a_nested_doc_and_a_missing_end() {
    let nested =
        "Liquid syntax error (line 1): Syntax Error in 'doc' - Nested doc tags are not allowed";
    same("{% doc %}\n\n text {% doc x %}{% enddoc %}{% enddoc %}", nested);
    same("{% doc %}{{ a {% doc %}{% enddoc %}", nested);
    same(
        "a\n{% doc x %}{% enddoc %}",
        "Liquid syntax error (line 2): Syntax Error in 'doc' - Valid syntax: {% doc %}{% enddoc %}",
    );
    same(
        "a\n\n{% doc %}\n\n\n{% if %}",
        "Liquid syntax error (line 3): 'doc' tag was never closed",
    );
    same("{% doc %}{% enddoc", "Liquid syntax error (line 1): 'doc' tag was never closed");
    // Inside a `liquid` tag the body is read by line, and no line closes it.
    same("{% liquid doc\nenddoc\n%}x", "Liquid syntax error (line 1): 'doc' tag was never closed");
}

#[test]
fn only_an_empty_doc_is_blank() {
    same(
        "{% if true %} {% doc %}{% enddoc %} {% endif %}|{% if true %} {% doc %} {% enddoc %} {% endif %}|",
        "|  |",
    );
}

#[test]
fn a_blank_branch_beside_one_that_prints_keeps_its_whitespace() {
    same("[{% if true %} {% else %}U{% endif %}]", "[ ]");
    same("[{% if false %}U{% elsif true %} {% assign q = 1 %}{% endif %}]", "[ ]");
    same("[{% unless false %} {% # note %}{% else %}U{% endunless %}]", "[ ]");
    same("[{% case 1 %}{% when 1 %} {% else %}U{% endcase %}]", "[ ]");
    same("[{% for i in (1..2) %} {% else %}U{% endfor %}]", "[  ]");
    // Every branch blank: the tag is blank and prints nothing.
    same("[{% if true %} {% else %} {% assign q = 1 %}{% endif %}]", "[]");
}

#[track_caller]
fn with_partials(source: &str, partials: &[(&str, &str)], expected: &str) {
    for mode in BOTH {
        let case = Case { partials, ..case(source) };
        assert_eq!(case.render(mode), expected, "{source} in {}", mode.name());
    }
}

#[test]
fn the_parsers_trim_flag_goes_on_into_the_next_partial_parsed() {
    // The template ended on a dash, so the first partial parsed starts trimmed.
    with_partials("{% include 'p' -%}", &[("p", " x")], "x");
    with_partials("{% render 'p' %}{{ 1 -}}", &[("p", " x")], "x1");
    // Text after the dash cleared the flag.
    with_partials("{% render 'p' %}{{ 1 -}} ", &[("p", " x")], " x1");
    // A partial that ends on a dash trims the next one parsed, once: `q` follows `p`.
    with_partials(
        "{% render 'a' %}|{% render 'p' %}|{% render 'q' %}|{% render 'p' %}",
        &[("a", "A{{ 1 -}}"), ("p", " x"), ("q", " y")],
        "A1|x| y|x",
    );
    // The partial being parsed is `a`, whose last tag leaves the flag for `p`.
    with_partials("{% render 'a' %}", &[("a", "A{% render 'p' -%}"), ("p", " x")], "Ax");
    // A parse that failed leaves the flag where it stopped.
    with_partials(
        "{% render 'e' %}[{% render 'p' %}][{% render 'q' %}]",
        &[("e", "{% nosuchtag -%}"), ("p", " x"), ("q", " y")],
        "Liquid syntax error (e line 1): Unknown tag 'nosuchtag'[x][ y]",
    );
}

#[test]
fn every_render_of_a_template_starts_from_the_flag_its_parse_left() {
    let env = Environment::builder().build();
    let template = env.parse("{% render 'p' -%}", &ParseOptions::default()).unwrap();
    for _ in 0..2 {
        let partials: HashMap<String, String> =
            [("p".to_string(), " x {{- 1 }}".to_string())].into();
        let options =
            RenderOptions { partials: Some(Arc::new(partials)), ..RenderOptions::default() };
        assert_eq!(template.render(&Value::Nil, options).unwrap().output, b"x1");
    }
}
