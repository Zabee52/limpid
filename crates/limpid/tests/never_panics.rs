//! Whatever the template, parsing and rendering return: a result or an error, never a panic,
//! a stack overflow or a hang.
//!
//! The templates are random soup over Liquid's alphabet, mutations of a corpus that uses every
//! standard tag, well-formed templates that put every standard tag and filter over operands
//! and arguments they were not written for, and shapes built to nest or repeat without end.
//! The generator is seeded, so a failure names a template that fails again.
//!
//! The tests with a time limit hold what must be read once to being read once: markup, the
//! text a string filter is given, and the digits of an integer.

// Tests assert with unwrap and index what they just built.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::string_slice,
    clippy::arithmetic_side_effects
)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use limpid::{
    Context, Date, Encoding, Environment, Error, Limits, Object, ParseMode, ParseOptions,
    RenderMode, RenderOptions, Str, Time, Value,
};

/// Templates that use every standard tag and the edges of the value model.
const CORPUS: &[&str] = &[
    "Hello {{ name | upcase }}!",
    "{% assign x = items | first %}{{ x }}{% echo x | plus: 1 %}",
    "{% if a == b and c or d contains 'x' %}1{% elsif a > 1 %}2{% else %}3{% endif %}",
    "{% unless a %}no{% else %}yes{% endunless %}",
    "{% case x %}{% when 1, 2 or 3 %}low{% when 'a' %}a{% else %}other{% endcase %}",
    "{% for i in (1..5) reversed limit: 3 offset: 1 %}{{ forloop.index }}{{ i }}{% else %}none{% endfor %}",
    "{% for item in items %}{% if forloop.first %}{% continue %}{% endif %}{{ item }}{% break %}{% endfor %}",
    "{% for a in items %}{% for b in items %}{{ forloop.parentloop.index }}{% endfor %}{% endfor %}",
    "{% raw %}{{ not }} {% parsed %}{% endraw %}",
    "{% comment %} {% if %} {% endcomment %}{% # inline %}",
    "{% liquid\n assign y = 2\n if y > 1\n echo y\n endif\n for i in (1..2)\n echo i\n endfor %}",
    "{% increment n %}{% increment n %}{% decrement n %}{{ n }}",
    "{% capture c %}a{{ 1 | plus: 2 }}b{% endcapture %}{{ c | size }}",
    "{% include 'a' %}{% include 'card' with product as p %}{% include 'card' for items %}",
    "{% render 'card', title: name %}{% render 'card' with product %}{% render 'loop' for items as item %}",
    "{{- name -}} {%- if true -%} x {%- endif -%}",
    "{{ product.title }}{{ product['price'] }}{{ items[0] }}{{ items[-1] }}{{ items.size }}{{ hash.first }}",
    "{{ self.name }}{{ self['name'] }}{{ nil }}{{ true }}{{ 1.5 }}{{ -3 }}{{ 'a' }}{{ \"b\" }}{{ (1..3) }}",
    "{{ 1 | divided_by: 0 }}{{ big | times: big }}{{ nan | plus: 1 }}{{ name | append: bytes }}",
    "{{ name | default: 'x', allow_false: true }}{{ items | join: ', ' }}{{ name | escape }}{{ x | nope: 1 }}",
    "{% cycle 'a', 'b' %}{% tablerow i in items cols: 2 %}{{ i }}{% endtablerow %}{% ifchanged %}x{% endifchanged %}",
    "{% doc %}text{% enddoc %}{% render 'self' %}{% include 'self' %}",
    "{% cycle name: items, hash, (1..n) %}{% cycle (1..n), 'a' %}{% cycle x, nil, 1.5 %}{% cycle 'a': %}",
    "{% for i in items %}{% ifchanged %}{{ i }}{% ifchanged %}{% break %}{% endifchanged %}{% endifchanged %}{% endfor %}",
    "{% doc %}{% if %}{{ {% raw %}{% enddoc %}{% doc %}{% doc %}{% enddoc %}",
];

/// Pieces a random template is made of.
const ALPHABET: &[&str] = &[
    "{{",
    "}}",
    "{%",
    "%}",
    "{%-",
    "-%}",
    "{{-",
    "-}}",
    "{",
    "}",
    "%",
    "-",
    " ",
    "\n",
    "\t",
    "|",
    ":",
    ",",
    ".",
    "[",
    "]",
    "(",
    ")",
    "..",
    "=",
    "==",
    "!=",
    "<>",
    "<",
    ">",
    "<=",
    ">=",
    "'",
    "\"",
    "#",
    "\\",
    "\0",
    "é",
    "日本",
    "\u{2028}",
    "a",
    "name",
    "items",
    "product",
    "self",
    "forloop",
    "nil",
    "true",
    "false",
    "empty",
    "blank",
    "0",
    "1",
    "-1",
    "1.5",
    "99999999999999999999",
    "1e5",
    "and",
    "or",
    "contains",
    "not",
    "if",
    "elsif",
    "else",
    "endif",
    "unless",
    "endunless",
    "case",
    "when",
    "endcase",
    "for",
    "in",
    "endfor",
    "break",
    "continue",
    "reversed",
    "limit",
    "offset",
    "assign",
    "echo",
    "capture",
    "endcapture",
    "increment",
    "decrement",
    "raw",
    "endraw",
    "comment",
    "endcomment",
    "liquid",
    "include",
    "render",
    "with",
    "as",
    "cycle",
    "tablerow",
    "endtablerow",
    "upcase",
    "plus",
    "size",
    "first",
    "default",
    "join",
    "append",
    "divided_by",
    "'card'",
    "'a'",
];

