//! Ruby's `Time` and `Date` as Liquid shows them: what a host hands a template for a moment
//! such as a product's `created_at`, and what the `date` filter computes with.
//!
//! Both are built-in implementations of [`Object`], so [`Value`] has no variant for them and
//! a filter finds one with `value.downcast::<Time>()`. They print, compare and format as
//! Ruby's do, and have no properties: `{{ time.year }}` is nil in Ruby Liquid too.
//!
//! The calendar is the proleptic Gregorian one with a year 0, as Ruby's `Time` has it, and
//! the arithmetic is on integers of any size, because Ruby's is: `Time.at(10**20)` is a
//! moment in the year 3168873852651.
//!
//! | File | Holds |
//! |---|---|
//! | `time.rs` | The two types, their constructors, the calendar, how they print and compare |
//! | `time/strftime.rs` | Ruby's `Time#strftime` |
//! | `time/parse.rs` | Ruby's `Time.parse`: `Date._parse` and the rules that make a time of its findings |
//! | `time/regex.rs` | The pattern matcher `Date._parse` is written on |

mod parse;
mod regex;
mod strftime;

use std::cmp::Ordering;
use std::hash::{Hash as _, Hasher};
use std::sync::Arc;

use self::strftime::Moment;
use super::{Encoding, Int, MathError, Object, Str, Value};
use crate::error::Error;
use crate::render::{Context, Timestamp};

const NANOS_PER_SECOND: u32 = 1_000_000_000;
const SECONDS_PER_DAY: i64 = 86_400;
/// Ruby refuses a zone a whole day or more from UTC.
const MAX_OFFSET: i32 = 86_399;
/// Days from 0000-03-01 to 1970-01-01.
const EPOCH_FROM_MARCH_OF_YEAR_0: i64 = 719_468;
const DAYS_PER_400_YEARS: i64 = 146_097;
/// The Julian day number of 1970-01-01, which `Date#inspect` counts from.
const JULIAN_DAY_OF_EPOCH: i64 = 2_440_588;
/// The day of calendar reform a Ruby `Date` carries and `Date#inspect` prints last:
/// `Date::ITALY`, which `Date.new`, `Date.parse` and `Time#to_date` give a date.
const REFORM_JULIAN_DAY: i64 = 2_299_161;

/// A moment and the zone it is shown in: Ruby's `Time`.
///
/// ```
/// use limpid::value::{Time, Value};
/// let created_at = Value::object(Time::utc(1_704_067_318, 0));
/// let in_seoul = Value::object(Time::at(1_704_067_318, 0, 9 * 3600).with_zone("KST"));
/// ```
#[derive(Clone, Debug)]
pub struct Time {
    /// Whole seconds since the Unix epoch, rounded down.
    seconds: Int,
    nanos: u32,
    /// The digits of the fraction after the ninth. Ruby keeps a fraction exactly, and
    /// `Time.parse` can read one this fine. Empty for every other time.
    finer: Arc<str>,
    /// Seconds east of UTC.
    offset: i32,
    zone: Zone,
    fields: Fields,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Zone {
    /// Ruby's `utc?`. It prints as `UTC`.
    Utc,
    /// A zone with a name, which `%Z` prints: a host's, or the render's own when that is UTC.
    Named(Arc<str>),
    /// An offset alone, which has no name.
    Offset,
}

/// A time's calendar fields in its own zone: Ruby's `struct vtm`.
#[derive(Clone, Debug)]
struct Fields {
    year: Int,
    /// 1 to 12.
    mon: u32,
    mday: u32,
    hour: u32,
    min: u32,
    sec: u32,
    /// 0 is Sunday.
    wday: u32,
    /// 1 to 366.
    yday: u32,
}

impl Time {
    /// A time in UTC, from seconds and nanoseconds since the Unix epoch. It prints as
    /// `2024-01-01 00:01:58 UTC`.
    pub fn utc(seconds: i64, nanos: u32) -> Time {
        Time::build(Int::from(seconds), nanos, "", 0, Zone::Utc).unwrap_or_else(Time::epoch)
    }

    /// A time shown at `utc_offset` seconds east of UTC, which is kept within a day. It prints
    /// as `2024-01-01 09:01:58 +0900`, and `%Z` prints nothing until [`Time::with_zone`] names
    /// the zone.
    pub fn at(seconds: i64, nanos: u32, utc_offset: i32) -> Time {
        Time::build(Int::from(seconds), nanos, "", utc_offset, Zone::Offset)
            .unwrap_or_else(Time::epoch)
    }

    /// The same time with a name for its zone, such as `KST`, which `%Z` prints.
    pub fn with_zone(mut self, name: &str) -> Time {
        self.zone = Zone::Named(Arc::from(name));
        self
    }

    /// A time as the render's own zone shows it: Ruby's `Time.at(seconds)`.
    pub(crate) fn local(seconds: Int, nanos: u32, zone: &LocalZone) -> Option<Time> {
        Time::local_with(seconds, nanos, "", zone)
    }

    /// [`Time::local`] with the digits of the fraction past the nanoseconds.
    fn local_with(seconds: Int, nanos: u32, finer: &str, zone: &LocalZone) -> Option<Time> {
        let (offset, zone) = zone.at(&seconds);
        Time::build(seconds, nanos, finer, offset, zone)
    }

