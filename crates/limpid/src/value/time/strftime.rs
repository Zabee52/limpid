//! Ruby's `Time#strftime`, ported from the `strftime.c` of Ruby 4.0 directive by directive:
//! flags (`-`, `_`, `0`, `^`, `#`), widths, colons, the `E` and `O` modifiers, what an unknown
//! directive prints, and the size at which Ruby gives up with `Errno::ERANGE`.
//!
//! Ruby's rules are not C's. A width past the digits of a year pads with zeros, `%-d` and
//! `%-10d` print alike, `%10Z` prints nothing for a time without a zone name, and a format
//! that ends inside a directive is an error. When in doubt, the C source decides, and
//! `scripts/versus` shows what it does.

use super::Fields;
use crate::error::Error;
use crate::value::Int;

/// What a format is applied to: a time's fields in its zone, and the instant itself.
pub(super) struct Moment<'a> {
    pub fields: &'a Fields,
    /// Whole seconds since the Unix epoch.
    pub seconds: &'a Int,
    pub nanos: u32,
    /// The digits of the fraction after the ninth, which `%12N` prints.
    pub finer: &'a str,
    /// Seconds east of UTC.
    pub offset: i32,
    /// Ruby's `utc?`: `%Z` is `UTC` and `%-z` is `-0000`.
    pub utc: bool,
    /// The zone's name, which `%Z` prints for a time that is not UTC. `None` prints nothing.
    pub zone: Option<&'a str>,
    /// A `Date`, whose own `strftime` knows `%Q` and `%+` as well.
    pub date: bool,
}

const DAYS: [&str; 7] =
    ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// The capacity of an empty Ruby string, which lives inside its object.
const EMBEDDED: usize = 15;
/// Ruby's small integers: beyond them a number is formatted by another path, which pads
/// before the sign.
const FIXNUM_MAX: i64 = (1 << 62) - 1;
const FIXNUM_MIN: i64 = -(1 << 62);

/// Formats `moment`. The result is as long as Ruby allows: a megabyte for each byte of the
/// format.
pub(super) fn strftime(moment: &Moment, format: &[u8]) -> Result<Vec<u8>, Error> {
    // strftime_size_limit
    let limit = format.len().saturating_mul(1024 * 1024).max(1024);
    let mut out = Out { bytes: Vec::new(), capacity: EMBEDDED, limit };
    write(moment, format, &mut out)?;
    Ok(out.bytes)
}

/// The result so far, and the capacity Ruby's string would have: how that grows decides
/// when Ruby refuses a result as too large.
struct Out {
    bytes: Vec<u8>,
    capacity: usize,
    limit: usize,
}

/// Ruby's buffer would have to grow past its limit.
struct Full;

impl Out {
    /// Ruby's `NEEDS(n)`: room for `n` more bytes. A buffer that is too small doubles until
    /// it holds what is written and twice `n`, and fails when that passes the limit.
    fn needs(&mut self, n: usize) -> Result<(), Full> {
        let len = self.bytes.len();
        if len < self.capacity && n < self.capacity.saturating_sub(len).saturating_sub(1) {
            return Ok(());
        }
        let need = len.saturating_add(n.saturating_mul(2));
        let mut capacity = self.capacity.max(1);
        while capacity < need {
            capacity = capacity.saturating_mul(2);
        }
        if capacity > self.limit {
            return Err(Full);
        }
        self.capacity = capacity;
        Ok(())
    }

    /// The capacity after Ruby's `sprintf` wrote into the string, or after a nested format
    /// ended: `sprintf` doubles a buffer it overran, and the resize to the final length gives
    /// slack back.
    fn settle(&mut self) {
        let len = self.bytes.len();
        let mut capacity = self.capacity.max(1);
        while len >= capacity {
            capacity = capacity.saturating_mul(2);
        }
        self.capacity = if len <= EMBEDDED {
            EMBEDDED
        } else if capacity.saturating_sub(len) > len.min(1024) {
            len
        } else {
            capacity
        };
    }

    fn pad(&mut self, byte: u8, count: usize) {
        let len = self.bytes.len().saturating_add(count);
        self.bytes.resize(len, byte);
    }