/// A small seeded generator: xorshift64*.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, bound: usize) -> usize {
        (self.next() % bound.max(1) as u64) as usize
    }

    fn pick<'a>(&mut self, items: &[&'a str]) -> &'a str {
        items[self.below(items.len())]
    }
}

fn soup(random: &mut Random) -> String {
    (0..random.below(40)).map(|_| random.pick(ALPHABET)).collect()
}

/// A position in `text` that is a character boundary.
fn boundary(random: &mut Random, text: &str) -> usize {
    let mut at = random.below(text.len() + 1);
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn mutate(random: &mut Random, source: &str) -> String {
    let mut text = source.to_string();
    for _ in 0..=random.below(4) {
        let (a, b) = (boundary(random, &text), boundary(random, &text));
        let (from, to) = (a.min(b), a.max(b));
        match random.below(6) {
            0 => text.replace_range(from..to, ""),
            1 => text.insert_str(from, random.pick(ALPHABET)),
            2 => text.replace_range(from..to, random.pick(ALPHABET)),
            3 => {
                let repeated = text[from..to].to_string();
                text.insert_str(to, &repeated);
            }
            4 => text.truncate(from),
            _ => {
                let other = random.pick(CORPUS);
                let cut = boundary(random, other);
                text.insert_str(from, &other[cut..]);
            }
        }
    }
    text
}

const OPERANDS: &[&str] = &[
    "name",
    "items",
    "product",
    "product.title",
    "product['price']",
    "a",
    "a.b.c",
    "a.broken",
    "a.missing.x",
    "items[0]",
    "items[-1]",
    "items[x]",
    "items.size",
    "hash",
    "hash.first",
    "nested",
    "big",
    "nan",
    "inf",
    "nzero",
    "least",
    "most",
    "digits",
    "binary",
    "moment",
    "day",
    "bytes",
    "broken_text",
    "c",
    "d",
    "x",
    "undefined",
    "self",
    "self['name']",
    "forloop",
    "forloop.index",
    "forloop.parentloop.last",
    "(1..3)",
    "(x..items.size)",
    "(1..big)",
    "'x'",
    "\"\"",
    "' '",
    "1",
    "-7",
    "2.5",
    "-9223372036854775808",
    "9223372036854775807",
    "nil",
    "true",
    "false",
    "empty",
    "blank",
];

const FILTERS: &[&str] = &[
    "upcase",
    "downcase",
    "size",
    "first",
    "last",
    "escape",
    "join",
    "join: ', '",
    "append: name",
    "append: bytes",
    "plus: 1",
    "minus: big",
    "times: 2.5",
    "times: big",
    "divided_by: 0",
    "divided_by: 0.0",
    "divided_by: x",
    "default: 'none'",
    "default: d, allow_false: true",
    "nope",
    "nope: 1, k: 2",
    "plus",
    "upcase: 1",
];

/// Every standard filter, and one that is none.
const FILTER_NAMES: &[&str] = &[
    "default",
    "base64_encode",
    "base64_decode",
    "base64_url_safe_encode",
    "base64_url_safe_decode",
    "escape",
    "h",
    "escape_once",
    "strip_html",
    "plus",
    "minus",
    "times",
    "divided_by",
    "modulo",
    "abs",
    "round",
    "ceil",
    "floor",
    "at_least",
    "at_most",
    "upcase",
    "downcase",
    "capitalize",
    "append",
    "prepend",
    "strip",
    "lstrip",
    "rstrip",
    "squish",
    "strip_newlines",
    "newline_to_br",
    "replace",
    "replace_first",
    "replace_last",
    "remove",
    "remove_first",
    "remove_last",
    "slice",
    "split",
    "truncate",
    "truncatewords",
    "date",
    "url_encode",
    "url_decode",
    "size",
    "first",
    "last",
    "join",
    "map",
    "reverse",
    "concat",
    "compact",
    "uniq",
    "sort",
    "sort_natural",
    "where",
    "reject",
    "has",
    "find",
    "find_index",
    "sum",
    "nope",
];

/// What a filter may be handed where it expects a number, a text, a list or a property.
const ARGUMENTS: &[&str] = &[
    "nan",
    "inf",
    "nzero",
    "big",
    "least",
    "most",
    "digits",
    "binary",
    "''",
    "' '",
    "'a'",
    "'title'",
    "'%Y-%m-%d %H:%M:%S.%N %z %Z %s %c %10000000Y'",
    "nested",
    "(1..3)",
    "(1..big)",
    "moment",
    "day",
    "name",
    "bytes",
    "broken_text",
    "items",
    "hash",
    "product",
    "a",
    "x",
    "nil",
    "true",
    "empty",
    "0",
    "-1",
    "2.5",
    "1000000000000",
];

const COMPARISONS: &[&str] = &["==", "!=", "<>", "<", ">", "<=", ">=", "contains"];

/// A filter call: one written out above, or any standard filter over any arguments.
fn filter(random: &mut Random) -> String {
    let name = random.pick(FILTER_NAMES);
    let argument = |random: &mut Random| random.pick(ARGUMENTS);
    match random.below(6) {
        0 | 1 => random.pick(FILTERS).to_string(),
        2 => name.to_string(),
        3 => format!("{name}: {}", argument(random)),
        4 => format!("{name}: {}, {}", argument(random), argument(random)),
        _ => format!(
            "{name}: {}, {}: {}",
            argument(random),
            random.pick(&["allow_false", "k"]),
            argument(random)
        ),
    }
}

fn operand(random: &mut Random) -> String {
    let mut text = random.pick(OPERANDS).to_string();
    for _ in 0..random.below(3) {
        text = format!("{text} | {}", filter(random));
    }
    text
}

fn condition(random: &mut Random) -> String {
    let mut text = random.pick(OPERANDS).to_string();
    for _ in 0..random.below(3) {
        match random.below(3) {
            0 => text = format!("{text} {} {}", random.pick(COMPARISONS), random.pick(OPERANDS)),
            1 => text = format!("{text} and {}", random.pick(OPERANDS)),
            _ => text = format!("{text} or {}", random.pick(OPERANDS)),
        }
    }
    text
}

/// A well-formed template, built from every standard tag over random operands.
fn sketch(random: &mut Random, depth: usize) -> String {
    let mut text = String::new();
    for _ in 0..=random.below(3) {
        let inner = |random: &mut Random| {
            if depth < 4 { sketch(random, depth + 1) } else { "x".to_string() }
        };
        let (open, close) = if random.below(5) == 0 { ("{%-", "-%}") } else { ("{%", "%}") };
        let piece = match random.below(21) {
            0 => " text\n ".to_string(),
            1 | 2 => format!("{{{{ {} }}}}", operand(random)),
            3 => format!(
                "{open} if {} {close}{}{open} elsif {} {close}{}{open} else {close}{}{open} endif {close}",
                condition(random),
                inner(random),
                condition(random),
                inner(random),
                inner(random)
            ),
            4 => format!(
                "{open} unless {} {close}{}{open} endunless {close}",
                condition(random),
                inner(random)
            ),
            5 => format!(
                "{open} case {} {close}{open} when {}, {} {close}{}{open} else {close}{}{open} endcase {close}",
                random.pick(OPERANDS),
                random.pick(OPERANDS),
                random.pick(OPERANDS),
                inner(random),
                inner(random)
            ),
            6 => format!(
                "{open} for item in {} {} {close}{}{{{{ item }}}}{open} else {close}none{open} endfor {close}",
                random.pick(OPERANDS),
                random.pick(&[
                    "",
                    "reversed",
                    "limit: 2",
                    "offset: continue",
                    "limit: x offset: 1",
                    "limit: name"
                ]),
                inner(random)
            ),
            7 => format!(
                "{open} assign {} = {} {close}",
                random.pick(&["x", "name", "items", "v"]),
                operand(random)
            ),
            8 => format!(
                "{open} capture v {close}{}{open} endcapture {close}{{{{ v }}}}",
                inner(random)
            ),
            9 => format!("{open} {} n {close}", random.pick(&["increment", "decrement"])),
            10 => format!("{open} echo {} {close}", operand(random)),
            11 => format!(
                "{open} {} {close}",
                random.pick(&[
                    "include 'card'",
                    "include 'card' with product",
                    "include 'card' for items",
                    "include name",
                    "include 'loop', item: x",
                    "include 'bad'",
                    "include 'none'",
                    "render 'card'",
                    "render 'card', title: name, p: product",
                    "render 'card' with product as p",
                    "render 'loop' for items as item",
                    "render 'bad'",
                    "render 'none'",
                ])
            ),
            12 => format!("{open} raw {close}{{{{ {} {open} endraw {close}", random.pick(OPERANDS)),
            13 => format!(
                "{open} comment {close}{}{open} endcomment {close}{open} # note {close}",
                inner(random)
            ),
            14 => format!(
                "{open} liquid\n assign v = {}\n if {}\n echo v\n endif\n for i in {}\n echo i\n break\n endfor {close}",
                operand(random),
                condition(random),
                random.pick(OPERANDS)
            ),
            15 => format!("{open} {} {close}", random.pick(&["break", "continue"])),
            16 => format!(
                "{open} tablerow item in {} cols: {} limit: {} offset: {} {close}{}{{{{ item }}}}{open} endtablerow {close}",
                random.pick(OPERANDS),
                random.pick(OPERANDS),
                random.pick(OPERANDS),
                random.pick(OPERANDS),
                inner(random)
            ),
            17 => format!(
                "{open} tablerow item in {} {close}{{{{ tablerowloop.col }}}}{open} endtablerow {close}",
                random.pick(OPERANDS)
            ),
            18 => format!(
                "{open} cycle {}{}, {} {close}",
                random.pick(&["", "name: ", "nested: ", "x: ", "moment: ", "nan: ", "'g': "]),
                random.pick(OPERANDS),
                random.pick(OPERANDS)
            ),
            19 => format!(
                "{open} ifchanged {close}{}{{{{ {} }}}}{open} endifchanged {close}",
                inner(random),
                random.pick(OPERANDS)
            ),
            _ => format!("{{{{- {} -}}}}", operand(random)),
        };
        text.push_str(&piece);
    }
    text
}

/// Shapes that nest or repeat far beyond what a recursive walk could take on its stack.
fn stress() -> Vec<String> {
    let deep = 20_000;
    vec![
        "{% if true %}".repeat(deep),
        format!("{}x{}", "{% if true %}".repeat(deep), "{% endif %}".repeat(deep)),
        format!("{}x{}", "{% for i in (1..2) %}".repeat(150), "{% endfor %}".repeat(150)),
        format!("{{{{ a{} }}}}", "[a".repeat(deep)),
        format!("{{{{ a{}{} }}}}", "[a".repeat(deep), "]".repeat(deep)),
        format!("{{{{ {}1{} }}}}", "(".repeat(deep), ")".repeat(deep)),
        format!("{{{{ {}1..2{} }}}}", "(1..".repeat(deep), ")".repeat(deep)),
        format!("{{{{ a{} }}}}", ".b".repeat(deep)),
        format!("{{{{ a{} }}}}", " | upcase".repeat(deep)),
        format!("{{% if a{} %}}x{{% endif %}}", " and a".repeat(deep)),
        format!("{{% if a{} %}}x{{% endif %}}", " or a == 1".repeat(deep)),
        format!("{{% liquid {}%}}", "liquid ".repeat(deep)),
        format!("{{% liquid\n{}%}}", "if true\n".repeat(deep)),
        format!("{{% case 1 %}}{}{{% endcase %}}", "{% when 1 %}a".repeat(deep)),
        format!("{{% if a %}}{}{{% endif %}}", "{% elsif a %}a".repeat(deep)),
        "{% raw %}".repeat(deep),
        "{% comment %}".repeat(deep),
        "{{".repeat(deep),
        "{%".repeat(deep),
        "{% assign a = a | append: a %}".repeat(64),
        "{% capture a %}{{ a }}{{ a }}x{% endcapture %}".repeat(64),
        "{% for i in (1..1000000000) %}{% for j in (1..1000000000) %}x{% endfor %}{% endfor %}"
            .to_string(),
        "{{ (1..1000000000000000000000) | join: ',' }}{{ (1..100000000) | first }}".to_string(),
        "{% include 'deep' %}{% render 'deep' %}{% include 'self' %}{% render 'self' %}"
            .to_string(),
        "{% assign nested = items %}".to_string()
            + &"{% assign nested = nested | default: nested %}".repeat(500),
    ]
}

/// A host object whose every key holds another one, so a lookup can go on forever.
#[derive(Debug)]
struct Bottomless;

impl Object for Bottomless {
    fn get(&self, key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        match key.as_str().and_then(Str::as_str) {
            Some("broken") => Err(Error::internal("the host object failed")),
            Some("missing") => Ok(None),
            _ => Ok(Some(Value::object(Bottomless))),
        }
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("bottomless"))
    }
}