    /// `None` when the moment is too far from the epoch for integers the engine computes with.
    fn build(seconds: Int, nanos: u32, finer: &str, offset: i32, zone: Zone) -> Option<Time> {
        let carry = Int::from(i64::from(nanos / NANOS_PER_SECOND));
        let seconds = seconds.add(&carry).ok()?;
        let offset = offset.clamp(MAX_OFFSET.saturating_neg(), MAX_OFFSET);
        let fields = fields_at(&seconds, offset)?;
        let nanos = nanos % NANOS_PER_SECOND;
        Some(Time { seconds, nanos, finer: Arc::from(finer), offset, zone, fields })
    }

    /// What a constructor falls back on. No `i64` of seconds is out of reach, so this is
    /// never seen.
    fn epoch() -> Time {
        Time {
            seconds: Int::ZERO,
            nanos: 0,
            finer: Arc::from(""),
            offset: 0,
            zone: Zone::Utc,
            fields: Fields {
                year: Int::from(1970),
                mon: 1,
                mday: 1,
                hour: 0,
                min: 0,
                sec: 0,
                wday: 4,
                yday: 1,
            },
        }
    }

    /// Ruby's `Time.parse(text, now)`: a time read from text in any of the many forms Ruby
    /// accepts. `now` supplies the parts the text leaves out, and without it they are those of
    /// 1970-01-01 00:00:00. `utc_offset` is the zone of a text that names none.
    ///
    /// `Ok(None)` is text Ruby refuses with an `ArgumentError`. An `Err` is the `RangeError`
    /// Ruby raises for a field too large to be one, as in `10:99999999999`.
    pub fn parse(
        text: &Str,
        now: Option<Timestamp>,
        utc_offset: i32,
    ) -> Result<Option<Time>, Error> {
        parse::parse(text, now, &LocalZone::Fixed(utc_offset))
    }

    /// Ruby's `strftime`. The result has the format's encoding.
    ///
    /// It fails as Ruby does: with an `ArgumentError` for a format that ends inside a
    /// directive, and with `Errno::ERANGE` for a width that would make the result larger than
    /// Ruby allows, which is a megabyte for each byte of the format.
    pub fn strftime(&self, format: &Str) -> Result<Str, Error> {
        if format.is_empty() {
            return Ok(format.clone());
        }
        strftime::strftime(&self.moment(), format.as_bytes()).map(|bytes| format.derive(bytes))
    }

    /// Seconds since the Unix epoch, when they fit.
    pub fn unix_seconds(&self) -> Option<i64> {
        self.seconds.as_i64()
    }

    /// Ruby's `Time#to_i`: the whole seconds since the Unix epoch, rounded down.
    pub fn to_i(&self) -> Int {
        self.seconds.clone()
    }

    pub fn nanos(&self) -> u32 {
        self.nanos
    }

    /// The zone, in seconds east of UTC.
    pub fn utc_offset(&self) -> i32 {
        self.offset
    }

    /// Ruby's `utc?`.
    pub fn is_utc(&self) -> bool {
        self.zone == Zone::Utc
    }

    /// The day of the year, from 1, in the time's own zone.
    fn yday(&self) -> u32 {
        self.fields.yday
    }

    fn moment(&self) -> Moment<'_> {
        Moment {
            fields: &self.fields,
            seconds: &self.seconds,
            nanos: self.nanos,
            finer: &self.finer,
            offset: self.offset,
            utc: self.zone == Zone::Utc,
            zone: match &self.zone {
                Zone::Named(name) => Some(name),
                Zone::Utc | Zone::Offset => None,
            },
            date: false,
        }
    }

    /// The instant alone, which is what two times are compared by.
    fn instant(&self) -> (&Int, u32, &str) {
        (&self.seconds, self.nanos, self.finer.trim_end_matches('0'))
    }

    /// Ruby's `Time#to_s`, and `Time#inspect`, which adds the fraction of the second.
    fn print(&self, inspect: bool) -> Str {
        let moment = self.moment();
        let mut text = strftime::strftime(&moment, b"%Y-%m-%d %H:%M:%S").unwrap_or_default();
        if inspect {
            text.extend_from_slice(self.fraction().as_bytes());
        }
        let utc = self.zone == Zone::Utc;
        let zone: &[u8] = if utc { b" UTC" } else { b" %z" };
        text.extend(strftime::strftime(&moment, zone).unwrap_or_default());
        // `%z` leaves the seconds of an offset out, and `inspect` does not.
        let seconds = self.offset.unsigned_abs() % 60;
        if inspect && !utc && seconds != 0 {
            text.extend_from_slice(format!("{seconds:02}").as_bytes());
        }
        Str::from_bytes(text, Encoding::UsAscii)
    }

    /// The fraction as `inspect` writes it: `.5` for nanoseconds, and Ruby's rational for
    /// anything finer.
    fn fraction(&self) -> String {
        let finer = self.finer.trim_end_matches('0');
        if finer.is_empty() {
            let digits = format!("{:09}", self.nanos);
            let digits = digits.trim_end_matches('0');
            return if digits.is_empty() { String::new() } else { format!(".{digits}") };
        }
        let digits = format!("{:09}{finer}", self.nanos);
        let places = u32::try_from(digits.len()).unwrap_or(u32::MAX);
        let (Some(mut numerator), Ok(mut denominator)) = (Int::parse(&digits), Int::pow10(places))
        else {
            return String::new();
        };
        // A power of ten shares only twos and fives with the numerator.
        for prime in [2, 5] {
            let prime = Int::from(prime);
            while let (Ok((above, rest_above)), Ok((below, rest_below))) =
                (numerator.div_mod_floor(&prime), denominator.div_mod_floor(&prime))
            {
                if !rest_above.is_zero() || !rest_below.is_zero() {
                    break;
                }
                (numerator, denominator) = (above, below);
            }
        }
        format!(" {numerator}/{denominator}")
    }
}

