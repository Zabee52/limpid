//! Times as a host uses them, through the public API alone: `Time` and `Date` as values, the
//! clock and the zone of a render, and `to_time` for a host's own filter.

// Tests assert with unwrap.
#![allow(clippy::unwrap_used)]

use limpid::value::{Date, Time, to_time};
use limpid::{
    Arity, Environment, ErrorKind, ParseOptions, RenderMode, RenderOptions, Str, Timestamp, Value,
};

/// 2024-01-01 00:01:58 UTC.
const NOW: Timestamp = Timestamp { seconds: 1_704_067_318, nanos: 0 };

fn environment() -> Environment {
    Environment::builder()
        // A host's own filter over anything the `date` filter takes.
        .filter_fn("iso8601", Arity::exactly(0), |input, _args, cx| match to_time(&input, cx)? {
            Some(time) => time.strftime(&Str::new("%Y-%m-%dT%H:%M:%S%:z")).map(Value::Str),
            None => Ok(input),
        })
        .filter_fn("epoch", Arity::exactly(0), |input, _args, cx| {
            let seconds = to_time(&input, cx)?.and_then(|time| time.unix_seconds());
            Ok(seconds.map_or(Value::Nil, Value::from))
        })
        .build()
}

fn render(source: &str, globals: Value, options: RenderOptions) -> String {
    let options_for_parse = ParseOptions { line_numbers: true, ..ParseOptions::default() };
    let template = environment().parse(source, &options_for_parse).unwrap();
    String::from_utf8(template.render(&globals, options).unwrap().output).unwrap()
}

fn at(now: Option<Timestamp>, utc_offset: i32) -> RenderOptions {
    RenderOptions { now, utc_offset, ..RenderOptions::default() }
}

fn plain(source: &str) -> String {
    render(source, Value::Nil, at(Some(NOW), 0))
}

fn times() -> Value {
    Value::hash([
        ("created_at", Value::object(Time::utc(1_704_067_318, 0))),
        ("in_seoul", Time::at(1_704_067_318, 500_000_000, 32_400).with_zone("KST").into()),
        ("in_new_york", Time::at(1_704_067_318, 0, -18_000).into()),
        ("day", Date::new(2001, 2, 3).unwrap().into()),
        ("midnight", Date::new(2001, 2, 3).unwrap().at_utc(0, 0, 0, 0).unwrap().into()),
        ("tea", Date::new(2001, 2, 3).unwrap().at(16, 30, 0, 0, 3600).unwrap().into()),
    ])
}

#[test]
fn a_host_hands_a_template_times_and_dates() {
    let show = |source: &str| render(source, times(), RenderOptions::default());
    assert_eq!(show("{{ created_at }}"), "2024-01-01 00:01:58 UTC");
    assert_eq!(show("{{ in_seoul }}"), "2024-01-01 09:01:58 +0900");
    assert_eq!(show("{{ in_new_york }}"), "2023-12-31 19:01:58 -0500");
    assert_eq!(
        show("{{ day }} {{ midnight }} {{ tea }}"),
        "2001-02-03 2001-02-03 00:00:00 UTC 2001-02-03 16:30:00 +0100"
    );
    assert_eq!(
        show("{{ created_at | date: '%b %-d, %Y at %l:%M %p %Z' }}"),
        "Jan 1, 2024 at 12:01 AM UTC"
    );
    assert_eq!(show("{{ in_seoul | date: '%H:%M:%S.%L %z %Z' }}"), "09:01:58.500 +0900 KST");
    assert_eq!(show("{{ in_new_york | date: '%F %T %:z [%Z]' }}"), "2023-12-31 19:01:58 -05:00 []");
    assert_eq!(show("{{ day | date: '%A, %B %-d' }}"), "Saturday, February 3");
    // A time has no properties, and is no collection.
    assert_eq!(
        show("[{{ created_at.year }}][{{ created_at | size }}][{{ day.month }}]"),
        "[][0][]"
    );
}

#[test]
fn times_compare_by_the_instant_and_dates_by_the_day() {
    let show = |source: &str| render(source, times(), RenderOptions::default());
    let same = "{% if created_at == in_new_york %}same{% else %}other{% endif %}";
    assert_eq!(show(same), "same");
    assert_eq!(show("{% if created_at < in_seoul %}earlier{% endif %}"), "earlier");
    assert_eq!(show("{% if in_seoul > in_new_york %}later{% endif %}"), "later");
    assert_eq!(show("{% if created_at != in_seoul %}differs{% endif %}"), "differs");
    assert_eq!(show("{% if day == day %}a day{% endif %}"), "a day");
    // A date is not the midnight it starts with, and a time is not its text.
    assert_eq!(show("{% if day == midnight %}same{% else %}other{% endif %}"), "other");
    let text = "{% if created_at == '2024-01-01 00:01:58 UTC' %}same{% else %}other{% endif %}";
    assert_eq!(show(text), "other");
}

/// Ruby's Time and Date have no `[]`, so a filter that reads a property of each item finds
/// none to read: `has`, `where` and `sort` give nil for the whole list, and `map` a nil for
/// each item.
#[test]
fn a_time_in_a_list_has_no_property_to_filter_by() {
    let list = [Value::object(Time::utc(1_704_067_318, 0)), Date::new(2001, 2, 3).unwrap().into()];
    let globals = Value::hash([("list", Value::array(list))]);
    let show = |source: &str| render(source, globals.clone(), RenderOptions::default());
    assert_eq!(show("[{{ list | has: 'year' }}][{{ list | where: 'year' | size }}]"), "[][0]");
    assert_eq!(
        show("[{{ list | sort: 'year' | size }}][{{ list | map: 'year' | size }}]"),
        "[0][2]"
    );
}

