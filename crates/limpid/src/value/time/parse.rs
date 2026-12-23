//! Ruby's `Time.parse`, in its two halves.
//!
//! The first is `Date._parse`, ported from the `date_parse.c` of the date gem 3.5: a chain of
//! patterns, each of which takes what it recognises out of the text and leaves a space behind,
//! so that the next sees what is left. The patterns are Ruby's, character for character, and
//! `regex.rs` matches them as Ruby's engine does. The order of the chain decides what
//! `1/2/3` or `10 jan` means, which is why it is kept as it is and not tidied.
//!
//! The second is `make_time` of Ruby's `time.rb`: the parts the text left out come from the
//! clock, a zone moves the fields to UTC by Ruby's own arithmetic, and `Time.utc` refuses
//! what is no time. Ruby refuses in two ways, and they differ for Liquid: an `ArgumentError`
//! makes the `date` filter give its input back, and a `RangeError` is an error of the render.
//!
//! The work is bounded by the 128 bytes `Date._parse` accepts.

use std::sync::OnceLock;

use super::regex::{Pattern, is_alnum};
use super::{LocalZone, Time, Zone, days_from_civil, is_leap};
use crate::error::Error;
use crate::render::Timestamp;
use crate::value::{Encoding, Int, Str};

/// The longest text `Date._parse` reads, in bytes.
const LIMIT: usize = 128;

/// See [`Time::parse`]. `zone` is the zone of a text that names none.
pub(super) fn parse(
    text: &Str,
    now: Option<Timestamp>,
    zone: &LocalZone,
) -> Result<Option<Time>, Error> {
    if text.byte_len() > LIMIT {
        return Ok(None);
    }
    let (Some(text), Some(patterns)) = (characters(text), patterns()) else {
        return Ok(None);
    };
    let found = find(text, patterns)?;
    make_time(&found, Clock { now, zone })
}

/// The characters Ruby's patterns see. `None` for bytes that are not text in the string's
/// encoding, which Ruby refuses to match against.
fn characters(text: &Str) -> Option<Vec<char>> {
    if text.encoding() == Encoding::Binary {
        // In a binary string a byte past ASCII is a character of no class.
        let other = char::REPLACEMENT_CHARACTER;
        let character = |byte: &u8| if byte.is_ascii() { char::from(*byte) } else { other };
        return Some(text.as_bytes().iter().map(character).collect());
    }
    text.is_valid().then(|| text.as_str().map(|text| text.chars().collect())).flatten()
}

macro_rules! days {
    () => {
        "sun|mon|tue|wed|thu|fri|sat"
    };
}
macro_rules! months {
    () => {
        "jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec"
    };
}
/// A digit that starts a number.
macro_rules! number {
    () => {
        r"(?<!\d)\d"
    };
}
macro_rules! era {
    () => {
        r"(c(?:e|\.e\.)|b(?:ce|\.c\.e\.)|a(?:d|\.d\.)|b(?:c|\.c\.))"
    };
}

const MONTHS: [&str; 12] =
    ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/// The patterns of `date_parse.c`, in the order `date__parse` tries them.
struct Patterns {
    day: Pattern,
    time: Pattern,
    time_parts: Pattern,
    eu: Pattern,
    us: Pattern,
    iso: Pattern,
    jis: Pattern,
    vms11: Pattern,
    vms12: Pattern,
    sla: Pattern,
    dot: Pattern,
    iso21: Pattern,
    iso22: Pattern,
    iso23: Pattern,
    iso24: Pattern,
    iso25_guard: Pattern,
    iso25: Pattern,
    iso26_guard: Pattern,
    iso26: Pattern,
    year: Pattern,
    mon: Pattern,
    mday: Pattern,
    ddd: Pattern,
    bc: Pattern,
    frag: Pattern,
}

impl Patterns {
    fn new() -> Option<Patterns> {
        let fold = |source| Pattern::new(source, true);
        let exact = |source| Pattern::new(source, false);
        Some(Patterns {
            day: fold(concat!(r"\b(", days!(), r")[^-/\d\s]*"))?,
            time: fold(concat!(
                "(",
                number!(),
                r"+\s*",
                "(?:",
                "(?:",
                r":\s*\d+",
                r"(?:\s*:\s*\d+(?:[,.]\d*)?)?",
                "|",
                r"h(?:\s*\d+m?(?:\s*\d+s?)?)?",
                ")",
                r"(?:\s*[ap](?:m\b|\.m\.))?",
                "|",
                r"[ap](?:m\b|\.m\.)",
                ")",
                ")",
                "(?:",
                r"\s*",
                "(",
                r"(?:gmt|utc?)?[-+]\d+(?:[,.:]\d+(?::\d+)?)?",
                "|",
                r"(?-i:[[:alpha:].\s]+)(?:standard|daylight)\stime\b",
                "|",
                r"(?-i:[[:alpha:]]+)(?:\sdst)?\b",
                ")",
                ")?",
            ))?,
            time_parts: fold(concat!(
                r"\A(\d+)h?",
                r"(?:\s*:?\s*(\d+)m?",
                r"(?:\s*:?\s*(\d+)(?:[,.](\d+))?s?)?",
                ")?",
                r"(?:\s*([ap])(?:m\b|\.m\.))?",
            ))?,
            eu: fold(concat!(
                "('?",
                number!(),
                r"+)[^-\d\s]*\s*(",
                months!(),
                r")[^-\d\s']*",
                "(?:",
                r"\s*(?:\b",
                era!(),
                r"(?!(?<!\.)[a-z]))?",
                r"\s*('?-?\d+(?:(?:st|nd|rd|th)\b)?)",
                ")?",
            ))?,
            us: fold(concat!(
                r"\b(",
                months!(),
                r")[^-\d\s']*\s*('?\d+)[^-\d\s']*",
                "(?:",
                r"\s*+,?\s*+",
                era!(),
                r"?\s*('?-?\d+)",
                ")?",
            ))?,
            iso: exact(concat!("('?[-+]?", number!(), r"+)-(\d+)-('?-?\d+)"))?,
            jis: fold(r"\b([mtshr])(\d+)\.(\d+)\.(\d+)")?,
            vms11: fold(concat!("('?-?", number!(), "+)-(", months!(), r")[^-/.]*-('?-?\d+)"))?,
            vms12: fold(concat!(r"\b(", months!(), r")[^-/.]*-('?-?\d+)(?:-('?-?\d+))?"))?,
            sla: fold(concat!("('?-?", number!(), r"+)/\s*('?\d+)(?:\D\s*('?-?\d+))?"))?,
            dot: fold(concat!("('?-?", number!(), r"+)\.\s*('?\d+)\.\s*('?-?\d+)"))?,
            iso21: fold(r"\b(\d{2}|\d{4})?-?w(\d{2})(?:-?(\d))?\b")?,
            iso22: fold(r"-w-(\d)\b")?,
            iso23: exact(r"--(\d{2})?-(\d{2})\b")?,
            iso24: exact(r"--(\d{2})(\d{2})?\b")?,
            iso25_guard: exact(r"[,.](\d{2}|\d{4})-\d{3}\b")?,
            iso25: exact(r"\b(\d{2}|\d{4})-(\d{3})\b")?,
            iso26_guard: exact(r"\d-\d{3}\b")?,
            iso26: exact(r"\b-(\d{3})\b")?,
            year: exact(r"'(\d+)\b")?,
            mon: fold(concat!(r"\b(", months!(), r")\S*"))?,
            mday: fold(concat!("(", number!(), r"+)(st|nd|rd|th)\b"))?,
            ddd: fold(concat!(
                "([-+]?)(",
                number!(),
                "{2,14})",
                r"(?:\s*t?\s*(\d{2,6})?(?:[,.](\d*))?)?",
                r"(?:\s*(z\b|[-+]\d{1,4}\b|\[[-+]?\d[^\]]*\]))?",
            ))?,
            bc: fold(r"\b(bc\b|bce\b|b\.c\.|b\.c\.e\.)")?,
            frag: fold(r"\A\s*(\d{1,2})\s*\z")?,
        })
    }
}