/// The offset of a time zone at one instant, and the name the zone has then.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ZoneOffset {
    /// Seconds east of UTC.
    pub utc_offset: i32,
    /// The zone's abbreviation at that instant, such as `EDT`, which `%Z` prints. `None`
    /// prints nothing.
    pub name: Option<String>,
}

/// A time zone whose offset changes with the date, as one with daylight saving does: given
/// an instant in seconds since the Unix epoch, the zone's offset and name then. The engine
/// has no zone database, so these are the host's rules.
pub type ZoneRules = Arc<dyn Fn(i64) -> ZoneOffset + Send + Sync>;

/// The zone of a render's own times: the clock, an epoch number and a text that names no
/// zone.
#[derive(Clone)]
pub(crate) enum LocalZone {
    /// One offset whatever the date. Ruby would name the zone, and the engine can name only
    /// UTC.
    Fixed(i32),
    /// The host's rules.
    Rules(ZoneRules),
}

impl LocalZone {
    /// The offset and the name of the zone at an instant.
    fn at(&self, seconds: &Int) -> (i32, Zone) {
        match self {
            LocalZone::Fixed(0) => (0, Zone::Named(Arc::from("UTC"))),
            LocalZone::Fixed(offset) => (*offset, Zone::Offset),
            LocalZone::Rules(rules) => {
                // The rules answer for an instant an `i64` holds, and for the nearest one
                // beyond that.
                let edge = if seconds.is_negative() { i64::MIN } else { i64::MAX };
                let found = rules(seconds.as_i64().unwrap_or(edge));
                let offset = found.utc_offset.clamp(MAX_OFFSET.saturating_neg(), MAX_OFFSET);
                (offset, found.name.map_or(Zone::Offset, |name| Zone::Named(Arc::from(name))))
            }
        }
    }

    /// The instant at which the zone's own clocks show `local`, which counts seconds as if
    /// they showed UTC: Ruby's `Time.local`. Where the clocks are set back and show an hour
    /// twice, the instant is the later one, and an hour they skip is read with the offset
    /// from before it, which is what Ruby answers.
    fn instant_of(&self, local: &Int) -> Option<Int> {
        let with = |offset: i32| local.sub(&Int::from(i64::from(offset))).ok();
        if let LocalZone::Fixed(offset) = self {
            return with(*offset);
        }
        // A day either side of the reading is past any change of the clocks that could
        // touch it. Each offset found there is a candidate, and it holds when the zone has
        // that offset at the instant it leads to.
        let day = Int::from(SECONDS_PER_DAY);
        let before = self.at(&local.sub(&day).ok()?).0;
        let after = self.at(&local.add(&day).ok()?).0;
        if before == after {
            return with(before);
        }
        let (earlier, later) = (with(before.max(after))?, with(before.min(after))?);
        let holds = |instant: &Int, offset: i32| self.at(instant).0 == offset;
        if holds(&later, before.min(after)) || !holds(&earlier, before.max(after)) {
            Some(later)
        } else {
            Some(earlier)
        }
    }
}

/// What the `date` filter formats: Ruby's `Time` or `Date`, the two values with a `strftime`.
#[derive(Clone, Debug)]
pub enum Temporal {
    Time(Time),
    Date(Date),
}

impl Temporal {
    /// Ruby's `strftime` of the time or of the date, which differ ([`Date::strftime`]).
    pub fn strftime(&self, format: &Str) -> Result<Str, Error> {
        match self {
            Temporal::Time(time) => time.strftime(format),
            Temporal::Date(date) => date.strftime(format),
        }
    }
}

impl From<Temporal> for Value {
    fn from(temporal: Temporal) -> Value {
        match temporal {
            Temporal::Time(time) => Value::object(time),
            Temporal::Date(date) => Value::object(date),
        }
    }
}