fn globals() -> Value {
    let product = Value::hash([("title", Value::str("Teapot")), ("price", Value::from(1250))]);
    let mut nested = Value::array([Value::from(1)]);
    for _ in 0..1000 {
        nested = Value::array([nested]);
    }
    Value::hash([
        ("name", Value::str("wörld")),
        ("a", Value::object(Bottomless)),
        ("b", Value::from(2)),
        ("c", Value::Nil),
        ("d", Value::str("xyz")),
        ("x", Value::from(1)),
        (
            "items",
            Value::array([
                Value::from(1),
                Value::str("two"),
                Value::Float(3.5),
                product.clone(),
                Value::Nil,
            ]),
        ),
        ("product", product),
        (
            "hash",
            Value::hash([(Value::from(1), Value::symbol("one")), (Value::Nil, Value::range(1, 3))]),
        ),
        ("big", Value::Int(limpid::Int::parse("123456789012345678901234567890").unwrap())),
        ("nan", Value::Float(f64::NAN)),
        ("inf", Value::Float(f64::NEG_INFINITY)),
        ("nzero", Value::Float(-0.0)),
        ("least", Value::from(i64::MIN)),
        ("most", Value::from(i64::MAX)),
        // More digits than an integer here may have, and an integer of thousands of bits.
        ("digits", Value::str("7".repeat(12_000))),
        ("binary", Value::str(format!("0b{}", "1".repeat(4096)))),
        ("moment", Time::at(1_704_067_318, 500_000_000, 32_400).with_zone("KST").into()),
        ("day", Date::new(2001, 2, 3).unwrap().into()),
        ("bytes", Value::Str(Str::from_bytes(vec![0xff, 0xfe, b'a'], Encoding::Binary))),
        ("broken_text", Value::Str(Str::from_bytes(vec![b'a', 0xc3], Encoding::Utf8))),
        ("nested", nested),
    ])
}

