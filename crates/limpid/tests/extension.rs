//! The crate as a host uses it, through the public API alone. Every extension point is used
//! here at least once: each hook of `Object`, `Filter`, `Tag` and `Node`, `Partials` with both
//! kinds of `Partial`, every way `TagParser` hands out markup and bodies, and what `Context`
//! gives a tag, a filter and an object. A change that breaks one of them from outside the
//! crate fails here.

// Tests assert with unwrap and index what they just built, and one hook panics on purpose.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing, clippy::panic)]

use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};

use limpid::filters::{arg, keyword};
use limpid::syntax::{TokenKind, closing_tag, trims_after};
use limpid::value::{self, to_integer, to_s, truthy};
use limpid::{
    Arity, Body, Condition, Construct, Context, Ended, Environment, Error, ErrorKind, Expr, Filter,
    Grammar, Int, Interrupt, Limits, Node, Object, Output, ParseMode, ParseOptions, Partial,
    Partials, Registers, RenderMode, RenderOptions, Rendered, Str, Tag, TagParser, Template,
    Timestamp, Value, Variable,
};

// A lazy host object: it resolves one key at a time and records each key it was asked for.

type Asked = Arc<Mutex<Vec<String>>>;

#[derive(Debug)]
struct Shop {
    asked: Asked,
}

#[derive(Debug)]
struct Product {
    asked: Asked,
}

fn key_name(key: &Value) -> Option<&str> {
    key.as_str().and_then(Str::as_str)
}

impl Object for Shop {
    fn get(&self, key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        let Some(name) = key_name(key) else { return Ok(None) };
        self.asked.lock().unwrap().push(name.to_string());
        Ok(match name {
            "shop_name" => Some(Value::str("Limpid Goods")),
            "product" => Some(Value::object(Product { asked: self.asked.clone() })),
            "inventory" => Some(Value::array((1..=1000).map(Value::from))),
            _ => None,
        })
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("Shop"))
    }
}

impl Object for Product {
    fn get(&self, key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        let Some(name) = key_name(key) else { return Ok(None) };
        self.asked.lock().unwrap().push(format!("product.{name}"));
        Ok(match name {
            "title" => Some(Value::str("Teapot")),
            "price" => Some(Value::from(1250)),
            "description" => Some(Value::str("never read")),
            _ => None,
        })
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("Teapot"))
    }
}

// A host filter with a positional argument and keyword arguments, which reads a register.

/// A register: host data for filters and tags, which no template can read.
struct Locale {
    currency: &'static str,
}

/// `{{ cents | money: 'EUR', decimals: 0 }}`
struct Money;

impl Filter for Money {
    fn arity(&self) -> Arity {
        Arity::between(0, 2)
    }

    fn call(&self, input: Value, args: &[Value], cx: &mut Context) -> Result<Value, Error> {
        let cents = to_integer(&input, cx)?
            .as_i64()
            .ok_or_else(|| Error::argument("price out of range"))?;
        if cents < 0 {
            return Err(Error::argument("a price cannot be negative"));
        }
        let currency = match arg(args, 0) {
            Value::Str(code) => code.to_string_lossy().into_owned(),
            _ => cx.register::<Locale>().map_or("USD", |locale| locale.currency).to_string(),
        };
        let decimals = keyword(args, "decimals").is_none_or(truthy);
        Ok(Value::str(if decimals {
            format!("{}.{:02} {currency}", cents / 100, cents % 100)
        } else {
            format!("{} {currency}", cents / 100)
        }))
    }
}

// A host block tag that parses its own markup and body: `{% repeat count %}...{% endrepeat %}`.

#[derive(Debug)]
struct Repeat {
    count: Expr,
    body: Body,
}

fn parse_repeat(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let count = parser.expr(parser.markup().trim()).map_err(|error| parser.markup_error(error))?;
    Ok(Box::new(Repeat { count, body: parser.block()? }))
}

impl Node for Repeat {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let count = cx.evaluate(&self.count)?;
        let count = to_integer(&count, cx)?.as_usize().unwrap_or(0);
        cx.scoped(|cx| {
            for turn in 1..=count {
                cx.set_local("turn", Value::from(turn));
                self.body.render(cx, out)?;
            }
            Ok(())
        })
    }

    fn blank(&self) -> bool {
        self.body.blank()
    }
}

// A host tag that reads its body unparsed and leaves it for the host: `{% schema %}`.

#[derive(Default)]
struct Schema(String);

#[derive(Debug)]
struct Nothing;

impl Node for Nothing {
    fn render(&self, _cx: &mut Context, _out: &mut Output) -> Result<(), Error> {
        Ok(())
    }

    fn blank(&self) -> bool {
        true
    }
}

/// A tag written as a type, where the others are functions.
struct SchemaTag;

impl Tag for SchemaTag {
    fn parse(&self, parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
        let end_name = parser.end_name();
        let mut text = String::new();
        while let Some(token) = parser.next_token() {
            match closing_tag(&token) {
                Some((before, name)) if name == end_name => {
                    text.push_str(before);
                    parser.trim_next_text(trims_after(&token));
                    parser.slot::<Schema>().0 = text;
                    return Ok(Box::new(Nothing));
                }
                _ => text.push_str(&token),
            }
        }
        Err(parser.never_closed())
    }
}

// A host tag that keeps state for the length of a render: `{% ticket %}` numbers its uses.

#[derive(Default)]
struct Tickets {
    issued: u32,
}

#[derive(Debug)]
struct Ticket;

impl Node for Ticket {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let tickets = cx.state::<Tickets>();
        tickets.issued = tickets.issued.saturating_add(1);
        out.push_str(&format!("#{}", tickets.issued));
        Ok(())
    }
}

// A source of partials that records what it was asked to load.

struct Snippets {
    loaded: Asked,
}

impl Partials for Snippets {
    fn load(&self, name: &str, _options: &ParseOptions, _cx: &Context) -> Result<Partial, Error> {
        self.loaded.lock().unwrap().push(name.to_string());
        match name {
            "card" => Ok(Partial::source("snippets/card", "[{{ title }}{{ outer }}]")),
            "broken" => Ok(Partial::source("snippets/broken", "{{ 1 | money: 1, 2, 3 }}")),
            _ => Err(Error::new(ErrorKind::FileSystem, format!("No snippet named {name}"))),
        }
    }
}

fn environment() -> Environment {
    Environment::builder()
        .filter("money", Money)
        .filter_fn("shout", Arity::exactly(0), |input, _args, cx| {
            Ok(Value::str(format!("{}!", to_s(&input, cx)?.to_string_lossy())))
        })
        .tag("repeat", parse_repeat)
        .tag("schema", SchemaTag)
        .tag("ticket", |_parser: &mut TagParser| Ok(Box::new(Ticket) as Box<dyn Node>))
        .build()
}

fn render(env: &Environment, source: &str, globals: &Value, options: RenderOptions) -> String {
    let template =
        env.parse(source, &ParseOptions { line_numbers: true, ..ParseOptions::default() }).unwrap();
    String::from_utf8(template.render(globals, options).unwrap().output).unwrap()
}

fn plain(source: &str) -> String {
    render(&environment(), source, &Value::hash::<&str>([]), RenderOptions::default())
}

#[test]
fn a_lazy_object_is_asked_only_for_what_the_template_reads() {
    let asked = Asked::default();
    let globals = Value::object(Shop { asked: asked.clone() });
    let source = "{{ shop_name }}: {{ product.title | upcase }}\
        {% if false %}{{ product.description }}{{ inventory | size }}{% endif %}\
        {% assign local = 1 %}{{ local }}{{ missing }}";
    let output = render(&environment(), source, &globals, RenderOptions::default());
    assert_eq!(output, "Limpid Goods: TEAPOT1");
    assert_eq!(*asked.lock().unwrap(), ["shop_name", "product", "product.title", "missing"]);
}

#[test]
fn a_tag_that_reads_its_own_body_can_count_as_a_block() {
    // A `note` that skips to its end tag, as `comment` does, and asks for the depth error a
    // parsed body would give.
    fn parse_note(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
        parser.check_depth()?;
        while let Some(token) = parser.next_token() {
            if closing_tag(&token).is_some_and(|(_, name)| name == "endnote") {
                break;
            }
        }
        Ok(Box::new(Nothing))
    }
    #[derive(Debug)]
    struct Nothing;
    impl Node for Nothing {
        fn render(&self, _cx: &mut Context, _out: &mut Output) -> Result<(), Error> {
            Ok(())
        }
    }
    let env = Environment::builder().tag("note", parse_note).build();
    let nested = |depth: usize| {
        let source = format!(
            "{}{{% note %}}x{{% endnote %}}ok{}",
            "{% if true %}".repeat(depth),
            "{% endif %}".repeat(depth)
        );
        env.parse(&source, &ParseOptions::default()).map(|_| ())
    };
    assert!(nested(99).is_ok());
    assert_eq!(nested(100).unwrap_err().kind(), ErrorKind::StackLevel);

    // An integer literal longer than the engine holds fails the parse as the same digits
    // fail a conversion: with the memory error.
    let long = |digits: usize| {
        env.parse(&format!("{{{{ {} }}}}", "7".repeat(digits)), &ParseOptions::default())
    };
    assert!(long(10_799).is_ok());
    assert_eq!(long(10_800).unwrap_err().kind(), ErrorKind::Memory);
}

#[test]
fn a_host_hands_in_a_string_that_is_html_already() {
    // What a Rails host has as a SafeBuffer: text joined to it is escaped, a piece of it is
    // html safe too, and a filter that rewrites it gives an ordinary string.
    let markup = Value::Str(Str::new("<b>&amp;</b>").html_safe());
    let globals = Value::hash([(Value::str("markup"), markup)]);
    let source = "{{ markup | append: '<&>' }}|{{ markup | truncate: 6, '>' }}|{{ markup | upcase | append: '<' }}";
    let out = render(&environment(), source, &globals, RenderOptions::default());
    assert_eq!(out, "<b>&amp;</b>&lt;&amp;&gt;|<b>&a&gt;|<B>&AMP;</B><");

    let piece = Str::new("<i>").html_safe().piece(&b"<"[..]);
    assert!(piece.is_html_safe() && !piece.rewritten().is_html_safe());
    assert!(!Str::new("<i>").is_html_safe());
    assert_eq!(value::concat(&piece, &Str::new("<")).unwrap().as_bytes(), b"<&lt;");
}

#[test]
fn a_host_filter_takes_positional_and_keyword_arguments() {
    assert_eq!(plain("{{ 1250 | money }}"), "12.50 USD");
    assert_eq!(plain("{{ 1250 | money: 'EUR' }}"), "12.50 EUR");
    assert_eq!(plain("{{ 1250 | money: 'EUR', decimals: false }}"), "12 EUR");
    assert_eq!(plain("{{ '1250' | money | shout | upcase }}"), "12.50 USD!");
}

#[test]
fn a_host_filter_fails_like_a_standard_one() {
    assert_eq!(
        plain("a{{ 1 | money: 1, 2, 3 }}b"),
        "aLiquid error (line 1): wrong number of arguments (given 4, expected 1..3)b"
    );
    assert_eq!(plain("\n{{ -1 | money }}"), "\nLiquid error (line 2): a price cannot be negative");

    let env = environment();
    let template = env.parse("{{ -1 | money }}", &ParseOptions::default()).unwrap();
    let options = RenderOptions { mode: RenderMode::Raise, ..RenderOptions::default() };
    let error = template.render(&Value::Nil, options).unwrap_err();
    assert_eq!(
        (error.kind(), error.message()),
        (ErrorKind::Argument, "a price cannot be negative")
    );

    let inline = template.render(&Value::Nil, RenderOptions::default()).unwrap();
    assert_eq!(inline.errors.len(), 1);
    assert_eq!(inline.errors[0].to_string(), "Liquid error: a price cannot be negative");
}