    /// Ruby's `FILL_PADDING(i)`: what precedes `size` bytes of text to fill the width.
    fn fill(&mut self, spec: &Spec, size: usize) -> Result<(), Full> {
        match usize::try_from(spec.precision) {
            Ok(width) if !spec.left && width > size => {
                self.needs(width)?;
                self.pad(spec.pad_byte(), width.saturating_sub(size));
            }
            _ => self.needs(size)?,
        }
        Ok(())
    }
}

/// One directive's flags, as the scan has read them so far.
#[derive(Clone, Copy)]
struct Spec {
    /// The width. Below zero when none was written.
    precision: i64,
    /// `-`
    left: bool,
    /// `#`
    change_case: bool,
    lower: bool,
    /// `^`
    upper: bool,
    /// `0` or a space when a flag chose the padding, else zero.
    padding: u8,
    colons: u8,
}

impl Spec {
    const NONE: Spec = Spec {
        precision: -1,
        left: false,
        change_case: false,
        lower: false,
        upper: false,
        padding: 0,
        colons: 0,
    };

    fn pad_byte(&self) -> u8 {
        if self.padding == 0 { b' ' } else { self.padding }
    }

    /// `#` on a name means upper case.
    fn name(mut self) -> Spec {
        if self.change_case {
            self.lower = false;
            self.change_case = false;
            self.upper = true;
        }
        self
    }

    /// `#` on what is upper case already means lower case.
    fn lowered(mut self) -> Spec {
        self.upper = false;
        self.change_case = false;
        self.lower = true;
        self
    }

    /// Ruby's `FMT_PRECISION`: `-` means one digit, whatever width follows it.
    fn width(&self, default: i64) -> usize {
        let width = if self.left {
            1
        } else if self.precision <= 0 {
            default
        } else {
            self.precision
        };
        usize::try_from(width).unwrap_or(0)
    }

    /// Whether a number is padded with zeros: a flag decides, and else the directive.
    fn zeros(&self, default_pad: u8) -> bool {
        self.padding == b'0' || (self.padding == 0 && default_pad == b'0')
    }
}

/// Ruby's `case_conv`: `^` alone raises and a lowering flag alone lowers.
fn convert_case(text: &mut [u8], spec: &Spec) {
    match (spec.upper, spec.lower) {
        (true, false) => text.make_ascii_uppercase(),
        (false, true) => text.make_ascii_lowercase(),
        _ => {}
    }
}

fn invalid_format(format: &[u8]) -> Error {
    Error::argument(format!("invalid format: {}", String::from_utf8_lossy(format)))
}

/// What Ruby raises when the result would pass its size limit. It is not a Liquid error.
fn too_large(format: &[u8]) -> Error {
    Error::internal_with_class(
        "Errno::ERANGE",
        format!("Result too large - {}", String::from_utf8_lossy(format)),
    )
}

/// What one directive came to.
enum Piece<'a> {
    /// Written already.
    Done,
    /// Text still to write, under the flags that came with it.
    Text(&'a [u8], Spec),
    /// Another character of the same directive follows.
    Again,
}

