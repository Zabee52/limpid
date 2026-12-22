use std::cmp::Ordering;
use std::fmt;
use std::ops::RangeInclusive;
use std::sync::Arc;

use crate::legacy::render::Cx;
use crate::legacy::{Error, Value, escape_html};

type Run = fn(&mut Cx, Value, &[Value]) -> Result<Value, Error>;

#[derive(Clone, Copy)]
pub(crate) struct Filter {
    name: &'static str,
    pub run: Run,
}

impl fmt::Debug for Filter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

/// The filter and how many arguments it takes. No filter takes more than two.
pub(crate) fn find(name: &str) -> Option<(Filter, RangeInclusive<usize>)> {
    let (name, args, run) = LIST.iter().find(|(n, ..)| *n == name)?;
    Some((Filter { name, run: *run }, args.clone()))
}

const LIST: &[(&str, RangeInclusive<usize>, Run)] = &[
    ("raw", 0..=0, |cx, v, _| Ok(Value::Safe(text(cx, &v)?))),
    ("escape", 0..=0, |cx, v, _| {
        let safe = matches!(v, Value::Safe(_));
        let s = text(cx, &v)?;
        Ok(Value::Safe(if safe { s } else { escaped(&s).into() }))
    }),
    ("money", 0..=0, |cx, v, _| {
        let n = number(&v)?;
        Ok(Value::str(cx.host().money(n.as_f64().round() as i64)))
    }),
    ("default", 1..=1, |_, v, a| {
        let missing = !v.truthy() || v.is_empty();
        Ok(if missing { a[0].clone() } else { v })
    }),
    ("size", 0..=0, |_, v, _| {
        Ok(Value::Int(match &v {
            Value::Str(s) | Value::Safe(s) => s.chars().count(),
            Value::Array(a) => a.len(),
            Value::Object(o) => o.len(),
            _ => 0,
        } as i64))
    }),
    // Text
    ("append", 1..=1, |cx, v, a| join_text(cx, &v, &a[0])),
    ("prepend", 1..=1, |cx, v, a| join_text(cx, &a[0], &v)),
    ("upcase", 0..=0, |cx, v, _| Ok(Value::str(text(cx, &v)?.to_uppercase()))),
    ("downcase", 0..=0, |cx, v, _| Ok(Value::str(text(cx, &v)?.to_lowercase()))),
    ("capitalize", 0..=0, |cx, v, _| {
        let s = text(cx, &v)?;
        let mut c = s.chars();
        let first = c.next().map(|c| c.to_uppercase().to_string()).unwrap_or_default();
        Ok(Value::str(first + &c.as_str().to_lowercase()))
    }),
    ("strip", 0..=0, |cx, v, _| {
        let s: Arc<str> = text(cx, &v)?.trim().into();
        Ok(if matches!(v, Value::Safe(_)) { Value::Safe(s) } else { Value::Str(s) })
    }),
    ("replace", 2..=2, |cx, v, a| replace(cx, &v, &a[0], &a[1])),
    ("remove", 1..=1, |cx, v, a| replace(cx, &v, &a[0], &Value::Nil)),
    ("truncate", 1..=2, |cx, v, a| {
        let s = text(cx, &v)?;
        let tail = if a.len() > 1 { text(cx, &a[1])? } else { "...".into() };
        let max = whole(&a[0])?.max(0) as usize;
        if s.chars().count() <= max {
            return Ok(Value::Str(s));
        }
        let keep = max.saturating_sub(tail.chars().count());
        Ok(Value::str(s.chars().take(keep).chain(tail.chars()).collect::<String>()))
    }),
    ("split", 1..=1, |cx, v, a| {
        let (s, by) = (text(cx, &v)?, text(cx, &a[0])?);
        let parts: Vec<Value> = if s.is_empty() {
            Vec::new()
        } else if by.is_empty() {
            cx.charge(s.len())?;
            s.chars().map(|c| Value::str(c.encode_utf8(&mut [0; 4]))).collect()
        } else {
            cx.charge(s.matches(&*by).count())?;
            s.split(&*by).map(Value::str).collect()
        };
        Ok(Value::array(parts))
    }),
    ("newline_to_br", 0..=0, |cx, v, _| {
        let s = text(cx, &v)?;
        let html = if matches!(v, Value::Safe(_)) { s.to_string() } else { escaped(&s) };
        Ok(Value::Safe(html.replace('\n', "<br>\n").into()))
    }),
    ("handleize", 0..=0, |cx, v, _| {
        let s = text(cx, &v)?.to_lowercase();
        let words = s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty());
        Ok(Value::str(words.collect::<Vec<_>>().join("-")))
    }),
    ("asset_url", 0..=0, |cx, v, _| Ok(Value::str(format!("/assets/{}", text(cx, &v)?)))),
    // Numbers
    ("plus", 1..=1, |_, v, a| math(&v, &a[0], i64::checked_add, |a, b| a + b)),
    ("minus", 1..=1, |_, v, a| math(&v, &a[0], i64::checked_sub, |a, b| a - b)),
    ("times", 1..=1, |_, v, a| math(&v, &a[0], i64::checked_mul, |a, b| a * b)),
    ("divided_by", 1..=1, |_, v, a| {
        nonzero(&a[0])?;
        math(&v, &a[0], floor_div, |a, b| a / b)
    }),
    ("modulo", 1..=1, |_, v, a| {
        nonzero(&a[0])?;
        let int = |a: i64, b: i64| a.checked_sub(floor_div(a, b)?.checked_mul(b)?);
        math(&v, &a[0], int, |a, b| a - b * (a / b).floor())
    }),
    ("at_least", 1..=1, |_, v, a| math(&v, &a[0], |a, b| Some(a.max(b)), f64::max)),
    ("at_most", 1..=1, |_, v, a| math(&v, &a[0], |a, b| Some(a.min(b)), f64::min)),
    ("abs", 0..=0, |_, v, _| math(&v, &Value::Int(0), |a, _| a.checked_abs(), |a, _| a.abs())),
    ("ceil", 0..=0, |_, v, _| Ok(Value::Int(number(&v)?.as_f64().ceil() as i64))),
    ("floor", 0..=0, |_, v, _| Ok(Value::Int(number(&v)?.as_f64().floor() as i64))),
    ("round", 0..=1, |_, v, a| {
        let places = a.first().map(whole).transpose()?.unwrap_or(0).clamp(0, 10);
        let n = number(&v)?.as_f64();
        if places == 0 {
            return Ok(Value::Int(n.round() as i64));
        }
        let scale = 10f64.powi(places as i32);
        Ok(Value::Float((n * scale).round() / scale))
    }),
    // Lists
    ("first", 0..=0, |_, v, _| Ok(edge(&v, <[Value]>::first))),
    ("last", 0..=0, |_, v, _| Ok(edge(&v, <[Value]>::last))),
    ("join", 0..=1, |cx, v, a| {
        let Value::Array(items) = &v else { return Ok(v) };
        let sep = if a.is_empty() { " ".into() } else { text(cx, &a[0])? };
        cx.charge(items.len())?;
        let mut out = String::new();
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                if out.len() + sep.len() > cx.value_cap() {
                    return Err(Error::limit("size"));
                }
                out.push_str(&sep);
            }
            item.write_text(&mut out, cx.value_cap())?;
        }
        Ok(Value::str(out))
    }),
    ("reverse", 0..=0, |cx, v, _| {
        list(cx, &v).map(|l| Value::array(l.iter().rev().cloned().collect()))
    }),
    ("concat", 1..=1, |cx, v, a| {
        let (x, y) = (list(cx, &v)?, list(cx, &a[0])?);
        if x.len() + y.len() > cx.value_cap() {
            return Err(Error::limit("size"));
        }
        Ok(Value::array(x.iter().chain(y.iter()).cloned().collect()))
    }),
    ("map", 1..=1, |cx, v, a| {
        let items = list(cx, &v)?;
        Ok(Value::array(items.iter().map(|i| field(i, &a[0])).collect()))
    }),
    ("where", 1..=2, |cx, v, a| {
        let keep = |i: &&Value| match a.get(1) {
            Some(want) => field(i, &a[0]).same(want),
            None => field(i, &a[0]).truthy(),
        };
        let items = list(cx, &v)?;
        Ok(Value::array(items.iter().filter(keep).cloned().collect()))
    }),
    ("sort", 0..=1, |cx, v, a| {
        let items = list(cx, &v)?;
        // Sorting compares more than once per item, so it costs more than a walk.
        cx.charge(items.len().saturating_mul(4))?;
        let key = |v: &Value| if a.is_empty() { v.clone() } else { field(v, &a[0]) };
        let mut keyed: Vec<_> = items.iter().map(|i| (key(i), i.clone())).collect();
        keyed.sort_by(|(x, _), (y, _)| rank(x).cmp(&rank(y)).then(total(x, y)));
        Ok(Value::array(keyed.into_iter().map(|(_, v)| v).collect()))
    }),
    ("uniq", 0..=0, |cx, v, _| {
        let mut out: Vec<Value> = Vec::new();
        for item in list(cx, &v)?.iter() {
            cx.charge(out.len())?;
            if !out.iter().any(|o| o.same(item)) {
                out.push(item.clone());
            }
        }
        Ok(Value::array(out))
    }),
];

