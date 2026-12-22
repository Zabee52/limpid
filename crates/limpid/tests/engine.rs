use limpid::{Kind, Limits, Map, Template, Value};
use serde_json::json;

fn data() -> serde_json::Value {
    json!({
        "name": "Nila", "n": 7, "neg": -7, "price": 129000, "f": 2.5, "yes": true, "no": false,
        "evil": "<script>alert('x')</script>", "blank": "  ", "none": null, "zero": 0,
        "tags": ["indigo", "wax", "indigo"], "nested": {"a": {"b": [10, 20, 30]}}, "key": "a",
        "products": [
            {"title": "Kawung", "price": 300, "sold": false},
            {"title": "Parang", "price": 100, "sold": true},
            {"title": "Truntum", "price": 200, "sold": false}
        ]
    })
}

fn globals() -> Map {
    match Value::from(data()) {
        Value::Object(o) => (*o).clone(),
        _ => unreachable!(),
    }
}

fn run(src: &str) -> String {
    Template::parse("t", src).unwrap().render(&globals(), Limits::default()).unwrap()
}

fn fail(src: &str) -> limpid::Error {
    match Template::parse("t", src) {
        Err(e) => e,
        Ok(t) => t.render(&globals(), Limits::default()).expect_err(src),
    }
}

/// Where Liquid's behaviour is not ours to choose, the public crate has to agree with us.
#[test]
fn agrees_with_the_public_crate() {
    let cases = [
        "a {{ name }} b {{ n }} {{ f }} {{ yes }}{{ none }}",
        "{{ nested.a.b[1] }}{{ nested[key].b.first }}{{ nested.a.b.last }}{{ tags.size }}",
        "x  {{- name -}}  y {%- if yes -%}  z  {%- endif -%}  w",
        "{% if n > 5 and n < 8 %}in{% elsif n == 9 %}nine{% else %}out{% endif %}",
        "{% unless no %}u{% endunless %}{% unless yes %}u{% else %}e{% endunless %}",
        "{% if tags contains 'wax' %}1{% endif %}{% if name contains 'il' %}2{% endif %}",
        "{% case n %}{% when 1, 2 %}low{% when 7 or 8 %}hit{% else %}no{% endcase %}",
        "{% case name %}{% when 'x' %}x{% else %}other{% endcase %}",
        "{% for p in products %}{{ forloop.index }}/{{ forloop.length }} {{ p.title }}{% unless forloop.last %}, {% endunless %}{% endfor %}",
        "{% for i in (1..5) %}{% if i == 2 %}{% continue %}{% endif %}{% if i == 5 %}{% break %}{% endif %}{{ i }}{% endfor %}",
        "{% for i in (1..9) reversed limit: 3 offset: 2 %}{{ i }}{% endfor %}",
        "{% for p in none %}x{% else %}empty{% endfor %}",
        "{% for a in (1..2) %}{% for b in (1..2) %}{{ a }}{{ b }} {% endfor %}{% endfor %}",
        "{% assign x = name | upcase %}{{ x }}{% for i in (1..2) %}{% assign x = i %}{% endfor %}{{ x }}",
        "{% capture c %}[{{ name }}]{% endcapture %}{{ c }}{{ c }}",
        "{% raw %}{{ name }}{% endraw %}{% comment %}{{ hidden {% endcomment %}!",
        "{{ n | plus: 3 }} {{ n | minus: 10 }} {{ n | times: 2 }} {{ n | divided_by: 2 }} {{ n | modulo: 4 }}",
        "{{ f | times: 3 }} {{ f | ceil }} {{ f | floor }} {{ neg | abs }} {{ 2.345 | round: 2 }}",
        "{{ n | at_least: 9 }} {{ n | at_most: 3 }}",
        "{{ name | append: '!' | prepend: '?' }} {{ name | downcase }} {{ 'abc def' | capitalize }}",
        "{{ 'a-b-c' | split: '-' | join: '+' }} {{ 'a-b' | replace: '-', '_' }} {{ 'a-b' | remove: '-' }}",
        "{{ 'hello world' | truncate: 8 }} {{ '  pad ' | strip }}|{{ name | size }}",
        "{{ tags | uniq | join: ',' }} {{ tags | reverse | join: ',' }} {{ tags | first }}{{ tags | last }}",
        "{{ products | map: 'title' | join: ',' }} {{ products | sort: 'price' | map: 'price' | join: ',' }}",
        "{{ products | where: 'sold', true | map: 'title' | join: ',' }}",
        "{{ tags | concat: tags | size }} {{ none | default: 'd' }} {{ no | default: 'd' }} {{ zero | default: 'd' }}",
    ];
    let parser = liquid::ParserBuilder::with_stdlib().build().unwrap();
    let scope = liquid::to_object(&data()).unwrap();
    let mut diffs = Vec::new();
    for src in cases {
        let theirs = match parser.parse(src).and_then(|t| t.render(&scope)) {
            Ok(s) => s,
            Err(e) => format!("ERROR {e}"),
        };
        let ours = run(src);
        if ours != theirs {
            diffs.push(format!("{src}\n  ours   {ours:?}\n  theirs {theirs:?}"));
        }
    }
    assert!(diffs.is_empty(), "{}", diffs.join("\n"));
}