/// Appends `format` applied to `moment`. A directive that stands for a format of its own,
/// such as `%c`, comes back here once: those formats hold no such directive themselves.
fn write(moment: &Moment, format: &[u8], out: &mut Out) -> Result<(), Error> {
    let full = |_: Full| too_large(format);
    let mut at = 0usize;
    while at < format.len() {
        let rest = format.get(at..).unwrap_or_default();
        let literal = rest.iter().position(|byte| *byte == b'%').unwrap_or(rest.len());
        out.needs(literal).map_err(full)?;
        out.bytes.extend_from_slice(rest.get(..literal).unwrap_or_default());
        at = at.saturating_add(literal);
        if at >= format.len() {
            break;
        }
        let start = at;
        let mut spec = Spec::NONE;
        let (text, spec) = loop {
            at = at.saturating_add(1);
            // Ruby reads one byte past a format that ends inside a directive, and then refuses
            // the whole format.
            let Some(directive) = format.get(at).copied() else {
                return Err(invalid_format(format));
            };
            let unknown = |at: usize| {
                let text = format.get(start..=at).unwrap_or_default();
                Piece::Text(text, Spec::NONE)
            };
            let piece = match directive {
                b'-' | b'^' | b'#' | b'_' if spec.precision > 0 => unknown(at),
                b'-' => {
                    spec.left = true;
                    spec.padding = 0;
                    spec.precision = 0;
                    Piece::Again
                }
                b'^' => {
                    spec.upper = true;
                    Piece::Again
                }
                b'#' => {
                    spec.change_case = true;
                    Piece::Again
                }
                b'_' => {
                    spec.padding = b' ';
                    Piece::Again
                }
                b':' => {
                    // One to three colons before a `z`. Four are read as well, and then
                    // nothing takes them.
                    let after = |n: usize| format.get(at.saturating_add(n)).copied();
                    let mut colons = 1u8;
                    let mut known = true;
                    while colons <= 3 {
                        match after(usize::from(colons)) {
                            Some(b'z') => break,
                            Some(b':') => colons = colons.saturating_add(1),
                            _ => {
                                known = false;
                                break;
                            }
                        }
                    }
                    if known {
                        spec.colons = colons;
                        at = at.saturating_add(usize::from(colons).saturating_sub(1));
                        Piece::Again
                    } else {
                        unknown(at)
                    }
                }
                b'0'..=b'9' => {
                    if directive == b'0' {
                        spec.padding = b'0';
                    }
                    let digits = format.get(at..).unwrap_or_default();
                    let count = digits.iter().take_while(|byte| byte.is_ascii_digit()).count();
                    let width = digits
                        .get(..count)
                        .and_then(|digits| std::str::from_utf8(digits).ok()?.parse::<i64>().ok());
                    match width {
                        Some(width) if width <= i64::from(i32::MAX) => {
                            spec.precision = width;
                            at = at.saturating_add(count.saturating_sub(1));
                            Piece::Again
                        }
                        _ => unknown(at),
                    }
                }
                b'E' | b'O' => {
                    // The locale modifiers, which change nothing, before the directives
                    // POSIX allows them on.
                    let allowed: &[u8] =
                        if directive == b'E' { b"cCxXyY" } else { b"deHkIlmMSuUVwWy" };
                    match format.get(at.saturating_add(1)) {
                        Some(next) if allowed.contains(next) => Piece::Again,
                        _ => unknown(at),
                    }
                }
                b'z' if spec.colons > 3 => {
                    // Four colons: the `z` is not theirs, and is read again as text.
                    at = at.saturating_sub(1);
                    unknown(at)
                }
                _ => match conversion(moment, directive, spec, out, format)? {
                    Some(piece) => piece,
                    None => unknown(at),
                },
            };
            match piece {
                Piece::Again => {}
                Piece::Done => break (&[][..], Spec::NONE),
                Piece::Text(text, spec) => break (text, spec),
            }
        };
        if !text.is_empty() {
            out.fill(&spec, text.len()).map_err(full)?;
            let from = out.bytes.len();
            out.bytes.extend_from_slice(text);
            convert_case(out.bytes.get_mut(from..).unwrap_or_default(), &spec);
        }
        at = at.saturating_add(1);
    }
    Ok(())
}