fn partials() -> HashMap<String, String> {
    HashMap::from(
        [
            ("a", "{{ name }}{% include 'card' %}"),
            ("card", "[{{ title }}{{ p.title }}{{ card }}{% increment n %}]"),
            ("loop", "{{ item }}{{ forloop.index }}{% break %}"),
            ("self", "{% include 'self' %}"),
            ("deep", "{% render 'deep' %}"),
            ("bad", "{% if %}"),
        ]
        .map(|(name, source)| (name.to_string(), source.to_string())),
    )
}

/// Parses and renders one template every way a host can ask for.
fn exercise(
    env: &Environment,
    source: &str,
    globals: &Value,
    partials: &Arc<HashMap<String, String>>,
) {
    for mode in [ParseMode::Strict2, ParseMode::Strict] {
        let options = ParseOptions {
            mode,
            line_numbers: mode == ParseMode::Strict2,
            ..ParseOptions::default()
        };
        let Ok(template) = env.parse(source, &options) else { continue };
        for (render_mode, strict) in [(RenderMode::Inline, false), (RenderMode::Raise, true)] {
            let options = RenderOptions {
                mode: render_mode,
                strict_variables: strict,
                strict_filters: strict,
                // The generated templates reach the rules ActiveSupport changes both ways, and
                // each way in both render modes: one parse mode has the option on in raise
                // mode, the other in inline mode, where a render goes on past an error.
                active_support: strict != (mode == ParseMode::Strict),
                limits: Limits {
                    render_score: Some(20_000),
                    render_length: Some(1 << 20),
                    assign_score: Some(1 << 20),
                    ..Limits::default()
                },
                partials: Some(partials.clone()),
                ..RenderOptions::default()
            };
            if let Err(error) = template.render(globals, options) {
                let cause = error.cause().unwrap_or_default();
                assert!(!cause.starts_with(limpid::RENDER_PANICKED), "{cause}");
            }
        }
    }
}