fn patterns() -> Option<&'static Patterns> {
    static PATTERNS: OnceLock<Option<Patterns>> = OnceLock::new();
    PATTERNS.get_or_init(Patterns::new).as_ref()
}

/// What `Date._parse` found, as far as `Time.parse` reads it: the weekday and the ISO week
/// are found too, and ignored.
#[derive(Clone, Default)]
struct Found {
    year: Option<Int>,
    mon: Option<Int>,
    mday: Option<Int>,
    yday: Option<Int>,
    hour: Option<Int>,
    min: Option<Int>,
    sec: Option<Int>,
    /// The digits after the decimal point of the seconds. Ruby keeps the fraction exactly.
    fraction: Option<String>,
    zone: Option<String>,
    /// The year counts back from 1: `44 bc`.
    bc: bool,
    /// A year of two digits is one of 1969 to 2068.
    complete: bool,
}

/// The groups of one match, counted from 1.
struct Groups(Vec<Option<String>>);

impl Groups {
    fn get(&self, index: usize) -> Option<&str> {
        self.0.get(index.checked_sub(1)?)?.as_deref()
    }

    fn number(&self, index: usize) -> Option<Int> {
        self.get(index).map(number)
    }
}

/// Ruby's `subx`: the first match of `pattern` gives way to one space, and its groups are what
/// the caller reads.
fn take(text: &mut Vec<char>, pattern: &Pattern) -> Option<Groups> {
    let found = pattern.search(text)?;
    let groups = Groups(found.groups(text));
    text.splice(found.start..found.end, [' ']);
    Some(groups)
}

/// The digits of a group as a number. Groups hold digits only, and at most 128 of them.
fn number(digits: &str) -> Int {
    Int::parse(digits).unwrap_or(Int::ZERO)
}

/// Which kinds of character the text still holds. C's `isalpha` and `isdigit`, so ASCII.
struct Has {
    alpha: bool,
    digit: bool,
    dash: bool,
    dot: bool,
    slash: bool,
}

impl Has {
    fn of(text: &[char]) -> Has {
        Has {
            alpha: text.iter().any(char::is_ascii_alphabetic),
            digit: text.iter().any(char::is_ascii_digit),
            dash: text.contains(&'-'),
            dot: text.contains(&'.'),
            slash: text.contains(&'/'),
        }
    }
}

/// `date__parse`.
fn find(text: Vec<char>, patterns: &Patterns) -> Result<Found, Error> {
    // Every run of characters that can be no part of a date or a time is one space.
    let kept = |c: &char| {
        matches!(c, '-' | '+' | '\'' | ',' | '.' | '/' | ':' | '@' | '[' | ']') || is_alnum(*c)
    };
    let mut text: Vec<char> = text.iter().map(|c| if kept(c) { *c } else { ' ' }).collect();
    text.dedup_by(|c, before| *c == ' ' && *before == ' ');

    let mut found = Found { complete: true, ..Found::default() };
    if Has::of(&text).alpha {
        // The weekday, which `Time.parse` does not read.
        take(&mut text, &patterns.day);
    }
    if Has::of(&text).digit {
        time_of_day(&mut text, &mut found, patterns)?;
    }
    date(&mut text, &mut found, patterns);
    if Has::of(&text).alpha && take(&mut text, &patterns.bc).is_some() {
        found.bc = true;
    }
    if Has::of(&text).digit
        && let Some(groups) = take(&mut text, &patterns.frag)
    {
        // A number of one or two digits left alone is the day when a time is known, and the
        // hour when a day is.
        let n = groups.number(1).and_then(|n| n.as_i64());
        if found.hour.is_some() && found.mday.is_none() {
            found.mday = n.filter(|n| (1..=31).contains(n)).map(Int::from);
        } else if found.mday.is_some() && found.hour.is_none() {
            found.hour = n.filter(|n| (0..=24).contains(n)).map(Int::from);
        }
    }
    if found.bc {
        found.year = found.year.and_then(|year| Int::ONE.sub(&year).ok());
    }
    if found.complete
        && let Some(year) = found.year.as_ref().and_then(Int::as_i64)
        && (0..=99).contains(&year)
    {
        let century = if year >= 69 { 1900 } else { 2000 };
        found.year = Some(Int::from(year.saturating_add(century)));
    }
    Ok(found)
}

/// `parse_time`: a time of day and the zone after it.
fn time_of_day(text: &mut Vec<char>, found: &mut Found, patterns: &Patterns) -> Result<(), Error> {
    let Some(groups) = take(text, &patterns.time) else {
        return Ok(());
    };
    if let Some(zone) = groups.get(2) {
        found.zone = Some(zone.to_string());
    }
    let time: Vec<char> = groups.get(1).unwrap_or_default().chars().collect();
    let Some(parts) = patterns.time_parts.search(&time) else {
        return Ok(());
    };
    let parts = Groups(parts.groups(&time));
    let mut hour = parts.number(1).unwrap_or(Int::ZERO);
    if let Some(half) = parts.get(5) {
        // 12 am is midnight and 12 pm is noon. Ruby computes this in a C `int`.
        let of_half = c_int(&hour)?.checked_rem(12).unwrap_or(0);
        let afternoon = half.eq_ignore_ascii_case("p");
        hour = Int::from(if afternoon { of_half.saturating_add(12) } else { of_half });
    }
    found.hour = Some(hour);
    if let Some(min) = parts.number(2) {
        found.min = Some(min);
    }
    if let Some(sec) = parts.number(3) {
        found.sec = Some(sec);
    }
    if let Some(fraction) = parts.get(4) {
        found.fraction = Some(fraction.to_string());
    }
    Ok(())
}

