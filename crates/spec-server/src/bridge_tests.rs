//! The bridge end to end: a value crosses the wire, a template uses it, and the output is what
//! Ruby Liquid renders for the same object. Each expectation is the reference's own answer:
//! plain Ruby Liquid's, and under `active_support` that of Ruby Liquid with ActiveSupport.

use serde_json::{Value as Json, json};

use super::{Server, answer};

/// What a render with these options answers: the output, or the error of raise mode.
fn rendered(environment: &Json, template: &str, options: Json) -> Json {
    let mut server = Server::new();
    let mut ask = |method: &str, params: Json| {
        let request = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        answer(&mut server, request.to_string().as_bytes()).expect("an answer")["result"].clone()
    };
    let compile = json!({ "template": template, "options": { "line_numbers": true } });
    let id = ask("compile", compile)["template_id"].clone();
    ask("render", json!({ "template_id": id, "environment": environment, "options": options }))
}

/// The output of a render that names no `active_support`, in inline mode.
fn output(environment: &Json, template: &str) -> String {
    let answer = rendered(environment, template, json!({ "strict_errors": false }));
    answer["output"].as_str().expect("an output").to_string()
}

/// The output with `active_support` on.
fn output_with_active_support(environment: &Json, template: &str) -> String {
    let options = json!({ "strict_errors": false, "active_support": true });
    rendered(environment, template, options)["output"].as_str().expect("an output").to_string()
}

/// The class and the message of the error a render raises.
fn raised(environment: &Json, template: &str) -> (String, String) {
    let error = rendered(environment, template, json!({ "strict_errors": true }))["error"].clone();
    let field = |name: &str| error[name].as_str().expect("an error").to_string();
    (field("class"), field("message"))
}

fn no_method(receiver: &str) -> (String, String) {
    ("NoMethodError".to_string(), format!("undefined method 'html_safe?' for {receiver}"))
}

fn object(class: &str, ivars: Json) -> Json {
    json!({ "_ruby_type": "Object", "class": class, "ivars": ivars })
}

#[test]
fn a_drop_answers_what_its_class_defines_and_nothing_else() {
    let drop = object("SecurityVictimDrop", json!([["name", "Widget"], ["internal_state", "x"]]));
    let env = json!({ "d": drop, "h": { "k": drop } });
    assert_eq!(output(&env, "{{ d }}"), "SecurityVictimDrop");
    assert_eq!(output(&env, "[{{ d.name }}|{{ d.price }}|{{ d.internal_state }}]"), "[Widget|42|]");
    assert_eq!(
        output(&env, "{{ d.to_liquid }}|{{ d.inspect }}|{{ d.class }}"),
        "SecurityVictimDrop||"
    );
    assert_eq!(output(&env, "{{ h }}|{{ h.k.name }}"), "{\"k\"=>SecurityVictimDrop}|Widget");
    assert_eq!(output(&env, "{% for x in d %}x{% else %}none{% endfor %}"), "none");
}

#[test]
fn the_size_filter_calls_the_method_and_a_lookup_calls_the_index() {
    let env = json!({ "d": object("CountingDrop", json!([["access_count", 0]])) });
    assert_eq!(output(&env, "[{{ d.size }}|{{ d['first'] }}]"), "[1 accesses|2 accesses]");
    assert_eq!(output(&env, "[{{ d | size }}|{{ d | first }}|{{ d | last }}]"), "[0||]");

    let env = json!({ "d": object("StandardSequenceDrop", json!([])) });
    assert_eq!(output(&env, "[{{ d | size }}|{{ d | first }}|{{ d | last }}]"), "[3|first|third]");
}

#[test]
fn to_liquid_runs_at_every_conversion_point() {
    let ivars = json!([["initial_foo", 3], ["call_count", 0]]);
    let env = json!({ "d": object("ToSDrop", ivars) });
    assert_eq!(output(&env, "{{ d }}{{ d }}|{{ d['x'] }}{{ d }}"), "woot: 4woot: 5|woot: 6woot: 7");
    assert_eq!(output(&env, "{{ d | upcase }}"), "WOOT: 4");
}

#[test]
fn an_enumerable_drop_has_the_methods_of_enumerable() {
    let env = json!({ "d": object("TestEnumerable", json!([])) });
    assert_eq!(
        output(&env, "[{{ d.size }}|{{ d.first }}|{{ d.last }}|{{ d.count }}]"),
        "[|{\"foo\"=>1, \"bar\"=>2}||3]"
    );
    assert_eq!(output(&env, "{% for x in d %}{{ x.foo }}{% endfor %}"), "123");
    assert_eq!(
        raised(&env, "{{ d.min }}"),
        ("ArgumentError".to_string(), "comparison of Hash with Hash failed".to_string())
    );

    let env = json!({ "d": object("StandardSequenceDrop", json!([])) });
    assert_eq!(
        output(&env, "{{ d.min }}|{{ d.max }}|{{ d.sort }}"),
        "first|third|firstsecondthird"
    );
}

