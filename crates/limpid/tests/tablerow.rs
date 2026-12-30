//! What `tablerow` does where no spec of the acceptance suite looks. Every expectation here is
//! what Ruby Liquid answered through `scripts/versus`.

// Tests assert with unwrap what they just built.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use limpid::value::{Date, Range, Time};
use limpid::{
    Context, Encoding, Environment, Error, Int, Limits, Object, ParseMode, ParseOptions,
    RenderMode, RenderOptions, Str, Value,
};

const BOTH: [ParseMode; 2] = [ParseMode::Strict2, ParseMode::Strict];

/// What surrounds the cells of a table with no second row.
fn row(cells: &str) -> String {
    format!("<tr class=\"row1\">\n{cells}</tr>\n")
}

/// The cells of one row, numbered from `col1`.
fn cells(contents: &[&str]) -> String {
    let cell = |(index, content): (usize, &&str)| {
        format!("<td class=\"col{}\">{content}</td>", index.saturating_add(1))
    };
    contents.iter().enumerate().map(cell).collect()
}

fn globals() -> Value {
    Value::hash([
        ("nums", Value::array([1, 2, 3, 4, 5].map(Value::from))),
        ("h", Value::hash([("a", Value::from(1)), ("b", Value::from(2))])),
        ("endless", Value::from(Range { begin: Int::ONE, end: None, exclusive: false })),
        ("nan", Value::from(f64::NAN)),
        ("then", Value::object(Time::utc(1_709_251_200, 0))),
        ("day", Date::new(2024, 3, 1).unwrap().into()),
        ("bin", Value::Str(Str::from_bytes(vec![0xff], Encoding::Binary))),
    ])
}

/// The output in inline mode, or the error the parse raised.
fn render(source: &str, mode: ParseMode, limits: Limits) -> String {
    let env = Environment::builder().build();
    let options = ParseOptions { mode, line_numbers: true, ..ParseOptions::default() };
    let template = match env.parse(source, &options) {
        Ok(template) => template,
        Err(error) => return error.to_string(),
    };
    let options = RenderOptions { mode: RenderMode::Inline, limits, ..RenderOptions::default() };
    String::from_utf8(template.render(&globals(), options).unwrap().output).unwrap()
}

/// Renders in both parse modes and expects the same output from each.
#[track_caller]
fn same(source: &str, expected: &str) {
    for mode in BOTH {
        assert_eq!(
            render(source, mode, Limits::default()),
            expected,
            "{source} in {}",
            mode.name()
        );
    }
}

/// Renders in `strict2` and in `strict`, which answer differently.
#[track_caller]
fn each(source: &str, strict2: &str, strict: &str) {
    assert_eq!(render(source, ParseMode::Strict2, Limits::default()), strict2, "{source}");
    assert_eq!(render(source, ParseMode::Strict, Limits::default()), strict, "{source}");
}

#[track_caller]
fn limited(source: &str, limits: Limits, expected: &str) {
    for mode in BOTH {
        assert_eq!(render(source, mode, limits), expected, "{source} in {}", mode.name());
    }
}

fn render_score(limit: u64) -> Limits {
    Limits { render_score: Some(limit), ..Limits::default() }
}

fn render_length(limit: u64) -> Limits {
    Limits { render_length: Some(limit), ..Limits::default() }
}

const MEMORY: &str = "Liquid error: Memory limits exceeded";
const INVALID_INTEGER: &str = "Liquid error (line 1): invalid integer|";