/// The date: the first of Ruby's forms that the text holds, in Ruby's order.
fn date(text: &mut Vec<char>, found: &mut Found, patterns: &Patterns) {
    let has = Has::of(text);
    let group = |groups: &Groups, index: usize| groups.get(index).map(str::to_string);
    let month = |groups: &Groups, index: usize| {
        Some(index_of(&MONTHS, groups.get(index).unwrap_or_default()).saturating_add(1).to_string())
    };
    let before_christ = |groups: &Groups, index: usize| {
        groups.get(index).is_some_and(|era| era.starts_with(['b', 'B']))
    };

    if has.alpha && has.digit {
        // 2 jan 2020
        if let Some(groups) = take(text, &patterns.eu) {
            let (y, d) = (group(&groups, 4), group(&groups, 1));
            return year_month_day(found, y, month(&groups, 2), d, before_christ(&groups, 3));
        }
        // jan 2, 2020
        if let Some(groups) = take(text, &patterns.us) {
            let (y, d) = (group(&groups, 4), group(&groups, 2));
            return year_month_day(found, y, month(&groups, 1), d, before_christ(&groups, 3));
        }
    }
    // 2020-01-02
    if has.digit
        && has.dash
        && let Some(groups) = take(text, &patterns.iso)
    {
        let (y, m, d) = (group(&groups, 1), group(&groups, 2), group(&groups, 3));
        return year_month_day(found, y, m, d, false);
    }
    // h31.01.02, a year of a Japanese era
    if has.digit
        && has.dot
        && let Some(groups) = take(text, &patterns.jis)
    {
        let era = match groups.get(1).and_then(|era| era.chars().next()) {
            Some('M' | 'm') => 1867,
            Some('T' | 't') => 1911,
            Some('S' | 's') => 1925,
            Some('H' | 'h') => 1988,
            Some('R' | 'r') => 2018,
            _ => 0,
        };
        found.year = groups.number(2).and_then(|year| year.add(&Int::from(era)).ok());
        found.mon = groups.number(3);
        found.mday = groups.number(4);
        return;
    }
    if has.alpha && has.digit && has.dash {
        // 2-jan-2020
        if let Some(groups) = take(text, &patterns.vms11) {
            let (y, d) = (group(&groups, 3), group(&groups, 1));
            return year_month_day(found, y, month(&groups, 2), d, false);
        }
        // jan-2-2020
        if let Some(groups) = take(text, &patterns.vms12) {
            let (y, d) = (group(&groups, 3), group(&groups, 2));
            return year_month_day(found, y, month(&groups, 1), d, false);
        }
    }
    // 2020/1/2 and 1/2
    if has.digit
        && has.slash
        && let Some(groups) = take(text, &patterns.sla)
    {
        let (y, m, d) = (group(&groups, 1), group(&groups, 2), group(&groups, 3));
        return year_month_day(found, y, m, d, false);
    }
    // 2020.1.2
    if has.digit
        && has.dot
        && let Some(groups) = take(text, &patterns.dot)
    {
        let (y, m, d) = (group(&groups, 1), group(&groups, 2), group(&groups, 3));
        return year_month_day(found, y, m, d, false);
    }
    if has.digit {
        // The ISO week forms, 2020-w01-1 and -w-1, which `Time.parse` does not read.
        if take(text, &patterns.iso21).is_some() || take(text, &patterns.iso22).is_some() {
            return;
        }
        // ---02 and --01-02
        if let Some(groups) = take(text, &patterns.iso23) {
            if let Some(mon) = groups.number(1) {
                found.mon = Some(mon);
            }
            found.mday = groups.number(2);
            return;
        }
        // --01 and --0102
        if let Some(groups) = take(text, &patterns.iso24) {
            found.mon = groups.number(1);
            if let Some(mday) = groups.number(2) {
                found.mday = Some(mday);
            }
            return;
        }
        // 2020-002, the day of the year
        if !patterns.iso25_guard.is_match(text)
            && let Some(groups) = take(text, &patterns.iso25)
        {
            found.year = groups.number(1);
            found.yday = groups.number(2);
            return;
        }
        // -002
        if !patterns.iso26_guard.is_match(text)
            && let Some(groups) = take(text, &patterns.iso26)
        {
            found.yday = groups.number(1);
            return;
        }
        // '99
        if let Some(groups) = take(text, &patterns.year) {
            found.year = groups.number(1);
            return;
        }
    }
    // january
    if has.alpha
        && let Some(groups) = take(text, &patterns.mon)
    {
        let month = index_of(&MONTHS, groups.get(1).unwrap_or_default()).saturating_add(1);
        found.mon = Some(Int::from(month));
        return;
    }
    if has.digit {
        // 2nd
        if let Some(groups) = take(text, &patterns.mday) {
            found.mday = groups.number(1);
            return;
        }
        // 20200102t030405
        if let Some(groups) = take(text, &patterns.ddd) {
            run_of_digits(found, &groups);
        }
    }
}

/// Ruby's `day_num` and `mon_num`: where a name's first three letters are in the list, and
/// the length of the list when they are not there, which a letter that only folds to ASCII
/// brings about.
fn index_of(names: &[&str], name: &str) -> usize {
    let start: String = name.chars().take(3).collect();
    names.iter().position(|known| known.eq_ignore_ascii_case(&start)).unwrap_or(names.len())
}

/// Ruby's `s3e`: which of three numbers is the year, the month and the day. Ruby reads them
/// as year, month, day and then moves them: a number of three digits or more, or one after an
/// apostrophe, is the year, and of two numbers the first is the month.
fn year_month_day(
    found: &mut Found,
    y: Option<String>,
    m: Option<String>,
    d: Option<String>,
    before_christ: bool,
) {
    let (mut y, mut m, mut d) = (y, m, d);
    let is_year = |text: &Option<String>| {
        text.as_ref().is_some_and(|text| text.starts_with('\'') || text.len() > 2)
    };
    let is_sign = |c: char| c == '-' || c == '+';
    // The number in a group: from its first sign or digit to the end of its digits.
    let signed = |text: &str| -> Option<(String, bool)> {
        let from = text.find(|c: char| is_sign(c) || c.is_ascii_digit())?;
        let rest = text.get(from..)?;
        let sign = usize::from(rest.starts_with(is_sign));
        let digits = rest.chars().skip(sign).take_while(char::is_ascii_digit).count();
        let end = sign.saturating_add(digits);
        Some((rest.get(..end)?.to_string(), end < rest.len()))
    };
    let unsigned = |text: &str| -> Option<Int> {
        let from = text.find(|c: char| c.is_ascii_digit())?;
        let digits: String = text.get(from..)?.chars().take_while(char::is_ascii_digit).collect();
        Some(number(&digits))
    };

    if y.is_some() && m.is_some() && d.is_none() {
        (y, m, d) = (None, y, m);
    }
    if y.is_none() && is_year(&d) {
        y = d.take();
    }
    // A year with something after its digits, such as `2nd`, is the day.
    if let Some((number, true)) = y.as_deref().and_then(signed) {
        y = d;
        d = Some(number);
    }
    if is_year(&m) {
        (y, m, d) = (m, d, y);
    }
    if is_year(&d) {
        (y, d) = (d, y);
    }

    if let Some((year, _)) = y.as_deref().and_then(signed) {
        let digits = year.trim_start_matches(is_sign);
        if digits.len() != year.len() || digits.len() > 2 {
            found.complete = false;
        }
        found.year = Some(Int::parse(&year).unwrap_or(Int::ZERO));
    }
    if before_christ {
        found.bc = true;
    }
    if let Some(mon) = m.as_deref().and_then(unsigned) {
        found.mon = Some(mon);
    }
    if let Some(mday) = d.as_deref().and_then(unsigned) {
        found.mday = Some(mday);
    }
}