/// An object that fails with Ruby's `ArgumentError` wherever it is asked.
#[derive(Debug)]
struct Refuses(&'static str);

impl Refuses {
    fn error(&self) -> Error {
        Error::internal_with_class("ArgumentError", self.0)
    }
}

impl Object for Refuses {
    fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Err(self.error())
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Err(self.error())
    }

    fn to_liquid(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        match self.0 {
            "late" => Err(self.error()),
            _ => Ok(None),
        }
    }
}

/// A filter that fails with the Ruby class and the message it was given.
struct Raises(&'static str, &'static str);

impl Filter for Raises {
    fn arity(&self) -> Arity {
        Arity::exactly(0)
    }

    fn call(&self, _input: Value, _args: &[Value], _cx: &mut Context) -> Result<Value, Error> {
        Err(Error::internal_with_class(self.0, self.1))
    }
}

/// What Ruby Liquid prints for a filter that raises each of these: its strainer rescues
/// `::ArgumentError` around the filter and raises Liquid's with the message, and the
/// `to_liquid` of what the filter returned is asked outside that.
#[test]
fn rubys_argument_error_inside_a_filter_is_liquids() {
    let env = Environment::builder()
        .filter("ruby_argument", Raises("ArgumentError", "bad"))
        .filter("date_error", Raises("Date::Error", "invalid date"))
        .filter("uncaught", Raises("UncaughtThrowError", "uncaught throw :nothing"))
        .filter("ruby_range", Raises("RangeError", "far"))
        .filter_fn("ruby_runtime", Arity::exactly(0), |_, _, _| Err(Error::internal("boom")))
        .filter_fn("liquid_argument", Arity::exactly(0), |_, _, _| Err(Error::argument("mine")))
        .filter_fn("late", Arity::exactly(0), |_, _, _| Ok(Value::object(Refuses("late"))))
        .filter_fn("text", Arity::exactly(0), |input, _, cx| to_s(&input, cx).map(Value::Str))
        .partials(HashMap::from([("arg".to_string(), "{{ 1 | ruby_argument }}".to_string())]))
        .build();
    let globals = Value::hash([("refuses", Value::object(Refuses("no")))]);
    let show = |source: &str| render(&env, source, &globals, RenderOptions::default());
    assert_eq!(show("a{{ 1 | ruby_argument }}b"), "aLiquid error (line 1): badb");
    assert_eq!(show("a{{ 1 | date_error }}b"), "aLiquid error (line 1): invalid dateb");
    assert_eq!(show("a{{ 1 | uncaught }}b"), "aLiquid error (line 1): uncaught throw :nothingb");
    assert_eq!(show("a{{ 1 | liquid_argument }}b"), "aLiquid error (line 1): mineb");
    // Another class of Ruby's, and a failure that names none, stay what they are.
    assert_eq!(show("a{{ 1 | ruby_range }}b"), "aLiquid error (line 1): internalb");
    assert_eq!(show("a{{ 1 | ruby_runtime }}b"), "aLiquid error (line 1): internalb");
    // The filter returned, and the error is its result's.
    assert_eq!(show("a{{ 1 | late }}b"), "aLiquid error (line 1): internalb");
    // Whatever raises it while the filter runs: here the object the filter prints, which
    // printed by `{{ }}` itself is no filter's.
    assert_eq!(
        show("{{ refuses | text }}|{{ refuses }}"),
        "Liquid error (line 1): no|Liquid error (line 1): internal"
    );
    assert_eq!(show("{{ refuses | text | upcase }}"), "Liquid error (line 1): no");
    // From a tag as from `{{ }}`, and in a partial under its name.
    assert_eq!(show("a{% assign x = 1 | ruby_argument %}b[{{ x }}]"), "ab[]");
    assert_eq!(
        show("{% render 'arg' %}|{% include 'arg' %}"),
        "Liquid error (arg line 1): bad|Liquid error (arg line 1): bad"
    );

    let raised = |source: &str| {
        let template = env.parse(source, &ParseOptions::default()).unwrap();
        let options = RenderOptions { mode: RenderMode::Raise, ..RenderOptions::default() };
        let error = template.render(&globals, options).unwrap_err();
        (error.kind(), error.message().to_string(), error.cause_class().map(str::to_string))
    };
    let liquid = |message: &str| (ErrorKind::Argument, message.to_string(), None);
    let ruby = |class: &str| (ErrorKind::Internal, "internal".to_string(), Some(class.to_string()));
    assert_eq!(raised("{{ 1 | ruby_argument }}"), liquid("bad"));
    assert_eq!(raised("{{ 1 | date_error }}"), liquid("invalid date"));
    assert_eq!(raised("{% assign x = 1 | ruby_argument %}"), liquid("bad"));
    assert_eq!(raised("{{ refuses | text }}"), liquid("no"));
    assert_eq!(raised("{{ 1 | ruby_range }}"), ruby("RangeError"));
    assert_eq!(raised("{{ 1 | late }}"), ruby("ArgumentError"));
    assert_eq!(raised("{{ refuses }}"), ruby("ArgumentError"));

    let inline = env.parse("{{ 1 | ruby_argument }}", &ParseOptions::default()).unwrap();
    let errors = inline.render(&globals, RenderOptions::default()).unwrap().errors;
    assert_eq!(errors.len(), 1);
    assert_eq!((errors[0].kind(), errors[0].cause_class()), (ErrorKind::Argument, None));
}

#[test]
fn a_register_reaches_the_filter_and_not_the_template() {
    let options = || RenderOptions {
        registers: Registers::new().with(Locale { currency: "CHF" }),
        ..RenderOptions::default()
    };
    let env = environment();
    let globals = Value::hash::<&str>([]);
    assert_eq!(render(&env, "{{ 500 | money }}", &globals, options()), "5.00 CHF");
    assert_eq!(
        render(
            &env,
            "[{{ Locale }}{{ locale }}{{ currency }}{{ registers }}]",
            &globals,
            options()
        ),
        "[]"
    );
}

#[test]
fn a_host_block_tag_parses_its_own_body() {
    assert_eq!(
        plain("{% repeat 3 %}{{ turn }}{% if turn < 3 %},{% endif %}{% endrepeat %}"),
        "1,2,3"
    );
    assert_eq!(
        plain("{% assign n = 2 %}{% repeat n %}{% ticket %}{% endrepeat %}{{ turn }}"),
        "#1#2"
    );
    assert_eq!(plain("{% liquid\n repeat 2\n echo turn\n endrepeat %}"), "12");

    let env = environment();
    let options = ParseOptions { line_numbers: true, ..ParseOptions::default() };
    let unclosed = env.parse("\n{% repeat 2 %}x", &options).unwrap_err();
    assert_eq!(unclosed.to_string(), "Liquid syntax error (line 2): 'repeat' tag was never closed");
    let wrong_end = env.parse("{% repeat 2 %}x{% endfor %}", &options).unwrap_err();
    assert_eq!(
        wrong_end.to_string(),
        "Liquid syntax error (line 1): 'endfor' is not a valid delimiter for repeat tags. use endrepeat"
    );
}

#[test]
fn a_host_tag_reads_its_body_unparsed_and_leaves_it_for_the_host() {
    let env = environment();
    let template = env
        .parse(
            "a {% schema %}{ \"name\": \"{{ not liquid }}\" }{% endschema -%} b",
            &ParseOptions::default(),
        )
        .unwrap();
    assert_eq!(
        template.slot::<Schema>().map(|schema| schema.0.as_str()),
        Some("{ \"name\": \"{{ not liquid }}\" }")
    );
    assert_eq!(template.render(&Value::Nil, RenderOptions::default()).unwrap().output, b"a b");
}

#[test]
fn a_host_tag_keeps_state_for_one_render() {
    let env = environment();
    let template = env
        .parse(
            "{% ticket %}{% ticket %}{% for i in (1..2) %}{% ticket %}{% endfor %}",
            &ParseOptions::default(),
        )
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            template.render(&Value::Nil, RenderOptions::default()).unwrap().output,
            b"#1#2#3#4"
        );
    }
}

#[test]
fn partials_come_from_the_host() {
    let loaded = Asked::default();
    let options = || RenderOptions {
        partials: Some(Arc::new(Snippets { loaded: loaded.clone() })),
        ..RenderOptions::default()
    };
    let env = environment();
    let globals = Value::hash([("title", Value::str("Teapot"))]);

    let source = "{% assign outer = '!' %}{% include 'card' %}{% render 'card' %}{% render 'card', title: 'Cup' %}";
    assert_eq!(render(&env, source, &globals, options()), "[Teapot!][Teapot][Cup]");
    assert_eq!(*loaded.lock().unwrap(), ["card"]);

    assert_eq!(
        render(&env, "{% render 'broken' %}", &globals, options()),
        "Liquid error (snippets/broken line 1): wrong number of arguments (given 4, expected 1..3)"
    );
    assert_eq!(
        render(&env, "{% include 'nowhere' %}", &globals, options()),
        "Liquid error (line 1): No snippet named nowhere"
    );
    assert_eq!(
        render(&env, "{% include 'card' %}", &globals, RenderOptions::default()),
        "Liquid error (line 1): This liquid context does not allow includes."
    );
}

#[test]
fn an_environment_can_start_empty() {
    let env = limpid::EnvironmentBuilder::empty()
        .tag("ticket", |_: &mut TagParser| Ok(Box::new(Ticket) as Box<dyn Node>))
        .build();
    assert!(env.tag("if").is_none() && env.filter("upcase").is_none());
    assert_eq!(
        render(&env, "{% ticket %}{{ 'a' | upcase }}", &Value::Nil, RenderOptions::default()),
        "#1a"
    );
    assert!(env.parse("{% if true %}{% endif %}", &ParseOptions::default()).is_err());
}

// A lazy collection: the engine asks it for a window of items, or for one property.

#[derive(Debug)]
struct Products {
    asked: Asked,
    count: usize,
}

impl Products {
    fn item(index: usize) -> Value {
        Value::str(format!("p{index}"))
    }
}

impl Object for Products {
    fn get(&self, key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        let index = key.as_int().and_then(|index| index.as_usize());
        self.asked.lock().unwrap().push(match (key_name(key), index) {
            (Some(name), _) => format!("get({name})"),
            (None, index) => format!("get({index:?})"),
        });
        Ok(match (key_name(key), index) {
            (Some("size"), _) => Some(Value::from(self.count)),
            (Some("first"), _) => Some(Products::item(0)),
            (None, Some(index)) if index < self.count => Some(Products::item(index)),
            _ => None,
        })
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("Products"))
    }

    fn slice(
        &self,
        from: usize,
        to: Option<usize>,
        _cx: &mut Context,
    ) -> Result<Option<Vec<Value>>, Error> {
        self.asked.lock().unwrap().push(format!("slice({from},{to:?})"));
        let end = to.unwrap_or(self.count).min(self.count);
        Ok(Some((from..end).map(Products::item).collect()))
    }

    fn is_empty(&self, _cx: &mut Context) -> Result<Option<bool>, Error> {
        self.asked.lock().unwrap().push("empty?".to_string());
        Ok(Some(self.count == 0))
    }
}

