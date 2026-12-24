//! `RenderOptions::active_support`: each of the four rules as the plain `liquid` gem answers
//! it, which is the default, and as Ruby Liquid answers it in a process that has loaded
//! ActiveSupport. The answers are the two references', as `scripts/versus` gets them, but for
//! a time against a string, which the engine answers as plain Ruby does under the option too.

// Tests assert with unwrap.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;

use limpid::value::{Date, Time};
use limpid::{Arity, Encoding, Environment, Int, ParseOptions, Range, RenderOptions, Str, Value};

/// 2024-02-29 as a date, its midnight and its noon in UTC, and the strings, ranges and
/// numbers the rules are about.
fn globals() -> Value {
    let day = Date::new(2024, 2, 29).unwrap();
    let noon = || Value::from(day.at_utc(12, 0, 0, 0).unwrap());
    let midnight = || Value::from(day.at_utc(0, 0, 0, 0).unwrap());
    let endless = Range { begin: Int::from(2), end: None, exclusive: false };
    let open = Range { begin: Int::from(1), end: Some(Int::from(5)), exclusive: true };
    Value::hash([
        ("noon", noon()),
        ("midnight", midnight()),
        ("epoch", Value::object(Time::utc(0, 0))),
        ("day", Value::from(day.clone())),
        ("nbsp", Value::str("\u{a0}")),
        ("wide", Value::str(" \u{3000}\n")),
        ("zero_width", Value::str("\u{200b}")),
        ("spaces", Value::str(" \t\r\n\u{b}\u{c}")),
        ("nbsp_bytes", Value::Str(Str::from_bytes("\u{a0}".as_bytes(), Encoding::Binary))),
        ("endless", Value::Range(endless.into())),
        ("open", Value::Range(open.into())),
        ("nan", Value::from(f64::NAN)),
        ("big", Value::Int(Int::pow2(70).unwrap())),
        ("dates", Value::hash([("on", Value::from(day.clone()))])),
        ("far", Value::hash([("then", Value::array([Date::new(12345, 12, 31).unwrap().into()]))])),
        ("times", Value::array([midnight()])),
        ("days", Value::array([Value::from(day.clone())])),
        ("mixed", Value::array([noon(), Value::from(day.clone())])),
        ("numbered", Value::array([noon(), Value::from(5)])),
        (
            "rows",
            Value::array([Value::hash([("on", midnight())]), Value::hash([("on", day.into())])]),
        ),
        ("safe", Value::Str(Str::new("<b>").html_safe())),
    ])
}

fn environment() -> Environment {
    let partials: HashMap<String, String> = [
        ("rule", "{% if (1..5) contains (2..3) %}y{% else %}n{% endif %}"),
        ("nested", "{% render 'rule' %}"),
    ]
    .into_iter()
    .map(|(name, source)| (name.to_string(), source.to_string()))
    .collect();
    Environment::builder()
        // What a host's own filter, tag or object reads.
        .filter_fn("ruby", Arity::exactly(0), |_input, _args, cx| {
            Ok(Value::str(if cx.active_support() { "active_support" } else { "plain" }))
        })
        .partials(partials)
        .build()
}

fn render(source: &str, active_support: bool) -> String {
    let options = ParseOptions { line_numbers: true, ..ParseOptions::default() };
    let template = environment().parse(source, &options).unwrap();
    let options = RenderOptions { active_support, ..RenderOptions::default() };
    String::from_utf8(template.render(&globals(), options).unwrap().output).unwrap()
}

/// Each template with the plain answer and ActiveSupport's.
fn both(cases: &[(&str, &str, &str)]) {
    for (source, plain, active_support) in cases {
        assert_eq!(render(source, false), *plain, "plain: {source}");
        assert_eq!(render(source, true), *active_support, "active_support: {source}");
    }
}

/// Templates that render the same either way.
fn same(cases: &[(&str, &str)]) {
    for (source, answer) in cases {
        both(&[(source, answer, answer)]);
    }
}

fn failed(left: &str, right: &str) -> String {
    format!("Liquid error (line 1): comparison of {left} with {right} failed")
}

#[test]
fn the_default_is_plain() {
    assert!(!RenderOptions::default().active_support);
    assert_eq!(render("{{ 1 | ruby }}", false), "plain");
    assert_eq!(render("{{ 1 | ruby }}", true), "active_support");
}