/// Runs `cases` on a thread with a small stack and fails when one panics, overflows that
/// stack, or takes longer than any template here could.
fn run(cases: impl FnOnce(&mut dyn FnMut(&str)) + Send + 'static) {
    let current = Arc::new(Mutex::new(String::new()));
    let done = Arc::new(AtomicU64::new(0));
    let (watched, counted) = (current.clone(), done.clone());
    let worker = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            let env = Environment::builder().build();
            let globals = globals();
            let partials = Arc::new(partials());
            cases(&mut |source: &str| {
                *watched.lock().unwrap() = source.to_string();
                exercise(&env, source, &globals, &partials);
                counted.fetch_add(1, Ordering::Relaxed);
            });
        })
        .unwrap();

    let mut last = (0, std::time::Instant::now());
    while !worker.is_finished() {
        std::thread::sleep(Duration::from_millis(20));
        let count = done.load(Ordering::Relaxed);
        if count != last.0 {
            last = (count, std::time::Instant::now());
        }
        let stuck = last.1.elapsed() > Duration::from_secs(60);
        assert!(!stuck, "a template did not return: {:?}", current.lock().unwrap());
    }
    if worker.join().is_err() {
        panic!("a template panicked: {:?}", current.lock().unwrap());
    }
}

#[test]
fn the_corpus_renders() {
    run(|exercise| CORPUS.iter().for_each(|source| exercise(source)));
}

#[test]
fn random_templates_return() {
    run(|exercise| {
        let mut random = Random(0x9e37_79b9_7f4a_7c15);
        for _ in 0..3000 {
            exercise(&soup(&mut random));
        }
    });
}

#[test]
fn mutated_templates_return() {
    run(|exercise| {
        let mut random = Random(0x0123_4567_89ab_cdef);
        for round in 0..3000 {
            let seed = CORPUS[round % CORPUS.len()];
            exercise(&mutate(&mut random, seed));
        }
    });
}

#[test]
fn well_formed_templates_return() {
    run(|exercise| {
        let mut random = Random(0xfeed_face_cafe_beef);
        for _ in 0..3000 {
            exercise(&sketch(&mut random, 0));
        }
    });
}

#[test]
fn endless_nesting_and_repetition_return() {
    run(|exercise| stress().iter().for_each(|source| exercise(source)));
}