fn text(cx: &mut Cx, v: &Value) -> Result<Arc<str>, Error> {
    if let Value::Str(s) | Value::Safe(s) = v {
        cx.charge(s.len() / 256)?;
        return Ok(s.clone());
    }
    let mut out = String::new();
    v.write_text(&mut out, cx.value_cap())?;
    Ok(out.into())
}

fn escaped(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    escape_html(s, &mut out);
    out
}

/// Joining HTML with plain text escapes the plain side, so the result stays safe.
fn join_text(cx: &mut Cx, a: &Value, b: &Value) -> Result<Value, Error> {
    let safe = matches!(a, Value::Safe(_)) || matches!(b, Value::Safe(_));
    let mut out = String::new();
    for v in [a, b] {
        let s = text(cx, v)?;
        if out.len() + s.len() > cx.value_cap() {
            return Err(Error::limit("size"));
        }
        if safe && !matches!(v, Value::Safe(_)) {
            escape_html(&s, &mut out);
        } else {
            out.push_str(&s);
        }
    }
    Ok(if safe { Value::Safe(out.into()) } else { Value::Str(out.into()) })
}

fn replace(cx: &mut Cx, v: &Value, from: &Value, to: &Value) -> Result<Value, Error> {
    let (s, from, to) = (text(cx, v)?, text(cx, from)?, text(cx, to)?);
    if from.is_empty() {
        return Ok(Value::Str(s));
    }
    // Sized first: one call could otherwise turn two small strings into a huge one.
    let hits = s.matches(&*from).count();
    if s.len().saturating_add(hits.saturating_mul(to.len())) > cx.value_cap() {
        return Err(Error::limit("size"));
    }
    Ok(Value::str(s.replace(&*from, &to)))
}