/// Renders with a collection of `count` products and gives the output and what it was asked.
fn with_products(count: usize, source: &str) -> (String, Vec<String>) {
    let asked = Asked::default();
    let products = Value::object(Products { asked: asked.clone(), count });
    let globals = Value::hash([("products", products)]);
    let output = render(&environment(), source, &globals, RenderOptions::default());
    let asked = asked.lock().unwrap().clone();
    (output, asked)
}

#[test]
fn a_lazy_collection_is_asked_for_the_window_a_loop_walks() {
    let asked = |source| with_products(5, source);
    assert_eq!(
        asked("{% for p in products limit: 2 offset: 1 %}{{ p }}{% endfor %}"),
        ("p1p2".to_string(), vec!["slice(1,Some(3))".to_string()])
    );
    assert_eq!(
        asked("{% for p in products reversed limit: 2 %}{{ p }}{% endfor %}"),
        ("p1p0".to_string(), vec!["slice(0,Some(2))".to_string()])
    );
    assert_eq!(
        asked("{{ products | join: ',' }}"),
        ("p0,p1,p2,p3,p4".to_string(), vec!["slice(0,None)".to_string()])
    );
    // Size, the ends and one index are one `get` each, and never a `slice`.
    assert_eq!(
        asked(
            "{{ products.size }}{{ products | size }}{{ products.first }}{{ products | first }}{{ products[2] }}"
        ),
        (
            "55p0p0p2".to_string(),
            ["get(size)", "get(size)", "get(first)", "get(first)", "get(Some(2))"]
                .map(String::from)
                .to_vec()
        )
    );
}

/// An array filter asks for every item, once: also one that stops at the first match in Ruby,
/// and one that walks the collection two or three times there.
#[test]
fn an_array_filter_asks_a_lazy_collection_for_everything_once() {
    let everything = vec!["slice(0,None)".to_string()];
    for (filter, output) in [
        // The items are strings, which have no property.
        ("find: 'size', 2", ""),
        ("has: 'size', 2", "false"),
        ("find_index: 'size', 2", ""),
        ("where: 'size', 2 | join", ""),
        ("uniq: 'size' | join", "p0"),
        ("compact: 'size' | join", ""),
        ("sum: 'size'", "0"),
        ("map: 'size' | join", "  "),
        ("sort | join", "p0 p1 p2"),
        ("sort_natural | join", "p0 p1 p2"),
        ("reverse | join", "p2 p1 p0"),
    ] {
        let asked = with_products(3, &format!("{{{{ products | {filter} }}}}"));
        assert_eq!(asked, (output.to_string(), everything.clone()), "{filter}");
    }
}

#[test]
fn a_collection_answers_contains_empty_and_default() {
    // Without a `contains` hook the items are searched, as Ruby's `Enumerable#include?` does.
    assert_eq!(
        with_products(3, "{% if products contains 'p2' %}yes{% else %}no{% endif %}"),
        ("yes".to_string(), vec!["slice(0,None)".to_string()])
    );
    assert_eq!(
        with_products(3, "{% if products contains 'p9' %}yes{% else %}no{% endif %}").0,
        "no"
    );
    // `blank` falls back to `empty?` when the object has no `blank?` of its own.
    let source = "{% if products == empty %}empty{% endif %}|{% if products == blank %}blank{% endif %}|{{ products | default: 'none' }}";
    assert_eq!(
        with_products(0, source),
        ("empty|blank|none".to_string(), vec!["empty?".to_string(); 3])
    );
    assert_eq!(with_products(2, source).0, "||Products");
}

// An object whose keys are not its methods: `get` answers every key, as a table of phrases
// does, and `method` says which of `size`, `first` and `last` the object really has.

#[derive(Debug)]
struct Phrases;

impl Object for Phrases {
    fn get(&self, key: &Value, cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(Some(Value::str(format!("<{}>", to_s(key, cx)?.to_string_lossy()))))
    }

    fn method(&self, name: &str, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok((name == "size").then(|| Value::from(2)))
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("Phrases"))
    }
}

#[test]
fn a_filter_asks_for_the_method_and_a_lookup_for_the_key() {
    let globals = Value::hash([("phrases", Value::object(Phrases))]);
    let source = "{{ phrases.size }} {{ phrases.first }} {{ phrases | size }} [{{ phrases | first }}{{ phrases | last }}]";
    let output = render(&environment(), source, &globals, RenderOptions::default());
    assert_eq!(output, "<size> <first> 2 []");
}

// An object that uses the hooks a value is converted and compared through.

#[derive(Debug)]
struct Price {
    cents: i64,
}

impl Price {
    fn against(rhs: &Value) -> Option<i64> {
        rhs.as_int().and_then(|n| n.as_i64()).or_else(|| rhs.downcast::<Price>().map(|p| p.cents))
    }
}

impl Object for Price {
    fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(None)
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new(format!("${}.{:02}", self.cents / 100, self.cents % 100)))
    }

    fn inspect(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new(format!("#<Price {}>", self.cents)))
    }

    fn to_number(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(Some(Value::from(self.cents)))
    }

    fn equals(&self, rhs: &Value, _cx: &mut Context) -> Result<Option<bool>, Error> {
        Ok(Price::against(rhs).map(|other| other == self.cents))
    }

    fn compare(&self, rhs: &Value, _cx: &mut Context) -> Result<Option<Ordering>, Error> {
        Ok(Price::against(rhs).map(|other| self.cents.cmp(&other)))
    }
}

/// An object that stands for another value: `to_liquid` replaces it wherever a template
/// reaches it, and `to_liquid_value` only where a condition or a key needs a plain value.
#[derive(Debug)]
struct Standing {
    to_liquid: Option<Value>,
    to_liquid_value: Option<Value>,
    contains: Option<&'static str>,
    blank: Option<bool>,
}

impl Standing {
    fn new() -> Standing {
        Standing { to_liquid: None, to_liquid_value: None, contains: None, blank: None }
    }
}

impl Object for Standing {
    fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(None)
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("Standing"))
    }

    fn to_liquid(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(self.to_liquid.clone())
    }

    fn to_liquid_value(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(self.to_liquid_value.clone())
    }

    fn contains(&self, item: &Value, _cx: &mut Context) -> Result<Option<bool>, Error> {
        Ok(self.contains.map(|held| key_name(item) == Some(held)))
    }

    fn is_blank(&self, _cx: &mut Context) -> Result<Option<bool>, Error> {
        Ok(self.blank)
    }
}

/// An object whose `to_liquid` answers the next of a chain: `Link("ABC")` prints `A` and
/// answers `Link("BC")`, and the last one answers itself.
#[derive(Debug)]
struct Link(&'static str);

impl Object for Link {
    fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(None)
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new(self.0.get(..1).unwrap_or_default()))
    }

    fn to_liquid(&self, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(self.0.get(1..).filter(|rest| !rest.is_empty()).map(|rest| Value::object(Link(rest))))
    }
}

/// What Ruby Liquid prints for a class whose `to_liquid` is another whose `to_liquid` is a
/// third: each point that converts asks once.
#[test]
fn to_liquid_is_asked_once_at_each_point_that_converts() {
    let chain = || Value::object(Link("ABC"));
    let globals = Value::hash([
        ("a", chain()),
        ("list", Value::array([chain()])),
        ("h", Value::hash([("a", chain())])),
    ]);
    let show = |source: &str| render(&environment(), source, &globals, RenderOptions::default());
    // Finding a variable, a lookup step and an item a filter or a loop iterates.
    assert_eq!(show("{{ a }}|{{ h.a }}|{{ list[0] }}|{{ list.first }}"), "B|B|B|B");
    assert_eq!(show("{{ list | first }}|{{ list | last }}|{{ list | join: ',' }}"), "B|B|B");
    assert_eq!(show("{% for x in list %}[{{ x }}]{% endfor %}"), "[B]");
    assert_eq!(show("{% echo a %}|{% if a %}{{ a }}{% endif %}|{% cycle a, a %}"), "B|B|B");
    assert_eq!(show("{% capture c %}{{ a }}{% endcapture %}{{ c }}|{{ a | append: '' }}"), "B|B");
    // An array printed whole is not iterated.
    assert_eq!(show("{{ list }}"), "A");
    // A second point asks what the first one answered.
    assert_eq!(show("{{ list | reverse | join: ',' }}|{{ list | compact | join: ',' }}"), "C|C");
    assert_eq!(show("{{ list | concat: list | join: ',' }}"), "C,B");
    assert_eq!(show("{% assign y = a %}{{ y }}|{% assign z = y %}{{ z }}"), "C|C");
    assert_eq!(show("{% assign y = list | first %}{{ y }}|{{ a | default: 1 }}"), "C|C");
}

#[test]
fn an_object_prints_converts_and_compares_through_its_hooks() {
    let price = || Value::object(Price { cents: 1250 });
    let globals = Value::hash([
        ("price", price()),
        ("prices", Value::array([price(), Value::object(Price { cents: 5 })])),
        (
            "page",
            Value::object(Standing {
                to_liquid: Some(Value::hash([("title", Value::str("Home"))])),
                ..Standing::new()
            }),
        ),
        (
            "off",
            Value::object(Standing {
                to_liquid_value: Some(Value::from(false)),
                ..Standing::new()
            }),
        ),
        ("tags", Value::object(Standing { contains: Some("sale"), ..Standing::new() })),
        ("gone", Value::object(Standing { blank: Some(true), ..Standing::new() })),
    ]);
    let show = |source: &str| render(&environment(), source, &globals, RenderOptions::default());

    assert_eq!(show("{{ price }} {{ prices | append: '' }}"), "$12.50 [#<Price 1250>, #<Price 5>]");
    assert_eq!(show("{{ price | plus: 1 }} {{ price | times: 2 }}"), "1251 2500");
    assert_eq!(
        show(
            "{% if price == 1250 %}a{% endif %}{% if 1250 == price %}b{% endif %}{% if price != 1 %}c{% endif %}{% if price > 1000 %}d{% endif %}{% if 2000 > price %}e{% endif %}{% if price < prices[1] %}f{% endif %}"
        ),
        "abcde"
    );
    assert_eq!(show("{{ page.title }}"), "Home");
    assert_eq!(
        show("{% if off %}on{% else %}off{% endif %} {{ off | default: 'none' }}"),
        "off none"
    );
    assert_eq!(
        show(
            "{% if tags contains 'sale' %}sale{% endif %}{% if tags contains 'new' %}new{% endif %}"
        ),
        "sale"
    );
    assert_eq!(
        show("{% if gone == blank %}blank{% endif %}{% if gone == empty %}empty{% endif %}"),
        "blank"
    );
}

#[test]
fn a_globals_object_is_asked_once_for_each_name() {
    let asked = Asked::default();
    let globals = Value::object(Shop { asked: asked.clone() });
    let source = "{{ self.shop_name }}|{{ self['shop_name'] }}|{{ self.nothing }}";
    assert_eq!(
        render(&environment(), source, &globals, RenderOptions::default()),
        "Limpid Goods|Limpid Goods|"
    );
    assert_eq!(
        *asked.lock().unwrap(),
        ["self", "shop_name", "self", "shop_name", "self", "nothing"]
    );
}