/// The globals hold a list nested a thousand levels deep, past every depth the engine stops
/// at. It is still one value: a cycle named by it finds its place at each turn, where a name
/// that never equalled itself would add a group per turn and compare against them all.
#[test]
fn a_value_nested_past_every_cap_is_still_itself() {
    let env = Environment::builder().build();
    let source = "{% for i in (1..20000) %}{% cycle nested: 1, 2 %}{% endfor %}\
        |{% if nested == nested %}eq{% else %}ne{% endif %}|{{ nested | sum }}";
    let started = std::time::Instant::now();
    let template = env.parse(source, &ParseOptions::default()).unwrap();
    let rendered = template.render(&globals(), RenderOptions::default()).unwrap();
    assert_eq!(String::from_utf8(rendered.output).unwrap(), "12".repeat(10_000) + "|eq|1");
    assert!(started.elapsed() < LONG_ENOUGH, "a deeply nested cycle name is slow");
}

/// How much text of one shape the tests below read, and how long it may take. Read once, it
/// takes milliseconds. Read again from each of its characters, it takes minutes.
const LONG: usize = 200_000;
const LONG_ENOUGH: Duration = Duration::from_secs(10);

/// Renders `source` over `globals` and fails when that takes longer than reading once does.
/// The render runs on a thread of its own and is not waited for beyond the limit, so one that
/// never returns fails under its name instead of stalling the tests.
fn render_in_time(env: &Environment, source: &str, globals: &Value, what: &str) -> Vec<u8> {
    let (env, source, globals) = (env.clone(), source.to_string(), globals.clone());
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let template = env.parse(&source, &ParseOptions::default()).unwrap();
        let rendered = template.render(&globals, RenderOptions::default()).unwrap();
        // Nobody listens once the limit has passed.
        let _ = done.send(rendered.output);
    });
    match finished.recv_timeout(LONG_ENOUGH) {
        Ok(output) => output,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            panic!("slow: {what} did not return within {LONG_ENOUGH:?}")
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!("failed: {what}"),
    }
}

/// The filters that search or rewrite text, over `LONG` bytes of one piece: runs a scan can
/// retry over, and a needle that almost matches at every byte.
#[test]
fn the_string_filters_read_long_text_once() {
    let env = Environment::builder().build();
    let filters = [
        "split: ''",
        "split: ' '",
        "split: needle",
        "split: piece",
        "replace: '', '-'",
        "replace: needle, '-'",
        "replace: piece, piece",
        "replace_first: needle, '-'",
        "replace_last: needle, '-'",
        "replace_last: piece, '-'",
        "remove: ''",
        "remove: needle",
        "remove: piece",
        "remove_first: needle",
        "remove_last: needle",
        "truncatewords: 3",
        "truncatewords: 1000000",
        "truncate: 1000",
        "squish",
        "strip",
        "lstrip",
        "rstrip",
        "strip_newlines",
        "newline_to_br",
        "strip_html",
        "escape",
        "escape_once",
        "url_encode",
        "url_decode",
        "base64_encode",
        "capitalize",
        "upcase",
        "slice: -5, 5",
        "append: needle",
        "size",
    ];
    let runs = ["a", " ", "\r", "\n", "\r\n", "é", "日本", "a ", " a", "<", "<a", "&", "&a", "%"];
    for run in runs {
        // The run itself with its last byte changed is what almost matches everywhere.
        let needle = format!("{}b", run.repeat(LONG / 2 / run.len()));
        let globals = Value::hash([
            ("text", Value::str(repeated(run))),
            ("needle", Value::str(needle)),
            ("piece", Value::str(run)),
        ]);
        for filter in filters {
            let source = format!("{{{{ text | {filter} | size }}}}");
            render_in_time(&env, &source, &globals, &format!("{filter} over a run of {run:?}"));
        }
        let source = "{% if text contains needle %}1{% else %}0{% endif %}";
        let found = render_in_time(&env, source, &globals, &format!("contains over {run:?}"));
        assert_eq!(found, b"0");
    }
}

/// Every search for a substring, over megabytes of one byte with a needle half as long that
/// misses at its last byte. `LONG` bytes do not tell a search that reads the haystack once
/// from one that compares the needle again at every byte: that one takes a few tenths of a
/// second there, and minutes here.
#[test]
fn a_search_reads_megabytes_once() {
    const HAYSTACK: usize = 4 << 20;
    let env = Environment::builder().build();
    let text = Value::str("a".repeat(HAYSTACK));
    let globals = Value::hash([
        ("text", text.clone()),
        ("texts", Value::array([text])),
        ("needle", Value::str(format!("{}b", "a".repeat(HAYSTACK / 2)))),
    ]);
    let searches = [
        // `contains`, and the `text[needle]` of a filter that reads a property of a string.
        ("{% if text contains needle %}1{% else %}0{% endif %}", "0"),
        ("{{ texts | map: needle | compact | size }}", "0"),
        ("{{ texts | where: needle | size }}", "0"),
        ("{{ text | split: needle | size }}", "1"),
        ("{{ text | replace: needle, '-' | size }}", "4194304"),
        ("{{ text | replace_first: needle, '-' | size }}", "4194304"),
        ("{{ text | replace_last: needle, '-' | size }}", "4194304"),
        ("{{ text | remove: needle | size }}", "4194304"),
        ("{{ text | remove_first: needle | size }}", "4194304"),
        ("{{ text | remove_last: needle | size }}", "4194304"),
    ];
    for (source, expected) in searches {
        let output = render_in_time(&env, source, &globals, source);
        assert_eq!(String::from_utf8(output).unwrap(), expected, "{source}");
    }
}