/// Liquid's `Utils.to_date`: the time or the date a value stands for, which is what the `date`
/// filter formats and what a host's own filter over times should take.
///
/// A [`Time`] and a [`Date`] are themselves. An integer, and a string of digits, count seconds
/// from the Unix epoch. `now` and `today` are the render's clock, in any case of letters. Any
/// other string is read as Ruby's `Time.parse` reads it, with the clock for the parts it
/// leaves out. Times that come from the clock or from text without a zone are in the render's
/// zone.
///
/// `None` is a value that is no time: nil, a float, an empty string, text Ruby cannot read,
/// and `now` in a render that was given no clock.
pub fn to_date(value: &Value, cx: &mut Context) -> Result<Option<Temporal>, Error> {
    match view(value) {
        Some(View::Time(time)) => return Ok(Some(Temporal::Time(time.clone()))),
        Some(View::Date(date)) => return Ok(Some(Temporal::Date(date.clone()))),
        None => {}
    }
    let zone = cx.zone();
    // Ruby's `Time.at`. Ruby has a time for every integer, and the engine for every integer
    // it can hold.
    let at = |seconds: Option<Int>| match seconds.and_then(|s| Time::local(s, 0, &zone)) {
        Some(time) => Ok(Some(Temporal::Time(time))),
        None => Err(Error::from(MathError::TooLarge)),
    };
    if let Some(seconds) = value.as_int() {
        return at(Some(seconds.clone()));
    }
    // A string that is not text in its encoding is one Ruby refuses to compare or match.
    let Some(text) = value.as_str().filter(|text| !text.is_empty() && text.is_valid()) else {
        return Ok(None);
    };
    let text = match text.as_str() {
        Some(valid) if text.encoding() == Encoding::Utf8 => {
            text.derive(valid.to_lowercase().into_bytes())
        }
        _ => text.derive(text.as_bytes().to_ascii_lowercase()),
    };
    let time = match text.as_bytes() {
        b"now" | b"today" => {
            let now = cx.now();
            now.and_then(|now| Time::local(Int::from(now.seconds), now.nanos, &zone))
        }
        digits if digits.iter().all(u8::is_ascii_digit) => {
            return at(std::str::from_utf8(digits).ok().and_then(Int::parse));
        }
        _ => parse::parse(&text, cx.now(), &zone)?,
    };
    Ok(time.map(Temporal::Time))
}

// What a built-in time or date is where the value model asks after a value's Ruby class. To
// the engine both are objects, and a host's object is a drop: it is its own hash key, has no
// order, answers `[]` and is named `Liquid::Drop`. Ruby's `Time` and `Date` are none of that,
// and each rule that tells them from a drop is one of the functions below, so that no other
// file downcasts to find out.

/// The built-in time or date behind a value.
enum View<'a> {
    Time(&'a Time),
    Date(&'a Date),
}

fn view(value: &Value) -> Option<View<'_>> {
    match value.downcast::<Time>() {
        Some(time) => Some(View::Time(time)),
        None => value.downcast::<Date>().map(View::Date),
    }
}

/// Whether the value is a [`Time`] or a [`Date`]. Neither has a `[]`, a property or a method
/// a template can call, and both are `Comparable`: ordered against a value they have no order
/// with, they raise where a drop answers false.
pub(crate) fn is_temporal(value: &Value) -> bool {
    view(value).is_some()
}

/// Ruby's name for the class of a time or a date, as an error message prints it.
pub(crate) fn temporal_class_name(value: &Value) -> Option<&'static str> {
    view(value).map(|view| match view {
        View::Time(_) => "Time",
        View::Date(_) => "Date",
    })
}

/// Ruby's `eql?` between two values that are both times or both dates: the same instant,
/// whatever the zones, or the same day. So two equal times are one hash key and one item to
/// `uniq`, where two drops never are.
pub(crate) fn temporal_key_eq(left: &Value, right: &Value) -> bool {
    match (view(left), view(right)) {
        (Some(View::Time(a)), Some(View::Time(b))) => a.instant() == b.instant(),
        (Some(View::Date(a)), Some(View::Date(b))) => a.days == b.days,
        _ => false,
    }
}

/// Feeds the hash that goes with [`temporal_key_eq`]. False for a value that is no time and no date,
/// which is then hashed as the object it is.
pub(crate) fn temporal_key_hash(value: &Value, hasher: &mut impl Hasher) -> bool {
    match view(value) {
        Some(View::Time(time)) => {
            0u8.hash(hasher);
            time.instant().hash(hasher);
        }
        Some(View::Date(date)) => {
            1u8.hash(hasher);
            date.days.hash(hasher);
        }
        None => return false,
    }
    true
}

/// Ruby's `Time#to_a`, which is what an array filter iterates when it is given a time
/// (`Array(time)`): seconds, minutes, hour, day, month, year, day of the week, day of the
/// year, whether daylight saving is on, and the zone's name. A date has no `to_a` and is one
/// item. Daylight saving is never on here: a time holds its offset and the name of its zone,
/// and a host's rules ([`ZoneRules`]) give no more than those for an instant, so the engine
/// cannot tell a summer time. Ruby answers true for a local time in one.
pub(crate) fn time_to_a(value: &Value) -> Option<Vec<Value>> {
    let time = value.downcast::<Time>()?;
    let fields = &time.fields;
    let small = |field: u32| Value::from(i64::from(field));
    let zone = match &time.zone {
        Zone::Utc => Value::Str(Str::ascii_or_utf8("UTC")),
        Zone::Named(name) => Value::Str(Str::ascii_or_utf8(name)),
        Zone::Offset => Value::Nil,
    };
    Some(vec![
        small(fields.sec),
        small(fields.min),
        small(fields.hour),
        small(fields.mday),
        small(fields.mon),
        Value::Int(fields.year.clone()),
        small(fields.wday),
        small(fields.yday),
        Value::Bool(false),
        zone,
    ])
}

/// Ruby's `Time#to_i`. A date has none.
pub(crate) fn time_to_i(value: &Value) -> Option<Int> {
    value.downcast::<Time>().map(Time::to_i)
}