#[test]
fn a_loop_with_a_window_asks_load_slice() {
    let ivars =
        json!([["data", [1, 2, 3, 4, 5]], ["each_called", false], ["load_slice_called", false]]);
    let env = json!({ "d": object("LoaderDrop", ivars) });
    let called = "|{{ d.each_called }}|{{ d.load_slice_called }}";
    let whole = format!("{{% for x in d %}}{{{{ x }}}}{{% endfor %}}{called}");
    assert_eq!(output(&env, &whole), "12345|true|false");
    let window = format!("{{% for x in d offset: 1 limit: 2 %}}{{{{ x }}}}{{% endfor %}}{called}");
    assert_eq!(output(&env, &window), "23|false|true");
}

#[test]
fn a_drop_raises_what_its_ruby_source_raises() {
    let env = json!({ "d": object("ValueDrop", json!([["value", "hello"]])) });
    assert_eq!(output(&env, "{{ d }}[{{ d.name }}]"), "hello[]");
    assert_eq!(
        raised(&env, "{{ d.name }}"),
        (
            "Liquid::UndefinedDropMethod".to_string(),
            "Liquid error (line 1): ValueDrop does not support key access 'name'".to_string()
        )
    );
}

#[test]
fn an_object_without_to_liquid_fails_where_it_is_found() {
    let env = json!({ "d": object("WideOpenObject", json!([])), "ok": 1 });
    assert_eq!(output(&env, "{{ ok }}{{ d }}"), "1Liquid error (line 1): internal");
    assert_eq!(
        raised(&env, "{{ d.name }}"),
        (
            "NoMethodError".to_string(),
            "undefined method 'to_liquid' for an instance of WideOpenObject".to_string()
        )
    );

    let env = json!({ "d": object("ToLiquidHashObject", json!([])) });
    assert_eq!(output(&env, "{{ d.name }}"), "from_to_liquid");
}

#[test]
fn a_hash_subclass_prints_its_own_to_s_and_is_a_hash_otherwise() {
    let base = json!({ "_ruby_type": "Hash", "pairs": [["a", 1], ["size", 9]] });
    let env = json!({
        "d": { "_ruby_type": "Object", "class": "HashWithCustomToS", "ivars": [], "base": base },
        "plain": { "_ruby_type": "Object", "class": "HashWithoutCustomToS", "ivars": [], "base": base },
        "safe": { "_ruby_type": "Object", "class": "SafeString", "ivars": [], "base": "<b>" },
        "buffer": { "_ruby_type": "Object", "class": "ActiveSupport::SafeBuffer", "ivars": [["html_safe", true]], "base": "<i>" },
    });
    assert_eq!(output(&env, "{{ d }}|{{ d.a }}|{{ d.size }}|{{ d | size }}"), "kewl|1|9|2");
    assert_eq!(output(&env, "{% for pair in d %}{{ pair[0] }}{% endfor %}"), "asize");
    assert_eq!(output(&env, "{{ plain }}"), "{\"a\"=>1, \"size\"=>9}");
    assert_eq!(output(&env, "{{ safe | size }}{{ safe | upcase }}"), "3<B>");
    // The class the stand-in stands for, which a process that loaded ActiveSupport sends.
    assert_eq!(output(&env, "{{ buffer | size }}{{ buffer | upcase }}"), "3<I>");

    // Ruby's own `inspect`, which a test filter interpolates with, prints the hash underneath
    // wherever the object is nested, since its class defines `to_s` alone.
    let pairs = json!([["a", 1], [{ "_ruby_type": "Symbol", "value": "b" }, 2]]);
    let base = json!({ "_ruby_type": "Hash", "pairs": pairs });
    let kewl =
        json!({ "_ruby_type": "Object", "class": "HashWithCustomToS", "ivars": [], "base": base });
    let pairs = json!([["top", kewl], ["in_array", [kewl]], ["in_hash", { "k": kewl }]]);
    let env = json!({ "h": { "_ruby_type": "Hash", "pairs": pairs } });
    assert_eq!(
        output(&env, "{{ 'x' | args_to_s: h }}"),
        "primary: x\n\"top\" => {\"a\" => 1, b: 2}, \"in_array\" => [{\"a\" => 1, b: 2}], \
         \"in_hash\" => {\"k\" => {\"a\" => 1, b: 2}}, "
    );
}