#[test]
fn escapes_unless_told_not_to() {
    let safe = "&lt;script&gt;alert(&#39;x&#39;)&lt;/script&gt;";
    assert_eq!(run("{{ evil }}"), safe);
    assert_eq!(run("{{ evil | escape }}"), safe);
    assert_eq!(run("{% capture c %}<b>{{ evil }}</b>{% endcapture %}{{ c }}"), format!("<b>{safe}</b>"));
    assert_eq!(run("{% capture c %}<b>{% endcapture %}{{ c | append: evil }}"), format!("<b>{safe}"));
    assert_eq!(run("{% capture c %}<b>{% endcapture %}{{ evil | append: c }}"), format!("{safe}<b>"));
    assert_eq!(run("{{ evil | newline_to_br }}"), safe);
    assert_eq!(run("{{ evil | split: '|' }}"), safe);
    assert_eq!(run("{{ evil | upcase | downcase }}"), safe);
    assert_eq!(run("{{ evil | raw }}"), "<script>alert('x')</script>");
}

#[test]
fn conditions_group_to_the_right() {
    assert_eq!(run("{% if yes or no and no %}y{% else %}n{% endif %}"), "y");
    assert_eq!(run("{% if no and no or yes %}y{% else %}n{% endif %}"), "n");
    assert_eq!(run("{% if blank == blank %}{% endif %}{% if tags != empty %}y{% endif %}"), "y");
}

#[test]
fn errors_name_the_template_and_line() {
    let e = fail("one\ntwo {{ name | nope }}");
    assert_eq!((e.kind, e.to_string()), (Kind::Syntax, "t:2: unknown filter `nope`".into()));
    assert_eq!(fail("\n\n{{ n | divided_by: 0 }}").to_string(), "t:3: divided by zero");
    assert_eq!(fail("a\n{% if yes %}\nb").to_string(), "t:2: missing `{% endif %}`");
    assert_eq!(fail("{% endfor %}").to_string(), "t:1: unknown or misplaced tag `endfor`");
    assert_eq!(fail("{{ 'open }}").kind, Kind::Syntax);
    assert_eq!(fail("{{ name").kind, Kind::Syntax);
}

#[test]
fn runaway_templates_stop() {
    let grow = "{% assign s = 'xxxxxxxxxxxxxxxx' %}{% for i in (1..99) %}";
    let cases = [
        "{% for i in (1..9223372036854775807) %}{% endfor %}".to_string(),
        "{% for a in (1..9999) %}{% for b in (1..9999) %}{% for c in (1..9999) %}{% endfor %}{% endfor %}{% endfor %}".into(),
        "{% assign r = (1..9223372036854775807) %}".into(),
        "{% for i in (1..999999) %}0123456789012345678901234567890123456789{% endfor %}".into(),
        format!("{grow}{{% assign s = s | append: s %}}{{% endfor %}}"),
        format!("{grow}{{% assign s = s | replace: 'x', s %}}{{% endfor %}}"),
        format!("{grow}{{% capture s %}}{{{{ s }}}}{{{{ s }}}}{{% endcapture %}}{{% endfor %}}"),
        "{% assign a = 'a,b' | split: ',' %}{% for i in (1..99) %}{% assign a = a | concat: a %}{% endfor %}".into(),
        "{% assign a = (1..50000) %}{{ a | uniq | size }}".into(),
    ];
    for src in cases {
        assert_eq!(fail(&src).kind, Kind::Limit, "{src}");
    }
}

#[test]
fn deep_nesting_is_refused_before_it_can_overflow_the_stack() {
    let tags = "{% if yes %}".repeat(5000) + &"{% endif %}".repeat(5000);
    assert_eq!(fail(&tags).kind, Kind::Syntax);
    let index = "a[".repeat(5000) + "1" + &"]".repeat(5000);
    assert_eq!(fail(&format!("{{{{ {index} }}}}")).kind, Kind::Syntax);
    let cond = "{% if yes".to_string() + &" and yes".repeat(5000) + " %}{% endif %}";
    assert_eq!(fail(&cond).kind, Kind::Syntax);
}

#[test]
fn an_end_tag_does_not_share_its_brace_with_the_start() {
    assert_eq!(fail("{%raw%}{{%}}}").kind, Kind::Syntax);
}

#[test]
fn odd_input_never_panics() {
    let bits = ["{{", "}}", "{%", "%}", "-", "'", "|", ":", "..", "(", "[", "é", "for x in", "if", "endif", " ", "1", ".", "raw", "schema", "\n", "a"];
    let mut seed = 7u64;
    for _ in 0..20_000 {
        let mut s = String::new();
        for _ in 0..(seed >> 40) % 12 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            s += bits[(seed >> 33) as usize % bits.len()];
        }
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        if let Ok(t) = Template::parse("fuzz", &s) {
            let _ = t.render(&globals(), Limits { steps: 1000, ..Limits::default() });
        }
    }
}
