//! The crate as a host uses it, through the public API alone: lazy data, a filter, a block
//! tag, a tag with render state, a source of partials, and a register.

// Tests assert with unwrap and index what they just built.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::sync::{Arc, Mutex};

use limpid::filters::{arg, keyword};
use limpid::syntax::{closing_tag, trims_after};
use limpid::value::{to_integer, to_s, truthy};
use limpid::{
    Arity, Body, Context, Environment, Error, ErrorKind, Expr, Filter, Node, Object, Output,
    ParseOptions, Partial, Partials, Registers, RenderMode, RenderOptions, Str, Tag, TagParser,
    Value,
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