#[test]
fn a_class_and_a_big_decimal_cross_the_wire() {
    let class = json!({ "_ruby_type": "Class", "name": "Liquid::Drop" });
    let decimal = json!({ "_ruby_type": "BigDecimal", "value": "0.15e1", "plain": "1.5" });
    let env = json!({ "k": class, "ka": ["a", class], "b": decimal, "h": { "x": decimal } });
    assert_eq!(output(&env, "{{ ka }}"), "aLiquid::Drop");
    assert_eq!(
        raised(&env, "{{ k }}"),
        (
            "NoMethodError".to_string(),
            "undefined method 'to_liquid' for class Liquid::Drop".to_string()
        )
    );
    assert_eq!(output(&env, "{{ b }}|{{ h }}|{{ b | plus: 1 }}"), "1.5|{\"x\"=>0.15e1}|2.5");
    assert_eq!(output(&env, "{% if b > 1 %}gt{% endif %}{% if b == 1.5 %}eq{% endif %}"), "gteq");
    // Ruby's own `to_s`, which a test filter calls, is the scientific notation. ActiveSupport
    // makes it the plain one.
    let asked = "{{ b | json }}|{{ h | json }}|{{ b | asset_url }}";
    assert_eq!(output(&env, asked), "0.15e1|{\"x\":\"0.15e1\"}|ruby asset_url for 0.15e1");
    assert_eq!(
        output_with_active_support(&env, asked),
        "1.5|{\"x\":\"1.5\"}|ruby asset_url for 1.5"
    );
}

#[test]
fn a_value_that_holds_itself_crosses_the_wire() {
    let up = |levels: u64| json!({ "_ruby_type": "Circular", "up": levels });
    let env = json!({
        "two": { "self": { "self": up(2) } },
        "own": { "_ruby_type": "Hash", "pairs": [["me", up(1)], ["n", 1]] },
        "arr": [1, up(1)],
        "mixed": { "list": [up(2)] },
    });
    assert_eq!(output(&env, "{{ two }}"), "{\"self\"=>{\"self\"=>{...}}}");
    assert_eq!(output(&env, "{{ own }}|{{ own.me.me.n }}"), "{\"me\"=>{...}, \"n\"=>1}|1");
    assert_eq!(output(&env, "{{ arr[1][1][0] }}|{{ arr[1] | size }}"), "1|2");
    assert_eq!(
        output(&env, "{{ mixed }}|{{ mixed.list[0].list | size }}"),
        "{\"list\"=>[{...}]}|1"
    );
    assert_eq!(
        raised(&env, "{{ own | json }}"),
        ("SystemStackError".to_string(), "stack level too deep".to_string())
    );
}

#[test]
fn a_reference_counts_an_object_with_a_base_once_and_a_string_subclass_not_at_all() {
    // The reference stands in the hash that is the object itself: one level up.
    let base =
        json!({ "_ruby_type": "Hash", "pairs": [["me", { "_ruby_type": "Circular", "up": 1 }]] });
    let hash =
        json!({ "_ruby_type": "Object", "class": "HashWithCustomToS", "ivars": [], "base": base });
    assert_eq!(output(&json!({ "d": hash }), "{{ d.me }}|{{ d.me.me | size }}"), "kewl|1");

    // An instance variable of a string subclass is one level below what holds the string.
    let ivars = json!([["owner", { "_ruby_type": "Circular", "up": 1 }]]);
    let safe =
        json!({ "_ruby_type": "Object", "class": "SafeString", "ivars": ivars, "base": "s" });
    assert_eq!(output(&json!({ "a": [safe, 2] }), "{{ a | join: ',' }}"), "s,2");
}