impl Object for Time {
    fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(None)
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(self.print(false))
    }

    fn inspect(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(self.print(true))
    }

    /// Ruby's `Time#==` is `<=>` giving zero: two times are equal when they are the same
    /// instant, whatever their zones, and under `active_support` a time equals the date or
    /// the number that `<=>` finds it level with.
    fn equals(&self, rhs: &Value, cx: &mut Context) -> Result<Option<bool>, Error> {
        Ok(Some(self.compare(rhs, cx)? == Some(Ordering::Equal)))
    }

    /// Ruby's `Time#<=>`: among times by the instant, and no order with a date, a number or
    /// a string. Under `RenderOptions::active_support` it is ActiveSupport's: against
    /// anything else as the `DateTime` of the same instant, which has an order with a date,
    /// whose day starts at midnight UTC, and with a number, read as an astronomical Julian
    /// day. A string is not parsed either way, where ActiveSupport reads it as a time.
    ///
    /// Ruby's own `Time#<=>` hands a value that is no time to that value's `<=>` and
    /// reverses the answer, which is how it finds no order with a date or a number. That
    /// step is not taken here: a host's object on the right of a time is not asked, so the
    /// two have no order, where plain Ruby gives them the one the object has.
    fn compare(&self, rhs: &Value, cx: &mut Context) -> Result<Option<Ordering>, Error> {
        if let Some(other) = rhs.downcast::<Time>() {
            return Ok(Some(self.instant().cmp(&other.instant())));
        }
        if !cx.active_support() {
            return Ok(None);
        }
        if let Some(date) = rhs.downcast::<Date>() {
            return Ok(Some(self.instant().cmp(&(&date.seconds(), 0, ""))));
        }
        compare_julian(julian_ticks(&self.seconds, self.nanos), rhs)
    }
}

/// How many of the units of [`julian_ticks`] a day has: twice its nanoseconds.
const TICKS_PER_DAY: i64 = 2 * SECONDS_PER_DAY * 1_000_000_000;

/// The astronomical Julian day of an instant, in half nanoseconds, of which it is a whole
/// number. Those days count from noon, so the epoch is at 2440587.5.
fn julian_ticks(seconds: &Int, nanos: u32) -> Option<Int> {
    let nanos = seconds.mul(&Int::from(1_000_000_000)).ok()?.add(&Int::from(i64::from(nanos)));
    let half_days_to_epoch = JULIAN_DAY_OF_EPOCH.saturating_mul(2).saturating_sub(1);
    let epoch = Int::from(half_days_to_epoch).mul(&Int::from(TICKS_PER_DAY / 2)).ok()?;
    nanos.ok()?.mul(&Int::from(2)).ok()?.add(&epoch).ok()
}

/// Ruby's `Date#<=>` against a number, which it reads as an astronomical Julian day:
/// 2024-02-29 starts at 2460369.5. An integer is compared exactly. Against a float Ruby
/// compares the nearest float to the day, so a time is level with every float within some
/// forty microseconds of it, and it raises on a NaN, naming the class its own number has.
fn compare_julian(ticks: Option<Int>, rhs: &Value) -> Result<Option<Ordering>, Error> {
    let per_day = Int::from(TICKS_PER_DAY);
    let Some(ticks) = ticks else { return Ok(None) };
    Ok(match rhs {
        Value::Int(n) => n.mul(&per_day).ok().map(|n| ticks.cmp(&n)),
        Value::Float(f) => {
            let Ok((days, rest)) = ticks.div_mod_floor(&per_day) else { return Ok(None) };
            if f.is_nan() {
                let class = if rest.is_zero() { "Integer" } else { "Rational" };
                let message = format!("comparison of {class} with NaN failed");
                return Err(Error::internal_with_class("ArgumentError", message));
            }
            (days.to_f64() + rest.to_f64() / TICKS_PER_DAY as f64).partial_cmp(f)
        }
        _ => None,
    })
}

impl From<Time> for Value {
    fn from(time: Time) -> Value {
        Value::object(time)
    }
}

/// A day of the calendar: Ruby's `Date`. It prints as `2001-02-03`.
///
/// The calendar is the proleptic Gregorian one throughout, which is what a date read from
/// YAML has in Ruby. Ruby's own `Date.new` switches to the Julian calendar before 1582, and
/// its `inspect` ends in the day of that switch: a date here prints the day `Date.new`
/// gives, since it holds no other.
#[derive(Clone, Debug)]
pub struct Date {
    /// Days since 1970-01-01.
    days: Int,
    fields: Fields,
}

impl Date {
    /// The day `year`-`month`-`day`. `None` when the calendar has no such day.
    pub fn new(year: i64, month: u32, day: u32) -> Option<Date> {
        let year = Int::from(year);
        let leap = is_leap(year.div_mod_floor(&Int::from(400)).ok()?.1.as_i64()?);
        if !(1..=12).contains(&month) || day < 1 || day > days_in_month(month, leap) {
            return None;
        }
        let days = days_from_civil(&year, month, day)?;
        let seconds = days.mul(&Int::from(SECONDS_PER_DAY)).ok()?;
        Some(Date { fields: fields_at(&seconds, 0)?, days })
    }

    /// The time of day `hour`:`minute`:`second` on this date, in a zone `utc_offset` seconds
    /// east of UTC: Ruby's `Time.new(year, month, day, hour, minute, second, utc_offset)`.
    /// An offset of zero is that offset and not UTC: [`Date::at_utc`] is UTC.
    /// `None` when the time of day is not one.
    pub fn at(
        &self,
        hour: u32,
        minute: u32,
        second: u32,
        nanos: u32,
        utc_offset: i32,
    ) -> Option<Time> {
        let seconds = self.seconds_at(hour, minute, second, nanos, utc_offset)?;
        Time::build(seconds, nanos, "", utc_offset, Zone::Offset)
    }