#[test]
fn blank_is_ascii_white_space_and_unicode_under_active_support() {
    both(&[
        ("{% if nbsp == blank %}blank{% else %}not{% endif %}", "not", "blank"),
        ("{% if blank == nbsp %}blank{% else %}not{% endif %}", "not", "blank"),
        ("{% if wide != blank %}not{% else %}blank{% endif %}", "not", "blank"),
        ("{% unless wide == blank %}not{% else %}blank{% endunless %}", "not", "blank"),
        ("{% case wide %}{% when blank %}blank{% else %}not{% endcase %}", "not", "blank"),
        ("{% if '\u{3000}' == blank %}blank{% else %}not{% endif %}", "not", "blank"),
    ]);
    same(&[
        ("{% if spaces == blank %}blank{% else %}not{% endif %}", "blank"),
        ("{% if zero_width == blank %}blank{% else %}not{% endif %}", "not"),
        // The bytes of a no-break space in a string of bytes are no white space.
        ("{% if nbsp_bytes == blank %}blank{% else %}not{% endif %}", "not"),
        // The `default` filter asks whether a string is empty, which neither changes.
        ("{{ nbsp | default: 'x' | size }}", "1"),
    ]);
}

#[test]
fn a_range_contains_a_range_under_active_support_alone() {
    both(&[
        ("{% if (1..5) contains (2..3) %}y{% else %}n{% endif %}", "n", "y"),
        ("{% if (1..5) contains (1..5) %}y{% else %}n{% endif %}", "n", "y"),
        ("{% if open contains (1..4) %}y{% else %}n{% endif %}", "n", "y"),
        ("{% if endless contains (3..9) %}y{% else %}n{% endif %}", "n", "y"),
        ("{% if endless contains endless %}y{% else %}n{% endif %}", "n", "y"),
    ]);
    same(&[
        ("{% if (1..5) contains (2..6) %}y{% else %}n{% endif %}", "n"),
        ("{% if open contains (1..5) %}y{% else %}n{% endif %}", "n"),
        ("{% if (1..5) contains endless %}y{% else %}n{% endif %}", "n"),
        // A number within it, either way.
        ("{% if (1..5) contains 3 %}y{% else %}n{% endif %}", "y"),
        ("{% if (1..5) contains 3.5 %}y{% else %}n{% endif %}", "y"),
        ("{% if open contains 5 %}y{% else %}n{% endif %}", "n"),
    ]);
}

#[test]
fn a_time_has_an_order_with_a_date_and_a_number_under_active_support_alone() {
    let sort = "Liquid error (line 1): cannot sort values of incompatible types";
    both(&[
        ("{% if noon < day %}y{% else %}n{% endif %}", &failed("Time", "Date"), "n"),
        ("{% if day < noon %}y{% else %}n{% endif %}", &failed("Date", "Time"), "y"),
        ("{% if day >= midnight %}y{% else %}n{% endif %}", &failed("Date", "Time"), "y"),
        ("{% if noon < 5 %}y{% else %}n{% endif %}", &failed("Time", "5"), "n"),
        ("{% if noon >= 1.5 %}y{% else %}n{% endif %}", &failed("Time", "1.5"), "y"),
        // Ruby names an integer past a machine word by its class.
        ("{% if noon < big %}y{% else %}n{% endif %}", &failed("Time", "Integer"), "y"),
        ("{{ mixed | sort | join: ',' }}", sort, "2024-02-29,2024-02-29 12:00:00 UTC"),
        ("{{ numbered | sort | join: ',' }}", sort, "5,2024-02-29 12:00:00 UTC"),
    ]);
}

#[test]
fn a_time_equals_the_date_and_the_number_it_is_level_with_under_active_support_alone() {
    both(&[
        ("{% if midnight == day %}y{% else %}n{% endif %}", "n", "y"),
        ("{% if day == midnight %}y{% else %}n{% endif %}", "n", "y"),
        ("{% if midnight != day %}y{% else %}n{% endif %}", "y", "n"),
        ("{% if noon == 2460370 %}y{% else %}n{% endif %}", "n", "y"),
        ("{% if 2460370 == noon %}y{% else %}n{% endif %}", "n", "y"),
        ("{% if midnight == 2460369.5 %}y{% else %}n{% endif %}", "n", "y"),
        ("{% case midnight %}{% when day %}y{% else %}n{% endcase %}", "n", "y"),
        ("{% case day %}{% when midnight %}y{% else %}n{% endcase %}", "n", "y"),
        ("{% if times contains day %}y{% else %}n{% endif %}", "n", "y"),
        ("{% if days contains midnight %}y{% else %}n{% endif %}", "n", "y"),
        ("{{ rows | where: 'on', day | size }}", "1", "2"),
    ]);
    same(&[("{% if noon == day %}y{% else %}n{% endif %}", "n")]);
}

