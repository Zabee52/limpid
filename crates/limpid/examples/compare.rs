//! Our engine against the public `liquid` crate: same template, same data, same HTML.
//! `cargo run --release -p batik-liquid --example compare`
//!
//! Times are CPU time of this thread, taken in alternating rounds, so a busy machine skews both
//! sides alike.

use limpid::{Limits, Template, Value};
use serde_json::json;

const PAGE: &str = "<main>{% for s in sections %}<section class=\"{{ s.style }}\"><h2>{{ s.title | upcase }}</h2>\
{% if s.products.size > 0 %}<ul>{% for p in s.products %}<li class=\"card{% if forloop.first %} first{% endif %}\">\
<a href=\"{{ p.url }}\"><img src=\"{{ p.image }}\" alt=\"{{ p.title }}\"></a><h3>{{ p.title | truncate: 24 }}</h3>\
{% if p.compare_at > p.price %}<s>{{ p.compare_at }}</s>{% endif %}<b>{{ p.price | divided_by: 100 }}</b>\
{% for t in p.tags %}<i>{{ t }}</i>{% endfor %}</li>{% endfor %}</ul>{% else %}<p>empty</p>{% endif %}</section>{% endfor %}</main>";

fn cpu_us() -> f64 {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `t` is a valid timespec for the call to fill in.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    t.tv_sec as f64 * 1e6 + t.tv_nsec as f64 / 1e3
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn main() {
    let product = |i: i32| {
        json!({"title": format!("Indigo cloth number {i} & friends"), "url": format!("/products/{i}"),
            "image": format!("/assets/{i}.svg"), "price": 100_000 + i * 700, "compare_at": 110_000,
            "tags": ["new", "hand drawn", "cotton"]})
    };
    let section = |i: i32| {
        json!({"title": format!("Section {i}"), "style": "wide",
            "products": (0..12).map(product).collect::<Vec<_>>()})
    };
    let data = json!({ "sections": (0..8).map(section).collect::<Vec<_>>() });

    let ours = Template::parse("page", PAGE).unwrap();
    let Value::Object(globals) = Value::from(data.clone()) else { unreachable!() };
    // The public crate does not escape, so it is asked to where it matters.
    let escaped = PAGE.replace("{{ p.title }}", "{{ p.title | escape }}").replace("truncate: 24", "truncate: 24 | escape");
    let theirs = liquid::ParserBuilder::with_stdlib().build().unwrap().parse(&escaped).unwrap();
    let scope = liquid::to_object(&data).unwrap();

    let html = ours.render(&globals, Limits::default()).unwrap();
    assert_eq!(html, theirs.render(&scope).unwrap(), "the two engines disagree");

    let (rounds, per_round) = (101, 10);
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for _ in 0..rounds {
        for (times, run) in [
            (&mut a, &(|| ours.render(&globals, Limits::default()).unwrap().len()) as &dyn Fn() -> usize),
            (&mut b, &|| theirs.render(&scope).unwrap().len()),
        ] {
            let start = cpu_us();
            for _ in 0..per_round {
                std::hint::black_box(run());
            }
            times.push((cpu_us() - start) / per_round as f64);
        }
    }
    let (a, b) = (median(a), median(b));
    println!("{} bytes, median of {rounds} rounds", html.len());
    println!("ours          {a:7.1} us");
    println!("public crate  {b:7.1} us  ({:.2}x ours)", b / a);
}