fn list(cx: &mut Cx, v: &Value) -> Result<Arc<Vec<Value>>, Error> {
    match v {
        Value::Array(a) => {
            cx.charge(a.len())?;
            Ok(a.clone())
        }
        Value::Nil => Ok(Arc::default()),
        other => Ok(Arc::new(vec![other.clone()])),
    }
}

fn edge(v: &Value, pick: fn(&[Value]) -> Option<&Value>) -> Value {
    match v {
        Value::Array(a) => pick(a).cloned().unwrap_or_default(),
        _ => Value::Nil,
    }
}

fn field(v: &Value, key: &Value) -> Value {
    match (v, key.as_str()) {
        (Value::Object(o), Some(k)) => o.get(k).cloned().unwrap_or_default(),
        _ => Value::Nil,
    }
}

fn rank(v: &Value) -> u8 {
    match v {
        Value::Int(_) | Value::Float(_) => 0,
        Value::Str(_) | Value::Safe(_) => 1,
        _ => 2,
    }
}

fn total(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Float(a), Value::Float(b)) => a.total_cmp(b),
        _ => a.order(b).unwrap_or(Ordering::Equal),
    }
}

#[derive(Clone, Copy)]
enum Number {
    Int(i64),
    Float(f64),
}

impl Number {
    fn as_f64(self) -> f64 {
        match self {
            Number::Int(n) => n as f64,
            Number::Float(n) => n,
        }
    }
}

fn number(v: &Value) -> Result<Number, Error> {
    match v {
        Value::Nil => Ok(Number::Int(0)),
        Value::Int(n) => Ok(Number::Int(*n)),
        Value::Float(n) => Ok(Number::Float(*n)),
        Value::Str(s) | Value::Safe(s) => {
            let s = s.trim();
            let int = s.parse().map(Number::Int).ok();
            int.or_else(|| s.parse().map(Number::Float).ok())
                .ok_or_else(|| Error::render("expected a number"))
        }
        _ => Err(Error::render("expected a number")),
    }
}

fn whole(v: &Value) -> Result<i64, Error> {
    number(v).map(|n| n.as_f64() as i64)
}

fn nonzero(v: &Value) -> Result<(), Error> {
    if number(v)?.as_f64() == 0.0 { Err(Error::render("divided by zero")) } else { Ok(()) }
}

fn floor_div(a: i64, b: i64) -> Option<i64> {
    let q = a.checked_div(b)?;
    Some(if a % b != 0 && (a < 0) != (b < 0) { q - 1 } else { q })
}

/// Whole numbers stay whole, and become a float only when they overflow.
fn math(
    a: &Value,
    b: &Value,
    int: fn(i64, i64) -> Option<i64>,
    float: fn(f64, f64) -> f64,
) -> Result<Value, Error> {
    let (a, b) = (number(a)?, number(b)?);
    if let (Number::Int(x), Number::Int(y)) = (a, b)
        && let Some(n) = int(x, y)
    {
        return Ok(Value::Int(n));
    }
    Ok(Value::Float(float(a.as_f64(), b.as_f64())))
}