/// `parse_ddd_cb`: a run of digits, whose length says what it is. `20200102` is a date and
/// `0102` a month and a day, and before a fraction a run is a time, read from its end.
fn run_of_digits(found: &mut Found, groups: &Groups) {
    let negative = groups.get(1).is_some_and(|sign| sign.starts_with('-'));
    let run = groups.get(2).unwrap_or_default();
    let (time, fraction) = (groups.get(3), groups.get(4));
    let from_end = time.is_none() && fraction.is_some();
    let len = run.len();
    let digits = |text: &str, from: usize, width: usize| -> i64 {
        let part = text.get(from..from.saturating_add(width));
        part.and_then(|part| part.parse().ok()).unwrap_or(0)
    };
    let part = |from: usize, width: usize| Some(Int::from(digits(run, from, width)));
    let back = |from_end: usize, width: usize| part(len.saturating_sub(from_end), width);
    let year = |width: usize| {
        let year = digits(run, 0, width);
        Some(Int::from(if negative { year.saturating_neg() } else { year }))
    };
    match len {
        2 if from_end => found.sec = back(2, 2),
        2 => found.mday = part(0, 2),
        4 if from_end => {
            found.sec = back(2, 2);
            found.min = back(4, 2);
        }
        4 => {
            found.mon = part(0, 2);
            found.mday = part(2, 2);
        }
        6 if from_end => {
            found.sec = back(2, 2);
            found.min = back(4, 2);
            found.hour = back(6, 2);
        }
        6 => {
            found.year = year(2);
            found.mon = part(2, 2);
            found.mday = part(4, 2);
        }
        8 | 10 | 12 | 14 if from_end => {
            found.sec = back(2, 2);
            found.min = back(4, 2);
            found.hour = back(6, 2);
            found.mday = back(8, 2);
            if len >= 10 {
                found.mon = back(10, 2);
            }
            if len == 12 {
                found.year = year(2);
            }
            if len == 14 {
                found.year = year(4);
                found.complete = false;
            }
        }
        8 | 10 | 12 | 14 => {
            found.year = year(4);
            found.mon = part(4, 2);
            found.mday = part(6, 2);
            if len >= 10 {
                found.hour = part(8, 2);
            }
            if len >= 12 {
                found.min = part(10, 2);
            }
            if len >= 14 {
                found.sec = part(12, 2);
            }
            found.complete = false;
        }
        3 if from_end => {
            found.sec = back(2, 2);
            found.min = back(3, 1);
        }
        3 => found.yday = part(0, 3),
        5 if from_end => {
            found.sec = back(2, 2);
            found.min = back(4, 2);
            found.hour = back(5, 1);
        }
        5 => {
            found.year = year(2);
            found.yday = part(2, 3);
        }
        7 if from_end => {
            found.sec = back(2, 2);
            found.min = back(4, 2);
            found.hour = back(6, 2);
            found.mday = back(7, 1);
        }
        7 => {
            found.year = year(4);
            found.yday = part(4, 3);
        }
        _ => {}
    }
    // The digits after a `t`: hours first, or seconds last before a fraction.
    if let Some(time) = time
        && matches!(time.len(), 2 | 4 | 6)
    {
        let pair = |pair: usize| Some(Int::from(digits(time, pair.saturating_mul(2), 2)));
        let mut pairs: Vec<Option<Int>> = (0..time.len() / 2).map(pair).collect();
        let fields = if fraction.is_some() {
            pairs.reverse();
            [&mut found.sec, &mut found.min, &mut found.hour]
        } else {
            [&mut found.hour, &mut found.min, &mut found.sec]
        };
        for (field, pair) in fields.into_iter().zip(pairs) {
            *field = pair;
        }
    }
    if let Some(fraction) = fraction {
        found.fraction = Some(fraction.to_string());
    }
    if let Some(zone) = groups.get(5) {
        // `[-5:est]` names the zone after its colon, and `[est]` between its brackets.
        let zone = match zone.strip_prefix('[') {
            Some(inner) => {
                let inner = inner.strip_suffix(']').unwrap_or(inner);
                inner.split_once(':').map_or(inner, |(_, name)| name)
            }
            None => zone,
        };
        found.zone = Some(zone.to_string());
    }
}

/// The render's clock, which gives what the text leaves out, and its zone, which is that of
/// a text that names none.
#[derive(Clone, Copy)]
struct Clock<'a> {
    now: Option<Timestamp>,
    zone: &'a LocalZone,
}

impl Clock<'_> {
    /// Now, as a zone `offset` seconds east of UTC shows it.
    fn at(&self, offset: i32) -> Option<Time> {
        let now = self.now?;
        Time::build(Int::from(now.seconds), now.nanos, "", offset, Zone::Offset)
    }

    /// Now, as the render's own zone shows it.
    fn local(&self) -> Option<Time> {
        let now = self.now?;
        Time::local(Int::from(now.seconds), now.nanos, self.zone)
    }
}

const SECONDS_PER_DAY: i64 = 86_400;