    /// The time of day `hour`:`minute`:`second` on this date in UTC: Ruby's `Time.utc`.
    pub fn at_utc(&self, hour: u32, minute: u32, second: u32, nanos: u32) -> Option<Time> {
        let seconds = self.seconds_at(hour, minute, second, nanos, 0)?;
        Time::build(seconds, nanos, "", 0, Zone::Utc)
    }

    fn seconds_at(
        &self,
        hour: u32,
        minute: u32,
        second: u32,
        nanos: u32,
        utc_offset: i32,
    ) -> Option<Int> {
        if hour > 23 || minute > 59 || second > 59 || nanos >= NANOS_PER_SECOND {
            return None;
        }
        if utc_offset.unsigned_abs() > MAX_OFFSET.unsigned_abs() {
            return None;
        }
        let of_day = hour.saturating_mul(3600).saturating_add(minute.saturating_mul(60));
        let of_day = i64::from(of_day.saturating_add(second));
        let local =
            self.days.mul(&Int::from(SECONDS_PER_DAY)).ok()?.add(&Int::from(of_day)).ok()?;
        local.sub(&Int::from(i64::from(utc_offset))).ok()
    }

    /// Ruby's `Date#strftime`, which is `Time#strftime` for the start of the day with a zone
    /// that prints as `+00:00`, and with `%Q` and `%+` besides.
    pub fn strftime(&self, format: &Str) -> Result<Str, Error> {
        if format.is_empty() {
            return Ok(format.clone());
        }
        strftime::strftime(&self.moment(&self.seconds()), format.as_bytes())
            .map(|bytes| format.derive(bytes))
    }

    fn moment<'a>(&'a self, seconds: &'a Int) -> Moment<'a> {
        Moment {
            fields: &self.fields,
            seconds,
            nanos: 0,
            finer: "",
            offset: 0,
            utc: false,
            zone: Some("+00:00"),
            date: true,
        }
    }

    fn seconds(&self) -> Int {
        self.days.mul(&Int::from(SECONDS_PER_DAY)).unwrap_or(Int::ZERO)
    }

    fn print(&self) -> Vec<u8> {
        strftime::strftime(&self.moment(&self.seconds()), b"%Y-%m-%d").unwrap_or_default()
    }
}

impl Object for Date {
    fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(None)
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::from_bytes(self.print(), Encoding::UsAscii))
    }

    /// Ruby's `Date#inspect`, `#<Date: 2001-02-03 ((2451944j,0s,0n),+0s,2299161j)>`: the
    /// date, its Julian day number, and the day of calendar reform. Under
    /// `RenderOptions::active_support` it is ActiveSupport's: `Sat, 03 Feb 2001`.
    fn inspect(&self, cx: &mut Context) -> Result<Str, Error> {
        if cx.active_support() {
            let text = strftime::strftime(&self.moment(&self.seconds()), b"%a, %d %b %Y")?;
            return Ok(Str::from_bytes(text, Encoding::UsAscii));
        }
        let julian_day = self.days.add(&Int::from(JULIAN_DAY_OF_EPOCH))?;
        let mut text = b"#<Date: ".to_vec();
        text.extend_from_slice(&self.print());
        let tail = format!(" (({julian_day}j,0s,0n),+0s,{REFORM_JULIAN_DAY}j)>");
        text.extend_from_slice(tail.as_bytes());
        Ok(Str::from_bytes(text, Encoding::UsAscii))
    }

    /// Ruby's `Date#==` is `<=>` giving zero, so a date equals the number its day is.
    fn equals(&self, rhs: &Value, cx: &mut Context) -> Result<Option<bool>, Error> {
        Ok(Some(self.compare(rhs, cx)? == Some(Ordering::Equal)))
    }

    /// Ruby's `Date#<=>`: a date has an order among dates, against a number, which it reads
    /// as an astronomical Julian day, and, under `RenderOptions::active_support`, against a
    /// time, as the midnight UTC its day starts at.
    fn compare(&self, rhs: &Value, cx: &mut Context) -> Result<Option<Ordering>, Error> {
        if let Some(other) = rhs.downcast::<Date>() {
            return Ok(Some(self.days.cmp(&other.days)));
        }
        if let Some(time) = rhs.downcast::<Time>() {
            return Ok(cx.active_support().then(|| (&self.seconds(), 0, "").cmp(&time.instant())));
        }
        compare_julian(julian_ticks(&self.seconds(), 0), rhs)
    }
}

impl From<Date> for Value {
    fn from(date: Date) -> Value {
        Value::object(date)
    }
}

/// The calendar fields of the moment `seconds` after the epoch, in a zone `offset` seconds
/// east of UTC.
fn fields_at(seconds: &Int, offset: i32) -> Option<Fields> {
    let local = seconds.add(&Int::from(i64::from(offset))).ok()?;
    let (days, of_day) = local.div_mod_floor(&Int::from(SECONDS_PER_DAY)).ok()?;
    let of_day = u32::try_from(of_day.as_i64()?).ok()?;
    let (year, mon, mday, yday) = civil_from_days(&days)?;
    // 1970-01-01 was a Thursday.
    let wday = days.add(&Int::from(4)).ok()?.div_mod_floor(&Int::from(7)).ok()?.1;
    let wday = u32::try_from(wday.as_i64()?).ok()?;
    Some(Fields {
        year,
        mon,
        mday,
        hour: of_day / 3600,
        min: of_day % 3600 / 60,
        sec: of_day % 60,
        wday,
        yday,
    })
}

