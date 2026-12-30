use std::collections::HashMap;

use limpid::{Environment, ErrorKind, ParseOptions, RenderMode, RenderOptions, Value};

fn limited(bytes: usize) -> ParseOptions {
    ParseOptions {
        name: Some("page".into()),
        max_source_bytes: Some(bytes),
        ..ParseOptions::default()
    }
}

#[test]
fn the_limit_counts_utf8_bytes_before_lexing() {
    let env = Environment::builder().build();
    let options = limited(4);
    for source in ["abc", "abcd", "한", "한a"] {
        env.parse(source, &options).unwrap();
    }
    for source in ["hello", "한ab", "{{foo"] {
        let error = env.parse(source, &options).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Memory);
        assert_eq!(error.template_name(), Some("page"));
    }
    env.parse("", &limited(0)).unwrap();
    assert_eq!(env.parse("x", &limited(0)).unwrap_err().kind(), ErrorKind::Memory);
    env.parse("hello", &ParseOptions::default()).unwrap();
}

#[test]
fn each_loaded_source_has_its_own_budget_and_name() {
    for tag in ["include", "render"] {
        let root = format!("{{% {tag} 'a' %}}");
        let middle = format!("{{% {tag} 'b' %}}");
        let cap = root.len();
        for len in [cap - 1, cap, cap + 1] {
            let leaf = "x".repeat(len);
            let files = HashMap::from([("a".into(), middle.clone()), ("b".into(), leaf.clone())]);
            let env = Environment::builder().partials(files).build();
            let render = |options| {
                env.parse(&root, &options).unwrap().render(
                    &Value::Nil,
                    RenderOptions { mode: RenderMode::Raise, ..RenderOptions::default() },
                )
            };
            if len > cap {
                let error = render(limited(cap)).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::Memory);
                assert_eq!(error.template_name(), Some("b"));
                assert_eq!(render(ParseOptions::default()).unwrap().output, leaf.as_bytes());
            } else {
                assert_eq!(render(limited(cap)).unwrap().output, leaf.as_bytes());
            }
        }
    }
}