#[test]
fn strict_options_make_what_is_missing_an_error() {
    let env = environment();
    let globals = Value::object(Shop { asked: Asked::default() });
    let strict = |mode| RenderOptions {
        mode,
        strict_variables: true,
        strict_filters: true,
        ..RenderOptions::default()
    };
    let raised = |source: &str| {
        let template = env.parse(source, &ParseOptions::default()).unwrap();
        let error = template.render(&globals, strict(RenderMode::Raise)).unwrap_err();
        (error.kind(), error.message().to_string())
    };
    assert_eq!(
        raised("{{ nothing }}"),
        (ErrorKind::UndefinedVariable, "undefined variable nothing".to_string())
    );
    assert_eq!(
        raised("{{ product.nothing }}"),
        (ErrorKind::UndefinedDropMethod, "undefined method nothing".to_string())
    );
    assert_eq!(
        raised("{{ shop_name | nothing }}"),
        (ErrorKind::UndefinedFilter, "undefined filter nothing".to_string())
    );

    // Inline mode records them and writes nothing in their place.
    let template = env
        .parse("[{{ nothing }}{{ product.nothing }}{{ 1 | nothing }}]", &ParseOptions::default())
        .unwrap();
    let rendered = template.render(&globals, strict(RenderMode::Inline)).unwrap();
    assert_eq!(rendered.output, b"[]");
    assert_eq!(rendered.errors.len(), 3);
}

// Tags that read their markup and bodies every way `TagParser` offers.

/// `{% tabs %}{% tab 'One' %}...{% tab 'Two' %}...{% endtabs %}`: branches, read with
/// `parser.body()`. Each renders into a buffer of its own, under a title that goes through a
/// filter.
#[derive(Debug)]
struct Tabs {
    tabs: Vec<(Expr, Body)>,
}

fn parse_tabs(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let mut tabs = Vec::new();
    // What stands before the first tab is read and dropped.
    let (_, mut ended) = parser.body()?;
    loop {
        let title = match &ended {
            Ended::Tag { name, markup } if name == "tab" => {
                parser.expr(markup).map_err(|error| parser.markup_error_in(markup, error))?
            }
            ended if ended.is_tag(&parser.end_name()) => break,
            other => return Err(parser.unexpected(other)),
        };
        let (body, next) = parser.body()?;
        tabs.push((title, body));
        ended = next;
    }
    Ok(Box::new(Tabs { tabs }))
}

impl Node for Tabs {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        for (title, body) in &self.tabs {
            let title = cx.evaluate(title)?;
            let title = cx.invoke("upcase", title, &[])?;
            let content = cx.capture(|cx, out| body.render(cx, out))?;
            out.push_str("[");
            value::write(&title, cx, out)?;
            out.push_str(":");
            out.write(&content)?;
            out.push_str("]");
        }
        Ok(())
    }
}

/// `{% check a > 1 and b %}...{% endcheck %}`: a condition read from the token parser.
#[derive(Debug)]
struct Check {
    condition: Condition,
    body: Body,
}

fn parse_check(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let condition = parser
        .tokens(parser.markup())
        .and_then(|mut tokens| {
            let condition = Condition::parse(&mut tokens)?;
            tokens.finish()?;
            Ok(condition)
        })
        .map_err(|error| parser.markup_error(error))?;
    Ok(Box::new(Check { condition, body: parser.block()? }))
}

impl Node for Check {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        if self.condition.evaluate(cx)? { self.body.render(cx, out) } else { Ok(()) }
    }

    fn blank(&self) -> bool {
        self.body.blank()
    }
}

/// `{% say name | upcase %}`: an expression with its filter chain, as `{{ }}` has. It also
/// prints which grammar its parse mode reads a tag's markup with.
#[derive(Debug)]
struct Say {
    what: Variable,
    grammar: Grammar,
}

fn parse_say(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let what = parser.variable(parser.markup())?;
    Ok(Box::new(Say { what, grammar: parser.grammar(Construct::Tag) }))
}

impl Node for Say {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let value = self.what.evaluate(cx)?;
        value::write(&value, cx, out)?;
        out.push_str(match self.grammar {
            Grammar::Token => "/token",
            Grammar::Legacy => "/legacy",
        });
        Ok(())
    }
}

/// `{% stop %}`: leaves a `break` for the loop around it.
#[derive(Debug)]
struct Stop;

impl Node for Stop {
    fn render(&self, cx: &mut Context, _out: &mut Output) -> Result<(), Error> {
        cx.push_interrupt(Interrupt::Break);
        Ok(())
    }
}

/// `{% nth %}`: counts its own renders. Each instance of the tag has its count, under the id
/// its parser gave it, in the frame's state.
#[derive(Debug)]
struct Nth {
    id: u64,
}

#[derive(Default)]
struct NthCounts(HashMap<u64, u32>);

impl Node for Nth {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let count = cx.state::<NthCounts>().0.entry(self.id).or_insert(0);
        *count = count.saturating_add(1);
        out.push_str(&count.to_string());
        Ok(())
    }
}

/// `{% section 'name' with expression %}`: renders a partial in a frame of its own, as `render`
/// does, with a variable the tag sets and one evaluated where the tag was written.
#[derive(Debug)]
struct Section {
    name: String,
    with: Option<Expr>,
}

fn parse_section(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let parsed = parser.tokens(parser.markup()).and_then(|mut tokens| {
        let name = Expr::parse(&tokens.consume(TokenKind::String)?)?;
        let with = if tokens.accept_id("with") { Some(tokens.expr()?) } else { None };
        tokens.finish()?;
        Ok((name, with))
    });
    let (name, with) = parsed.map_err(|error| parser.markup_error(error))?;
    let name = name.as_literal().and_then(Value::as_str).map(|name| name.to_string_lossy());
    Ok(Box::new(Section { name: name.unwrap_or_default().into_owned(), with }))
}

impl Node for Section {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let partial = cx.partial(&self.name)?;
        cx.with_disabled_tags(&["include"], |cx| {
            cx.isolated(|cx| {
                cx.set("section", Value::str(&self.name));
                if let Some(with) = &self.with {
                    let value = cx.in_caller(|cx| cx.evaluate(with))?;
                    cx.set("with", value);
                }
                partial.render_into(cx, out)
            })
        })
    }
}

/// `{% here %}`: what a tag can ask about where it stands, in the template while it is parsed
/// and in the render while it runs: the clock, the render mode, the template's name and
/// whether `include` is allowed. It counts its renders in the counter `seen`, which a template
/// reads as a variable.
#[derive(Debug)]
struct Here {
    parsed: String,
}

fn parse_here(parser: &mut TagParser) -> Result<Box<dyn Node>, Error> {
    let parsed = format!(
        "{} {:?} {}:{} liquid={}",
        parser.name(),
        parser.mode(),
        parser.options().name.as_deref().unwrap_or("-"),
        parser.line().unwrap_or(0),
        parser.in_liquid_tag(),
    );
    Ok(Box::new(Here { parsed }))
}

impl Node for Here {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let seen = cx.counter("seen");
        *seen = seen.add(&Int::ONE)?;
        let now = cx.now().map_or(0, |now| now.seconds);
        out.push_str(&format!(
            "<{} | {:?} {} now={now}{:+} include={}>",
            self.parsed,
            cx.mode(),
            cx.template_name().unwrap_or("-"),
            cx.utc_offset(),
            !cx.tag_disabled("include"),
        ));
        Ok(())
    }
}

// A tag that writes on its own, piece by piece, and holds each piece to the render's limits
// as `tablerow` does: `{% dashes 5 %}`. It counts the pieces it wrote.

#[derive(Debug)]
struct Dashes {
    count: Expr,
    written: Arc<Mutex<usize>>,
}

impl Node for Dashes {
    fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
        let count = cx.evaluate(&self.count)?;
        for _ in 0..to_integer(&count, cx)?.as_usize().unwrap_or(0) {
            out.push_str("-");
            let mut written = self.written.lock().unwrap();
            *written = written.saturating_add(1);
            drop(written);
            cx.charge_write(out)?;
        }
        Ok(())
    }
}

fn tag_environment() -> limpid::EnvironmentBuilder {
    Environment::builder()
        .tag("here", parse_here)
        .tag("tabs", parse_tabs)
        .tag("check", parse_check)
        .tag("say", parse_say)
        .tag("stop", |_: &mut TagParser| Ok(Box::new(Stop) as Box<dyn Node>))
        .tag("nth", |parser: &mut TagParser| Ok(Box::new(Nth { id: parser.id() }) as Box<dyn Node>))
        .tag("section", parse_section)
}

fn sources(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(name, source)| (name.to_string(), source.to_string())).collect()
}

#[test]
fn a_tag_reads_branches_conditions_and_filtered_expressions() {
    let env = tag_environment().build();
    let globals = Value::hash([("a", Value::from(2)), ("name", Value::str("teapot"))]);
    let show = |source: &str| render(&env, source, &globals, RenderOptions::default());

    assert_eq!(
        show(
            "{% tabs %}dropped{% tab 'one' %}1{{ a }}{% tab name %}{% if a %}2{% endif %}{% endtabs %}"
        ),
        "[ONE:12][TEAPOT:2]"
    );
    assert_eq!(show("{% liquid\n tabs\n tab 'x'\n echo a\n endtabs %}"), "[X:2]");
    assert_eq!(
        show(
            "{% check a > 1 and name contains 'pot' %}yes{% endcheck %}{% check a > 2 %}no{% endcheck %}"
        ),
        "yes"
    );
    assert_eq!(show("{% say name | upcase | append: '!' %}"), "TEAPOT!/token");
    assert_eq!(
        show("{% for i in (1..5) %}{{ i }}{% if i == 2 %}{% stop %}{% endif %}{% endfor %}"),
        "12"
    );

    // `strict` reads a tag's markup with the legacy grammar, and says so to the tag.
    let strict = ParseOptions { mode: ParseMode::Strict, ..ParseOptions::default() };
    let template = env.parse("{% say name %}", &strict).unwrap();
    assert_eq!(
        template.render(&globals, RenderOptions::default()).unwrap().output,
        b"teapot/legacy"
    );

    let options = ParseOptions { line_numbers: true, ..ParseOptions::default() };
    let error = |source: &str| env.parse(source, &options).unwrap_err().to_string();
    assert_eq!(
        error("{% tabs %}{% tab 'x' %}{% endif %}"),
        "Liquid syntax error (line 1): 'endif' is not a valid delimiter for tabs tags. use endtabs"
    );
    assert_eq!(
        error("\n{% check a > %}{% endcheck %}"),
        "Liquid syntax error (line 2): [:end_of_string] is not a valid expression in \"a >\""
    );
    assert_eq!(
        error("{% say a | %}"),
        "Liquid syntax error (line 1): Expected id but found end_of_string in \"{{a | }}\""
    );
}

#[test]
fn a_tag_that_writes_on_its_own_is_held_to_the_limits_where_it_writes() {
    let written = Arc::new(Mutex::new(0));
    let counter = written.clone();
    let env = Environment::builder()
        .tag("dashes", move |parser: &mut TagParser| {
            let count = parser.expr(parser.markup().trim())?;
            Ok(Box::new(Dashes { count, written: counter.clone() }) as Box<dyn Node>)
        })
        .build();
    let limited = |limits: Limits| RenderOptions { limits, ..RenderOptions::default() };
    let unlimited = RenderOptions::default();
    assert_eq!(render(&env, "{% dashes 5 %}|", &Value::Nil, unlimited), "-----|");

    // The output limit stops the tag at the piece that crosses it, not after the thousandth.
    *written.lock().unwrap() = 0;
    let output = Limits { render_length: Some(10), ..Limits::default() };
    let stopped = render(&env, "{% dashes 1000 %}", &Value::Nil, limited(output));
    assert_eq!(stopped, "Liquid error: Memory limits exceeded");
    assert_eq!(*written.lock().unwrap(), 11);

    // Inside a capture the pieces count as assigned bytes.
    *written.lock().unwrap() = 0;
    let assigned = Limits { assign_score: Some(10), ..Limits::default() };
    let source = "{% capture all %}{% dashes 1000 %}{% endcapture %}";
    let stopped = render(&env, source, &Value::Nil, limited(assigned));
    assert_eq!(stopped, "Liquid error: Memory limits exceeded");
    assert_eq!(*written.lock().unwrap(), 11);
}