#[test]
fn the_render_s_clock_fills_in_what_a_text_leaves_out() {
    assert_eq!(plain("{{ 'now' | date: '%F %T %z' }}"), "2024-01-01 00:01:58 +0000");
    assert_eq!(plain("{{ 'Today' | date: '%A' }}"), "Monday");
    assert_eq!(plain("{{ '10:30' | date: '%F %T' }}"), "2024-01-01 10:30:00");
    assert_eq!(plain("{{ 'March 5' | date: '%F %T' }}"), "2024-03-05 00:00:00");
    assert_eq!(plain("{{ '2020-06-15 12:00' | date: '%s' }}"), "1592222400");
    assert_eq!(plain("{{ 1592222400 | date: '%F %R' }}"), "2020-06-15 12:00");
    assert_eq!(plain("{{ '1592222400' | date: '%F %R' }}"), "2020-06-15 12:00");

    // The engine never reads a clock: without one, `now` is no time, and a text's missing
    // parts are those of the epoch.
    let without = |source: &str| render(source, Value::Nil, at(None, 0));
    assert_eq!(without("{{ 'now' | date: '%F' }}"), "now");
    assert_eq!(without("{{ 'March 5' | date: '%F %T' }}"), "1970-03-05 00:00:00");
    assert_eq!(without("{{ '2020-06-15 12:00' | date: '%s' }}"), "1592222400");
}

#[test]
fn the_render_s_zone_is_that_of_the_clock_and_of_a_text_without_one() {
    let in_seoul = |source: &str| render(source, Value::Nil, at(Some(NOW), 32_400));
    assert_eq!(in_seoul("{{ 'now' | date: '%F %T %z' }}"), "2024-01-01 09:01:58 +0900");
    assert_eq!(in_seoul("{{ '10:30' | date: '%F %T %z' }}"), "2024-01-01 10:30:00 +0900");
    assert_eq!(in_seoul("{{ 0 | date: '%F %T %z' }}"), "1970-01-01 09:00:00 +0900");
    // A text that names its zone keeps it.
    assert_eq!(
        in_seoul("{{ '10:30 UTC' | date: '%F %T %z %Z' }}"),
        "2024-01-01 10:30:00 +0000 UTC"
    );
    assert_eq!(in_seoul("{{ '10:30 EST' | date: '%F %T %z' }}"), "2023-12-31 10:30:00 -0500");
    assert_eq!(in_seoul("{{ '2020-06-15T12:00:00+02:00' | date: '%s %z' }}"), "1592215200 +0200");
}

#[test]
fn what_is_no_time_comes_back_as_it_was() {
    assert_eq!(plain("[{{ nil | date: '%Y' }}][{{ '' | date: '%Y' }}]"), "[][]");
    assert_eq!(plain("{{ 'the other day' | date: '%Y' }}"), "the other day");
    assert_eq!(plain("{{ 1.5 | date: '%Y' }}|{{ true | date: '%Y' }}"), "1.5|true");
    assert_eq!(plain("{{ '2020-13-45' | date: '%Y' }}"), "2020-13-45");
    // So does anything under an empty format.
    assert_eq!(plain("{{ '2020-06-15' | date: '' }}|{{ 'now' | date: nil }}"), "2020-06-15|now");
}

#[test]
fn a_format_ruby_refuses_is_an_error() {
    assert_eq!(plain("{{ 'now' | date: '%' }}"), "Liquid error (line 1): invalid format: %");
    // A number too large for Ruby to compute with is Ruby's error, not Liquid's.
    assert_eq!(plain("{{ '99999999999pm' | date: '%Y' }}"), "Liquid error (line 1): internal");
    let template =
        environment().parse("{{ 'now' | date: '%1000000000Y' }}", &ParseOptions::default());
    let options = RenderOptions { mode: RenderMode::Raise, ..at(Some(NOW), 0) };
    let error = template.unwrap().render(&Value::Nil, options).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Internal);
    assert_eq!(error.cause_class(), Some("Errno::ERANGE"));
    assert_eq!(error.cause(), Some("Result too large - %1000000000Y"));
}

#[test]
fn a_host_filter_reads_a_time_from_whatever_the_date_filter_takes() {
    let show = |source: &str| render(source, times(), at(Some(NOW), 3600));
    assert_eq!(show("{{ in_seoul | iso8601 }}"), "2024-01-01T09:01:58+09:00");
    assert_eq!(show("{{ 'June 15 2020 10:30' | iso8601 }}"), "2020-06-15T10:30:00+01:00");
    assert_eq!(
        show("{{ 0 | iso8601 }}|{{ 'now' | iso8601 }}"),
        "1970-01-01T01:00:00+01:00|2024-01-01T01:01:58+01:00"
    );
    assert_eq!(show("{{ 'never' | iso8601 }}|{{ day | iso8601 }}"), "never|2001-02-03");
    assert_eq!(
        show("{{ created_at | epoch }}|{{ tea | epoch }}|{{ nil | epoch }}"),
        "1704067318|981214200|"
    );

    let time = Time::at(1_704_067_318, 5, 32_400);
    assert_eq!((time.unix_seconds(), time.nanos()), (Some(1_704_067_318), 5));
    assert_eq!((time.utc_offset(), time.is_utc()), (32_400, false));
    assert!(Time::utc(0, 0).is_utc());
    assert!(Date::new(2023, 2, 29).is_none());
}