/// The year, month, day of the month and day of the year of a day counted from 1970-01-01.
///
/// The calendar repeats every 400 years, which are 146,097 days. Counting years from March
/// puts the leap day last, so that a day's place in its year gives its month by one formula.
fn civil_from_days(days: &Int) -> Option<(Int, u32, u32, u32)> {
    let from_march = days.add(&Int::from(EPOCH_FROM_MARCH_OF_YEAR_0)).ok()?;
    let (era, day_of_era) = from_march.div_mod_floor(&Int::from(DAYS_PER_400_YEARS)).ok()?;
    // From here every number is below 146,097, so nothing can overflow.
    let day_of_era = u32::try_from(day_of_era.as_i64()?).ok()?;
    let year_of_era = day_of_era
        .saturating_sub(day_of_era / 1460)
        .saturating_add(day_of_era / 36_524)
        .saturating_sub(day_of_era / 146_096)
        / 365;
    let days_before_year = year_of_era
        .saturating_mul(365)
        .saturating_add(year_of_era / 4)
        .saturating_sub(year_of_era / 100);
    // The day of a year that starts on March 1, from 0.
    let day_of_year = day_of_era.saturating_sub(days_before_year);
    let month_from_march = day_of_year.saturating_mul(5).saturating_add(2) / 153;
    let days_before_month = month_from_march.saturating_mul(153).saturating_add(2) / 5;
    let mday = day_of_year.saturating_sub(days_before_month).saturating_add(1);
    let mon = if month_from_march < 10 {
        month_from_march.saturating_add(3)
    } else {
        month_from_march.saturating_sub(9)
    };
    // January and February belong to the next calendar year.
    let year_of_era = if mon <= 2 { year_of_era.saturating_add(1) } else { year_of_era };
    let year = era.mul(&Int::from(400)).ok()?.add(&Int::from(i64::from(year_of_era))).ok()?;
    let leap = is_leap(i64::from(year_of_era));
    Some((year, mon, mday, day_of_year_from_january(mon, mday, leap)))
}

/// The day counted from 1970-01-01. A day past the end of its month is a day of the next.
fn days_from_civil(year: &Int, mon: u32, mday: u32) -> Option<Int> {
    let year = if mon <= 2 { year.sub(&Int::ONE).ok()? } else { year.clone() };
    let (era, year_of_era) = year.div_mod_floor(&Int::from(400)).ok()?;
    let year_of_era = year_of_era.as_i64()?;
    let month_from_march = if mon > 2 { mon.saturating_sub(3) } else { mon.saturating_add(9) };
    let day_of_year = month_from_march.saturating_mul(153).saturating_add(2) / 5;
    let day_of_year = i64::from(day_of_year.saturating_add(mday).saturating_sub(1));
    let day_of_era = year_of_era
        .saturating_mul(365)
        .saturating_add(year_of_era / 4)
        .saturating_sub(year_of_era / 100)
        .saturating_add(day_of_year);
    era.mul(&Int::from(DAYS_PER_400_YEARS))
        .ok()?
        .add(&Int::from(day_of_era))
        .ok()?
        .sub(&Int::from(EPOCH_FROM_MARCH_OF_YEAR_0))
        .ok()
}