#[test]
fn a_tag_tells_its_instances_apart_and_keeps_state_per_frame() {
    let env = tag_environment().build();
    let options = || RenderOptions {
        partials: Some(Arc::new(sources(&[("count", "{% nth %}")]))),
        ..RenderOptions::default()
    };
    let show = |source: &str| render(&env, source, &Value::Nil, options());

    // Two tags in a loop: each counts its own renders.
    assert_eq!(show("{% for i in (1..2) %}{% nth %}{% nth %}{% endfor %}"), "1122");
    // A partial is parsed once in a render, so its tag is one instance however often it is
    // reached. `include` shares the caller's state, and `render` starts with none.
    assert_eq!(
        show("{% include 'count' %}{% include 'count' %}{% render 'count' %}{% render 'count' %}"),
        "1211"
    );
}

#[test]
fn a_tag_renders_a_partial_in_a_frame_of_its_own() {
    let env = tag_environment().build();
    let options = || RenderOptions {
        partials: Some(Arc::new(sources(&[
            ("hero", "[{{ section }}|{{ with }}|{{ x }}{% assign x = 'inner' %}{{ x }}]"),
            ("nested", "{% include 'hero' %}"),
            ("again", "{% section 'again' %}"),
        ]))),
        ..RenderOptions::default()
    };
    let show = |source: &str| {
        let options = options();
        render(&env, source, &Value::hash([("shop", Value::str("Limpid"))]), options)
    };

    assert_eq!(
        show("{% assign x = 'outer' %}{% section 'hero' with x %}{{ x }}{{ section }}"),
        "[hero|outer|inner]outer"
    );
    assert_eq!(
        show("{% section 'nested' %}"),
        "Liquid error (nested line 1): include usage is not allowed in this context"
    );
    assert_eq!(show("{% section 'again' %}"), "Liquid error (again line 1): Nesting too deep");
    assert_eq!(show("{% section 'none' %}"), "Liquid error (line 1): No such template 'none'");
}

#[test]
fn a_tag_knows_where_it_stands_in_the_template_and_in_the_render() {
    let env = tag_environment().build();
    let options = ParseOptions {
        mode: ParseMode::Strict,
        line_numbers: true,
        name: Some("page".to_string()),
        ..ParseOptions::default()
    };
    let template = env.parse("\n{% here %}\n{% liquid\n  here\n%} {{ seen }}", &options).unwrap();
    let rendered = template
        .render(
            &Value::Nil,
            RenderOptions {
                mode: RenderMode::Raise,
                now: Some(Timestamp { seconds: 1_700_000_000, nanos: 0 }),
                utc_offset: 3600,
                ..RenderOptions::default()
            },
        )
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&rendered.output),
        "\n<here Strict page:2 liquid=false | Raise page now=1700000000+3600 include=true>\n\
         <here Strict page:4 liquid=true | Raise page now=1700000000+3600 include=true> 2"
    );

    // Inside `section`, which disables `include` as `render` does, a tag can tell.
    let partials = sources(&[("part", "{% here %}")]);
    let options = RenderOptions { partials: Some(Arc::new(partials)), ..RenderOptions::default() };
    assert_eq!(
        render(&env, "{% section 'part' %}", &Value::Nil, options),
        "<here Strict2 part:1 liquid=false | Inline part now=0+0 include=false>"
    );
}

// Partials the host parses itself and keeps across renders, registered on the environment.

struct Theme {
    sources: HashMap<String, String>,
    parsed: Mutex<HashMap<ParseOptions, Template>>,
    loaded: Asked,
    /// Dropped with the theme, so a test can see whether the theme was freed.
    _alive: Arc<()>,
}

impl Partials for Theme {
    fn load(&self, name: &str, options: &ParseOptions, cx: &Context) -> Result<Partial, Error> {
        if let Some(template) = self.parsed.lock().unwrap().get(options) {
            return Ok(Partial::Template(template.clone()));
        }
        let Some(source) = self.sources.get(name) else {
            return Err(Error::new(ErrorKind::FileSystem, format!("No snippet named {name}")));
        };
        self.loaded.lock().unwrap().push(format!("{name} as {:?}", options.name));
        let template = cx.environment().parse(source, options)?;
        self.parsed.lock().unwrap().insert(options.clone(), template.clone());
        Ok(Partial::Template(template))
    }
}

#[test]
fn an_environment_keeps_parsed_partials_and_is_freed_with_them() {
    let loaded = Asked::default();
    let alive = Arc::new(());
    let freed: Weak<()> = Arc::downgrade(&alive);
    let env = Environment::builder()
        .partials(Theme {
            sources: sources(&[("card", "[{{ title }}]"), ("bad", "\n{{ 1 | plus }}")]),
            parsed: Mutex::default(),
            loaded: loaded.clone(),
            _alive: alive,
        })
        .build();
    let options = ParseOptions {
        line_numbers: true,
        name: Some("templates/product".to_string()),
        ..ParseOptions::default()
    };
    let template = env
        .parse("{% render 'card', title: 'a' %}{% include 'card' %}{% render 'bad' %}", &options)
        .unwrap();
    let globals = Value::hash([("title", Value::str("b"))]);

    // The environment's partials serve a render that names none, and the host's cache spares
    // the second render the parsing. An error in a partial prints the partial's name.
    for _ in 0..2 {
        let rendered = template.render(&globals, RenderOptions::default()).unwrap();
        assert_eq!(
            String::from_utf8(rendered.output).unwrap(),
            "[a][b]\nLiquid error (bad line 2): wrong number of arguments (given 1, expected 2)"
        );
    }
    assert_eq!(*loaded.lock().unwrap(), ["card as Some(\"card\")", "bad as Some(\"bad\")"]);

    // Partials a render names replace the environment's.
    let replaced = RenderOptions {
        partials: Some(Arc::new(sources(&[("card", "<{{ title }}>"), ("bad", "")]))),
        ..RenderOptions::default()
    };
    assert_eq!(template.render(&globals, replaced).unwrap().output, b"<a><b>");

    // The cached templates do not keep the environment's partials alive.
    assert!(freed.upgrade().is_some());
    drop(template);
    drop(env);
    assert!(freed.upgrade().is_none(), "the partials were not freed with their environment");
}

#[test]
fn a_parse_error_carries_the_name_the_options_give() {
    // A partial the host parsed itself fails under its own name and its own line, as one the
    // engine parsed does, and not under the name of the template that includes it.
    let broken = "line one\n{% if %}";
    let theme = Theme {
        sources: sources(&[("bad-syntax", broken)]),
        parsed: Mutex::default(),
        loaded: Asked::default(),
        _alive: Arc::new(()),
    };
    let options = ParseOptions {
        line_numbers: true,
        name: Some("templates/index".to_string()),
        ..ParseOptions::default()
    };
    let expected = "a\n\n\nLiquid syntax error (bad-syntax line 2): \
                    [:end_of_string] is not a valid expression in \"\"";
    let source = "a\n\n\n{% render 'bad-syntax' %}";
    for partials in [
        Arc::new(theme) as Arc<dyn Partials>,
        Arc::new(sources(&[("bad-syntax", broken)])) as Arc<dyn Partials>,
    ] {
        let env = Environment::builder().build();
        let template = env.parse(source, &options).unwrap();
        let rendered = template
            .render(&Value::Nil, RenderOptions { partials: Some(partials), ..Default::default() })
            .unwrap();
        assert_eq!(String::from_utf8(rendered.output).unwrap(), expected);
        let error = rendered.errors.first().unwrap();
        assert_eq!((error.template_name(), error.line()), (Some("bad-syntax"), Some(2)));
    }

    // The template a host parses first is named the same way, and a template without a name
    // prints none.
    let env = Environment::builder().build();
    let error = env.parse("\n{% if %}", &options).unwrap_err();
    assert_eq!((error.template_name(), error.line()), (Some("templates/index"), Some(2)));
    let unnamed = ParseOptions { name: None, ..options };
    let error = env.parse("\n{% if %}", &unnamed).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Liquid syntax error (line 2): [:end_of_string] is not a valid expression in \"\""
    );
}

// Ruby Liquid's `global_filter` and `exception_renderer`. The expectations are what Ruby
// Liquid rendered for the same templates with the same two functions.

#[test]
fn a_global_filter_sees_every_value_after_its_own_filters() {
    let env = Environment::builder().build();
    let globals = Value::hash([
        ("a", Value::str("<b>")),
        ("list", Value::array([Value::str("<"), Value::str(">")])),
    ]);
    // How a host escapes HTML: every output, `echo` and `assign` goes through the function,
    // so what is assigned or captured and then written is escaped twice, as in Ruby. A
    // condition and `cycle` read the value as it is.
    let escape: limpid::GlobalFilter = Arc::new(|value, cx| cx.invoke("escape", value, &[]));
    let options = || RenderOptions { global_filter: Some(escape.clone()), ..Default::default() };
    let source = "{{ a }}|{{ a | upcase }}|{% echo a %}|{% assign x = a %}{{ x }}\
        |{% capture c %}{{ a }}{% endcapture %}{{ c }}|{{ 1 | divided_by: 0 }}\
        |{% for i in list %}{{ i }}{% endfor %}|{{ list }}|[{{ nothing }}]\
        |{% if a == '<b>' %}same{% endif %}|{% cycle a, a %}";
    assert_eq!(
        render(&env, source, &globals, options()),
        "&lt;b&gt;|&lt;B&gt;|&lt;b&gt;|&amp;lt;b&amp;gt;|&amp;lt;b&amp;gt;\
         |Liquid error (line 1): divided by 0|&lt;&gt;|[&quot;&lt;&quot;, &quot;&gt;&quot;]|[]\
         |same|<b>"
    );
    // Without one, output is Liquid's.
    assert_eq!(render(&env, "{{ a }}", &globals, RenderOptions::default()), "<b>");

    // Its error is the error of the tag it ran for: written by `{{ }}`, dropped by `assign`.
    let refuse: limpid::GlobalFilter = Arc::new(|value, _cx| match value.as_int() {
        Some(two) if *two == Int::from(2) => Err(Error::argument("no")),
        _ => Ok(value),
    });
    let options = RenderOptions { global_filter: Some(refuse), ..Default::default() };
    assert_eq!(
        render(&env, "{{ 1 }}{{ 2 }}{% assign q = 2 %}[{{ q }}]{{ 3 }}", &globals, options),
        "1Liquid error (line 1): no[]3"
    );
}

/// A drop with one method, for what strict variables make of a method it does not have.
#[derive(Debug)]
struct Titled;

impl Object for Titled {
    fn get(&self, key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok((key_name(key) == Some("title")).then(|| Value::str("T")))
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("Titled"))
    }
}