#[test]
fn attributes_are_read_with_rubys_to_i() {
    same(
        "{% tablerow i in nums cols: '2' limit: 3.9 offset: ' 1x' %}{{ i }}{% endtablerow %}",
        "<tr class=\"row1\">\n<td class=\"col1\">2</td><td class=\"col2\">3</td></tr>\n\
         <tr class=\"row2\"><td class=\"col1\">4</td></tr>\n",
    );
    same("{% tablerow i in nums limit: nil %}{{ i }}{% endtablerow %}", &row(""));
    same("{% tablerow i in nums limit: -1 %}{{ i }}{% endtablerow %}", &row(""));
    same(
        "{% tablerow i in nums offset: -2 limit: 3 %}{{ i }}{% endtablerow %}",
        &row(&cells(&["1"])),
    );
    same("{% tablerow i in nums offset: 99999999999999999999 %}{{ i }}{% endtablerow %}", &row(""));
    // A time is its seconds since the epoch.
    same("{% tablerow i in nums offset: then %}{{ i }}{% endtablerow %}", &row(""));
    same(
        "{% tablerow i in nums cols: then limit: 2 %}{{ i }}{% endtablerow %}",
        &row(&cells(&["1", "2"])),
    );
    // A column count no cell reaches never ends a row.
    same(
        "{% tablerow i in nums cols: -1 limit: 2 %}{{ i }}{{ tablerowloop.col_last }}{% endtablerow %}",
        &row(&cells(&["1false", "2false"])),
    );
}

#[test]
fn a_value_without_to_i_is_an_invalid_integer() {
    same("{% tablerow i in nums cols: true %}{{ i }}{% endtablerow %}|", INVALID_INTEGER);
    same("{% tablerow i in nums limit: h %}{{ i }}{% endtablerow %}|", INVALID_INTEGER);
    same("{% tablerow i in nums offset: nums %}{{ i }}{% endtablerow %}|", INVALID_INTEGER);
    same("{% tablerow i in nums limit: day %}{{ i }}{% endtablerow %}|", INVALID_INTEGER);
    same(
        "\n\n{% tablerow i in (1..3)\n cols: true %}{{ i }}{% endtablerow %}",
        "\n\nLiquid error (line 3): invalid integer",
    );
    // Ruby's `FloatDomainError` is no Liquid error.
    same(
        "{% tablerow i in nums cols: nan %}{{ i }}{% endtablerow %}|",
        "Liquid error (line 1): internal|",
    );
    // Nil and false write nothing and never reach their attributes.
    same("{% tablerow i in nope limit: true %}{{ i }}{% endtablerow %}|", "|");
    same("{% tablerow i in false cols: true %}{{ i }}{% endtablerow %}|", "|");
}

#[test]
fn what_is_walked() {
    same(
        "{% tablerow i in 'abc' offset: 5 limit: 0 %}{{ i }}{% endtablerow %}",
        &row(&cells(&["abc"])),
    );
    same("{% tablerow i in '' %}{{ i }}{% endtablerow %}", &row(""));
    same("{% tablerow i in 5 %}{{ i }}{% endtablerow %}", &row(""));
    same("{% tablerow i in true %}{{ i }}{% endtablerow %}", &row(""));
    same(
        "{% tablerow i in h %}{{ i[0] }}={{ i[1] }}{% endtablerow %}",
        &row(&cells(&["a=1", "b=2"])),
    );
}

#[test]
fn an_endless_range_needs_a_limit_and_pays_for_its_stretch_at_once() {
    same(
        "{% tablerow i in endless %}{{ i }}{% endtablerow %}|",
        "Liquid error (line 1): internal|",
    );
    let stretch = "{% tablerow i in endless limit: 2 offset: 3 %}{{ i }}{% endtablerow %}";
    same(stretch, &row(&cells(&["4", "5"])));
    // The tag, the five items up to the limit, and two bodies.
    limited(stretch, render_score(7), MEMORY);
    limited(stretch, render_score(8), &row(&cells(&["4", "5"])));
    // A break does not give back what the items after it cost.
    let broken = "{% tablerow i in endless limit: 3 %}{{ i }}{% break %}{% endtablerow %}";
    limited(broken, render_score(5), MEMORY);
    limited(broken, render_score(6), &row(&cells(&["1"])));
    // An empty window costs nothing.
    limited(
        "{% tablerow i in endless limit: 0 offset: 3 %}{{ i }}{% endtablerow %}",
        render_score(1),
        &row(""),
    );
}