/// `make_time` of Ruby's `time.rb`.
fn make_time(found: &Found, clock: Clock<'_>) -> Result<Option<Time>, Error> {
    let nothing = found.year.is_none()
        && found.yday.is_none()
        && found.mon.is_none()
        && found.mday.is_none()
        && found.hour.is_none()
        && found.min.is_none()
        && found.sec.is_none()
        && found.fraction.is_none();
    if nothing {
        return Ok(None);
    }
    if let Some(yday) = &found.yday {
        return of_year_day(found, yday, clock);
    }
    // Ruby's `off_year`: a zone's offset is the one it has in the text's year, or in now's as
    // the render's own zone shows it.
    let zone_offset_in =
        |year: &Int| found.zone.as_deref().and_then(|zone| zone_offset(zone, year, clock.zone));
    let off_year = found.year.clone().or_else(|| Some(clock.local()?.fields.year));
    let off_year = off_year.unwrap_or(Int::from(1970));
    let offset = zone_offset_in(&off_year);

    // What the text leaves out is now's, as the text's zone shows now, down to the first part
    // the text gives. `10:00` is today at ten, and `jan 5` is midnight.
    let within_a_day =
        |offset: i64| i32::try_from(offset).ok().filter(|offset| offset.unsigned_abs() < 86_400);
    let now = match (clock.now, offset) {
        (None, _) => None,
        (Some(_), None) => clock.local(),
        (Some(_), Some(offset)) => match within_a_day(offset) {
            Some(offset) => clock.at(offset),
            None => return Ok(None),
        },
    };
    let small = |n: u32| Int::from(i64::from(n));
    let mut parts = [
        found.year.clone(),
        found.mon.clone(),
        found.mday.clone(),
        found.hour.clone(),
        found.min.clone(),
        found.sec.clone(),
    ];
    if let Some(now) = &now {
        let now = &now.fields;
        let defaults = [
            now.year.clone(),
            small(now.mon),
            small(now.mday),
            small(now.hour),
            small(now.min),
            small(now.sec),
        ];
        for (part, default) in parts.iter_mut().zip(defaults) {
            if part.is_some() {
                break;
            }
            *part = Some(default);
        }
    }
    let [year, mon, day, hour, min, sec] = parts;
    let civil = Civil {
        year: year.unwrap_or(Int::from(1970)),
        mon: mon.unwrap_or(Int::ONE),
        day: day.unwrap_or(Int::ONE),
        hour: hour.unwrap_or(Int::ZERO),
        min: min.unwrap_or(Int::ZERO),
        sec: sec.unwrap_or(Int::ZERO),
    };
    // Around the new year now's year in the text's zone is another than in the render's own,
    // and Ruby asks for the offset again.
    let offset = if civil.year == off_year { offset } else { zone_offset_in(&civil.year) };

    // The fraction is exact: nine digits are nanoseconds, and the rest is kept beside them.
    let fraction = found.fraction.as_deref().unwrap_or_default();
    let padded = format!("{fraction:0<9}");
    let nanos = padded.get(..9).and_then(|digits| digits.parse().ok()).unwrap_or(0);
    let finer = padded.get(9..).unwrap_or_default();

    let Some(offset) = offset else {
        let Some(seconds) = civil.seconds()? else {
            return Ok(None);
        };
        // `Time.local`: the fields are what the zone's own clocks show.
        let instant = clock.zone.instant_of(&seconds);
        return Ok(instant.and_then(|at| Time::local_with(at, nanos, finer, clock.zone)));
    };
    let Some(seconds) = civil.shifted(offset).seconds()? else {
        return Ok(None);
    };
    // `force_zone!`: UTC by name is UTC, the offset the render's own zone has at that moment
    // is that zone, and any other offset is the offset alone.
    if found.zone.as_deref().is_some_and(is_utc) {
        return Ok(Time::build(seconds, nanos, finer, 0, Zone::Utc));
    }
    let (local, zone) = clock.zone.at(&seconds);
    let (offset, zone) = if offset == i64::from(local) {
        (local, zone)
    } else {
        match within_a_day(offset) {
            Some(offset) => (offset, Zone::Offset),
            None => return Ok(None),
        }
    };
    Ok(Time::build(seconds, nanos, finer, offset, zone))
}

/// The day of the year, `2020-060`. Ruby guesses a month and a day as if every month had 31
/// days, sees how far the guess is from the day wanted, and moves it there.
fn of_year_day(found: &Found, yday: &Int, clock: Clock<'_>) -> Result<Option<Time>, Error> {
    let Some(yday) = yday.as_i64().filter(|yday| (1..=366).contains(yday)) else {
        return Ok(None);
    };
    let from_zero = yday.saturating_sub(1);
    let (mon, day) = ((from_zero / 31).saturating_add(1), (from_zero % 31).saturating_add(1));
    let on = |mon: i64, day: i64| {
        let (mon, mday) = (Some(Int::from(mon)), Some(Int::from(day)));
        make_time(&Found { yday: None, mon, mday, ..found.clone() }, clock)
    };
    let Some(guess) = on(mon, day)? else {
        return Ok(None);
    };
    let diff = yday.saturating_sub(i64::from(guess.yday()));
    if diff == 0 {
        return Ok(Some(guess));
    }
    let (mut mon, mut day) = (mon, day.saturating_add(diff));
    if day > 28 {
        // The year is the text's, or now's. Without either Ruby has nothing to compute with.
        let year = found.year.clone().or_else(|| Some(clock.local()?.fields.year));
        let Some(year) = year else {
            return Err(Error::internal_with_class(
                "NoMethodError",
                "undefined method '%' for nil",
            ));
        };
        let days = month_days(&year, &Int::from(mon)).unwrap_or(31);
        if day > days {
            mon = mon.saturating_add(1);
            if mon > 12 {
                return Ok(None);
            }
            day = day.saturating_sub(days);
        }
    }
    on(mon, day)
}

/// The zones `Time.parse` knows by name, and their hours east of UTC: those of RFC 822 and
/// the military letters.
const ZONES: [(&str, i64); 36] = [
    ("UTC", 0),
    ("Z", 0),
    ("UT", 0),
    ("GMT", 0),
    ("EST", -5),
    ("EDT", -4),
    ("CST", -6),
    ("CDT", -5),
    ("MST", -7),
    ("MDT", -6),
    ("PST", -8),
    ("PDT", -7),
    ("A", 1),
    ("B", 2),
    ("C", 3),
    ("D", 4),
    ("E", 5),
    ("F", 6),
    ("G", 7),
    ("H", 8),
    ("I", 9),
    ("K", 10),
    ("L", 11),
    ("M", 12),
    ("N", -1),
    ("O", -2),
    ("P", -3),
    ("Q", -4),
    ("R", -5),
    ("S", -6),
    ("T", -7),
    ("U", -8),
    ("V", -9),
    ("W", -10),
    ("X", -11),
    ("Y", -12),
];