/// The `date` filter over `LONG` bytes of one piece, as the format and as the text it reads a
/// time from, and over the longest text the parser reads at all.
#[test]
fn the_date_filter_reads_long_text_once() {
    let env = Environment::builder().build();
    let moment: Value = Time::at(1_704_067_318, 500_000_000, 32_400).with_zone("KST").into();
    let formats = [
        "%", "%Y", "%-", "%0", "%^", "%#", "%:", "%::", "%:::z", "%E", "%O", "%1", "%-1", "a", " ",
        "%%", "%3N", "%c", "%+", "%Z", "%z", "%s", "é", "%é",
    ];
    for run in formats {
        let globals =
            Value::hash([("moment", moment.clone()), ("format", Value::str(repeated(run)))]);
        let what = format!("a format of {run:?}");
        render_in_time(&env, "{{ moment | date: format | size }}", &globals, &what);
    }
    let texts = [
        "1",
        "0",
        " ",
        "a",
        "-",
        ":",
        "/",
        ".",
        ",",
        "+",
        "T",
        "Z",
        "1 ",
        "1-",
        "1:",
        "1/",
        "1.",
        "12:",
        "jan ",
        "mon ",
        "am ",
        "utc ",
        "+09",
        "2024-01-01 ",
        "é",
        "th ",
        "bc ",
        "h1.",
    ];
    for run in texts {
        let globals = Value::hash([("text", Value::str(repeated(run)))]);
        let what = format!("a text of {run:?}");
        render_in_time(&env, "{{ text | date: '%Y-%m-%d %H:%M:%S %z' | size }}", &globals, &what);
        // A text past 128 bytes is given back before a pattern reads it, so the patterns are
        // timed at that length, where each has the most to retry over.
        let longest = run.repeat(128 / run.len());
        let globals = Value::hash([("text", Value::str(longest))]);
        let source = "{% for i in (1..200) %}{{ text | date: '%Y-%m-%d %H:%M:%S %z' | size }}\
            {% endfor %}";
        render_in_time(&env, source, &globals, &format!("200 texts of 128 bytes of {run:?}"));
    }
}

/// An integer as long as integers get, read from text in each radix and divided by one half
/// its length, a hundred times each: the work of a turn is the digits, not their square
/// times a word.
#[test]
fn long_integers_are_read_and_divided_in_time() {
    let env = Environment::builder().build();
    let digit = |index: usize| char::from(b'1' + (index % 9) as u8);
    let globals = Value::hash([
        ("binary", Value::str(format!("0b{}", "1".repeat(32_768)))),
        ("octal", Value::str(format!("0o{}", "7".repeat(11_000)))),
        ("hex", Value::str(format!("0x{}", "f".repeat(8_000)))),
        ("long", Value::str((0..10_000).map(digit).collect::<String>())),
        ("half", Value::str((0..5_000).map(digit).collect::<String>())),
    ]);
    for radix in ["binary", "octal", "hex"] {
        let source =
            format!("{{% for i in (1..100) %}}{{{{ 'abc' | truncate: {radix} }}}}{{% endfor %}}");
        let output = render_in_time(&env, &source, &globals, &format!("reading {radix} digits"));
        assert_eq!(String::from_utf8(output).unwrap(), "abc".repeat(100));
    }
    let source = "{% assign n = long | plus: 0 %}{% assign d = half | plus: 0 %}\
        {% for i in (1..100) %}{% assign q = n | divided_by: d %}{% assign r = n | modulo: d %}{% endfor %}\
        {% assign back = q | times: d | plus: r %}{% if back == n %}same{% endif %} {{ q | size }}";
    let output = render_in_time(&env, source, &globals, "dividing long integers");
    assert_eq!(String::from_utf8(output).unwrap(), "same 2077");
}

fn repeated(piece: &str) -> String {
    piece.repeat(LONG / piece.len())
}