/// Plain Ruby's `Time#<=>` has no answer for a NaN, so `<` names the time and `==` is false.
/// ActiveSupport's compares inside Ruby's `Date`, which raises and names its own number, and
/// only `<` and its relatives make that error Liquid's.
#[test]
fn a_time_against_a_nan_raises_from_its_own_class_or_from_inside_a_date() {
    both(&[
        (
            "{% if noon < nan %}y{% else %}n{% endif %}",
            &failed("Time", "NaN"),
            &failed("Integer", "NaN"),
        ),
        (
            "{% if midnight < nan %}y{% else %}n{% endif %}",
            &failed("Time", "NaN"),
            &failed("Rational", "NaN"),
        ),
        ("{% if noon == nan %}y{% else %}n{% endif %}", "n", "Liquid error (line 1): internal"),
        ("{% if nan == noon %}y{% else %}n{% endif %}", "n", "Liquid error (line 1): internal"),
    ]);
}

/// Ruby's own, either way: a date reads a number as a Julian day, a number has no order with a
/// time or a date, times compare by the instant, and a time against a string raises, where
/// ActiveSupport would read the string as a time.
#[test]
fn what_ruby_itself_answers_does_not_move() {
    same(&[
        ("{% if day == 2460369.5 %}y{% else %}n{% endif %}", "y"),
        ("{% if 2460369.5 == day %}y{% else %}n{% endif %}", "y"),
        ("{% if day > 5 %}y{% else %}n{% endif %}", "y"),
        ("{% if 5 < day %}y{% else %}n{% endif %}", &failed("Integer", "Date")),
        ("{% if 5 < noon %}y{% else %}n{% endif %}", &failed("Integer", "Time")),
        ("{% if nan < noon %}y{% else %}n{% endif %}", &failed("Float", "Time")),
        ("{% if noon > '2024-01-01' %}y{% else %}n{% endif %}", &failed("Time", "String")),
        ("{% if noon == '2024-02-29 12:00:00 UTC' %}y{% else %}n{% endif %}", "n"),
        ("{% if noon == epoch %}y{% else %}n{% endif %}{% if noon > epoch %}y{% endif %}", "ny"),
        ("{% if noon > nope %}y{% else %}n{% endif %}", "n"),
        // `uniq` goes by `eql?`, which ActiveSupport leaves alone: a time is no date.
        ("{{ rows | map: 'on' | uniq | size }}", "2"),
    ]);
}

#[test]
fn a_nested_date_prints_as_rubys_inspect_or_as_active_supports() {
    both(&[
        (
            "{{ dates }}",
            "{\"on\"=>#<Date: 2024-02-29 ((2460370j,0s,0n),+0s,2299161j)>}",
            "{\"on\"=>Thu, 29 Feb 2024}",
        ),
        (
            "{{ far }}",
            "{\"then\"=>[#<Date: 12345-12-31 ((6230343j,0s,0n),+0s,2299161j)>]}",
            "{\"then\"=>[Mon, 31 Dec 12345]}",
        ),
        (
            "{{ days | append: '' }}",
            "[#<Date: 2024-02-29 ((2460370j,0s,0n),+0s,2299161j)>]",
            "[Thu, 29 Feb 2024]",
        ),
    ]);
    // A date that is not nested is its `to_s`, either way, and so is a nested time.
    same(&[
        ("{{ day }}", "2024-02-29"),
        ("{{ days }}", "2024-02-29"),
        ("{{ days | join: ',' }}", "2024-02-29"),
        ("{{ times | append: '' }}", "[2024-02-29 00:00:00 UTC]"),
    ]);
}

/// The mark of an html-safe string is the host's data, so what is joined to one is escaped
/// whatever the option.
#[test]
fn an_html_safe_string_escapes_what_is_joined_to_it_either_way() {
    same(&[("{{ safe | append: '<' }}|{{ '<b>' | append: '<' }}", "<b>&lt;|<b><")]);
}

/// ActiveSupport is loaded for a whole Ruby process, so the option holds in every partial,
/// where `strict_variables` and its kin stop at `render`.
#[test]
fn the_option_holds_in_every_partial() {
    both(&[("{% render 'rule' %}{% include 'rule' %}{% render 'nested' %}", "nnn", "yyy")]);
}