/// Whether a year is a leap year, from its remainder by 400.
fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(mon: u32, leap: bool) -> u32 {
    match mon {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

fn day_of_year_from_january(mon: u32, mday: u32, leap: bool) -> u32 {
    let before: u32 = (1..mon).map(|mon| days_in_month(mon, leap)).sum();
    before.saturating_add(mday)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn civil(days: i64) -> (String, u32, u32, u32) {
        let (year, mon, mday, yday) = civil_from_days(&Int::from(days)).unwrap();
        (year.to_string(), mon, mday, yday)
    }

    #[test]
    fn days_become_dates_and_back() {
        assert_eq!(civil(0), ("1970".to_string(), 1, 1, 1));
        assert_eq!(civil(-1), ("1969".to_string(), 12, 31, 365));
        assert_eq!(civil(11_016), ("2000".to_string(), 2, 29, 60));
        assert_eq!(civil(11_322), ("2000".to_string(), 12, 31, 366));
        assert_eq!(civil(-719_528), ("0".to_string(), 1, 1, 1));
        assert_eq!(civil(-719_529), ("-1".to_string(), 12, 31, 365));
        // Every day of eight centuries around the epoch survives the round trip, and each
        // follows the one before.
        let mut before = civil(-150_000);
        for days in -149_999..150_000 {
            let (year, mon, mday, yday) = civil_from_days(&Int::from(days)).unwrap();
            assert_eq!(days_from_civil(&year, mon, mday), Some(Int::from(days)));
            let next_day = (before.1, before.2 + 1) == (mon, mday);
            let next_month = mday == 1 && (before.1 % 12) + 1 == mon;
            assert!(next_day || next_month, "{days}");
            assert_eq!(yday == 1, (mon, mday) == (1, 1));
            before = (year.to_string(), mon, mday, yday);
        }
    }

    #[test]
    fn a_day_past_the_end_of_a_month_is_in_the_next() {
        let year = Int::from(2021);
        assert_eq!(days_from_civil(&year, 4, 31), days_from_civil(&year, 5, 1));
        assert_eq!(days_from_civil(&year, 2, 30), days_from_civil(&year, 3, 2));
    }

    #[test]
    fn years_of_any_size_have_a_calendar() {
        let huge = Int::parse("100000000000000000000").unwrap();
        let time = Time::local(huge, 0, &LocalZone::Fixed(0)).unwrap();
        assert_eq!(time.fields.year.to_string(), "3168873852651");
        assert_eq!((time.fields.mon, time.fields.mday, time.fields.wday), (2, 22, 6));
        let before = Time::local(huge_negative(), 0, &LocalZone::Fixed(0)).unwrap();
        assert_eq!(before.fields.year.to_string(), "-316887385068114309645621034627737");
        assert_eq!((before.fields.mon, before.fields.mday, before.fields.wday), (1, 19, 1));
    }

    fn huge_negative() -> Int {
        Int::parse("-10000000000000000000000000000000000000000").unwrap()
    }

    fn text(time: &Time, inspect: bool) -> String {
        String::from_utf8(time.print(inspect).as_bytes().to_vec()).unwrap()
    }

    #[test]
    fn times_print_like_ruby() {
        assert_eq!(text(&Time::utc(1_704_067_318, 0), false), "2024-01-01 00:01:58 UTC");
        assert_eq!(text(&Time::at(1_704_067_318, 0, 32_400), false), "2024-01-01 09:01:58 +0900");
        assert_eq!(text(&Time::at(0, 0, 0), false), "1970-01-01 00:00:00 +0000");
        assert_eq!(text(&Time::at(0, 0, -16_200), false), "1969-12-31 19:30:00 -0430");
        assert_eq!(text(&Time::utc(0, 500_000_000), true), "1970-01-01 00:00:00.5 UTC");
        assert_eq!(text(&Time::utc(0, 500_000_000), false), "1970-01-01 00:00:00 UTC");
        assert_eq!(
            text(&Time::at(0, 123_456_789, 34_215), true),
            "1970-01-01 09:30:15.123456789 +093015"
        );
        assert_eq!(text(&Time::at(0, 0, 34_215), false), "1970-01-01 09:30:15 +0930");
        // Nanoseconds past a second carry, and an offset stays within a day.
        assert_eq!(text(&Time::utc(0, 1_500_000_000), true), "1970-01-01 00:00:01.5 UTC");
        assert_eq!(Time::at(0, 0, i32::MAX).utc_offset(), 86_399);
        assert_eq!(Time::at(0, 0, i32::MIN).utc_offset(), -86_399);
    }

    #[test]
    fn a_fraction_finer_than_nanoseconds_prints_as_ruby_s_rational() {
        let time = Time::build(Int::ZERO, 123_456_789, "1230", 0, Zone::Utc).unwrap();
        assert_eq!(text(&time, true), "1970-01-01 00:00:00 123456789123/1000000000000 UTC");
        let half = Time::build(Int::ZERO, 500_000_000, "05", 0, Zone::Utc).unwrap();
        assert_eq!(text(&half, true), "1970-01-01 00:00:00 10000000001/20000000000 UTC");
    }

    #[test]
    fn times_compare_by_instant() {
        let utc = Time::utc(100, 5);
        let seoul = Time::at(100, 5, 32_400);
        assert_eq!(utc.instant(), seoul.instant());
        assert!(Time::utc(100, 4).instant() < utc.instant());
        assert!(Time::utc(99, 999_999_999).instant() < utc.instant());
        let finer = Time::build(Int::from(100), 5, "1", 0, Zone::Utc).unwrap();
        assert!(utc.instant() < finer.instant());
        let same = Time::build(Int::from(100), 5, "000", 0, Zone::Utc).unwrap();
        assert_eq!(utc.instant(), same.instant());
    }

    #[test]
    fn dates_are_days_of_the_calendar() {
        assert!(Date::new(2001, 2, 29).is_none());
        assert!(Date::new(2000, 2, 29).is_some());
        assert!(Date::new(2001, 13, 1).is_none());
        assert!(Date::new(2001, 4, 31).is_none());
        assert!(Date::new(2001, 4, 0).is_none());
        let date = Date::new(2001, 2, 3).unwrap();
        assert_eq!(String::from_utf8(date.print()).unwrap(), "2001-02-03");
        assert_eq!(date.days, Int::from(11_356));
        assert_eq!(String::from_utf8(Date::new(-5, 2, 3).unwrap().print()).unwrap(), "-0005-02-03");
        assert_eq!(
            String::from_utf8(Date::new(12345, 2, 3).unwrap().print()).unwrap(),
            "12345-02-03"
        );
        let time = date.at(10, 0, 0, 5, -14_400).unwrap();
        assert_eq!(text(&time, true), "2001-02-03 10:00:00.000000005 -0400");
        assert_eq!(time.unix_seconds(), Some(981_208_800));
        assert_eq!(text(&date.at_utc(23, 59, 59, 0).unwrap(), false), "2001-02-03 23:59:59 UTC");
        assert!(date.at(24, 0, 0, 0, 0).is_none());
        assert!(date.at(0, 0, 0, 0, 86_400).is_none());
    }
}