#[test]
fn a_safe_buffer_arrives_html_safe() {
    let buffer = |ivars: serde_json::Value| json!({ "_ruby_type": "Object", "class": "ActiveSupport::SafeBuffer", "ivars": ivars, "base": "<i>" });
    let env = json!({
        "buffer": buffer(json!([])),
        "cleared": buffer(json!([["html_unsafe", true]])),
        // liquid-spec's stand-in, which a process that has not loaded ActiveSupport sends.
        "stand_in": { "_ruby_type": "Object", "class": "SafeString", "ivars": [], "base": "<b>" },
        "plain": "<p>",
    });
    // ActiveSupport gives every object `html_safe?`.
    let asked = "{{ buffer | html_safe_in_ruby? }}|{{ cleared | html_safe_in_ruby? }}|{{ stand_in | html_safe_in_ruby? }}|{{ plain | html_safe_in_ruby? }}|{{ 1 | html_safe_in_ruby? }}|{{ nil | html_safe_in_ruby? }}";
    assert_eq!(output_with_active_support(&env, asked), "true|false|true|false|true|false");
    // In plain Ruby the stand-in alone has the method.
    assert_eq!(output(&env, "{{ stand_in | html_safe_in_ruby? }}"), "true");
    assert_eq!(output(&env, "{{ plain | html_safe_in_ruby? }}"), "Liquid error (line 1): internal");
    assert_eq!(
        raised(&env, "{{ plain | html_safe_in_ruby? }}"),
        no_method("an instance of String")
    );
    assert_eq!(raised(&env, "{{ 1 | html_safe_in_ruby? }}"), no_method("an instance of Integer"));
    assert_eq!(raised(&env, "{{ nil | html_safe_in_ruby? }}"), no_method("nil"));
    // What is joined to one is escaped, by the engine's `append` and by a test filter's `+`,
    // whatever the option: the mark is the data's.
    for output in [output, output_with_active_support] {
        assert_eq!(
            output(&env, "{{ buffer | append: '&' }}|{{ stand_in | fakey | append: '&' }}"),
            "<i>&amp;|<b> (fake)&amp;"
        );
        assert_eq!(
            output(&env, "{{ cleared | append: '&' }}|{{ plain | append: '&' }}"),
            "<i>&|<p>&"
        );
    }
}

#[test]
fn a_render_takes_active_support_from_its_options() {
    let template = "{% if (1..5) contains (2..3) %}y{% else %}n{% endif %}";
    let asked = |options: Json| rendered(&json!({}), template, options);
    assert_eq!(asked(json!({}))["output"], "n");
    assert_eq!(asked(json!({ "active_support": false }))["output"], "n");
    assert_eq!(asked(json!({ "active_support": true }))["output"], "y");
}

#[test]
fn a_reference_that_points_nowhere_fails_only_when_used() {
    let env = json!({ "a": [1, { "_ruby_type": "Circular", "up": 5 }], "b": { "_ruby_type": "Circular" } });
    assert_eq!(output(&env, "{{ a[0] }}"), "1");
    let cannot = "the spec server cannot rebuild a Circular".to_string();
    assert_eq!(raised(&env, "{{ a[1] }}"), ("NotImplementedError".to_string(), cannot.clone()));
    assert_eq!(raised(&env, "{{ b }}"), ("NotImplementedError".to_string(), cannot));
}

#[test]
fn a_test_filter_does_what_its_ruby_source_does() {
    let env = json!({ "s": "hello World", "h": { "a": 1, "b": [1, { "z": 2.0 }] }, "tags": ["x"] });
    assert_eq!(
        output(&env, "{{ s | args_to_s: a: 1, b: 'two', c: nil, d: h }}"),
        "primary: hello World\n\"a\" => 1, \"b\" => \"two\", \"c\" => nil, \"d\" => {\"a\" => 1, \"b\" => [1, {\"z\" => 2.0}]}, "
    );
    assert_eq!(
        output(&env, "{{ s | modify_case: case: 'upcase' }}|{{ s | modify_case: case: 'x' }}"),
        "HELLO WORLD|"
    );
    assert_eq!(output(&env, "{{ 'u' | image_url: width: 100, crop: nil }}"), "u?width=100&crop=");
    assert_eq!(
        output(&env, "{{ h | asset_url }}"),
        "ruby asset_url for {\"a\" => 1, \"b\" => [1, {\"z\" => 2.0}]}"
    );
    assert_eq!(
        output(&env, "{{ 'key' | t: count: 1 }}|{{ 'key' | translate }}"),
        "translated-key-count-1|translated-key-"
    );
    assert_eq!(output(&env, "{% assign current_tags = tags %}{{ 1 | read_current_tags }}"), "x");
    assert_eq!(
        output(&env, "{{ 1 | model_viewer_tag: image_size: 'large', data-model-id: 7 }}"),
        "<model-viewer src=\"//example.com/model.glb\" poster=\"//example.com/preview.jpg?size=large\" data-model-id=\"7\" data-model-id=\"7\"></model-viewer>"
    );
    assert_eq!(
        raised(&env, "{{ 'u' | image_url }}"),
        ("NoMethodError".to_string(), "undefined method 'map' for nil".to_string())
    );
    assert_eq!(
        raised(&env, "{{ s | modify_case: 5 }}"),
        ("TypeError".to_string(), "no implicit conversion of String into Integer".to_string())
    );
}

