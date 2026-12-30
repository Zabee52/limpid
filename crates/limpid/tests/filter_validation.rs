//! Filter validation is a host policy, separate from Ruby's evaluation options.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use limpid::{
    Arity, Context, Environment, Error, ErrorKind, Node, Output, ParseMode, ParseOptions, Partial,
    Partials, RenderMode, RenderOptions, TagParser, Template, Value,
};

fn validating() -> ParseOptions {
    ParseOptions {
        validate_filters: true,
        line_numbers: true,
        name: Some("page".to_string()),
        ..ParseOptions::default()
    }
}

fn missing(error: &Error, name: &str) {
    assert_eq!(error.kind(), ErrorKind::UndefinedFilter);
    assert_eq!(error.message(), "undefined filter missing_filter");
    assert_eq!((error.template_name(), error.line()), (Some(name), Some(2)));
}

#[test]
fn validation_checks_even_unreached_chains_in_both_grammars() {
    let env = Environment::builder().build();
    for mode in [ParseMode::Strict, ParseMode::Strict2] {
        let options = ParseOptions { mode, ..validating() };
        for source in [
            "{% if false %}\n{{ x | upcase | missing_filter }}{% endif %}",
            "\n{% assign y = x | missing_filter %}",
            "\n{% echo x | missing_filter %}",
            "{% liquid\n  echo x | missing_filter\n%}",
        ] {
            missing(&env.parse(source, &options).unwrap_err(), "page");
        }
    }
}

#[test]
fn validation_uses_the_actual_registry_without_evaluating_filters_or_scanning_text() {
    let env = Environment::builder()
        .without_filter("upcase")
        .filter_fn("host", Arity::exactly(0), |_, _, _| Err(Error::argument("did run")))
        .build();
    let source = "{% raw %}{{ x | missing_filter }}{% endraw %}{{ 'a | b' | host | escape }}";
    env.parse(source, &validating()).unwrap();
    let error = env.parse("{{ x | upcase }}", &validating()).unwrap_err();
    assert_eq!(error.message(), "undefined filter upcase");
}

#[test]
fn validation_reaches_lazy_sources_only_when_loaded() {
    let env = Environment::builder()
        .partials(HashMap::from([
            ("outer".to_string(), "{% render 'p' %}".to_string()),
            ("p".to_string(), "{% if false %}\n{{ x | missing_filter }}{% endif %}".to_string()),
        ]))
        .build();
    let globals = Value::hash([("target", Value::str("p"))]);
    for source in ["{% include target %}", "{% render 'p' %}", "{% render 'outer' %}"] {
        let template = env.parse(source, &validating()).unwrap();
        let options = RenderOptions { mode: RenderMode::Raise, ..RenderOptions::default() };
        missing(&template.render(&globals, options).unwrap_err(), "p");
    }
    let unvisited = env.parse("{% if false %}{% render 'p' %}{% endif %}", &validating()).unwrap();
    assert!(unvisited.render(&globals, RenderOptions::default()).unwrap().errors.is_empty());
}

// Deliberately ignores both parse options and registry when looking up a cached template.
struct Cache {
    parsed: OnceLock<Template>,
    source: &'static str,
}

impl Partials for Cache {
    fn load(&self, _: &str, options: &ParseOptions, cx: &Context) -> Result<Partial, Error> {
        if let Some(template) = self.parsed.get() {
            return Ok(Partial::Template(template.clone()));
        }
        let template = cx.environment().parse(self.source, options)?;
        let _ = self.parsed.set(template.clone());
        Ok(Partial::Template(template))
    }
}

#[test]
fn a_permissive_or_differently_registered_cache_cannot_bypass_validation() {
    let env = Environment::builder().build();
    let trimmed = env.to_builder().without_filter("upcase").build();
    for (warm, source, checked) in [
        (ParseOptions::default(), "{% if false %}{{ x | missing_filter }}{% endif %}ok", &env),
        (validating(), "{{ 'ok' | upcase | downcase }}", &trimmed),
    ] {
        let cache = Arc::new(Cache { parsed: OnceLock::new(), source });
        let run = |env: &Environment, opts: &ParseOptions, root: &str| {
            let options = RenderOptions {
                mode: RenderMode::Raise,
                partials: Some(cache.clone()),
                ..RenderOptions::default()
            };
            let globals = Value::hash([("items", Value::array([]))]);
            env.parse(root, opts)?.render(&globals, options)
        };
        let render = "{% render 'p' %}";
        assert_eq!(run(&env, &warm, render).unwrap().output, b"ok");
        if warm.validate_filters {
            assert_eq!(run(&env, &validating(), render).unwrap().output, b"ok");
        }
        // An empty loop loads the partial but never calls render_into.
        for root in [render, "{% include 'p' %}", "{% render 'p' for items %}"] {
            let error = run(checked, &validating(), root).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Context);
            assert_eq!(error.template_name(), Some("p"));
        }
    }
}

#[test]
fn a_tag_cannot_render_an_unchecked_template_directly_into_a_validated_render() {
    #[derive(Debug)]
    struct Embed(Template);

    impl Node for Embed {
        fn render(&self, cx: &mut Context, out: &mut Output) -> Result<(), Error> {
            self.0.render_into(cx, out)
        }
    }

    let unchecked = Environment::builder()
        .build()
        .parse("{{ 1 | missing_filter }}", &ParseOptions::default())
        .unwrap();
    let env = Environment::builder()
        .tag("embed", move |_: &mut TagParser| -> Result<Box<dyn Node>, Error> {
            Ok(Box::new(Embed(unchecked.clone())))
        })
        .build();
    let template = env.parse("{% embed %}", &validating()).unwrap();
    let rendered = template.render(&Value::Nil, RenderOptions::default()).unwrap();
    assert_eq!(rendered.errors.first().unwrap().kind(), ErrorKind::Context);
}

#[test]
fn isolated_strictness_only_checks_calls_that_run_and_does_not_change_the_caller() {
    let env = Environment::builder()
        .partials(HashMap::from([
            ("outer".to_string(), "{% render 'p' %}".to_string()),
            (
                "p".to_string(),
                "{% if false %}{{ x | skipped }}{% endif %}\n{{ 'p' | missing_filter }}"
                    .to_string(),
            ),
        ]))
        .build();
    let opts = ParseOptions { line_numbers: true, ..ParseOptions::default() };
    let template =
        env.parse("{{ 'a' | unknown }}{% render 'outer' %}{{ 'b' | unknown }}", &opts).unwrap();
    let options =
        RenderOptions { strict_filters_in_isolated_frames: true, ..RenderOptions::default() };
    let rendered = template.render(&Value::Nil, options).unwrap();
    assert_eq!(rendered.output, b"a\nb");
    assert_eq!(rendered.errors.len(), 1);
    missing(rendered.errors.first().unwrap(), "p");

    let template = env.parse("{% render 'outer' %}", &opts).unwrap();
    let options = RenderOptions { strict_filters: true, ..RenderOptions::default() };
    let rendered = template.render(&Value::Nil, options).unwrap();
    assert_eq!(rendered.output, b"\np");
    assert!(rendered.errors.is_empty());
}