#[test]
fn a_range_with_an_end_pays_for_each_item_it_reaches() {
    let empty_cells = "{% tablerow i in (1..3) %}{% endtablerow %}";
    limited(empty_cells, render_score(3), MEMORY);
    limited(empty_cells, render_score(4), &row(&cells(&["", "", ""])));
    limited(
        "{% tablerow i in (1..9) limit: 3 %}{% break %}{% endtablerow %}",
        render_score(3),
        &row(&cells(&[""])),
    );
}

#[test]
fn the_output_limit_is_checked_as_the_table_is_written() {
    let three = "{% tablerow i in (1..3) %}{{ i }}{% endtablerow %}";
    limited(three, render_length(92), MEMORY);
    limited(three, render_length(93), &row(&cells(&["1", "2", "3"])));
    // The row of an empty table counts too.
    let none = "{% tablerow i in (1..0) %}{% endtablerow %}";
    limited(none, render_length(17), MEMORY);
    limited(none, render_length(23), MEMORY);
    limited(none, render_length(24), &row(""));
}

/// The reference renders a cell aside and then appends it to the table.
#[test]
fn a_cell_is_rendered_aside_and_then_joins_the_table() {
    // Text that cannot follow the binary byte fails the cell's body as a whole, so nothing of
    // the cell is written and the table ends there.
    same(
        "{% tablerow i in nums limit: 2 %}{{ i }}{{ bin }}é{% endtablerow %}!",
        "<tr class=\"row1\">\n<td class=\"col1\">Liquid error (line 1): internal!",
    );
    // A cell that is fine by itself and cannot join what is written fails the table too, where
    // an output tag in it would have failed alone.
    same(
        "é{% tablerow i in nums limit: 2 %}{{ bin }}{% endtablerow %}!",
        "é<tr class=\"row1\">\n<td class=\"col1\">Liquid error (line 1): internal!",
    );
}

#[test]
fn the_tablerowloop_object() {
    same(
        "{% tablerow i in (1..2) %}{{ tablerowloop }} {{ tablerowloop.nope }}{{ tablerowloop.size }}{{ tablerowloop[0] }}{% endtablerow %}",
        &row(&cells(&["Liquid::TablerowloopDrop ", "Liquid::TablerowloopDrop "])),
    );
    same(
        "{% tablerow i in (1..5) cols: 2 %}{{ tablerowloop.row }}{{ tablerowloop.col }}{{ tablerowloop.col0 }}{{ tablerowloop.col_first }}{{ tablerowloop.col_last }} {% endtablerow %}",
        "<tr class=\"row1\">\n<td class=\"col1\">110truefalse </td><td class=\"col2\">121falsetrue </td></tr>\n\
         <tr class=\"row2\"><td class=\"col1\">210truefalse </td><td class=\"col2\">221falsetrue </td></tr>\n\
         <tr class=\"row3\"><td class=\"col1\">310truefalse </td></tr>\n",
    );
    same(
        "{% tablerow i in (1..3) %}{{ tablerowloop.index }}{{ tablerowloop.index0 }}{{ tablerowloop.rindex }}{{ tablerowloop.rindex0 }}{{ tablerowloop.first }}{{ tablerowloop.last }}{{ tablerowloop.length }} {% endtablerow %}",
        &row(&cells(&["1032truefalse3 ", "2121falsefalse3 ", "3210falsetrue3 "])),
    );
    // It is no `forloop`: a `for` inside sees the loop around the table, or none.
    same(
        "{% tablerow t in (1..2) %}{% for y in (1..2) %}{{ forloop.parentloop.index }}{{ forloop.index }}{% endfor %}{% endtablerow %}",
        &row(&cells(&["12", "12"])),
    );
    same(
        "{% assign i = 'out' %}{% tablerow i in (1..2) %}{% assign i = 'in' %}{{ i }}{% endtablerow %}{{ i }}{{ tablerowloop }}",
        &format!("{}in", row(&cells(&["1", "2"]))),
    );
}

#[test]
fn a_blank_body_keeps_its_whitespace_and_hides_its_error() {
    same(
        "{% tablerow i in (1..2) %} {% endtablerow %}|",
        &format!("{}|", row(&cells(&[" ", " "]))),
    );
    same(
        "{% if true %} {% tablerow i in (1..2) %} {% endtablerow %} {% endif %}|",
        &format!("{}|", row(&cells(&[" ", " "]))),
    );
    same("{% tablerow i in (1..3) cols: true %} {% endtablerow %}|", "|");
}