/// What Ruby Liquid answers for each of these. It builds the context of a partial that
/// `render` renders anew (`Context#new_isolated_subcontext`) and carries the registers, the
/// filters, the errors and the exception renderer into it, and not `global_filter`,
/// `strict_variables` or `strict_filters`. `include` shares its caller's context.
#[test]
fn a_render_partial_keeps_the_registers_and_the_renderer_and_not_the_other_options() {
    let partials: HashMap<String, String> = [
        ("p", "{{ v }}{% assign w = v %}{{ w }}"),
        ("q", "{{ a }}"),
        ("nest", "{{ v }}<{% render 'p', v: v %}>"),
        ("cap", "{% capture c %}{{ v }}{% endcapture %}{{ c }}"),
        ("svi", "[{{ missing }}]"),
        ("sfi", "[{{ 1 | nofilter }}]"),
        ("sv", "[{{ d.title }}{{ d.nothing }}{{ missing }}{{ 1 | nofilter }}]"),
        ("sd", "[{{ d.title }}{{ d.nothing }}]"),
        ("bad", "x{{ 1 | divided_by: 0 }}y"),
        ("reg", "{{ 1 | register }}{{ 'a' | shout }}"),
    ]
    .into_iter()
    .map(|(name, source)| (name.to_string(), source.to_string()))
    .collect();
    let env = Environment::builder()
        .filter_fn("register", Arity::exactly(0), |_input, _args, cx| {
            Ok(Value::str(cx.register::<Locale>().map_or("", |locale| locale.currency)))
        })
        .filter_fn("shout", Arity::exactly(0), |input, _args, cx| {
            Ok(Value::str(format!("{}!", to_s(&input, cx)?.to_string_lossy())))
        })
        .partials(partials)
        .build();
    let globals = Value::hash([
        ("a", Value::str("<b>")),
        ("l", Value::array([Value::str("<"), Value::str(">")])),
        ("d", Value::object(Titled)),
    ]);
    let options = ParseOptions {
        line_numbers: true,
        name: Some("index".to_string()),
        ..ParseOptions::default()
    };
    // The output, and every error the render recorded.
    let run = |source: &str, options_of: &dyn Fn() -> RenderOptions| {
        let template = env.parse(source, &options).unwrap();
        let rendered = template.render(&globals, options_of()).unwrap();
        let errors: Vec<String> = rendered.errors.iter().map(Error::to_string).collect();
        (String::from_utf8(rendered.output).unwrap(), errors.join(" ; "))
    };
    let clean = |text: &str| (text.to_string(), String::new());

    // The global filter: on in the template and in what it includes, off in what it renders,
    // and on again after it.
    let escape: limpid::GlobalFilter = Arc::new(|value, cx| cx.invoke("escape", value, &[]));
    let wrap: limpid::GlobalFilter =
        Arc::new(|value, cx| Ok(Value::str(format!("[{}]", to_s(&value, cx)?.to_string_lossy()))));
    let with = |filter: &limpid::GlobalFilter| {
        let filter = filter.clone();
        move || RenderOptions { global_filter: Some(filter.clone()), ..Default::default() }
    };
    let source = "{{ a }}|{% render 'p', v: a %}|{% include 'q' %}|{% render 'p' for l %}\
        |{% render 'p' with a as v %}";
    assert_eq!(run(source, &with(&escape)), clean("&lt;b&gt;|<b><b>|&lt;b&gt;||<b><b>"));
    assert_eq!(run(source, &with(&wrap)), clean("[<b>]|<b><b>|[<b>]||<b><b>"));
    assert_eq!(
        run("{% render 'nest', v: a %}|{% include 'p', v: a %}|{{ a }}", &with(&wrap)),
        clean("<b><<b><b>>|[<b>][[<b>]]|[<b>]")
    );
    assert_eq!(
        run("{% render 'cap', v: a %}|{% include 'cap', v: a %}", &with(&wrap)),
        clean("<b>|[[<b>]]")
    );
    assert_eq!(
        run("{% render 'p', v: a %}{{ a }}{% assign z = a %}{{ z }}", &with(&wrap)),
        clean("<b><b>[<b>][[<b>]]")
    );
    assert_eq!(
        run("{% for i in l %}{% include 'q' %}{% render 'q' %}{% endfor %}", &with(&wrap)),
        clean("[<b>]<b>[<b>]<b>")
    );

    // Strict variables and strict filters, the same way.
    let strict = |variables: bool, filters: bool| {
        move || RenderOptions {
            strict_variables: variables,
            strict_filters: filters,
            ..Default::default()
        }
    };
    let both = strict(true, true);
    let missing = |name: &str| format!("Liquid error ({name} line 1): undefined variable missing");
    let nofilter = |name: &str| format!("Liquid error ({name} line 1): undefined filter nofilter");
    let nothing = |name: &str| format!("Liquid error ({name} line 1): undefined method nothing");
    let two = |first: String, second: String| format!("{first} ; {second}");
    assert_eq!(
        run("[{{ missing }}{{ 1 | nofilter }}]", &both),
        ("[]".to_string(), two(missing("index"), nofilter("index")))
    );
    assert_eq!(run("{% render 'svi' %}{% render 'sfi' %}", &both), clean("[][1]"));
    assert_eq!(
        run("{% include 'svi' %}{% include 'sfi' %}", &both),
        ("[][]".to_string(), two(missing("svi"), nofilter("sfi")))
    );
    // An argument of `render` is evaluated where it was written, which is strict.
    assert_eq!(
        run("{% render 'p', v: missing %}|ok", &both),
        ("|ok".to_string(), missing("index"))
    );
    assert_eq!(
        run("{% render 'svi' %}[{{ missing }}{{ 1 | nofilter }}]", &both),
        ("[][]".to_string(), two(missing("index"), nofilter("index")))
    );
    assert_eq!(run("{% render 'nest', v: 1 %}{% render 'svi' %}", &both), clean("1<11>[]"));
    assert_eq!(
        run("{% render 'svi' %}{% render 'sfi' %}[{{ 1 | nofilter }}]", &strict(true, false)),
        clean("[][1][1]")
    );
    assert_eq!(
        run("{% render 'svi' %}{% render 'sfi' %}[{{ missing }}]", &strict(false, true)),
        clean("[][1][]")
    );
    // A method a drop does not have is an error by the frame that asks for it.
    assert_eq!(
        run("{{ d.title }}{{ d.nothing }}|ok", &both),
        ("T|ok".to_string(), nothing("index"))
    );
    assert_eq!(run("{% render 'sv', d: d %}|ok", &both), clean("[T1]|ok"));
    assert_eq!(run("{% include 'sd' %}|ok", &both), ("[T]|ok".to_string(), nothing("sd")));
    assert_eq!(
        run("{% assign e = d %}{% render 'sd', d: e %}{{ e.nothing }}|ok", &both),
        ("[T]|ok".to_string(), nothing("index"))
    );

    // Raise mode: what a render partial does not raise, an included one does.
    let raised = |source: &str| {
        let template = env.parse(source, &options).unwrap();
        let options = RenderOptions { mode: RenderMode::Raise, ..both() };
        match template.render(&globals, options) {
            Ok(rendered) => String::from_utf8(rendered.output).unwrap(),
            Err(error) => format!("RAISED {error}"),
        }
    };
    assert_eq!(raised("{% render 'svi' %}{% render 'sfi' %}|ok"), "[][1]|ok");
    assert_eq!(raised("{% render 'sv', d: d %}|ok"), "[T1]|ok");
    assert_eq!(raised("{% include 'svi' %}|ok"), format!("RAISED {}", missing("svi")));
    assert_eq!(raised("{% include 'sfi' %}|ok"), format!("RAISED {}", nofilter("sfi")));
    assert_eq!(raised("{% include 'sd' %}|ok"), format!("RAISED {}", nothing("sd")));

    // The registers and the filters reach a partial either way.
    let registers = || RenderOptions {
        registers: Registers::new().with(Locale { currency: "S" }),
        ..Default::default()
    };
    assert_eq!(
        run("{% render 'reg' %}|{% include 'reg' %}|{{ 1 | register }}", &registers),
        clean("Sa!|Sa!|S")
    );

    // So does the exception renderer.
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let renderer = || -> RenderOptions {
        let seen = seen.clone();
        let renderer: limpid::ErrorRenderer = Arc::new(move |error: &Error| {
            let mut seen = seen.lock().unwrap();
            seen.push(error.to_string());
            format!("<!-- {} -->", seen.len())
        });
        RenderOptions { exception_renderer: Some(renderer), ..Default::default() }
    };
    let bad = "Liquid error (bad line 1): divided by 0";
    assert_eq!(
        run("{% render 'bad' %}|{% include 'bad' %}|{{ 1 | divided_by: 0 }}", &renderer),
        (
            "x<!-- 1 -->y|x<!-- 2 -->y|<!-- 3 -->".to_string(),
            format!("{bad} ; {bad} ; Liquid error (index line 1): divided by 0")
        )
    );
    assert_eq!(seen.lock().unwrap().len(), 3);
}

/// What Ruby Liquid answers for `self` under strict variables. `self` keeps the variables of
/// the context it was made in, and whether a name it does not have is an error is asked of
/// the context that looks the name up (`VariableLookup#evaluate`): the caller's `self` handed
/// to a partial that `render` renders is not strict there, and it is in an included one.
#[test]
fn self_is_strict_by_the_frame_that_looks_a_name_up_on_it() {
    let partials: HashMap<String, String> = [
        ("sp", "[{{ s.missing }}{{ s.a }}{{ s['nope'] }}]"),
        ("own", "[{{ self.missing }}{{ missing }}{{ self.a }}]"),
        ("deep", "<{% render 'sp', s: s %}>"),
        ("mk", "{% assign v = 'V' %}{% render 'sp2', s: self %}"),
        ("sp2", "[{{ s.v }}{{ s.missing }}{{ s.a }}]"),
        ("dn", "[{{ s.d.title }}{{ s.d.nothing }}]"),
        ("chain", "[{{ s.a.missing }}]"),
        ("cmd", "[{{ s.size }}{{ s.first }}]"),
        ("isp", "({% include 'sp' %})"),
    ]
    .into_iter()
    .map(|(name, source)| (name.to_string(), source.to_string()))
    .collect();
    let env = Environment::builder().partials(partials).build();
    let globals = Value::hash([
        ("a", Value::str("A")),
        ("n", Value::Nil),
        ("d", Value::object(Titled)),
        ("size", Value::str("SZ")),
    ]);
    let options = ParseOptions {
        line_numbers: true,
        name: Some("index".to_string()),
        ..ParseOptions::default()
    };
    let strict = |mode| RenderOptions { mode, strict_variables: true, ..Default::default() };
    // The output and every error recorded in inline mode, and what raise mode gives.
    let run = |source: &str| {
        let template = env.parse(source, &options).unwrap();
        let rendered = template.render(&globals, strict(RenderMode::Inline)).unwrap();
        let errors: Vec<String> = rendered.errors.iter().map(Error::to_string).collect();
        let raised = match template.render(&globals, strict(RenderMode::Raise)) {
            Ok(rendered) => String::from_utf8(rendered.output).unwrap(),
            Err(error) => format!("RAISED {error}"),
        };
        (String::from_utf8(rendered.output).unwrap(), errors.join(" ; "), raised)
    };
    let clean = |text: &str| (text.to_string(), String::new(), text.to_string());
    // Errors recorded, of which raise mode raises the first.
    let failing = |text: &str, errors: &[String]| {
        (text.to_string(), errors.join(" ; "), format!("RAISED {}", errors[0]))
    };
    let variable =
        |name: &str, key: &str| format!("Liquid error ({name} line 1): undefined variable {key}");
    let method =
        |name: &str, key: &str| format!("Liquid error ({name} line 1): undefined method {key}");

    // In the template that made it, a name `self` does not have is an error.
    assert_eq!(
        run("[{{ self.missing }}{{ self['nope'] }}{{ self.a }}{{ self.n }}]|ok"),
        failing("[A]|ok", &[variable("index", "missing"), variable("index", "nope")])
    );
    // Handed to a partial that `render` renders it is nil there, however it got there.
    assert_eq!(run("{% render 'sp', s: self %}|ok"), clean("[A]|ok"));
    assert_eq!(run("{% render 'sp' with self as s %}|ok"), clean("[A]|ok"));
    assert_eq!(run("{% render 'sp' for self as s %}|ok"), clean("[A]|ok"));
    assert_eq!(run("{% assign s = self %}{% render 'sp', s: s %}|ok"), clean("[A]|ok"));
    assert_eq!(run("{% render 'deep', s: self %}|ok"), clean("<[A]>|ok"));
    assert_eq!(run("{% render 'cmd', s: self %}|ok"), clean("[SZ]|ok"));
    assert_eq!(run("{% render 'dn', s: self %}|ok"), clean("[T]|ok"));
    assert_eq!(run("{% render 'chain', s: self %}|ok"), clean("[]|ok"));
    // The partial's own `self` is not strict either, and it has what the partial assigned.
    assert_eq!(run("{% render 'own' %}|ok"), clean("[A]|ok"));
    assert_eq!(run("{% render 'mk' %}|ok"), clean("[VA]|ok"));
    // The same `self` is strict again where the template looks a name up on it, and an
    // argument of `render` is looked up where it was written.
    assert_eq!(
        run("{% assign s = self %}{% render 'sp', s: s %}|[{{ s.missing }}]|ok"),
        failing("[A]|[]|ok", &[variable("index", "missing")])
    );
    assert_eq!(
        run("{% render 'sp', s: self.missing %}|ok"),
        failing("|ok", &[variable("index", "missing")])
    );
    // An included partial shares its caller's context, and there it is an error.
    let both = [variable("sp", "missing"), variable("sp", "nope")];
    assert_eq!(run("{% include 'sp', s: self %}|ok"), failing("[A]|ok", &both));
    assert_eq!(run("{% assign s = self %}{% include 'isp' %}|ok"), failing("([A])|ok", &both));
    assert_eq!(
        run("{% include 'own' %}|ok"),
        failing("[A]|ok", &[variable("own", "missing"), variable("own", "missing")])
    );
    assert_eq!(
        run("{% include 'cmd', s: self %}|ok"),
        failing("[SZ]|ok", &[variable("cmd", "first")])
    );
    assert_eq!(
        run("{% include 'dn', s: self %}|ok"),
        failing("[T]|ok", &[method("dn", "nothing")])
    );
    assert_eq!(
        run("{% include 'chain', s: self %}|ok"),
        failing("[]|ok", &[variable("chain", "missing")])
    );
}