/// Ruby's `Time.zone_offset`: the seconds east of UTC a zone is in `year`, when Ruby knows the
/// zone. A zone it does not know is no zone, and the time is local.
///
/// Ruby knows an offset in digits, the names of its own table, and after those the names the
/// local zone goes by in that year: the one it has on the first of January, and then the one
/// it has on the first of July, which is the other of the two where the clocks change. So
/// `CEST` is two hours east under Berlin's rules in a year with a summer time, and no zone in
/// a year without one or under another zone's rules.
fn zone_offset(zone: &str, year: &Int, local: &LocalZone) -> Option<i64> {
    let zone = zone.to_uppercase();
    if let Some(offset) = numeric_offset(zone.as_bytes()) {
        return Some(offset);
    }
    if let Some((_, hours)) = ZONES.iter().find(|(name, _)| *name == zone) {
        return Some(hours.saturating_mul(3600));
    }
    [1, 7].into_iter().find_map(|mon| {
        let first = Civil {
            year: year.clone(),
            mon: Int::from(mon),
            day: Int::ONE,
            hour: Int::ZERO,
            min: Int::ZERO,
            sec: Int::ZERO,
        };
        // `Time.local(year, mon, 1)`. Ruby rescues what that raises, and the zone is unknown.
        let midnight = local.instant_of(&first.seconds().ok()??)?;
        match local.at(&midnight) {
            (offset, Zone::Named(name)) if name.to_uppercase() == zone => Some(i64::from(offset)),
            _ => None,
        }
    })
}

/// `+09`, `+0930`, `+09:30`, `+093015` and `+09:30:15`. The seconds take a colon exactly when
/// the minutes took one.
fn numeric_offset(zone: &[u8]) -> Option<i64> {
    let two_digits = |digits: &[u8]| match digits {
        [tens @ b'0'..=b'9', ones @ b'0'..=b'9'] => {
            let digit = |byte: &u8| i64::from(byte.saturating_sub(b'0'));
            Some(digit(tens).saturating_mul(10).saturating_add(digit(ones)))
        }
        _ => None,
    };
    let (sign, rest) = match zone.split_first()? {
        (b'+', rest) => (1i64, rest),
        (b'-', rest) => (-1i64, rest),
        _ => return None,
    };
    let (hours, rest) = rest.split_at_checked(2)?;
    let hours = two_digits(hours)?;
    if rest.is_empty() {
        return Some(sign.saturating_mul(hours).saturating_mul(3600));
    }
    let (colon, rest) = match rest.split_first() {
        Some((b':', rest)) => (true, rest),
        _ => (false, rest),
    };
    let (minutes, rest) = rest.split_at_checked(2)?;
    let minutes = two_digits(minutes)?;
    let seconds = match rest {
        [] => 0,
        rest if colon => two_digits(rest.strip_prefix(b":")?)?,
        rest => two_digits(rest)?,
    };
    let total = hours.saturating_mul(60).saturating_add(minutes).saturating_mul(60);
    Some(sign.saturating_mul(total.saturating_add(seconds)))
}

/// Ruby's `zone_utc?`: the names that make a time UTC itself, and not a zone at offset zero.
fn is_utc(zone: &str) -> bool {
    ["-00:00", "-0000", "-00", "UTC", "Z", "UT"].iter().any(|utc| zone.eq_ignore_ascii_case(utc))
}

/// Ruby's `month_days`. Ruby indexes a list of twelve with the month, so a month of zero or
/// less counts from December backwards, and one past twelve has no days.
fn month_days(year: &Int, mon: &Int) -> Option<i64> {
    let index = mon.as_i64()?.checked_sub(1)?;
    let index = if index < 0 { index.checked_add(12)? } else { index };
    let leap = is_leap(year.div_mod_floor(&Int::from(400)).ok()?.1.as_i64()?);
    let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    days.get(usize::try_from(index).ok()?).copied()
}

/// A date and a time of day as the text gave them, before Ruby has checked any of it: the
/// arguments of `Time.utc`. Each is an integer of any size.
struct Civil {
    year: Int,
    mon: Int,
    day: Int,
    hour: Int,
    min: Int,
    sec: Int,
}

// Sums and differences of numbers of at most 128 digits, which are far inside what `Int`
// holds, so the fallbacks below are never taken.
fn plus(a: &Int, b: &Int) -> Int {
    a.add(b).unwrap_or_else(|_| a.clone())
}

fn minus(a: &Int, b: &Int) -> Int {
    a.sub(b).unwrap_or_else(|_| a.clone())
}

fn div_mod(a: &Int, by: i64) -> (Int, Int) {
    a.div_mod_floor(&Int::from(by)).unwrap_or_else(|_| (Int::ZERO, a.clone()))
}

impl Civil {
    /// Ruby's `apply_offset`: the same moment in UTC, for fields read in a zone `offset`
    /// seconds east of it.
    ///
    /// This is Ruby's arithmetic and not a calendar's. It carries seconds into minutes,
    /// minutes into hours and hours into days, and a day past the end of its month becomes
    /// the first of the next, however far past it was. `Time.utc` then judges the result.
    fn shifted(mut self, offset: i64) -> Civil {
        let west = offset < 0;
        let toward_utc =
            |field: &Int, by: &Int| if west { plus(field, by) } else { minus(field, by) };
        let mut off = Int::from(offset.saturating_abs());
        for (field, unit) in [(&mut self.sec, 60), (&mut self.min, 60), (&mut self.hour, 24)] {
            let (rest, part) = div_mod(&off, unit);
            off = rest;
            if !part.is_zero() {
                let (carry, within) = div_mod(&toward_utc(field, &part), unit);
                *field = within;
                off = if west { plus(&off, &carry) } else { minus(&off, &carry) };
            }
        }
        if off.is_zero() {
            return self;
        }
        self.day = toward_utc(&self.day, &off);
        if west {
            let days = month_days(&self.year, &self.mon);
            if days.is_some_and(|days| Int::from(days) < self.day) {
                self.mon = plus(&self.mon, &Int::ONE);
                if self.mon > Int::from(12) {
                    self.mon = Int::ONE;
                    self.year = plus(&self.year, &Int::ONE);
                }
                self.day = Int::ONE;
            }
        } else if self.day < Int::ONE {
            self.mon = minus(&self.mon, &Int::ONE);
            if self.mon < Int::ONE {
                self.year = minus(&self.year, &Int::ONE);
                self.mon = Int::from(12);
            }
            // A month Ruby has no days for leaves no day, which `Time.utc` reads as the 1st.
            self.day = month_days(&self.year, &self.mon).map_or(Int::ONE, Int::from);
        }
        self
    }

