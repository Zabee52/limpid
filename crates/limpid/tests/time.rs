//! Times as a host uses them, through the public API alone: `Time` and `Date` as values, the
//! clock and the zone of a render, and `to_date` for a host's own filter.

// Tests assert with unwrap.
#![allow(clippy::unwrap_used)]

use limpid::value::{Date, Temporal, Time, to_date};
use limpid::{
    Arity, Environment, ErrorKind, ParseOptions, RenderMode, RenderOptions, Str, Timestamp, Value,
    ZoneOffset,
};
use std::sync::Arc;

/// 2024-01-01 00:01:58 UTC.
const NOW: Timestamp = Timestamp { seconds: 1_704_067_318, nanos: 0 };

fn environment() -> Environment {
    Environment::builder()
        // A host's own filter over anything the `date` filter takes.
        .filter_fn("iso8601", Arity::exactly(0), |input, _args, cx| match to_date(&input, cx)? {
            Some(date) => date.strftime(&Str::new("%Y-%m-%dT%H:%M:%S%:z")).map(Value::Str),
            None => Ok(input),
        })
        // And one that needs the moment, which a date is not.
        .filter_fn("epoch", Arity::exactly(0), |input, _args, cx| {
            Ok(match to_date(&input, cx)? {
                Some(Temporal::Time(time)) => time.unix_seconds().into(),
                Some(Temporal::Date(_)) | None => Value::Nil,
            })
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
    // A date is level with the midnight UTC it starts with, and a time is not its text.
    assert_eq!(show("{% if day == midnight %}same{% else %}other{% endif %}"), "same");
    assert_eq!(show("{% if midnight == day %}same{% else %}other{% endif %}"), "same");
    assert_eq!(show("{% if day == tea %}same{% else %}other{% endif %}"), "other");
    let text = "{% if created_at == '2024-01-01 00:01:58 UTC' %}same{% else %}other{% endif %}";
    assert_eq!(show(text), "other");
}

/// Ruby's Time and Date are `Comparable`: against a value they have no order with they raise,
/// where a drop answers false. Both read a number as an astronomical Julian day, and they
/// have an order with each other, as ActiveSupport has `<=>`. A number has none with them.
#[test]
fn a_time_ordered_against_another_kind_of_value_is_an_error() {
    let show = |source: &str| render(source, times(), RenderOptions::default());
    let failed = |left: &str, right: &str| {
        format!("Liquid error (line 1): comparison of {left} with {right} failed")
    };
    assert_eq!(show("{% if 5 < created_at %}y{% endif %}"), failed("Integer", "Time"));
    assert_eq!(show("{% if created_at > 'a' %}y{% endif %}"), failed("Time", "String"));
    assert_eq!(show("{% if day > 'a' %}y{% endif %}"), failed("Date", "String"));
    assert_eq!(show("{% if 5 < day %}y{% endif %}"), failed("Integer", "Date"));
    // Nil has no `<` at all, so nothing is compared.
    assert_eq!(show("{% if created_at > nope %}y{% else %}n{% endif %}"), "n");

    // 2024-01-01 00:01:58 UTC is a little past the astronomical Julian day 2460310.5.
    assert_eq!(show("{% if created_at < 5 %}y{% else %}n{% endif %}"), "n");
    assert_eq!(show("{% if created_at >= 1.5 %}y{% else %}n{% endif %}"), "y");
    assert_eq!(show("{% if created_at > 2460310.5 %}y{% else %}n{% endif %}"), "y");
    assert_eq!(show("{% if created_at < 2460311 %}y{% else %}n{% endif %}"), "y");
    assert_eq!(show("{% if created_at < day %}y{% else %}n{% endif %}"), "n");
    assert_eq!(show("{% if day < created_at %}y{% else %}n{% endif %}"), "y");
    assert_eq!(show("{% if midnight == 2451943.5 %}y{% else %}n{% endif %}"), "y");
    assert_eq!(show("{% if 2451943.5 == midnight %}y{% else %}n{% endif %}"), "y");

    // 2001-02-03 starts at the astronomical Julian day 2451943.5.
    assert_eq!(show("{% if day > 5 %}later{% endif %}"), "later");
    assert_eq!(show("{% if day < 2451944 %}earlier{% endif %}"), "earlier");
    assert_eq!(show("{% if day == 2451943.5 %}same{% endif %}"), "same");
    assert_eq!(show("{% if 2451943.5 == day %}same{% endif %}"), "same");
    assert_eq!(show("{% if day == 2451943 %}same{% else %}other{% endif %}"), "other");
}

/// Ruby's `Time#eql?` and `Date#eql?` go by the instant and by the day, so two equal times
/// are one hash key, one item to `uniq` and one name to `cycle`.
#[test]
fn equal_times_are_one_key() {
    let noon = || Time::utc(1_704_110_400, 0);
    let in_seoul = Time::at(1_704_110_400, 0, 32_400);
    let day = || Value::from(Date::new(2024, 1, 1).unwrap());
    let by_time: limpid::value::Hash =
        [(Value::from(noon()), Value::str("found")), (day(), Value::str("day"))]
            .into_iter()
            .collect();
    let globals = Value::hash([
        ("times", Value::array([noon().into(), noon().into(), in_seoul.clone().into()])),
        ("days", Value::array([day(), day()])),
        ("by_time", Value::from(by_time)),
        ("noon", noon().into()),
        ("in_seoul", in_seoul.into()),
        ("day", day()),
    ]);
    let show = |source: &str| render(source, globals.clone(), RenderOptions::default());
    assert_eq!(show("{{ times | uniq | size }}|{{ days | uniq | join: ',' }}"), "1|2024-01-01");
    assert_eq!(show("{{ by_time[in_seoul] }}|{{ by_time[day] }}"), "found|day");
    assert_eq!(show("{% if by_time contains in_seoul %}has{% endif %}"), "has");
    assert_eq!(show("{% cycle noon: 1, 2 %}{% cycle in_seoul: 1, 2 %}"), "12");
}

/// An array filter given a time iterates Ruby's `Time#to_a`, and one given a date the date.
#[test]
fn an_array_filter_reads_a_time_as_its_fields() {
    let show = |source: &str| render(source, times(), RenderOptions::default());
    assert_eq!(show("{{ created_at | join: ' ' }}"), "58 1 0 1 1 2024 1 1 false UTC");
    assert_eq!(show("{{ in_new_york | join: ' ' }}"), "58 1 19 31 12 2023 0 365 false ");
    assert_eq!(show("{{ in_seoul | reverse | first }}|{{ created_at | sum }}"), "KST|2087");
    // `first` and `last` ask Ruby's method of that name, which a time does not have.
    assert_eq!(show("[{{ in_seoul | last }}]"), "[]");
    assert_eq!(show("{{ day | join: ' ' }}|{{ day | sum }}"), "2001-02-03|0");
}

/// A time is no drop: under strict variables a property it does not have is an undefined
/// variable, as it is on a number, and not a drop's undefined method.
#[test]
fn a_property_of_a_time_is_an_undefined_variable_when_variables_are_strict() {
    for source in ["{{ created_at.year }}", "{{ day.year }}"] {
        let options =
            RenderOptions { mode: RenderMode::Raise, strict_variables: true, ..at(None, 0) };
        let template = environment().parse(source, &ParseOptions::default()).unwrap();
        let error = template.render(&times(), options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UndefinedVariable, "{source}");
        assert_eq!(error.message(), "undefined variable year");
    }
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

/// America/New_York through 2024, as a host would answer from its zone database: the clocks
/// go forward at 2024-03-10 07:00 UTC and back at 2024-11-03 06:00 UTC.
fn new_york(seconds: i64) -> ZoneOffset {
    if (1_710_054_000..1_730_613_600).contains(&seconds) {
        ZoneOffset { utc_offset: -14_400, name: Some("EDT".to_owned()) }
    } else {
        ZoneOffset { utc_offset: -18_000, name: Some("EST".to_owned()) }
    }
}

/// What Ruby Liquid prints under `TZ=America/New_York` at 2024-01-15 12:00 there.
#[test]
fn a_zone_with_rules_has_the_offset_of_each_date() {
    let now = Timestamp { seconds: 1_705_338_000, nanos: 0 };
    let show = |input: &str| {
        let options =
            RenderOptions { now: Some(now), zone: Some(Arc::new(new_york)), ..Default::default() };
        let source = format!("{{{{ {input} | date: '%Y-%m-%d %H:%M:%S %z %Z %s' }}}}");
        render(&source, Value::Nil, options)
    };
    // The clock and an epoch number are shown as the zone has them on their own date.
    assert_eq!(show("'now'"), "2024-01-15 12:00:00 -0500 EST 1705338000");
    assert_eq!(show("1720000000"), "2024-07-03 05:46:40 -0400 EDT 1720000000");
    assert_eq!(show("'1720000000'"), "2024-07-03 05:46:40 -0400 EDT 1720000000");
    assert_eq!(show("1704067200"), "2023-12-31 19:00:00 -0500 EST 1704067200");
    // A text that names no zone is read as the zone's clocks showed it on that date.
    assert_eq!(show("'2024-07-03 10:00'"), "2024-07-03 10:00:00 -0400 EDT 1720015200");
    assert_eq!(show("'2024-01-03 10:00'"), "2024-01-03 10:00:00 -0500 EST 1704294000");
    assert_eq!(show("'10:00'"), "2024-01-15 10:00:00 -0500 EST 1705330800");
    assert_eq!(show("'jul 3'"), "2024-07-03 00:00:00 -0400 EDT 1719979200");
    assert_eq!(show("'jul 3 10:00'"), "2024-07-03 10:00:00 -0400 EDT 1720015200");
    assert_eq!(show("'jul'"), "2024-07-01 00:00:00 -0400 EDT 1719806400");
    assert_eq!(show("'3rd'"), "2024-01-03 00:00:00 -0500 EST 1704258000");
    assert_eq!(show("'2024-185'"), "2024-07-03 00:00:00 -0400 EDT 1719979200");
    assert_eq!(show("'2024-185 10:00'"), "2024-07-03 10:00:00 -0400 EDT 1720015200");
    // The hour the clocks skip is read with the offset from before it.
    assert_eq!(show("'2024-03-10 01:59:59'"), "2024-03-10 01:59:59 -0500 EST 1710053999");
    assert_eq!(show("'2024-03-10 02:00'"), "2024-03-10 03:00:00 -0400 EDT 1710054000");
    assert_eq!(show("'2024-03-10 02:30'"), "2024-03-10 03:30:00 -0400 EDT 1710055800");
    assert_eq!(show("'2024-03-10 03:00'"), "2024-03-10 03:00:00 -0400 EDT 1710054000");
    // The hour they show twice is the second of the two.
    assert_eq!(show("'2024-11-03 00:59:59'"), "2024-11-03 00:59:59 -0400 EDT 1730609999");
    assert_eq!(show("'2024-11-03 01:00'"), "2024-11-03 01:00:00 -0500 EST 1730613600");
    assert_eq!(show("'2024-11-03 01:30'"), "2024-11-03 01:30:00 -0500 EST 1730615400");
    assert_eq!(show("'2024-11-03 02:00'"), "2024-11-03 02:00:00 -0500 EST 1730617200");
    // A text that names the offset the zone has at that moment is in the zone, and one that
    // names another has that offset and no name.
    assert_eq!(show("'2024-07-03 10:00 -0400'"), "2024-07-03 10:00:00 -0400 EDT 1720015200");
    assert_eq!(show("'2024-01-03 10:00 -0500'"), "2024-01-03 10:00:00 -0500 EST 1704294000");
    assert_eq!(show("'2024-07-03 10:00 EDT'"), "2024-07-03 10:00:00 -0400 EDT 1720015200");
    assert_eq!(show("'2024-07-03 10:00 -0500'"), "2024-07-03 10:00:00 -0500  1720018800");
    assert_eq!(show("'2024-07-03 10:00 EST'"), "2024-07-03 10:00:00 -0500  1720018800");
    assert_eq!(show("'2024-07-03 10:00 UTC'"), "2024-07-03 10:00:00 +0000 UTC 1720000800");
}

/// Europe/Berlin through 2023 and 2024, and in the years before 1980, which had no summer
/// time: the clocks go forward at 01:00 UTC on the last Sunday of March and back at 01:00 UTC
/// on the last Sunday of October.
fn berlin(seconds: i64) -> ZoneOffset {
    let summers = [1_679_792_400..1_698_541_200, 1_711_846_800..1_729_990_800];
    if summers.iter().any(|summer| summer.contains(&seconds)) {
        ZoneOffset { utc_offset: 7200, name: Some("CEST".to_owned()) }
    } else {
        ZoneOffset { utc_offset: 3600, name: Some("CET".to_owned()) }
    }
}

/// Australia/Sydney through 2024, where the summer is at the new year: the clocks go back at
/// 2024-04-06 16:00 UTC and forward at 2024-10-05 16:00 UTC.
fn sydney(seconds: i64) -> ZoneOffset {
    if (1_712_419_200..1_728_144_000).contains(&seconds) {
        ZoneOffset { utc_offset: 36_000, name: Some("AEST".to_owned()) }
    } else {
        ZoneOffset { utc_offset: 39_600, name: Some("AEDT".to_owned()) }
    }
}

/// What Ruby Liquid prints for a text that names its zone by letters, under `TZ` set to the
/// zone and with the clock at the moment given. After the names of its own table, Ruby's
/// `Time.zone_offset` knows the two names the local zone goes by in the year in question.
#[test]
fn a_text_that_names_the_zone_s_own_abbreviation_has_the_offset_it_names() {
    let show = |rules: fn(i64) -> ZoneOffset, now: i64, input: &str| {
        let now = Some(Timestamp { seconds: now, nanos: 0 });
        let options = RenderOptions { now, zone: Some(Arc::new(rules)), ..Default::default() };
        let source = format!("{{{{ '{input}' | date: '%Y-%m-%d %H:%M:%S %z %Z %s' }}}}");
        render(&source, Value::Nil, options)
    };

    // Berlin at 2024-03-31 01:30 CET, half an hour before the clocks go forward.
    let berlin_at = |input: &str| show(berlin, 1_711_845_000, input);
    // The name the zone has on that date is the zone.
    assert_eq!(berlin_at("2024-07-03 10:00 CEST"), "2024-07-03 10:00:00 +0200 CEST 1719993600");
    assert_eq!(berlin_at("2024-01-03 10:00 CET"), "2024-01-03 10:00:00 +0100 CET 1704272400");
    // The name of its other season is that season's offset, which has no name.
    assert_eq!(berlin_at("2024-07-03 10:00 CET"), "2024-07-03 10:00:00 +0100  1719997200");
    assert_eq!(berlin_at("2024-01-03 10:00 CEST"), "2024-01-03 10:00:00 +0200  1704268800");
    // The name says which of the two an hour the clocks show twice is.
    assert_eq!(berlin_at("2024-10-27 02:30 CEST"), "2024-10-27 02:30:00 +0200 CEST 1729989000");
    assert_eq!(berlin_at("2024-10-27 02:30 CET"), "2024-10-27 02:30:00 +0100 CET 1729992600");
    // And an hour they skip is at the offset named, which the zone does not have then.
    assert_eq!(berlin_at("2024-03-31 02:30 CET"), "2024-03-31 02:30:00 +0100  1711848600");
    assert_eq!(berlin_at("2024-03-31 02:30 CEST"), "2024-03-31 02:30:00 +0200  1711845000");
    // In any case of letters, and between brackets.
    assert_eq!(berlin_at("2024-07-03 10:00 cest"), "2024-07-03 10:00:00 +0200 CEST 1719993600");
    assert_eq!(berlin_at("2024-07-03 10:00 Cet"), "2024-07-03 10:00:00 +0100  1719997200");
    assert_eq!(berlin_at("2024-07-03 10:00 [CEST]"), "2024-07-03 10:00:00 +0200 CEST 1719993600");
    // What the text leaves out is now's in the zone it names.
    assert_eq!(berlin_at("10:00 CEST"), "2024-03-31 10:00:00 +0200 CEST 1711872000");
    assert_eq!(berlin_at("10:00 CET"), "2024-03-31 10:00:00 +0100  1711875600");
    assert_eq!(berlin_at("jul 3 10:00 CET"), "2024-07-03 10:00:00 +0100  1719997200");
    assert_eq!(berlin_at("jul 3 CEST"), "2024-07-03 00:00:00 +0200 CEST 1719957600");
    // The day of the year.
    assert_eq!(berlin_at("2024-301 02:30 CEST"), "2024-10-27 02:30:00 +0200 CEST 1729989000");
    assert_eq!(berlin_at("2024-185 10:00 CET"), "2024-07-03 10:00:00 +0100  1719997200");
    // The names are those of the text's year: 1975 had no summer time, so `CEST` is no zone
    // and the text is local.
    assert_eq!(berlin_at("1975-07-03 10:00 CEST"), "1975-07-03 10:00:00 +0100 CET 173610000");
    assert_eq!(berlin_at("1975-01-03 10:00 CEST"), "1975-01-03 10:00:00 +0100 CET 157971600");
    // Ruby's own table comes first, and a name of neither is no zone.
    assert_eq!(berlin_at("2024-07-03 10:00 EST"), "2024-07-03 10:00:00 -0500  1720018800");
    assert_eq!(berlin_at("2024-07-03 10:00 EET"), "2024-07-03 10:00:00 +0200 CEST 1719993600");

    // Berlin at 2024-10-27 02:30 CEST, half an hour before the clocks go back.
    let berlin_at = |input: &str| show(berlin, 1_729_989_000, input);
    assert_eq!(berlin_at("10:00 CEST"), "2024-10-27 10:00:00 +0200  1730016000");
    assert_eq!(berlin_at("10:00 CET"), "2024-10-27 10:00:00 +0100 CET 1730019600");
    assert_eq!(berlin_at("02:45 CEST"), "2024-10-27 02:45:00 +0200 CEST 1729989900");
    assert_eq!(berlin_at("02:45 CET"), "2024-10-27 02:45:00 +0100 CET 1729993500");

    // Berlin at 2023-12-31 23:30 CET, which is 2024 an hour to the east: the names are asked
    // for in now's year here, and again in the year the text turns out to be in.
    let berlin_at = |input: &str| show(berlin, 1_704_061_800, input);
    assert_eq!(berlin_at("10:00 CET"), "2023-12-31 10:00:00 +0100 CET 1704013200");
    assert_eq!(berlin_at("10:00 CEST"), "2024-01-01 10:00:00 +0200  1704096000");
    assert_eq!(berlin_at("00:15 CEST"), "2024-01-01 00:15:00 +0200  1704060900");
    assert_eq!(berlin_at("jul 3 10:00 CEST"), "2024-07-03 10:00:00 +0200 CEST 1719993600");

    // Sydney at 2024-04-07 02:30 AEDT, where January is the summer.
    let sydney_at = |input: &str| show(sydney, 1_712_417_400, input);
    assert_eq!(sydney_at("2024-07-03 10:00 AEST"), "2024-07-03 10:00:00 +1000 AEST 1719964800");
    assert_eq!(sydney_at("2024-01-03 10:00 AEDT"), "2024-01-03 10:00:00 +1100 AEDT 1704236400");
    assert_eq!(sydney_at("2024-07-03 10:00 AEDT"), "2024-07-03 10:00:00 +1100  1719961200");
    assert_eq!(sydney_at("2024-01-03 10:00 AEST"), "2024-01-03 10:00:00 +1000  1704240000");
    assert_eq!(sydney_at("2024-04-07 02:30 AEST"), "2024-04-07 02:30:00 +1000 AEST 1712421000");
    assert_eq!(sydney_at("2024-04-07 02:30 AEDT"), "2024-04-07 02:30:00 +1100 AEDT 1712417400");
    assert_eq!(sydney_at("10:00 AEST"), "2024-04-07 10:00:00 +1000 AEST 1712448000");
    assert_eq!(sydney_at("10:00 aedt"), "2024-04-07 10:00:00 +1100  1712444400");

    // Another zone's name is no zone, and the text is local: New York, and UTC.
    let new_york_at = |input: &str| show(new_york, 1_705_338_000, input);
    assert_eq!(new_york_at("2024-07-03 10:00 CET"), "2024-07-03 10:00:00 -0400 EDT 1720015200");
    assert_eq!(new_york_at("2024-01-03 10:00 EDT"), "2024-01-03 10:00:00 -0400  1704290400");
    assert_eq!(
        plain("{{ '2024-07-03 10:00 CET' | date: '%Y-%m-%d %H:%M:%S %z %Z %s' }}"),
        "2024-07-03 10:00:00 +0000 UTC 1720000800"
    );
}

#[test]
fn a_host_reads_the_zone_of_a_render() {
    let env = Environment::builder()
        .filter_fn("zone", Arity::exactly(0), |input, _args, cx| {
            let seconds = input.as_int().and_then(|int| int.as_i64()).unwrap_or_default();
            let zone = cx.zone_at(seconds);
            let name = zone.name.unwrap_or_else(|| "none".to_owned());
            Ok(format!("{name} {} {}", zone.utc_offset, cx.utc_offset()).into())
        })
        .build();
    let template = env.parse("{{ 1720000000 | zone }}", &ParseOptions::default()).unwrap();
    let show = |options: RenderOptions| {
        String::from_utf8(template.render(&Value::Nil, options).unwrap().output).unwrap()
    };
    let now = Some(Timestamp { seconds: 1_705_338_000, nanos: 0 });
    let rules = RenderOptions { now, zone: Some(Arc::new(new_york)), ..Default::default() };
    // The offset of the render is the one the zone has now.
    assert_eq!(show(rules), "EDT -14400 -18000");
    // The rules replace the fixed offset, which names no zone.
    assert_eq!(show(at(now, 3600)), "none 3600 3600");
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
    // A date is formatted as the `date` filter formats one, with Ruby's `Date#strftime`.
    assert_eq!(
        show("{{ 'never' | iso8601 }}|{{ day | iso8601 }}"),
        "never|2001-02-03T00:00:00+00:00"
    );
    assert_eq!(
        show("{{ created_at | epoch }}|{{ tea | epoch }}|{{ nil | epoch }}|{{ day | epoch }}"),
        "1704067318|981214200||"
    );

    let time = Time::at(1_704_067_318, 5, 32_400);
    assert_eq!((time.unix_seconds(), time.nanos()), (Some(1_704_067_318), 5));
    assert_eq!((time.utc_offset(), time.is_utc()), (32_400, false));
    assert!(Time::utc(0, 0).is_utc());
    assert!(Date::new(2023, 2, 29).is_none());
}