#[test]
fn interrupts_close_the_cell_and_the_row() {
    same(
        "{% tablerow i in (1..4) cols: 2 %}{{ i }}{% if i == 2 %}{% continue %}{% endif %}x{% endtablerow %}",
        "<tr class=\"row1\">\n<td class=\"col1\">1x</td><td class=\"col2\">2</td></tr>\n\
         <tr class=\"row2\"><td class=\"col1\">3x</td><td class=\"col2\">4x</td></tr>\n",
    );
    same(
        "{% tablerow i in (1..4) cols: 2 %}{{ i }}{% if i == 2 %}{% break %}{% endif %}x{% endtablerow %}",
        &row(&cells(&["1x", "2"])),
    );
    let table = row(&cells(&[""]));
    same(
        "{% for a in (1..2) %}{% tablerow i in (1..2) %}{% break %}{% endtablerow %}{{ a }}{% endfor %}",
        &format!("{table}1{table}2"),
    );
}

#[test]
fn the_token_grammar_checks_what_the_legacy_one_skips() {
    let all = row(&cells(&["1", "2", "3"]));
    let syntax = |message: &str, markup: &str| {
        format!("Liquid syntax error (line 1): {message} in \"{markup}\"")
    };
    let invalid = |attribute: &str, markup: &str| {
        syntax(
            &format!(
                "Invalid attribute '{attribute}' in tablerow loop. Valid attributes are cols, limit, offset, and range"
            ),
            markup,
        )
    };
    let table_row = |markup: &str| {
        syntax(
            "Syntax Error in 'table_row loop' - Valid syntax: table_row [item] in [collection] cols=3",
            markup,
        )
    };
    each(
        "{% tablerow i in (1..3) step: 2 %}{{ i }}{% endtablerow %}",
        &invalid("step", "i in (1..3) step: 2"),
        &all,
    );
    each(
        "{% tablerow i in (1..3) reversed %}{{ i }}{% endtablerow %}",
        &invalid("reversed", "i in (1..3) reversed"),
        &all,
    );
    each(
        "{% tablerow i (1..3) %}{{ i }}{% endtablerow %}",
        &syntax("For loops require an 'in' clause", "i (1..3)"),
        &table_row("i (1..3)"),
    );
    each(
        "{% tablerow %}{% endtablerow %}",
        &syntax("Expected id but found end_of_string", ""),
        &table_row(""),
    );
    each(
        "{% tablerow i in (1..3) cols 2 %}{{ i }}{% endtablerow %}",
        &syntax("Expected colon but found number", "i in (1..3) cols 2"),
        &all,
    );
    each(
        "{% tablerow i in (1..3) cols: %}{{ i }}{% endtablerow %}",
        &syntax("[:end_of_string] is not a valid expression", "i in (1..3) cols:"),
        &all,
    );
    each(
        "{% tablerow i in (1..3) | reverse %}{{ i }}{% endtablerow %}",
        &syntax("Expected end_of_string but found pipe", "i in (1..3) | reverse"),
        &all,
    );
    // The legacy pattern is not anchored: it finds its variable wherever one stands.
    each(
        "junk {% tablerow x, i in (1..2) %}{{ i }}{% endtablerow %}",
        &syntax("For loops require an 'in' clause", "x, i in (1..2)"),
        &format!("junk {}", row(&cells(&["1", "2"]))),
    );
}

