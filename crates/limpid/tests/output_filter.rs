//! A host policy applied where values are written.
use std::collections::HashMap;
use std::sync::Arc;

use limpid::{
    Context, Environment, Error, ErrorKind, Limits, Object, OutputFilter, RenderMode,
    RenderOptions, Str, Template, Value,
};

fn parse(source: &str) -> Result<Template, Error> {
    let partials = HashMap::<String, String>::from([
        ("p".into(), "{{ v }}".into()),
        ("outer".into(), "{% render 'p', v: x %}{% echo x %}{% cycle x, x %}".into()),
    ]);
    let env = Environment::builder().partials(partials).build();
    env.parse(source, &Default::default())
}

fn escape() -> RenderOptions {
    RenderOptions {
        output_filter: Some(Arc::new(|value, cx| cx.invoke("escape", value, &[]))),
        ..Default::default()
    }
}

fn output(source: &str, options: RenderOptions) -> Result<Vec<u8>, Error> {
    let globals = Value::hash([("x", Value::str("<b>"))]);
    let rendered = parse(source)?.render(&globals, options)?;
    assert!(rendered.errors.is_empty(), "{:?}", rendered.errors);
    Ok(rendered.output)
}

#[test]
fn assignment_keeps_the_value_and_each_output_filters_once() {
    let source = "{% assign y = x %}{{ y }}|{% render 'p', v: x %}|{% cycle x, x %}";
    assert_eq!(output(source, RenderOptions::default()).unwrap(), b"<b>|<b>|<b>");
    assert_eq!(output(source, escape()).unwrap(), b"&lt;b&gt;|&lt;b&gt;|&lt;b&gt;");
}

#[test]
fn nested_partials_filter_at_the_write_and_leave_text_alone() {
    let source = "{% assign y = x %}{% if y == '<b>' %}<p>{{ y }}{% echo x | upcase %}</p>{% endif %}\
        |{% render 'outer' %}|{% include 'outer' %}";
    let triple = "&lt;b&gt;&lt;b&gt;&lt;b&gt;";
    assert_eq!(
        output(source, escape()).unwrap(),
        format!("<p>&lt;b&gt;&lt;B&gt;</p>|{triple}|{triple}").as_bytes()
    );
}

#[test]
fn the_global_filter_still_runs_first_where_ruby_calls_it() {
    let options = RenderOptions {
        global_filter: Some(Arc::new(|value, cx| cx.invoke("upcase", value, &[]))),
        ..escape()
    };
    let source = "{{ x }}|{% render 'p', v: x %}|{% include 'p', v: x %}|{% cycle x, x %}";
    assert_eq!(output(source, options).unwrap(), b"&lt;B&gt;|&lt;b&gt;|&lt;B&gt;|&lt;b&gt;");
}

#[test]
fn a_whole_array_passes_through_once_per_write_before_the_node_prints_it() {
    let globals = Value::hash([("list", Value::array([Value::str("a"), Value::str("b")]))]);
    let filter: OutputFilter = Arc::new(|value, _| match value {
        Value::Array(_) => Ok(Value::array([Value::str("["), value, Value::str("]")])),
        _ => Err(Error::argument("expected an array")),
    });
    let options = RenderOptions { output_filter: Some(filter), ..Default::default() };
    let template = parse("{{ list }}{% echo list %}{% cycle list, list %}").unwrap();
    let rendered = template.render(&globals, options).unwrap();
    assert!(rendered.errors.is_empty());
    assert_eq!(rendered.output, b"[ab][ab][ab]");
}

#[derive(Debug)]
struct Trusted;

impl Object for Trusted {
    fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(None)
    }
    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("<b>"))
    }
}

#[test]
fn trust_belongs_to_the_object_and_does_not_survive_capture() {
    let globals = Value::hash([("safe", Value::object(Trusted)), ("x", Value::str("<b>"))]);
    let options = RenderOptions {
        output_filter: Some(Arc::new(|value, cx| {
            if value.downcast::<Trusted>().is_some() {
                Ok(value)
            } else {
                cx.invoke("escape", value, &[])
            }
        })),
        ..Default::default()
    };
    let template = parse(
        "{% assign y = safe %}{% render 'p', v: y %}|{{ x }}|{{ x }}\
        |{% capture c %}{{ safe }}{{ x }}{% endcapture %}{{ c }}",
    )
    .unwrap();
    let rendered = template.render(&globals, options).unwrap();
    assert!(rendered.errors.is_empty());
    assert_eq!(rendered.output, b"<b>|&lt;b&gt;|&lt;b&gt;|&lt;b&gt;&amp;lt;b&amp;gt;");
}

#[test]
fn hook_errors_follow_the_render_mode_and_error_text_is_not_filtered() {
    let options = |mode| RenderOptions {
        mode,
        output_filter: Some(Arc::new(|_, _| Err(Error::argument("refused")))),
        exception_renderer: Some(Arc::new(|_| "<error>".into())),
        ..Default::default()
    };
    let template = parse("{% render 'p', v: 'x' %}{% echo 1 %}{% cycle 'a', 'b' %}").unwrap();
    let rendered = template.render(&Value::Nil, options(RenderMode::Inline)).unwrap();
    assert_eq!(rendered.output, b"<error><error><error>");
    assert_eq!(rendered.errors.len(), 3);
    let error = template.render(&Value::Nil, options(RenderMode::Raise)).unwrap_err();
    assert_eq!(error.message(), "refused");
}

#[test]
fn limits_count_the_bytes_after_expansion() {
    for (source, capturing) in
        [("{{ '<' }}", false), ("{% capture c %}{{ '<' }}{% endcapture %}", true)]
    {
        let template = parse(source).unwrap();
        let run = |cap| {
            let options = RenderOptions {
                mode: RenderMode::Raise,
                limits: Limits {
                    render_length: (!capturing).then_some(cap),
                    assign_score: capturing.then_some(cap),
                    ..Default::default()
                },
                ..escape()
            };
            template.render(&Value::Nil, options)
        };
        assert_eq!(run(3).unwrap_err().kind(), ErrorKind::Memory);
        run(4).unwrap();
    }
}