/// One conversion character. `None` is a character that converts nothing.
fn conversion<'a>(
    moment: &Moment<'a>,
    directive: u8,
    spec: Spec,
    out: &mut Out,
    format: &[u8],
) -> Result<Option<Piece<'a>>, Error> {
    let full = |_: Full| too_large(format);
    let fields = moment.fields;
    let hour12 = match fields.hour {
        0 => 12,
        hour if hour > 12 => hour.saturating_sub(12),
        hour => hour,
    };
    let small = |out: &mut Out, default_pad: u8, default_width: i64, value: u32| {
        number(out, &spec, default_pad, default_width, i64::from(value)).map_err(full)
    };
    let nested = |out: &mut Out, inner: &'static [u8]| -> Result<(), Error> {
        let from = out.bytes.len();
        write(moment, inner, out)?;
        out.settle();
        let size = out.bytes.len().saturating_sub(from);
        convert_case(out.bytes.get_mut(from..).unwrap_or_default(), &spec);
        // Unlike a name or a number, a nested format is padded even under `-`.
        if let Ok(width) = usize::try_from(spec.precision)
            && width > size
        {
            out.needs(width).map_err(full)?;
            let padding = vec![spec.pad_byte(); width.saturating_sub(size)];
            out.bytes.splice(from..from, padding);
        }
        Ok(())
    };
    let name = |names: &'static [&'static str], index: u32, short: bool| {
        let name = usize::try_from(index).ok().and_then(|index| names.get(index));
        let name =
            name.map_or("?", |name| if short { name.get(..3).unwrap_or(name) } else { name });
        Piece::Text(name.as_bytes(), spec.name())
    };
    match directive {
        b'%' | b'n' | b't' => {
            out.fill(&spec, 1).map_err(full)?;
            out.bytes.push(match directive {
                b'n' => b'\n',
                b't' => b'\t',
                _ => b'%',
            });
        }
        b'a' => return Ok(Some(name(&DAYS, fields.wday, true))),
        b'A' => return Ok(Some(name(&DAYS, fields.wday, false))),
        b'b' | b'h' => return Ok(Some(name(&MONTHS, fields.mon.saturating_sub(1), true))),
        b'B' => return Ok(Some(name(&MONTHS, fields.mon.saturating_sub(1), false))),
        b'p' | b'P' => {
            let lowered = if directive == b'p' {
                spec.change_case
            } else {
                !(spec.change_case || spec.upper)
            };
            let text: &[u8] = if fields.hour < 12 { b"AM" } else { b"PM" };
            return Ok(Some(Piece::Text(text, if lowered { spec.lowered() } else { spec })));
        }
        b'Z' => {
            let spec = if spec.change_case { spec.lowered() } else { spec };
            let zone = if moment.utc { Some("UTC") } else { moment.zone };
            // A time without a zone name prints nothing here, and no padding either.
            return Ok(Some(Piece::Text(zone.unwrap_or_default().as_bytes(), spec)));
        }
        b'c' => nested(out, b"%a %b %e %H:%M:%S %Y")?,
        b'D' | b'x' => nested(out, b"%m/%d/%y")?,
        b'F' => nested(out, b"%Y-%m-%d")?,
        b'r' => nested(out, b"%I:%M:%S %p")?,
        b'R' => nested(out, b"%H:%M")?,
        b'T' | b'X' => nested(out, b"%H:%M:%S")?,
        b'v' => nested(out, b"%e-%^b-%4Y")?,
        b'+' if moment.date => nested(out, b"%a %b %e %H:%M:%S %Z %Y")?,
        b'd' => small(out, b'0', 2, fields.mday)?,
        b'e' => small(out, b' ', 2, fields.mday)?,
        b'H' => small(out, b'0', 2, fields.hour)?,
        b'k' => small(out, b' ', 2, fields.hour)?,
        b'I' => small(out, b'0', 2, hour12)?,
        b'l' => small(out, b' ', 2, hour12)?,
        b'j' => small(out, b'0', 3, fields.yday)?,
        b'm' => small(out, b'0', 2, fields.mon)?,
        b'M' => small(out, b'0', 2, fields.min)?,
        b'S' => small(out, b'0', 2, fields.sec)?,
        b'u' => small(out, b'0', 1, if fields.wday == 0 { 7 } else { fields.wday })?,
        b'w' => small(out, b'0', 1, fields.wday)?,
        b'U' => small(out, b'0', 2, week(fields.yday, fields.wday, false))?,
        b'W' => small(out, b'0', 2, week(fields.yday, fields.wday, true))?,
        b'V' => small(out, b'0', 2, iso_week(fields).0)?,
        b's' => integer(out, &spec, 1, moment.seconds, i64::MAX, i64::MIN).map_err(full)?,
        b'Q' if moment.date => {
            let millis = Int::from(1000).mul(moment.seconds).ok().and_then(|millis| {
                millis.add(&Int::from(i64::from(moment.nanos / 1_000_000))).ok()
            });
            let millis = millis.unwrap_or_else(|| moment.seconds.clone());
            integer(out, &spec, 1, &millis, FIXNUM_MAX, FIXNUM_MIN).map_err(full)?;
        }
        b'C' => {
            let century = floor_div(&fields.year, 100).0;
            integer(out, &spec, 2, &century, FIXNUM_MAX, FIXNUM_MIN).map_err(full)?;
        }
        b'y' => {
            let year = floor_div(&fields.year, 100).1;
            number(out, &spec, b'0', 2, year).map_err(full)?;
        }
        b'Y' => year(out, &spec, &fields.year).map_err(full)?,
        b'G' | b'g' => {
            // The year the ISO week belongs to: the next one for a week 1 in December, and
            // the last one for a week 52 or 53 in January.
            let shift = iso_week(fields).1;
            let iso_year =
                fields.year.add(&Int::from(shift)).unwrap_or_else(|_| fields.year.clone());
            if directive == b'G' {
                year(out, &spec, &iso_year).map_err(full)?;
            } else {
                number(out, &spec, b'0', 2, floor_div(&iso_year, 100).1).map_err(full)?;
            }
        }
        b'z' => zone_offset(moment, &spec, out).map_err(full)?,
        b'L' | b'N' => {
            // Flags do not apply: a width is how many digits of the fraction are written.
            let default = if directive == b'L' { 3 } else { 9 };
            let width = if spec.precision <= 0 { default } else { spec.precision };
            let width = usize::try_from(width).unwrap_or(0);
            out.needs(width).map_err(full)?;
            let nanos = format!("{:09}", moment.nanos);
            let digits = nanos.bytes().chain(moment.finer.bytes()).take(width);
            let from = out.bytes.len();
            out.bytes.extend(digits);
            let written = out.bytes.len().saturating_sub(from);
            out.pad(b'0', width.saturating_sub(written));
        }
        _ => return Ok(None),
    }
    Ok(Some(Piece::Done))
}