    /// Ruby's `Time.utc(year, mon, day, hour, min, sec)`, as seconds since the epoch.
    ///
    /// Ruby reads each argument into a C `int` of a few bits, in this order, and a number too
    /// large for an `int` is a `RangeError` there and then. Only afterwards does it check the
    /// ranges, and what is out of range is an `ArgumentError`: `Ok(None)`.
    fn seconds(&self) -> Result<Option<Int>, Error> {
        let Some(mut mon) = argument(&self.mon, 15)? else {
            return Ok(None);
        };
        let Some(mut day) = argument(&self.day, 31)? else {
            return Ok(None);
        };
        // A day past the end of February is a day of March, and the 31st of a month of 30
        // days is the 1st of the next.
        let leap = self
            .year
            .div_mod_floor(&Int::from(400))
            .ok()
            .and_then(|(_, year)| year.as_i64())
            .is_some_and(is_leap);
        let february = if leap { 29 } else { 28 };
        match mon {
            2 if day > february => {
                day = day.saturating_sub(february);
                mon = 3;
            }
            4 | 6 | 9 | 11 if day == 31 => {
                day = 1;
                mon = mon.saturating_add(1);
            }
            _ => {}
        }
        let Some(hour) = argument(&self.hour, 31)? else {
            return Ok(None);
        };
        let Some(min) = argument(&self.min, 63)? else {
            return Ok(None);
        };
        let Some(sec) = argument(&self.sec, 63)? else {
            return Ok(None);
        };
        // 24:00:00 is midnight of the next day, and a 60th second is the next minute's first.
        let (last_min, last_sec) = if hour == 24 { (0, 0) } else { (59, 60) };
        let valid = (1..=12).contains(&mon)
            && (1..=31).contains(&day)
            && hour <= 24
            && min <= last_min
            && sec <= last_sec;
        if !valid {
            return Ok(None);
        }
        let of_day = hour.saturating_mul(3600).saturating_add(min.saturating_mul(60));
        let of_day = Int::from(i64::from(of_day.saturating_add(sec)));
        let seconds = days_from_civil(&self.year, mon, day)
            .and_then(|days| days.mul(&Int::from(SECONDS_PER_DAY)).ok())
            .and_then(|seconds| seconds.add(&of_day).ok());
        Ok(seconds)
    }
}

/// Ruby's `obj2ubits`: an argument of `Time.utc`, which must fit a C `int` and then be no
/// more than `max`. `Ok(None)` is Ruby's `ArgumentError`.
fn argument(value: &Int, max: u32) -> Result<Option<u32>, Error> {
    Ok(u32::try_from(c_int(value)?).ok().filter(|n| *n <= max))
}