#[test]
fn what_both_grammars_accept() {
    let two_rows = "<tr class=\"row1\">\n<td class=\"col1\">1</td><td class=\"col2\">2</td></tr>\n\
                    <tr class=\"row2\"><td class=\"col1\">3</td></tr>\n";
    same("{% tablerow i in (1..3), cols: 2 %}{{ i }}{% endtablerow %}", two_rows);
    same(
        "{% tablerow i in (1..3) cols: 2, limit: 2, %}{{ i }}{% endtablerow %}",
        &row(&cells(&["1", "2"])),
    );
    // An attribute written twice keeps its last value, and `range` is never read.
    same(
        "{% tablerow i in (1..3) cols: 1 cols: 3 %}{{ i }}{% endtablerow %}",
        &row(&cells(&["1", "2", "3"])),
    );
    same(
        "{% tablerow i in (1..3) range: (1..2) %}{{ i }}{% endtablerow %}",
        &row(&cells(&["1", "2", "3"])),
    );
    same("{% liquid\n tablerow i in (1..3) cols: 2\n echo i\n endtablerow %}", two_rows);
}

#[test]
fn it_is_a_block_with_one_body() {
    same(
        "{% tablerow i in (1..3) %}{% else %}{% endtablerow %}",
        "Liquid syntax error (line 1): tablerow tag does not expect 'else' tag",
    );
    same(
        "{% tablerow i in (1..3) %}{% endfor %}",
        "Liquid syntax error (line 1): 'endfor' is not a valid delimiter for tablerow tags. use endtablerow",
    );
    same(
        "{% tablerow i in (1..3) %}",
        "Liquid syntax error (line 1): 'tablerow' tag was never closed",
    );
}

/// A collection of the host: the numbers from 1, handed out a window at a time.
#[derive(Debug)]
struct Numbers {
    count: usize,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Object for Numbers {
    fn get(&self, _key: &Value, _cx: &mut Context) -> Result<Option<Value>, Error> {
        Ok(None)
    }

    fn to_s(&self, _cx: &mut Context) -> Result<Str, Error> {
        Ok(Str::new("Numbers"))
    }

    fn slice(
        &self,
        from: usize,
        to: Option<usize>,
        _cx: &mut Context,
    ) -> Result<Option<Vec<Value>>, Error> {
        self.asked.lock().unwrap().push(format!("{from}..{to:?}"));
        let end = to.unwrap_or(self.count).min(self.count);
        Ok(Some((from..end).map(|index| Value::from(index.saturating_add(1))).collect()))
    }
}

/// Renders with six numbers of the host and gives the output and the windows it was asked for.
fn with_numbers(source: &str, mode: ParseMode) -> (String, Vec<String>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let numbers = Value::object(Numbers { count: 6, asked: asked.clone() });
    let env = Environment::builder().build();
    let options = ParseOptions { mode, line_numbers: true, ..ParseOptions::default() };
    let template = env.parse(source, &options).unwrap();
    let globals = Value::hash([("numbers", numbers)]);
    let rendered = template.render(&globals, RenderOptions::default()).unwrap();
    let windows = asked.lock().unwrap().clone();
    (String::from_utf8(rendered.output).unwrap(), windows)
}

#[test]
fn a_collection_of_the_host_is_asked_for_its_window_once() {
    for mode in BOTH {
        let (output, asked) =
            with_numbers("{% tablerow n in numbers cols:3%} {{n}} {% endtablerow %}", mode);
        assert_eq!(
            output,
            "<tr class=\"row1\">\n<td class=\"col1\"> 1 </td><td class=\"col2\"> 2 </td><td class=\"col3\"> 3 </td></tr>\n\
             <tr class=\"row2\"><td class=\"col1\"> 4 </td><td class=\"col2\"> 5 </td><td class=\"col3\"> 6 </td></tr>\n"
        );
        assert_eq!(asked, ["0..None"]);

        let (output, asked) = with_numbers(
            "{% tablerow n in numbers offset: 1 limit: 2 %}{{ n }}{{ tablerowloop.length }}{% endtablerow %}",
            mode,
        );
        assert_eq!(output, row(&cells(&["22", "32"])));
        assert_eq!(asked, ["1..Some(3)"]);

        // A bound below zero is zero, and the limit still counts from the offset as written.
        let (output, asked) = with_numbers(
            "{% tablerow n in numbers offset: -1 limit: 3 %}{{ n }}{% endtablerow %}",
            mode,
        );
        assert_eq!(output, row(&cells(&["1", "2"])));
        assert_eq!(asked, ["0..Some(2)"]);
    }
}