/// `%Y` and `%G`: four digits at least, and a fifth place for the sign of a year before 0.
fn year(out: &mut Out, spec: &Spec, year: &Int) -> Result<(), Full> {
    match year.as_i64().filter(|year| (FIXNUM_MIN..=FIXNUM_MAX).contains(year)) {
        Some(small) => number(out, spec, b'0', if small >= 0 { 4 } else { 5 }, small),
        None => big(out, spec, 4, year),
    }
}

/// Ruby's `FMTV` for a number padded with zeros by default: C's `printf` when the value is
/// between `min` and `max`, and Ruby's own digits beyond.
fn integer(
    out: &mut Out,
    spec: &Spec,
    default_width: i64,
    value: &Int,
    max: i64,
    min: i64,
) -> Result<(), Full> {
    match value.as_i64().filter(|value| (min..=max).contains(value)) {
        Some(small) => number(out, spec, b'0', default_width, small),
        None => big(out, spec, default_width, value),
    }
}

/// Ruby's `FMT`: C's `%0*ld` or `%*ld`. Zeros follow the sign, and spaces precede it.
fn number(
    out: &mut Out,
    spec: &Spec,
    default_pad: u8,
    default_width: i64,
    value: i64,
) -> Result<(), Full> {
    let width = spec.width(default_width);
    out.needs(width)?;
    let digits = value.unsigned_abs().to_string();
    let sign: &[u8] = if value < 0 { b"-" } else { b"" };
    let padding = width.saturating_sub(digits.len().saturating_add(sign.len()));
    if spec.zeros(default_pad) {
        out.bytes.extend_from_slice(sign);
        out.pad(b'0', padding);
    } else {
        out.pad(b' ', padding);
        out.bytes.extend_from_slice(sign);
    }
    out.bytes.extend_from_slice(digits.as_bytes());
    out.settle();
    Ok(())
}

/// Ruby's `FMTV` for an integer past the small ones: the padding comes first, before a sign
/// too.
fn big(out: &mut Out, spec: &Spec, default_width: i64, value: &Int) -> Result<(), Full> {
    let mut spec = *spec;
    spec.precision = i64::try_from(spec.width(default_width)).unwrap_or(i64::MAX);
    if spec.padding == 0 {
        spec.padding = b'0';
    }
    let digits = value.to_string();
    out.fill(&spec, digits.len())?;
    out.bytes.extend_from_slice(digits.as_bytes());
    Ok(())
}