/// Templates in which one tag, one expression or one run of delimiters is `LONG` bytes.
fn long_templates() -> Vec<String> {
    let numbered = |piece: fn(usize) -> String| -> String { (0..LONG / 12).map(piece).collect() };
    let mut templates = Vec::new();
    // What the pattern scanners retry over: runs of one character, and pairs that almost match.
    let runs = [
        "a", "a-", "a.", "(a)", "a:", "a: ", "a:,", "a ", "a, ", "'", "\"", "'a' ", "[", "]", "(",
        "|",
    ];
    for run in runs {
        let long = repeated(run);
        for tag in ["assign", "capture", "case", "include 'a'", "render 'a'", "include", "cycle"] {
            templates.push(format!("{{% {tag} {long} %}}{{% endcapture %}}{{% endcase %}}"));
        }
        templates.push(format!("{{% assign x = {long} %}}"));
        templates.push(format!("{{% assign {long} = 1 %}}"));
        templates.push(format!("{{% case x %}}{{% when {long} %}}{{% endcase %}}"));
        templates.push(format!("{{% for i in {long} %}}{{% endfor %}}"));
        templates.push(format!("{{% for i in x {long} %}}{{% endfor %}}"));
        templates.push(format!("{{% if {long} %}}{{% endif %}}"));
        templates.push(format!("{{% tablerow {long} %}}{{% endtablerow %}}"));
        templates.push(format!("{{% tablerow i in x {long} %}}{{% endtablerow %}}"));
        templates.push(format!("{{% echo {long} %}}"));
        templates.push(format!("{{{{ {long} }}}}"));
        templates.push(format!("{{{{ x | f: {long} }}}}"));
        templates.push(format!("{{{{ a{long} }}}}"));
        templates.push(format!("{{% liquid {long} %}}"));
    }
    templates.push(format!("{{% if {}a %}}{{% endif %}}", repeated("a or ")));
    templates.push(format!("{{{{ a{} }}}}", repeated(" | f")));
    templates.push(format!("{{{{ a{} }}}}", repeated(".b")));
    templates.push(format!("{{{{ a{} }}}}", repeated("[0]")));
    templates.push(format!("{{{{ a | f: {} }}}}", numbered(|n| format!("k{n}: 1, "))));
    templates.push(format!("{{% include 'a' {} %}}", numbered(|n| format!("k{n}: 1, "))));
    templates.push(format!("{{% render 'a', {} %}}", numbered(|n| format!("k{n}: 1, "))));
    templates.push(format!("{{% tablerow i in x {} %}}{{% endtablerow %}}", repeated("cols: 1, ")));
    templates.push(format!("{{% cycle {} 1 %}}", repeated("1, ")));
    templates.push(format!("{{% cycle a: {} 1 %}}", repeated("(1..n), ")));
    templates.push(format!("{{% doc %}}{}", repeated("{% enddo")));
    templates.push(format!("{{% case x %}}{{% when {} 1 %}}{{% endcase %}}", repeated("1, ")));
    templates.push(format!("{{% case x %}}{}{{% endcase %}}", repeated("{% when 1 %}")));
    templates.push(format!("{{% liquid\n{}%}}", repeated("echo a\n")));
    templates.push(format!("{{% raw %}}{}", repeated("{% ")));
    templates.push(format!("{{% comment %}}{}", repeated("{% endcomment")));
    templates.push(format!("{{% # {} %}}", repeated("\n#")));
    // Delimiters that never close.
    for run in ["{%", "{{", "{{ a {% ", "{% a {{ ", "{{ a } ", "{", "}}", "%}", "{%- ", "{{- "] {
        templates.push(repeated(run));
    }
    templates
}

#[test]
fn long_markup_is_read_once() {
    let env = Environment::builder().build();
    for source in long_templates() {
        for mode in [ParseMode::Strict2, ParseMode::Strict] {
            let options = ParseOptions { mode, line_numbers: true, ..ParseOptions::default() };
            let started = std::time::Instant::now();
            let _ = env.parse(&source, &options);
            let shape = source.chars().take(40).collect::<String>();
            assert!(started.elapsed() < LONG_ENOUGH, "slow in {}: {shape:?}...", mode.name());
        }
    }
}

/// The pattern scanners themselves, the ones no tag uses yet included, over the same runs.
#[test]
fn the_pattern_scanners_read_long_text_once() {
    use limpid::syntax::legacy;
    let runs = [
        "a", "a-", "a.", "(a)", "a:", "a: ", "a:,", "a ", "a, ", "a in ", "a  in", "a = ", "'",
        "\"", "'a' ", "'a", "[", "(", "|", ",", " ", "é", "a or ", "with ", "for ", "as ",
    ];
    for run in runs {
        let text = repeated(run);
        let started = std::time::Instant::now();
        let _ = legacy::first_fragment(&text);
        let _ = legacy::first_signature(&text);
        let _ = legacy::assignment(&text);
        let _ = legacy::attributes(&text);
        let _ = legacy::just_attribute(&text);
        let _ = legacy::when_value(&text);
        let _ = legacy::named_cycle(&text);
        let _ = legacy::starts_with_fragment(&text);
        let _ = legacy::partial_markup(&text, false);
        let _ = legacy::partial_markup(&text, true);
        let _ = legacy::tablerow_markup(&text);
        assert!(started.elapsed() < LONG_ENOUGH, "slow on a run of {run:?}");
    }
}