/// What Ruby Liquid answers when a filter reads a property of `self`, as `map` and `where` do.
/// That is `SelfDrop#[]`, which looks the variable up and makes nil of one nobody set
/// (`rescue UndefinedVariable`), so strict variables never fail it, and which finds `self`
/// under its own name. A drop read the same way still misses a method it does not have.
#[test]
fn a_filter_reads_a_property_of_self_as_a_variable_that_is_never_undefined() {
    let partials: HashMap<String, String> = [
        ("spf", "[{{ s | map: 'missing' | join: ',' }}|{{ s | map: 'a' | join: ',' }}]"),
        ("spw", "[{{ s | where: 'missing' | size }}{{ s | where: 'a' | size }}]"),
        (
            "smap",
            "[{{ s | map: 'self' | map: 'a' }}{{ self | map: 's' | map: 'missing' }}\
             {{ s | map: 'd' | map: 'nothing' }}]",
        ),
    ]
    .into_iter()
    .map(|(name, source)| (name.to_string(), source.to_string()))
    .collect();
    let env = Environment::builder().partials(partials).build();
    let globals =
        Value::hash([("a", Value::str("A")), ("n", Value::Nil), ("d", Value::object(Titled))]);
    let options = ParseOptions {
        line_numbers: true,
        name: Some("index".to_string()),
        ..ParseOptions::default()
    };
    let strict = |mode| RenderOptions { mode, strict_variables: true, ..Default::default() };
    // The output and every error recorded in inline mode, and what raise mode gives.
    let run = |source: &str| {
        let template = env.parse(source, &options).unwrap();
        let rendered = template.render(&globals, strict(RenderMode::Inline)).unwrap();
        let errors: Vec<String> = rendered.errors.iter().map(Error::to_string).collect();
        let raised = match template.render(&globals, strict(RenderMode::Raise)) {
            Ok(rendered) => String::from_utf8(rendered.output).unwrap(),
            Err(error) => format!("RAISED {error}"),
        };
        (String::from_utf8(rendered.output).unwrap(), errors.join(" ; "), raised)
    };
    let clean = |text: &str| (text.to_string(), String::new(), text.to_string());
    let failing =
        |text: &str, error: &str| (text.to_string(), error.to_string(), format!("RAISED {error}"));

    // A name nobody set is nil to every filter that reads a property.
    assert_eq!(run("[{{ self | map: 'missing' | join: ',' }}]|ok"), clean("[]|ok"));
    assert_eq!(run("[{{ self | where: 'missing' | size }}]|ok"), clean("[0]|ok"));
    assert_eq!(run("[{{ self | sum: 'missing' }}]|ok"), clean("[0]|ok"));
    assert_eq!(
        run("[{{ self | uniq: 'missing' | size }}{{ self | compact: 'missing' | size }}]|ok"),
        clean("[10]|ok")
    );
    assert_eq!(
        run("[{{ self | find: 'missing', 1 }}{{ self | has: 'missing' }}\
             {{ self | find_index: 'missing', 1 }}]|ok"),
        clean("[false]|ok")
    );
    assert_eq!(
        run(
            "[{{ self | reject: 'missing' | size }}{{ self | sort_natural: 'missing' | size }}]|ok"
        ),
        clean("[11]|ok")
    );
    // The lookup of the same name on the same `self` is the error it was.
    assert_eq!(
        run("{% assign s = self %}[{{ s | map: 'missing' | size }}{{ s.missing }}]|ok"),
        failing("[1]|ok", "Liquid error (index line 1): undefined variable missing")
    );
    // Under its own name it finds itself, where a lookup of `self.self` finds nothing.
    assert_eq!(
        run("[{{ self | map: 'self' }}|{{ self | map: 'self' | map: 'a' }}\
             |{{ self | where: 'self' | size }}]|ok"),
        clean("[Liquid::SelfDrop|A|1]|ok")
    );
    assert_eq!(
        run("[{{ self.self }}]|ok"),
        failing("[]|ok", "Liquid error (index line 1): undefined variable self")
    );
    // What it finds is a value like any other: a drop there still misses a method, as a drop
    // that is the filter's own input does.
    let nothing = "Liquid error (index line 1): undefined method nothing";
    assert_eq!(
        run("[{{ self | map: 'n' }}{{ self | map: 'd' | map: 'title' }}\
             {{ self | map: 'd' | map: 'nothing' }}]|ok"),
        failing("[T]|ok", nothing)
    );
    assert_eq!(
        run("[{{ d | map: 'title' }}{{ d | map: 'nothing' }}]|ok"),
        failing("[T]|ok", nothing)
    );
    // In a partial either way, where only the drop's method depends on which.
    assert_eq!(run("{% include 'spf', s: self %}|ok"), clean("[|A]|ok"));
    assert_eq!(run("{% include 'spw', s: self %}|ok"), clean("[01]|ok"));
    assert_eq!(run("{% render 'spf', s: self %}|ok"), clean("[|A]|ok"));
    assert_eq!(run("{% render 'spw', s: self %}|ok"), clean("[01]|ok"));
    assert_eq!(run("{% render 'smap', s: self %}|ok"), clean("[A]|ok"));
    assert_eq!(
        run("{% include 'smap', s: self %}|ok"),
        failing("[A]|ok", "Liquid error (smap line 1): undefined method nothing")
    );
}

#[test]
fn an_error_renderer_decides_what_an_inline_error_writes() {
    let env = Environment::builder().build();
    let source = "a{{ 1 | divided_by: 0 }}b{% assign y = 1 | divided_by: 0 %}c\
        {{ nope | nofilter }}d{% include 'x' %}e";
    let seen: Arc<Mutex<Vec<ErrorKind>>> = Arc::default();
    let renderer = |seen: &Arc<Mutex<Vec<ErrorKind>>>| -> limpid::ErrorRenderer {
        let seen = seen.clone();
        Arc::new(move |error: &Error| {
            let mut seen = seen.lock().unwrap();
            seen.push(error.kind());
            format!("<!-- {} -->", seen.len())
        })
    };
    // It is asked about the error of the blank `assign` too, whose text is dropped.
    let options = RenderOptions { exception_renderer: Some(renderer(&seen)), ..Default::default() };
    assert_eq!(render(&env, source, &Value::Nil, options), "a<!-- 1 -->bcd<!-- 3 -->e");
    let kinds = [ErrorKind::ZeroDivision, ErrorKind::ZeroDivision, ErrorKind::FileSystem];
    assert_eq!(*seen.lock().unwrap(), kinds);

    // An undefined variable is an error it sees and the page does not.
    seen.lock().unwrap().clear();
    let options = RenderOptions {
        exception_renderer: Some(renderer(&seen)),
        strict_variables: true,
        strict_filters: true,
        ..Default::default()
    };
    assert_eq!(render(&env, source, &Value::Nil, options), "a<!-- 1 -->bcd<!-- 4 -->e");
    assert_eq!(seen.lock().unwrap().get(2), Some(&ErrorKind::UndefinedVariable));

    // A limit's message, which replaces the whole output, is its text as well.
    seen.lock().unwrap().clear();
    let options = RenderOptions {
        exception_renderer: Some(renderer(&seen)),
        limits: Limits { render_score: Some(10), ..Limits::default() },
        ..Default::default()
    };
    let source = "x{% for i in (1..100) %}{{ i }}{% endfor %}";
    assert_eq!(render(&env, source, &Value::Nil, options), "<!-- 1 -->");
    assert_eq!(*seen.lock().unwrap(), [ErrorKind::Memory]);

    // Raise mode hands the error itself to the caller and does not ask.
    seen.lock().unwrap().clear();
    let options = RenderOptions {
        exception_renderer: Some(renderer(&seen)),
        mode: RenderMode::Raise,
        ..Default::default()
    };
    let template = env.parse("{{ 1 | divided_by: 0 }}", &ParseOptions::default()).unwrap();
    assert_eq!(template.render(&Value::Nil, options).unwrap_err().kind(), ErrorKind::ZeroDivision);
    assert!(seen.lock().unwrap().is_empty());
}