/// `%z` and its colons: `+hhmm`, `+hh:mm`, `+hh:mm:ss`, and with three colons the shortest
/// of them that loses nothing.
fn zone_offset(moment: &Moment, spec: &Spec, out: &mut Out) -> Result<(), Full> {
    let offset = if moment.utc { 0 } else { moment.offset };
    // `%-z` of a UTC time is `-0000`: no zone is known.
    let negative = offset < 0 || (moment.utc && spec.left);
    let offset = offset.unsigned_abs();
    let (hours, minutes, seconds) = (offset / 3600, offset % 3600 / 60, offset % 60);
    let precision = spec.precision;
    let narrowed = |limit: i64, taken: i64| {
        if precision <= limit { 2 } else { precision.saturating_sub(taken) }
    };
    // How many digits the hours get, and how many bytes follow them.
    let (hour_digits, room) = match spec.colons {
        0 => (narrowed(5, 3), 3),
        1 => (narrowed(6, 4), 4),
        2 => (narrowed(9, 7), 7),
        _ if offset % 3600 == 0 => (narrowed(3, 1), 3),
        _ if offset % 60 == 0 => (narrowed(6, 4), 4),
        _ => (narrowed(9, 7), 9),
    };
    let hour_digits = usize::try_from(hour_digits).unwrap_or(2);
    out.needs(hour_digits.saturating_add(room))?;
    let digits = hours.to_string();
    let padding = hour_digits.saturating_sub(digits.len());
    // C's `%+*ld` under `_`, where spaces precede the sign, and `%+.*ld` else.
    if spec.padding == b' ' {
        out.pad(b' ', padding);
        out.bytes.push(if negative { b'-' } else { b'+' });
    } else {
        out.bytes.push(if negative { b'-' } else { b'+' });
        out.pad(b'0', padding);
    }
    out.bytes.extend_from_slice(digits.as_bytes());
    if spec.colons == 3 && minutes == 0 && seconds == 0 {
        return Ok(());
    }
    if spec.colons >= 1 {
        out.bytes.push(b':');
    }
    out.bytes.extend_from_slice(format!("{minutes:02}").as_bytes());
    if spec.colons == 3 && seconds == 0 {
        return Ok(());
    }
    if spec.colons >= 2 {
        out.bytes.push(b':');
        out.bytes.extend_from_slice(format!("{seconds:02}").as_bytes());
    }
    Ok(())
}

/// Ruby's `div` and `%` by a small positive number: the quotient rounded down, and a
/// remainder that is never negative.
fn floor_div(value: &Int, by: i64) -> (Int, i64) {
    match value.div_mod_floor(&Int::from(by)) {
        Ok((quotient, remainder)) => (quotient, remainder.as_i64().unwrap_or(0)),
        Err(_) => (Int::ZERO, 0),
    }
}

/// `%U` and `%W`: the week of the year, from 0, where the week starts on Sunday or Monday.
fn week(yday: u32, wday: u32, monday_first: bool) -> u32 {
    let wday = if monday_first { wday.saturating_add(6) % 7 } else { wday };
    yday.saturating_sub(1).saturating_add(7).saturating_sub(wday) / 7
}

/// The ISO 8601 week, and how the year it belongs to differs from the calendar year.
fn iso_week(fields: &Fields) -> (u32, i64) {
    let year = floor_div(&fields.year, 400).1;
    let week = iso_week_of(year, fields.mon, fields.mday, fields.wday, fields.yday, true);
    let shift = match fields.mon {
        12 if week == 1 => 1,
        1 if week >= 52 => -1,
        _ => 0,
    };
    (week, shift)
}

/// Ruby's `iso8601wknum`. The week that holds January 1 is week 1 when four or more of its
/// days are in the new year, and else the last week of the year before.
fn iso_week_of(year: i64, mon: u32, mday: u32, wday: u32, yday: u32, look_back: bool) -> u32 {
    let yday0 = yday.saturating_sub(1);
    let number = week(yday, wday, true);
    // The weekday of January 1.
    let january1 = wday.saturating_add(7).saturating_sub(yday0 % 7) % 7;
    let number = match january1 {
        1 => number,
        2..=4 => number.saturating_add(1),
        _ if number == 0 && look_back => {
            // The week of December 31 of the year before. That day is never in a week 0,
            // so this looks back once.
            let before = year.saturating_sub(1);
            let leap = (before % 4 == 0 && before % 100 != 0) || before % 400 == 0;
            let last_wday = january1.saturating_add(6) % 7;
            iso_week_of(before, 12, 31, last_wday, if leap { 366 } else { 365 }, false)
        }
        _ => number,
    };
    // The last days of December can belong to week 1 of the next year.
    let next_year = mon == 12 && matches!((wday, mday), (1, 29..=31) | (2, 30..=31) | (3, 31));
    if next_year { 1 } else { number }
}