/// Ruby's `NUM2INT`, with the `RangeError` it raises for a number that is no C `int`.
fn c_int(value: &Int) -> Result<i32, Error> {
    crate::value::c_int(crate::value::c_long(value)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: Timestamp = Timestamp { seconds: 1_704_067_318, nanos: 0 };

    /// `Time.parse(text)` at 2024-01-01 00:01:58 UTC, as Ruby's `inspect` shows it.
    fn at(text: &str, offset: i32) -> String {
        match parse(&Str::new(text), Some(NOW), &LocalZone::Fixed(offset)) {
            Ok(Some(time)) => String::from_utf8(time.print(true).as_bytes().to_vec()).unwrap(),
            Ok(None) => "ArgumentError".to_string(),
            Err(error) => format!("{error:?}"),
        }
    }

    fn inspect(text: &str) -> String {
        at(text, 0)
    }

    #[test]
    fn every_pattern_is_one_the_matcher_reads() {
        assert!(Patterns::new().is_some());
    }

    #[test]
    fn dates_in_ruby_s_forms() {
        for (text, time) in [
            ("2020-06-15", "2020-06-15 00:00:00 +0000"),
            ("2020-06-15 12:34:56", "2020-06-15 12:34:56 +0000"),
            ("2020-06-15T12:34:56Z", "2020-06-15 12:34:56 UTC"),
            ("15 jun 2020", "2020-06-15 00:00:00 +0000"),
            ("June 15, 2020", "2020-06-15 00:00:00 +0000"),
            ("jun 15", "2024-06-15 00:00:00 +0000"),
            ("15-jun-2020", "2020-06-15 00:00:00 +0000"),
            ("jun-15-2020", "2020-06-15 00:00:00 +0000"),
            ("2020/6/15", "2020-06-15 00:00:00 +0000"),
            ("6/15", "2024-06-15 00:00:00 +0000"),
            // The first of three numbers is never the month.
            ("6/15/2020", "ArgumentError"),
            ("15.6.2020", "2020-06-15 00:00:00 +0000"),
            ("2020.6.15", "2020-06-15 00:00:00 +0000"),
            ("h31.04.30", "2019-04-30 00:00:00 +0000"),
            ("20200615", "2020-06-15 00:00:00 +0000"),
            ("20200615T1234", "2020-06-15 12:34:00 +0000"),
            ("200615", "2020-06-15 00:00:00 +0000"),
            ("0615", "2024-06-15 00:00:00 +0000"),
            ("15", "2024-01-15 00:00:00 +0000"),
            ("5th", "2024-01-05 00:00:00 +0000"),
            ("march 5", "2024-03-05 00:00:00 +0000"),
            ("jan", "2024-01-01 00:00:00 +0000"),
            ("'99", "1999-01-01 00:00:00 +0000"),
            ("--06-15", "2024-06-15 00:00:00 +0000"),
            ("2020-060", "2020-02-29 00:00:00 +0000"),
            ("2020-366", "2020-12-31 00:00:00 +0000"),
            ("99-01-02", "1999-01-02 00:00:00 +0000"),
            ("68-01-02", "2068-01-02 00:00:00 +0000"),
            ("69-01-02", "1969-01-02 00:00:00 +0000"),
            ("100-01-02", "0100-01-02 00:00:00 +0000"),
            ("-1-01-02", "-0001-01-02 00:00:00 +0000"),
            ("44 bc mar 15", "2024-03-15 00:00:00 +0000"),
            ("15 mar 44 bc", "-0043-03-15 00:00:00 +0000"),
            ("mar 15, bc 44", "-0043-03-15 00:00:00 +0000"),
            ("2020-02-30", "2020-03-01 00:00:00 +0000"),
            ("2021-02-30", "2021-03-02 00:00:00 +0000"),
            ("2020-04-31", "2020-05-01 00:00:00 +0000"),
        ] {
            assert_eq!(inspect(text), time, "{text}");
        }
    }

    #[test]
    fn times_of_day_and_what_now_fills_in() {
        for (text, time) in [
            ("10:00", "2024-01-01 10:00:00 +0000"),
            ("10:20:30", "2024-01-01 10:20:30 +0000"),
            ("10:20:30.5", "2024-01-01 10:20:30.5 +0000"),
            ("10pm", "2024-01-01 22:00:00 +0000"),
            ("12am", "2024-01-01 00:00:00 +0000"),
            ("12pm", "2024-01-01 12:00:00 +0000"),
            ("13pm", "2024-01-01 13:00:00 +0000"),
            ("10 p.m.", "2024-01-01 22:00:00 +0000"),
            ("10h 20m 30s", "2024-01-01 10:20:30 +0000"),
            ("24:00:00", "2024-01-02 00:00:00 +0000"),
            ("12:30:60", "2024-01-01 12:31:00 +0000"),
            ("mon 10:00", "2024-01-01 10:00:00 +0000"),
            ("5 10:00", "2024-01-05 10:00:00 +0000"),
            ("jan 5 10", "2010-01-05 00:00:00 +0000"),
            ("10:00:00.123456789123", "2024-01-01 10:00:00 123456789123/1000000000000 +0000"),
            ("20200615 123.5", "2020-06-15 00:00:00.5 +0000"),
        ] {
            assert_eq!(inspect(text), time, "{text}");
        }
    }

    #[test]
    fn zones() {
        for (text, time) in [
            ("10:00 utc", "2024-01-01 10:00:00 UTC"),
            ("10:00 z", "2024-01-01 10:00:00 UTC"),
            ("10:00 -00:00", "2024-01-01 10:00:00 UTC"),
            ("10:00 gmt", "2024-01-01 10:00:00 +0000"),
            ("10:00 +00:00", "2024-01-01 10:00:00 +0000"),
            ("10:00 +09:00", "2024-01-01 10:00:00 +0900"),
            ("10:00 +0900", "2024-01-01 10:00:00 +0900"),
            ("10:00 +09", "2024-01-01 10:00:00 +0900"),
            ("10:00 +09:30:15", "2024-01-01 10:00:00 +093015"),
            // Now is still the last day of 2023 in New York.
            ("10:00 est", "2023-12-31 10:00:00 -0500"),
            ("10:00 edt", "2023-12-31 10:00:00 -0400"),
            ("10:00 a", "2024-01-01 10:00:00 +0100"),
            ("10:00 n", "2023-12-31 10:00:00 -0100"),
            // Zones Ruby does not know are no zone at all.
            ("10:00 kst", "2024-01-01 10:00:00 +0000"),
            ("10:00 gmt+9", "2024-01-01 10:00:00 +0000"),
            ("10:00 +9", "2024-01-01 10:00:00 +0000"),
            ("10:00 eastern standard time", "2024-01-01 10:00:00 +0000"),
            ("2020-06-15 01:00 +09:00", "2020-06-15 01:00:00 +0900"),
            ("2020-01-01 00:00 +09:00", "2020-01-01 00:00:00 +0900"),
            ("2020-12-31 23:00 -05:00", "2020-12-31 23:00:00 -0500"),
            ("20200615T1234[-5:est]", "2020-06-15 12:34:00 -0500"),
            ("10:00 +23:59:59", "2024-01-02 10:00:00 +235959"),
            ("10:00 +24:00", "ArgumentError"),
        ] {
            assert_eq!(inspect(text), time, "{text}");
        }
    }

    #[test]
    fn the_render_s_zone_is_the_zone_of_a_text_without_one() {
        // 2024-01-01 00:01:58 UTC is 09:01:58 in Seoul.
        assert_eq!(at("10:00", 32_400), "2024-01-01 10:00:00 +0900");
        assert_eq!(at("2020-06-15", 32_400), "2020-06-15 00:00:00 +0900");
        assert_eq!(at("10:00 +09:00", 32_400), "2024-01-01 10:00:00 +0900");
        assert_eq!(at("10:00 utc", 32_400), "2024-01-01 10:00:00 UTC");
        assert_eq!(at("10:00", -18_000), "2023-12-31 10:00:00 -0500");
    }

    #[test]
    fn what_ruby_refuses_with_an_argument_error() {
        for text in [
            "",
            " ",
            "tuesday",
            "hello",
            "5",
            "-5",
            "1.5",
            "2020-13-01",
            "2020-06-32",
            "2020-00-10",
            "2020-06-00",
            "24:00:01",
            "25:00",
            "12:60",
            "12:30:61",
            "2020-367",
            "2021-366",
            "2020-999",
            "2020-000",
            "10:00 +99:99",
        ] {
            assert_eq!(inspect(text), "ArgumentError", "{text}");
        }
        assert_eq!(inspect(&format!("2020-01-02{}", " ".repeat(118))), "2020-01-02 00:00:00 +0000");
        assert_eq!(inspect(&format!("2020-01-02{}", " ".repeat(119))), "ArgumentError");
        let broken = Str::from_bytes(b"2020-01-02 \xff".to_vec(), Encoding::Utf8);
        assert!(matches!(parse(&broken, Some(NOW), &LocalZone::Fixed(0)), Ok(None)));
        let binary = Str::from_bytes(b"2020-01-02 \xff".to_vec(), Encoding::Binary);
        assert!(matches!(parse(&binary, Some(NOW), &LocalZone::Fixed(0)), Ok(Some(_))));
    }

    #[test]
    fn what_ruby_refuses_with_a_range_error() {
        for (text, message) in [
            ("2020-99999999999-01", "integer 99999999999 too big to convert to 'int'"),
            ("99999999999pm", "integer 99999999999 too big to convert to 'int'"),
            ("2020-06-15 99999999999:00", "integer 99999999999 too big to convert to 'int'"),
            ("2020-06-15 10:00:99999999999", "integer 99999999999 too big to convert to 'int'"),
            ("4611686018427387904pm", "integer 4611686018427387904 too big to convert to 'int'"),
            ("99999999999999999999pm", "bignum too big to convert into 'long'"),
            ("2020-99999999999999999999-01", "bignum too big to convert into 'long'"),
        ] {
            let error = inspect(text);
            assert!(error.contains("RangeError") && error.contains(message), "{text}: {error}");
        }
    }

    #[test]
    fn without_a_clock_the_parts_left_out_are_those_of_the_epoch() {
        let parse = |text: &str| match parse(&Str::new(text), None, &LocalZone::Fixed(0)) {
            Ok(Some(time)) => String::from_utf8(time.print(true).as_bytes().to_vec()).unwrap(),
            Ok(None) => "ArgumentError".to_string(),
            Err(error) => format!("{error:?}"),
        };
        assert_eq!(parse("10:00"), "1970-01-01 10:00:00 +0000");
        assert_eq!(parse("jun 15"), "1970-06-15 00:00:00 +0000");
        assert_eq!(parse("2020-060"), "2020-02-29 00:00:00 +0000");
        assert_eq!(parse("-060"), "1970-03-01 00:00:00 +0000");
        assert!(parse("-366").contains("NoMethodError"));
        assert_eq!(parse("10:00 +99:99"), "ArgumentError");
        let error = parse("99999999999:00 +99:99");
        assert!(error.contains("integer 4166666663 too big to convert to 'int'"), "{error}");
    }

    #[test]
    fn letters_that_fold_to_ascii_match_and_name_nothing() {
        // Ruby's patterns ignore case by Unicode's rules, so a long s is an s to them, and
        // the month it spells is then one Ruby does not know.
        assert_eq!(inspect("5 \u{17f}ep"), "ArgumentError");
        // A zone is compared in upper case, where the long s is an S.
        assert_eq!(inspect("10:00 \u{17f}"), "2023-12-31 10:00:00 -0600");
    }
}