/// What Ruby Liquid's renderer is called with when a limit ends a partial: the reference
/// rescues the limit's error where the partial's render ends, hands it to the renderer and
/// drops the text, and the caller goes on.
#[test]
fn an_error_renderer_is_asked_about_the_limit_that_ends_a_partial() {
    let partials: HashMap<String, String> = [
        ("loop", "L{% for i in (1..100) %}{{ i }}{% endfor %}"),
        ("outer", "O{% render 'loop' %}P"),
    ]
    .into_iter()
    .map(|(name, source)| (name.to_string(), source.to_string()))
    .collect();
    let env = Environment::builder().partials(partials).build();
    let globals = Value::hash([("l", Value::array([Value::str("<"), Value::str(">")]))]);
    let options = ParseOptions {
        line_numbers: true,
        name: Some("index".to_string()),
        ..ParseOptions::default()
    };
    // The output, and every error the renderer was called with, in order.
    let run = |source: &str| {
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let renderer: limpid::ErrorRenderer = {
            let seen = seen.clone();
            Arc::new(move |error: &Error| {
                let mut seen = seen.lock().unwrap();
                seen.push(error.to_string());
                format!("<!-- {} -->", seen.len())
            })
        };
        let render_options = RenderOptions {
            exception_renderer: Some(renderer),
            limits: Limits { render_score: Some(10), ..Limits::default() },
            ..Default::default()
        };
        let template = env.parse(source, &options).unwrap();
        let rendered = template.render(&globals, render_options).unwrap();
        let recorded: Vec<String> = rendered.errors.iter().map(Error::to_string).collect();
        let seen = seen.lock().unwrap().join(" ; ");
        // The renderer sees the errors the render recorded, each once.
        assert_eq!(seen, recorded.join(" ; "), "{source}");
        (String::from_utf8(rendered.output).unwrap(), seen)
    };
    let limit = "Liquid error: Memory limits exceeded";
    let division = "Liquid error (index line 1): divided by 0";
    let answer = |output: &str, seen: &[&str]| (output.to_string(), seen.join(" ; "));
    assert_eq!(
        run("{% render 'loop' %}|{{ 1 | divided_by: 0 }}"),
        answer("L1234|<!-- 2 -->", &[limit, division])
    );
    assert_eq!(
        run("{% include 'loop' %}|{{ 1 | divided_by: 0 }}"),
        answer("L1234|<!-- 2 -->", &[limit, division])
    );
    assert_eq!(
        run("{% render 'loop' %}|{% render 'loop' %}|{{ 1 | divided_by: 0 }}"),
        answer("L1234|L1234|<!-- 3 -->", &[limit, limit, division])
    );
    // The limit ends the partial it was reached in, and the one that rendered it goes on.
    assert_eq!(
        run("{% render 'outer' %}|{{ 1 | divided_by: 0 }}"),
        answer("OL1234P|<!-- 2 -->", &[limit, division])
    );
    assert_eq!(run("{% render 'loop' for l %}|z"), answer("L1234L1234|z", &[limit, limit]));
    // At the root its text is the whole output.
    assert_eq!(run("x{% for i in (1..100) %}{{ i }}{% endfor %}"), answer("<!-- 1 -->", &[limit]));
}

#[test]
fn an_environment_is_listed_and_made_from_another() {
    let env = Environment::builder().build();
    let mut tags: Vec<&str> = env.tag_names().collect();
    tags.sort_unstable();
    assert_eq!(
        tags,
        [
            "#",
            "assign",
            "break",
            "capture",
            "case",
            "comment",
            "continue",
            "cycle",
            "decrement",
            "doc",
            "echo",
            "for",
            "if",
            "ifchanged",
            "include",
            "increment",
            "raw",
            "render",
            "tablerow",
            "unless",
        ]
    );
    assert!(env.filter_names().any(|name| name == "upcase"));

    // A storefront without `include` and without `upcase`: the standard set less two.
    let trimmed = Environment::builder().without_tag("include").without_filter("upcase").build();
    assert_eq!(trimmed.tag_names().count(), tags.len() - 1);
    let error = trimmed.parse("{% include 'x' %}", &ParseOptions::default()).unwrap_err();
    assert_eq!(error.to_string(), "Liquid syntax error: Unknown tag 'include'");
    assert_eq!(render(&trimmed, "{{ 'a' | upcase }}", &Value::Nil, RenderOptions::default()), "a");

    // One environment made from another: what it holds, with a tag added and one replaced.
    let shop = env.to_builder().tag("section", parse_here).without_tag("render").build();
    assert!(shop.tag("section").is_some() && shop.tag("render").is_none());
    assert!(env.tag("section").is_none() && env.tag("render").is_some());
    assert_eq!(shop.filter_names().count(), env.filter_names().count());

    // A tag and a filter looked up in one environment, registered in another under a new name.
    let (assign, upcase) = (env.tag("assign").unwrap(), env.filter("upcase").unwrap());
    let renamed = limpid::EnvironmentBuilder::empty()
        .tag("let", move |parser: &mut TagParser| assign.parse(parser))
        .filter("loud", upcase)
        .build();
    let source = "{% let x = 'a' | loud %}{{ x }}";
    assert_eq!(render(&renamed, source, &Value::Nil, RenderOptions::default()), "A");

    // `liquid` belongs to the parser, as in Ruby Liquid: a tag registered under the name is
    // kept and never called, and the tag works where nothing is registered.
    let odd = limpid::EnvironmentBuilder::empty().tag("liquid", parse_here).build();
    assert_eq!(odd.tag_names().collect::<Vec<_>>(), ["liquid"]);
    assert_eq!(render(&odd, "{% liquid %}[{{ 1 }}]", &Value::Nil, RenderOptions::default()), "[1]");
}

#[test]
fn a_standard_filter_can_be_replaced() {
    let env = Environment::builder()
        .filter_fn("upcase", Arity::exactly(0), |input, _args, cx| {
            Ok(Value::str(format!("<{}>", to_s(&input, cx)?.to_string_lossy())))
        })
        .build();
    assert_eq!(
        render(&env, "{{ 'a' | upcase | downcase }}", &Value::Nil, RenderOptions::default()),
        "<a>"
    );
}

#[test]
fn a_host_filter_recognises_its_own_objects() {
    let env = Environment::builder()
        .filter_fn("cents", Arity::exactly(0), |input, _args, _cx| {
            Ok(input.downcast::<Price>().map_or(Value::Nil, |price| Value::from(price.cents)))
        })
        .build();
    let globals = Value::hash([("price", Value::object(Price { cents: 990 }))]);
    assert_eq!(
        render(&env, "{{ price | cents }}|{{ 990 | cents }}", &globals, RenderOptions::default()),
        "990|"
    );
}

#[test]
fn an_empty_body_is_blank() {
    assert!(Body::default().blank() && Body::default().is_empty());
}

// Threads: a template is shared, and a render has a thread of its own.

#[test]
fn templates_and_values_are_shared_between_threads() {
    fn shared<T: Send + Sync>() {}
    shared::<Environment>();
    shared::<Template>();
    shared::<Value>();
    shared::<Error>();
    shared::<Rendered>();
    shared::<ParseOptions>();
    shared::<RenderOptions>();
    fn sent<T: Send>() {}
    sent::<Context>();

    let env = environment();
    let source = "{% for i in (1..50) %}{% ticket %}{{ i | money }}{% endfor %}{{ shop_name }}";
    let template = env.parse(source, &ParseOptions::default()).unwrap();
    let globals = Value::object(Shop { asked: Asked::default() });
    let expected = template.render(&globals, RenderOptions::default()).unwrap().output;
    std::thread::scope(|scope| {
        let renders: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    (0..10)
                        .map(|_| {
                            template.render(&globals, RenderOptions::default()).unwrap().output
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for render in renders {
            assert!(render.join().unwrap().iter().all(|output| *output == expected));
        }
    });
}

thread_local! {
    static REQUEST: Cell<u32> = const { Cell::new(0) };
}

/// Reads the calling thread's request id, and panics when asked to.
#[derive(Debug)]
struct Worker;

impl Object for Worker {
    fn get(&self, key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        match key_name(key) {
            Some("request") => Ok(Some(Value::from(i64::from(REQUEST.get())))),
            Some("crash") => panic!("connection pool exhausted"),
            _ => Ok(None),
        }
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("Worker"))
    }
}

#[test]
fn a_render_runs_on_a_thread_of_its_own() {
    let env = environment();
    let globals = Value::hash([("worker", Value::object(Worker))]);
    REQUEST.set(42);

    // A thread-local of the caller is not there for a hook. A register is.
    let template = env.parse("{{ worker.request }}", &ParseOptions::default()).unwrap();
    assert_eq!(template.render(&globals, RenderOptions::default()).unwrap().output, b"0");

    // A panic in a hook ends the render with its message, in inline mode too.
    let template = env.parse("before {{ worker.crash }}", &ParseOptions::default()).unwrap();
    let error = template.render(&globals, RenderOptions::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Internal);
    assert_eq!(error.cause(), Some("the render panicked: connection pool exhausted"));
    assert!(error.cause().unwrap().starts_with(limpid::RENDER_PANICKED));
}

#[test]
fn a_worker_reuses_the_stack_but_not_the_context_or_budget() {
    let env = environment();
    let globals = Value::hash([("worker", Value::object(Worker))]);
    REQUEST.set(42);
    limpid::with_render_stack(|| {
        assert_eq!(REQUEST.get(), 0);
        REQUEST.set(17);
        let template =
            env.parse("{{ worker.request }}{% increment n %}", &ParseOptions::default()).unwrap();
        let render = |limit| {
            template.render(
                &globals,
                RenderOptions {
                    mode: RenderMode::Raise,
                    limits: Limits { render_length: Some(limit), ..Default::default() },
                    ..Default::default()
                },
            )
        };
        assert_eq!(render(3).unwrap().output, b"170");
        assert_eq!(render(2).unwrap_err().kind(), ErrorKind::Memory);
        let crash = env.parse("before {{ worker.crash }}", &ParseOptions::default()).unwrap();
        let error = crash.render(&globals, RenderOptions::default()).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Internal);
        assert_eq!(error.cause(), Some("the render panicked: connection pool exhausted"));
        assert_eq!(render(3).unwrap().output, b"170");
    })
    .unwrap();
    assert_eq!(REQUEST.get(), 42);
}

#[test]
fn only_top_level_calls_can_reuse_a_worker_stack() {
    limpid::with_render_stack(|| {
        REQUEST.set(17);
        let env = environment();
        let template = env.parse("{{ worker.request }}", &ParseOptions::default()).unwrap();
        let globals = Value::hash([("worker", Value::object(Worker))]);
        let read = move || template.render(&globals, RenderOptions::default()).unwrap().output;
        let env = Environment::builder()
            .tag("check", move |_: &mut TagParser| -> Result<Box<dyn Node>, Error> {
                assert_eq!(REQUEST.get(), 17);
                assert_eq!(read(), b"0");
                panic!("parser stopped")
            })
            .build();
        for _ in 0..2 {
            let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                env.parse("{% check %}", &ParseOptions::default())
            }))
            .unwrap_err();
            assert_eq!(failure.downcast_ref::<&str>(), Some(&"parser stopped"));
        }
        let outer = env.parse("{{ worker.request }}", &ParseOptions::default()).unwrap();
        let globals = Value::hash([("worker", Value::object(Worker))]);
        let inner = outer.clone();
        let nested = globals.clone();
        let result = outer
            .render(
                &globals,
                RenderOptions {
                    output_filter: Some(Arc::new(move |v, _| {
                        assert_eq!(inner.render(&nested, RenderOptions::default())?.output, b"0");
                        Ok(v)
                    })),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(result.output, b"17");
    })
    .unwrap();
}

#[test]
fn blank_bodies_avoid_speculative_output_capacity() {
    let env = Environment::builder().build();
    let source = "{% assign x = 0 %}".repeat(300);
    let render = |text| {
        env.parse(text, &ParseOptions::default())
            .unwrap()
            .render(&Value::Nil, RenderOptions::default())
            .unwrap()
            .output
    };
    let output = render(&source);
    assert!(output.is_empty());
    assert_eq!(output.capacity(), 0);
    assert_eq!(render("  {% assign x = 0 %}\n"), b"  \n");
}