/// What the two tests of `to_json` write.
fn json_environment() -> Json {
    let symbol = json!({ "_ruby_type": "Symbol", "value": "val" });
    let range = json!({ "_ruby_type": "Range", "begin": 1, "end": 3, "exclude_end": false });
    let time = json!({ "_ruby_type": "Time", "iso8601": "2024-02-29T13:05:09.000000000Z", "utc_offset": 0, "zone": "UTC" });
    let date = json!({ "_ruby_type": "Date", "iso8601": "2024-02-29" });
    json!({
        "h": { "_ruby_type": "Hash", "pairs": [["a", [1, null, 2.5, "q\"\n"]], [symbol, symbol], [3, range], [null, true]] },
        "drops": [object("SecurityVictimDrop", json!([])), object("TestEnumerable", json!([])), object("ToLiquidHashObject", json!([]))],
        "nan": { "_ruby_type": "Float", "value": "NaN" },
        "html": ["<a>&", "\u{2028}\u{2029}"],
        "times": [time, date, { "_ruby_type": "Hash", "pairs": [[time, date]] }],
        "plain": [object("FakeDropObject", json!([]))],
        "twice": { "_ruby_type": "Hash", "pairs": [[1, "a"], ["1", [symbol]]] },
    })
}

#[test]
fn json_writes_what_to_json_writes_with_and_without_active_support() {
    let env = json_environment();
    for output in [output, output_with_active_support] {
        assert_eq!(
            output(&env, "{{ h | json }}"),
            "{\"a\":[1,null,2.5,\"q\\\"\\n\"],\"val\":\"val\",\"3\":[1,2,3],\"\":true}"
        );
        assert_eq!(
            output(&env, "{{ drops | json }}"),
            "[{\"error\":\"json not allowed for this object\"},[{\"foo\":1,\"bar\":2},{\"foo\":2,\"bar\":1},{\"foo\":3,\"bar\":3}],{\"name\":\"from_to_liquid\",\"status\":\"ok\"}]"
        );
        // A Time has `to_a`, a Date is its text, and as a key each is its `to_s`.
        assert_eq!(
            output(&env, "{{ times | json }}"),
            "[[9,5,13,29,2,2024,4,60,false,\"UTC\"],\"2024-02-29\",\
             {\"2024-02-29 13:05:09 UTC\":\"2024-02-29\"}]"
        );
        assert_eq!(output(&env, "{{ twice | json }}"), "Liquid error (line 1): internal");
    }
    // Two keys written as one string are the json gem's error, which shows the hash.
    assert_eq!(
        raised(&env, "{{ twice | json }}"),
        (
            "JSON::GeneratorError".to_string(),
            "detected duplicate key \"1\" in {1 => \"a\", \"1\" => [\"val\"]}".to_string()
        )
    );
}

#[test]
fn json_writes_what_the_json_gem_writes() {
    let env = json_environment();
    // The gem refuses a float that is not finite, and writes what HTML or JavaScript would
    // read as its own as it is.
    assert_eq!(
        raised(&env, "{{ nan | json }}"),
        ("JSON::GeneratorError".to_string(), "NaN not allowed in JSON".to_string())
    );
    assert_eq!(output(&env, "{{ html | json }}"), "[\"<a>&\",\"\u{2028}\u{2029}\"]");
    // The gem writes an object that is no drop as its `to_s`, which holds an address.
    assert_eq!(
        raised(&env, "{{ plain | json }}"),
        (
            "NotImplementedError".to_string(),
            "the spec server cannot write the address Ruby prints for a FakeDropObject".to_string()
        )
    );
}

#[test]
fn json_writes_what_to_json_writes_with_active_support() {
    let env = json_environment();
    // ActiveSupport's `to_json`: a float that is not finite is null, and what HTML or
    // JavaScript would read as its own is escaped.
    assert_eq!(output_with_active_support(&env, "{{ nan | json }}"), "null");
    assert_eq!(
        output_with_active_support(&env, "{{ html | json }}"),
        "[\"\\u003ca\\u003e\\u0026\",\"\\u2028\\u2029\"]"
    );
    // An object that is no drop is the hash of its instance variables.
    assert_eq!(output_with_active_support(&env, "{{ plain | json }}"), "[{}]");
}

#[test]
fn json_stops_at_a_hundred_levels() {
    let nested = |levels: usize| (1..levels).fold(json!([1]), |inner, _| json!([inner]));
    let env = json!({ "ok": nested(100), "deep": nested(101) });
    assert_eq!(output(&env, "{{ ok | json | size }}"), "201");
    assert_eq!(
        raised(&env, "{{ deep | json }}"),
        (
            "JSON::NestingError".to_string(),
            "nesting of 101 is too deep. Did you try to serialize objects with circular references?"
                .to_string()
        )
    );
}
