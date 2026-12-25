//! liquid-spec's verdict on an answer, ported from its Ruby.
//!
//! The requests of a spec and what its answer is compared with are recorded: `scripts/record`
//! writes them under `spec/recorded`, and [`crate::replay`] reads them. The verdict cannot be
//! recorded, because it depends on what limpid answers. So this file is a port of the part of
//! liquid-spec's runner that reads an answer (`lib/liquid/spec/cli/runner.rb`, at the revision
//! the records' manifest names) and of what `spec/adapter.rb` and `spec/versus.rb` do with a
//! result:
//!
//! | Here | There |
//! |---|---|
//! | [`judge`] | `run_single_spec` |
//! | [`Adapter`] | `compile` and `render` of `spec/adapter.rb`, with `LimpidWire.raise_error` and `LimpidWire.output` |
//! | `error_holds`, `inline_error_holds`, `output_holds` | `check_error_patterns`, `check_inline_error_patterns`, `check_output_patterns` |
//! | [`holds`] | a pattern of `errors` as `LazySpec#error_patterns` builds it: `Regexp.escape` and `IGNORECASE` |
//! | `equal` | `compare_result` with `liquid_error_equivalent?` |
//! | [`Text::same`] | `==` on two strings |
//! | [`Pattern`] | `compare_result_pattern`: Ruby's `Regexp`, for the forms `spec/record.rb` admits |
//! | [`core_message`] | `extract_core_message` |
//! | [`Tally`], [`percent`] | the counting of `run_specs_frozen`, the line of `print_run_summary` and `format_percent` |
//! | [`differs`] | `limpid` and the `==` of `spec/versus.rb` |
//!
//! Three things hold the port to liquid-spec. `spec/record.rb` stops when `runner.rb` is not
//! the file this one was read against (its `RUNNER_CHECKSUM`): read the runner's diff, bring
//! this file along, and only then change the checksum. It refuses an expectation in a form
//! this file does not read. And `spec/recorded/scoring.jsonl` holds liquid-spec's own answers
//! for [`core_message`], [`holds`], [`Pattern`] and [`percent`], which the replay compares on
//! every run.
//!
//! Where the port differs from liquid-spec it fails an answer liquid-spec passes, and never
//! the reverse:
//! - A pattern of `errors` is matched with ASCII's upper and lower case. Ruby follows
//!   Unicode's, where `ſ` is also an `s`, the Kelvin sign a `k` and `ß` an `ss`.
//! - A request the server refuses, or one over the time limit, fails the spec. liquid-spec
//!   raises an error of its own there, and still passes a spec whose `errors` pattern that
//!   error's text happens to hold.
//! - An expected string in an encoding the server never answers in is equal to no answer.
//!   Ruby still takes two such strings for the same Liquid error when they say the same after
//!   `Liquid error`.
//! - `compare_result` passes a spec of the `shopify_theme_dawn` suite on a looser comparison
//!   of its HTML. The adapter's `missing_features` leave that suite out, and the comparison
//!   is not ported.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde_json::{Map, Value as Json, json};

use crate::{Server, wire};

/// liquid-spec gives an adapter this long for a compile and for a render
/// (`DEFAULT_ADAPTER_TIMEOUT`): a slower one is an error there and a failure here.
const PHASE_LIMIT: Duration = Duration::from_secs(3);

/// liquid-spec's cap of the complexity ramp.
const MAX_COMPLEXITY: u64 = 1000;

/// What both checks of an error that was printed, not raised, look for in the output.
const LIQUID_ERROR: &[u8] = b"Liquid error";

/// One of the modes `spec/versus.rb` asks a case in.
#[derive(Clone, Copy)]
pub struct Mode {
    /// The parse mode, as `error_mode` names it.
    parse: &'static str,
    /// Whether a render error is raised: `strict_errors`.
    raise: bool,
}

impl Mode {
    /// As `spec/versus.rb` prints it in front of a difference.
    pub fn label(self) -> String {
        format!("{}{}", self.parse, if self.raise { " raise" } else { "" })
    }
}

/// The modes in the order `spec/versus.rb` asks them, which is the order of a case's
/// recorded answers.
const MODES: [Mode; 4] = [
    Mode { parse: "strict2", raise: false },
    Mode { parse: "strict2", raise: true },
    Mode { parse: "strict", raise: false },
    Mode { parse: "strict", raise: true },
];

/// A Ruby string as far as `==` and a `Regexp` read it: its bytes and the name of its
/// encoding.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    bytes: Vec<u8>,
    encoding: String,
}

impl Text {
    pub fn utf8(text: &str) -> Text {
        Text { bytes: text.as_bytes().to_vec(), encoding: "UTF-8".to_string() }
    }

    /// A string as `Recording.text` of `spec/recording.rb` writes it: JSON text, or `base64`
    /// beside the name of its `encoding`.
    pub fn read(json: &Json) -> Option<Text> {
        match json {
            Json::String(text) => Some(Text::utf8(text)),
            Json::Object(fields) => Some(Text {
                bytes: wire::decode_base64(fields.get("base64")?.as_str()?)?,
                encoding: fields.get("encoding")?.as_str()?.to_string(),
            }),
            _ => None,
        }
    }

    /// Whether ASCII bytes mean the same text as under UTF-8. It holds for the three
    /// encodings the server answers in. A recorded string of any other encoding whose bytes
    /// are all ASCII is in one where it does not hold, such as UTF-16: `Recording.text`
    /// writes ASCII text of every encoding where it holds as JSON text.
    fn ascii_compatible(&self) -> bool {
        matches!(self.encoding.as_str(), "UTF-8" | "US-ASCII" | "ASCII-8BIT")
    }

    /// Ruby's `==` on two strings: the same bytes, in the same encoding unless they are
    /// ASCII text or there are none.
    pub fn same(&self, other: &Text) -> bool {
        let ascii = self.bytes.is_ascii() && self.ascii_compatible() && other.ascii_compatible();
        self.bytes == other.bytes
            && (self.bytes.is_empty() || self.encoding == other.encoding || ascii)
    }

    /// The bytes, where Ruby's `Regexp` reads the string. `None` where a match raises
    /// `invalid byte sequence`, which the runner counts as the spec's failure: on bytes that
    /// are not valid in the string's encoding. A binary string has no such bytes. `None` also
    /// for an encoding the server never answers in.
    fn matchable(&self) -> Option<&[u8]> {
        let valid = match self.encoding.as_str() {
            "UTF-8" => std::str::from_utf8(&self.bytes).is_ok(),
            "ASCII-8BIT" => true,
            "US-ASCII" => self.bytes.is_ascii(),
            _ => false,
        };
        valid.then_some(self.bytes.as_slice())
    }

    /// What a `Regexp` takes one at a time: the characters of UTF-8, and of a binary string
    /// its bytes, each for itself.
    fn units(&self) -> Option<Vec<char>> {
        let bytes = self.matchable()?;
        Some(match std::str::from_utf8(bytes) {
            Ok(text) if self.encoding == "UTF-8" => text.chars().collect(),
            _ => bytes.iter().map(|byte| char::from(*byte)).collect(),
        })
    }

    /// For a reader: the text, and the encoding when the bytes are not UTF-8 text.
    pub fn show(&self) -> String {
        match std::str::from_utf8(&self.bytes) {
            Ok(text) if self.encoding == "UTF-8" => format!("{text:?}"),
            _ => format!("{:?} ({})", String::from_utf8_lossy(&self.bytes), self.encoding),
        }
    }
}

/// The params of a recorded request, with its options apart: a replay adds to both.
pub struct Request {
    params: Map<String, Json>,
    options: Map<String, Json>,
}

impl Request {
    /// `None` when the params are no object with an object of `options`, which every request
    /// of the adapter has.
    fn read(json: &Json) -> Option<Request> {
        let mut params = json.as_object()?.clone();
        match params.remove("options") {
            Some(Json::Object(options)) => Some(Request { params, options }),
            _ => None,
        }
    }

    fn template(&self) -> &Json {
        self.params.get("template").unwrap_or(&Json::Null)
    }

    /// The params as they are sent: the recorded ones with more options.
    fn with(&self, more: &[(&str, Json)]) -> Map<String, Json> {
        let mut options = self.options.clone();
        options.extend(more.iter().map(|(key, value)| ((*key).to_string(), value.clone())));
        let mut params = self.params.clone();
        params.insert("options".to_string(), Json::Object(options));
        params
    }
}

/// An error the server answered, as `LimpidWire.raise_error` raises it: under the name of the
/// class Ruby Liquid raises, which the runner judges by.
struct Raised {
    class: String,
    message: String,
}

impl Raised {
    fn read(result: &Json) -> Option<Raised> {
        // What Ruby takes for true.
        let error =
            result.get("error").filter(|error| !matches!(error, Json::Null | Json::Bool(false)))?;
        let field = |name: &str| error.get(name).and_then(Json::as_str);
        Some(Raised {
            class: field("class").unwrap_or("Liquid::Error").to_string(),
            message: field("message").unwrap_or("").to_string(),
        })
    }

    fn show(&self) -> String {
        format!("{}: {}", self.class, self.message)
    }
}

/// What became of a request. The outer `Err` says why the spec fails whatever it expects: the
/// server refused the request, or took too long. The inner one is an error it answered.
type Asked<T> = Result<Result<T, Raised>, String>;

/// Stands where `spec/adapter.rb` stands: asks the server, in this process, and reads the
/// answer as the adapter does.
pub struct Adapter {
    server: Server,
    limit: Duration,
}

impl Adapter {
    /// With a server of its own: a server keeps every template it has compiled.
    pub fn new() -> Adapter {
        Adapter { server: Server::new(), limit: PHASE_LIMIT }
    }

    /// The limit is read once the server has answered: nothing in this process can stop a
    /// request that runs, and [`crate::replay`] watches for one that never comes back.
    fn ask(&mut self, method: &str, params: Map<String, Json>) -> Result<Json, String> {
        let started = Instant::now();
        let result =
            self.server.call(method, &Json::Object(params)).map_err(|refusal| refusal.message)?;
        if started.elapsed() > self.limit {
            return Err(format!("{method} took longer than {} seconds", self.limit.as_secs()));
        }
        Ok(result)
    }

    /// The id of the compiled template.
    fn compile(&mut self, request: &Request, more: &[(&str, Json)]) -> Asked<Json> {
        let result = self.ask("compile", request.with(more))?;
        Ok(match Raised::read(&result) {
            Some(error) => Err(error),
            None => Ok(result.get("template_id").cloned().unwrap_or(Json::Null)),
        })
    }

    /// The output, as `LimpidWire.output` reads it.
    fn render(&mut self, template: Json, request: &Request, more: &[(&str, Json)]) -> Asked<Text> {
        let mut params = request.with(more);
        params.insert("template_id".to_string(), template);
        let result = self.ask("render", params)?;
        if let Some(error) = Raised::read(&result) {
            return Ok(Err(error));
        }
        let field = |name: &str| result.get(name).and_then(Json::as_str);
        let Some(base64) = result.get("output_base64") else {
            return Ok(Ok(Text::utf8(field("output").unwrap_or(""))));
        };
        let bytes = base64.as_str().and_then(wire::decode_base64);
        Ok(Ok(Text {
            bytes: bytes.ok_or("the server answered an `output_base64` that is not base64")?,
            encoding: field("encoding").unwrap_or("ASCII-8BIT").to_string(),
        }))
    }
}

/// Where a text first holds some bytes. `None` also for no bytes at all.
fn position(text: &[u8], bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() {
        return None;
    }
    text.windows(bytes.len()).position(|window| window == bytes)
}

/// Ruby's `strip`: without the ASCII white space and the NUL bytes at either end.
fn strip(text: &[u8]) -> &[u8] {
    let kept = |byte: &u8| !matches!(byte, 0 | b'\t'..=b'\r' | b' ');
    let Some(first) = text.iter().position(kept) else { return &[] };
    let last = text.iter().rposition(kept).unwrap_or(first);
    text.get(first..=last).unwrap_or_default()
}

/// What follows the first `):` of a text, or else its first `:`, when anything follows it,
/// without the white space around it. It is how liquid-spec reads the message out of
/// `Liquid error (line 1): message`.
pub fn core_message(text: &[u8]) -> &[u8] {
    for mark in [&b"):"[..], b":"] {
        let rest = position(text, mark).and_then(|at| text.get(at.saturating_add(mark.len())..));
        if let Some(rest) = rest
            && !rest.is_empty()
        {
            return strip(rest);
        }
    }
    text
}

/// Whether a text holds a pattern of `errors`: a literal, whatever its case. The recorder
/// refuses a pattern that is not ASCII.
pub fn holds(text: &[u8], pattern: &str) -> bool {
    let pattern = pattern.as_bytes();
    pattern.is_empty()
        || text.windows(pattern.len()).any(|window| window.eq_ignore_ascii_case(pattern))
}

/// Every pattern is in the error's message, in the core of the message or in the name of its
/// class.
fn error_holds(error: &Raised, patterns: &[String]) -> Result<(), String> {
    let message = error.message.as_bytes();
    let held = |pattern: &String| {
        holds(message, pattern)
            || holds(core_message(message), pattern)
            || holds(error.class.as_bytes(), pattern)
    };
    if patterns.iter().all(held) { Ok(()) } else { Err(error.show()) }
}

/// An error that was printed where it was raised: the output says `Liquid error`, and every
/// pattern is in it or in its core.
fn inline_error_holds(output: &Text, patterns: &[String]) -> bool {
    let held = |pattern: &String| {
        let read = |text: &[u8]| holds(text, pattern) || holds(core_message(text), pattern);
        output.matchable().is_some_and(read)
    };
    position(&output.bytes, LIQUID_ERROR).is_some() && patterns.iter().all(held)
}

/// Every pattern is in the output.
fn output_holds(output: &Text, patterns: &[String]) -> Result<(), String> {
    let held = |pattern: &String| output.matchable().is_some_and(|text| holds(text, pattern));
    if patterns.iter().all(held) { Ok(()) } else { Err(output.show()) }
}

/// The answer is the expected string to Ruby's `==`, or both say `Liquid error` and say the
/// same after it: a spec's expected text may name another line or file than the answer.
fn equal(actual: &Text, expected: Option<&Text>) -> Result<(), String> {
    let Some(expected) = expected else { return Err(actual.show()) };
    if actual.same(expected) {
        return Ok(());
    }
    let says_error = |text: &Text| position(&text.bytes, LIQUID_ERROR).is_some();
    // The core of a string is a string in the same encoding.
    let core = |text: &Text| {
        let core = core_message(text.matchable()?).to_vec();
        Some(Text { bytes: core, encoding: text.encoding.clone() })
    };
    if says_error(actual)
        && says_error(expected)
        && let (Some(actual), Some(expected)) = (core(actual), core(expected))
        && actual.same(&expected)
    {
        return Ok(());
    }
    Err(actual.show())
}

/// What the runner compares a spec's answer with. A spec has one of the five today, and the
/// runner looks for them in the order [`judge`] does.
pub struct Expect {
    expected: Option<Text>,
    pattern: Option<Pattern>,
    parse_error: Option<Vec<String>>,
    render_error: Option<Vec<String>>,
    output: Option<Vec<String>>,
}

impl Expect {
    /// The `expect` of a record. `Err` names a form this file does not read: judging on would
    /// pass or fail the spec for no reason.
    fn read(json: &Json) -> Result<Expect, String> {
        let fields = json.as_object().ok_or("its `expect` is no object")?;
        let mut expect = Expect {
            expected: None,
            pattern: None,
            parse_error: None,
            render_error: None,
            output: None,
        };
        for (key, value) in fields {
            let literals = || {
                let literals = value.as_array()?.iter().map(|literal| literal.as_str());
                literals.map(|literal| Some(literal?.to_string())).collect::<Option<Vec<_>>>()
            };
            let read = match key.as_str() {
                "expected" => Text::read(value).map(|text| expect.expected = Some(text)),
                "expected_pattern" => value
                    .as_str()
                    .and_then(Pattern::parse)
                    .map(|pattern| expect.pattern = Some(pattern)),
                "parse_error" => literals().map(|literals| expect.parse_error = Some(literals)),
                "render_error" => literals().map(|literals| expect.render_error = Some(literals)),
                "output" => literals().map(|literals| expect.output = Some(literals)),
                _ => None,
            };
            read.ok_or_else(|| format!("its `expect` holds {key}: {value}, which is not read"))?;
        }
        Ok(expect)
    }

    /// For a reader, one line for each form.
    pub fn show(&self) -> Vec<String> {
        let literals = |literals: &Vec<String>| format!("{literals:?}");
        let forms = [
            self.expected.as_ref().map(Text::show),
            self.pattern
                .as_ref()
                .map(|pattern| format!("output that matches /{}/", pattern.source)),
            self.parse_error.as_ref().map(|held| format!("a parse error with {}", literals(held))),
            self.render_error
                .as_ref()
                .map(|held| format!("a render error with {}", literals(held))),
            self.output.as_ref().map(|held| format!("output with {}", literals(held))),
        ];
        forms.into_iter().flatten().collect()
    }
}

/// One recorded spec: the two requests the adapter sends for it, and what the runner compares
/// the answer with.
pub struct Spec {
    compile: Request,
    /// Absent where the runner never renders: for a spec that expects a parse error.
    render: Option<Request>,
    expect: Expect,
}

impl Spec {
    /// A record of a spec that ran, as `spec/record.rb` writes it.
    pub fn read(record: &Json) -> Result<Spec, String> {
        let compile = record.get("compile").and_then(Request::read);
        let render = match record.get("render") {
            Some(render) => Some(Request::read(render).ok_or("its `render` is no request")?),
            None => None,
        };
        let expect = Expect::read(record.get("expect").unwrap_or(&Json::Null))?;
        if render.is_some() == expect.parse_error.is_some() {
            return Err("it holds a render exactly when it expects no parse error".to_string());
        }
        Ok(Spec { compile: compile.ok_or("its `compile` is no request")?, render, expect })
    }

    pub fn template(&self) -> &Json {
        self.compile.template()
    }

    pub fn expect(&self) -> &Expect {
        &self.expect
    }
}

/// One spec, as liquid-spec judges it, with `active_support` named on the render when it is
/// on, as `spec/adapter.rb` names it. `Err` holds what limpid answered.
pub fn judge(adapter: &mut Adapter, spec: &Spec, active_support: bool) -> Result<(), String> {
    let expect = &spec.expect;
    let template = match adapter.compile(&spec.compile, &[])? {
        Ok(template) => template,
        Err(error) => {
            // The runner takes an error for a parse error by the name of its class.
            if !(error.class.contains("SyntaxError") || error.class.contains("StackLevelError")) {
                return Err(error.show());
            }
            if let Some(patterns) = &expect.parse_error {
                return error_holds(&error, patterns);
            }
            // A spec with `render_errors` expects the parse error's message as its output. The
            // adapter sends that setting as `strict_errors: false`.
            let inline =
                spec.render.as_ref().and_then(|render| render.options.get("strict_errors"))
                    == Some(&Json::Bool(false));
            if inline {
                return equal(&Text::utf8(&error.message), expect.expected.as_ref());
            }
            return Err(error.show());
        }
    };
    // `Spec::read` holds a render for every spec but one that expects a parse error.
    let Some(render) = &spec.render else {
        return Err("no error (template parsed successfully)".to_string());
    };

    let more = if active_support { vec![("active_support", json!(true))] } else { Vec::new() };
    match adapter.render(template, render, &more)? {
        Err(error) => {
            if let Some(patterns) = &expect.render_error {
                return error_holds(&error, patterns);
            }
            if let Some(patterns) = &expect.output {
                // The runner reads a raised error as the text an inline render would print.
                let printed = Text::utf8(&format!("Liquid error: {}", error.message));
                return output_holds(&printed, patterns);
            }
            Err(error.show())
        }
        Ok(actual) => {
            if let Some(patterns) = &expect.render_error {
                return match inline_error_holds(&actual, patterns) {
                    true => Ok(()),
                    false => Err(format!("no error (rendered: {})", actual.show())),
                };
            }
            if let Some(patterns) = &expect.output {
                return output_holds(&actual, patterns);
            }
            if let Some(pattern) = &expect.pattern {
                return if pattern.matches(&actual) { Ok(()) } else { Err(actual.show()) };
            }
            equal(&actual, expect.expected.as_ref())
        }
    }
}

/// One recorded case: the request `spec/versus.rb` sends for it, without the mode and the
/// setting, and what the reference answered in each mode.
pub struct Case {
    compile: Request,
    render: Request,
    answers: Vec<Text>,
}

impl Case {
    /// A line of a corpus record, as `--record` of `spec/versus.rb` writes it.
    pub fn read(record: &Json) -> Result<Case, String> {
        let request = |key: &str| {
            let request = record.get(key).and_then(Request::read);
            request.ok_or_else(|| format!("its `{key}` is no request"))
        };
        let answers = record.get("answers").and_then(Json::as_array);
        let answers: Option<Vec<Text>> =
            answers.and_then(|answers| answers.iter().map(Text::read).collect());
        match answers {
            Some(answers) if answers.len() == MODES.len() => {
                Ok(Case { compile: request("compile")?, render: request("render")?, answers })
            }
            _ => Err("it does not hold four answers".to_string()),
        }
    }

    pub fn template(&self) -> &Json {
        self.compile.template()
    }

    /// Each mode beside the reference's answer in it.
    pub fn modes(&self) -> impl Iterator<Item = (Mode, &Text)> {
        MODES.into_iter().zip(&self.answers)
    }
}

/// One case in one mode, as `spec/versus.rb` compares it: Ruby's `==` on two strings, each the
/// output or, for what was raised, `RAISED` with the class and the message. `Some` holds
/// limpid's string when it is not the reference's.
pub fn differs(
    adapter: &mut Adapter,
    case: &Case,
    mode: Mode,
    ruby: &Text,
    active_support: bool,
) -> Option<String> {
    let limpid = match adapter.compile(&case.compile, &[("error_mode", json!(mode.parse))]) {
        Err(refused) => return Some(refused),
        Ok(Err(error)) => Err(error),
        Ok(Ok(template)) => {
            let mut more = vec![("strict_errors", json!(mode.raise))];
            if active_support {
                more.push(("active_support", json!(true)));
            }
            match adapter.render(template, &case.render, &more) {
                Err(refused) => return Some(refused),
                Ok(answer) => answer,
            }
        }
    };
    let limpid = match limpid {
        Ok(output) => output,
        Err(error) => Text::utf8(&format!("RAISED {}", error.show())),
    };
    (!limpid.same(ruby)).then(|| limpid.show())
}

/// An `expected_pattern` in the forms `spec/record.rb` admits, read as Ruby's `Regexp` reads
/// them: an optional `(?m)`, with which `.` takes a line end too; an optional `^`, the start
/// of a line; then `\d`, `.`, a range of digits such as `[2-9]`, or a letter, a digit, a
/// space, a colon or a hyphen, each of which `*` or a count such as `{4}`, of 255 at most,
/// may follow; and an optional `$`, the end of a line.
pub struct Pattern {
    source: String,
    dot_takes_line_end: bool,
    from_line_start: bool,
    to_line_end: bool,
    /// What takes one character each, and whether it may repeat (`*`). A count is written out.
    atoms: Vec<(Atom, bool)>,
}

#[derive(Clone, Copy)]
enum Atom {
    Digit,
    Any,
    Range(char, char),
    Literal(char),
}

/// The highest count read, which is `MAX_COUNT` of `spec/record.rb`. Ruby takes far more, and
/// a pattern is as long here as its counts.
type Count = u8;

impl Pattern {
    /// `None` for any other form: a pattern read half would match what Ruby's does not.
    pub fn parse(source: &str) -> Option<Pattern> {
        let rest = source.strip_prefix("(?m)");
        let (dot_takes_line_end, rest) = (rest.is_some(), rest.unwrap_or(source));
        let start = rest.strip_prefix('^');
        let (from_line_start, rest) = (start.is_some(), start.unwrap_or(rest));
        let end = rest.strip_suffix('$');
        let (to_line_end, rest) = (end.is_some(), end.unwrap_or(rest));
        if rest.is_empty() {
            return None;
        }
        let mut atoms = Vec::new();
        let mut chars = rest.chars().peekable();
        while let Some(c) = chars.next() {
            let atom = match c {
                '.' => Atom::Any,
                '\\' if chars.next()? == 'd' => Atom::Digit,
                '[' => {
                    let (low, dash, high, close) =
                        (chars.next()?, chars.next()?, chars.next()?, chars.next()?);
                    let digits = low.is_ascii_digit() && high.is_ascii_digit() && low <= high;
                    if !(digits && dash == '-' && close == ']') {
                        return None;
                    }
                    Atom::Range(low, high)
                }
                c if c.is_ascii_alphanumeric() || matches!(c, ' ' | ':' | '-') => Atom::Literal(c),
                _ => return None,
            };
            match chars.next_if(|next| matches!(next, '*' | '{')) {
                Some('*') => atoms.push((atom, true)),
                Some(_) => {
                    let mut count = String::new();
                    loop {
                        match chars.next()? {
                            '}' => break,
                            digit if digit.is_ascii_digit() => count.push(digit),
                            _ => return None,
                        }
                    }
                    let count = usize::from(count.parse::<Count>().ok()?);
                    atoms.extend(std::iter::repeat_n((atom, false), count));
                }
                None => atoms.push((atom, false)),
            }
        }
        Some(Pattern {
            source: source.to_string(),
            dot_takes_line_end,
            from_line_start,
            to_line_end,
            atoms,
        })
    }

    /// Ruby's `text.match?(pattern)`: anywhere in the text, and never in a text the `Regexp`
    /// cannot read. Every way through the pattern is followed at once, so the time is the
    /// text's length times the pattern's.
    pub fn matches(&self, text: &Text) -> bool {
        let Some(units) = text.units() else { return false };
        // Before each character and after the last: whether a match can have come this far,
        // for each number of atoms behind it.
        let mut reached = vec![false; self.atoms.len().saturating_add(1)];
        let mut before = None;
        let mut units = units.into_iter();
        loop {
            let here = units.next();
            // Ruby's `^`: the start of the text, and after a line end that the text goes on
            // from. The end of a text that ends in a line end starts no line.
            let line_starts = before.is_none() || (before == Some('\n') && here.is_some());
            if let Some(first) = reached.first_mut()
                && (!self.from_line_start || line_starts)
            {
                *first = true;
            }
            // A `*` may take nothing.
            for (index, (_, repeats)) in self.atoms.iter().enumerate() {
                if *repeats
                    && reached.get(index) == Some(&true)
                    && let Some(next) = reached.get_mut(index.saturating_add(1))
                {
                    *next = true;
                }
            }
            let line_ends = matches!(here, None | Some('\n'));
            if reached.last() == Some(&true) && (!self.to_line_end || line_ends) {
                return true;
            }
            let Some(c) = here else { return false };
            let mut next = vec![false; reached.len()];
            for (index, (atom, repeats)) in self.atoms.iter().enumerate() {
                let takes = match atom {
                    Atom::Digit => c.is_ascii_digit(),
                    Atom::Any => self.dot_takes_line_end || c != '\n',
                    Atom::Range(low, high) => (*low..=*high).contains(&c),
                    Atom::Literal(literal) => *literal == c,
                };
                if takes && reached.get(index) == Some(&true) {
                    let to = if *repeats { index } else { index.saturating_add(1) };
                    if let Some(slot) = next.get_mut(to) {
                        *slot = true;
                    }
                }
            }
            reached = next;
            before = Some(c);
        }
    }
}

/// liquid-spec's percentage: to one decimal as Ruby's `Float#round(1)` rounds, in floats as
/// Ruby computes it, and without the decimal when it is whole.
pub fn percent(part: u64, whole: u64) -> String {
    if whole == 0 {
        return "0%".to_string();
    }
    let exact = part as f64 * 100.0 / whole as f64;
    // Ruby rounds the tenths, then takes one more when the float still reaches the next half.
    let mut tenths = (exact * 10.0).round();
    if (tenths + 0.5) / 10.0 <= exact {
        tenths += 1.0;
    }
    let rounded = tenths / 10.0;
    if rounded == rounded.trunc() { format!("{rounded:.0}%") } else { format!("{rounded}%") }
}

/// The count of one run, as liquid-spec keeps it.
#[derive(Default)]
pub struct Tally {
    passed: u64,
    failed: u64,
    skipped: u64,
    /// Each complexity a judged spec has, and whether one fails there.
    levels: BTreeMap<u64, bool>,
}

impl Tally {
    pub fn skipping(skipped: u64) -> Tally {
        Tally { skipped, ..Tally::default() }
    }

    /// Counts one spec. A failure that is listed as known is in neither number of the line,
    /// and its level is still not cleared.
    pub fn count(&mut self, complexity: u64, passed: bool, listed: bool) {
        let fails = self.levels.entry(complexity).or_insert(false);
        if passed {
            self.passed = self.passed.saturating_add(1);
        } else {
            *fails = true;
            if !listed {
                self.failed = self.failed.saturating_add(1);
            }
        }
    }

    /// liquid-spec's summary line. The complexity cleared is the highest level of the run
    /// below the first level with a failure.
    pub fn line(&self) -> String {
        let failing = self.levels.iter().find(|(_, fails)| **fails).map(|(level, _)| *level);
        let cleared = match failing {
            Some(failing) => self.levels.range(..failing).next_back(),
            None => self.levels.iter().next_back(),
        };
        let cleared = cleared.map_or(0, |(level, _)| *level);
        let judged = self.passed.saturating_add(self.failed);
        let mut counts = vec![format!("{}/{judged}", self.passed)];
        if self.failed > 0 {
            counts.push(format!("{} failed", self.failed));
        }
        if self.skipped > 0 {
            counts.push(format!("{} skipped", self.skipped));
        }
        format!(
            "Complexity cleared: {} ({cleared}/{MAX_COMPLEXITY}) — {} of specs passed ({}).",
            percent(cleared, MAX_COMPLEXITY),
            percent(self.passed, judged),
            counts.join(", "),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(template: &str, strict_errors: bool, expect: Json) -> Spec {
        let mut record = json!({
            "compile": { "template": template, "options": { "error_mode": "strict2", "line_numbers": true } },
            "render": { "environment": { "n": 0 }, "options": { "strict_errors": strict_errors, "registers": {} } },
            "expect": expect,
        });
        if record["expect"].get("parse_error").is_some() {
            record.as_object_mut().unwrap().remove("render");
        }
        Spec::read(&record).unwrap()
    }

    fn verdict(template: &str, strict_errors: bool, expect: Json) -> Result<(), String> {
        judge(&mut Adapter::new(), &spec(template, strict_errors, expect), false)
    }

    fn binary(bytes: &[u8]) -> Text {
        Text { bytes: bytes.to_vec(), encoding: "ASCII-8BIT".to_string() }
    }

    /// The specs of the tree pass under both settings, so none of them shows that the setting
    /// reaches the render. Only ActiveSupport takes a no-break space for blank.
    #[test]
    fn a_spec_is_rendered_under_the_setting_it_is_judged_for() {
        let blank = "{% if '\u{a0}' == blank %}y{% else %}n{% endif %}";
        let judged = |expected: &str, active_support: bool| {
            let spec = spec(blank, true, json!({ "expected": expected }));
            judge(&mut Adapter::new(), &spec, active_support)
        };
        assert_eq!(judged("n", false), Ok(()));
        assert_eq!(judged("n", true), Err("\"y\"".to_string()));
        assert_eq!(judged("y", true), Ok(()));
        assert_eq!(judged("y", false), Err("\"n\"".to_string()));
    }

    /// The tree's specs all pass, so nothing else shows that a wrong answer fails.
    #[test]
    fn each_form_of_expectation_passes_the_right_answer_and_fails_a_wrong_one() {
        let divided = "{{ 1 | divided_by: n }}";
        let unknown = "Liquid syntax error (line 1): Unknown tag 'nope'";
        let cases = [
            ("{{ 'a' | upcase }}", true, json!({ "expected": "A" }), Ok(())),
            ("{{ 'a' | upcase }}", true, json!({ "expected": "a" }), Err("\"A\"")),
            (
                "{{ 'a' }}",
                true,
                json!({ "expected": { "base64": "YQ==", "encoding": "ASCII-8BIT" } }),
                Ok(()),
            ),
            (
                "{{ 'é' }}",
                true,
                json!({ "expected": { "base64": "w6k=", "encoding": "ASCII-8BIT" } }),
                Err("\"é\""),
            ),
            ("{{ 'a' }}", true, json!({}), Err("\"a\"")),
            // The expected text of an error may name another line.
            (divided, false, json!({ "expected": "Liquid error (line 7): divided by 0" }), Ok(())),
            (
                divided,
                false,
                json!({ "expected": "Liquid error (line 1): divided by 1" }),
                Err("\"Liquid error (line 1): divided by 0\""),
            ),
            (
                divided,
                true,
                json!({ "expected": "Liquid error (line 1): divided by 0" }),
                Err("Liquid::ZeroDivisionError: Liquid error (line 1): divided by 0"),
            ),
            ("{{ 2024 }}", true, json!({ "expected_pattern": "^\\d{4}$" }), Ok(())),
            ("{{ 20245 }}", true, json!({ "expected_pattern": "^\\d{4}$" }), Err("\"20245\"")),
            ("{% nope %}", true, json!({ "parse_error": ["unknown TAG", "SyntaxError"] }), Ok(())),
            (
                "{% nope %}",
                true,
                json!({ "parse_error": ["unknown tag", "nope", "missing"] }),
                Err("Liquid::SyntaxError: Liquid syntax error (line 1): Unknown tag 'nope'"),
            ),
            (
                "fine",
                true,
                json!({ "parse_error": ["unknown tag"] }),
                Err("no error (template parsed successfully)"),
            ),
            // A spec with `render_errors` expects the parse error's message.
            ("{% nope %}", false, json!({ "expected": unknown }), Ok(())),
            (
                "{% nope %}",
                true,
                json!({ "expected": unknown }),
                Err("Liquid::SyntaxError: Liquid syntax error (line 1): Unknown tag 'nope'"),
            ),
            (divided, true, json!({ "render_error": ["DIVIDED by 0", "ZeroDivision"] }), Ok(())),
            (
                divided,
                true,
                json!({ "render_error": ["divided by 1"] }),
                Err("Liquid::ZeroDivisionError: Liquid error (line 1): divided by 0"),
            ),
            (divided, false, json!({ "render_error": ["divided by 0"] }), Ok(())),
            (
                divided,
                false,
                json!({ "render_error": ["ZeroDivision"] }),
                Err("no error (rendered: \"Liquid error (line 1): divided by 0\")"),
            ),
            (
                "divided by 0",
                false,
                json!({ "render_error": ["divided by 0"] }),
                Err("no error (rendered: \"divided by 0\")"),
            ),
            (divided, false, json!({ "output": ["liquid ERROR", "by 0"] }), Ok(())),
            (divided, true, json!({ "output": ["Liquid error: Liquid error (line 1)"] }), Ok(())),
            (
                divided,
                false,
                json!({ "output": ["by 0", "by 1"] }),
                Err("\"Liquid error (line 1): divided by 0\""),
            ),
        ];
        for (template, strict_errors, expect, expected) in cases {
            let verdict = verdict(template, strict_errors, expect.clone());
            assert_eq!(verdict, expected.map_err(str::to_string), "{template} {expect}");
        }
    }

    #[test]
    fn a_record_in_a_form_that_is_not_read_is_refused() {
        let refused = |record: Json| Spec::read(&record).err().unwrap();
        let request = json!({ "options": {} });
        let with =
            |expect: Json| json!({ "compile": request, "render": request, "expect": expect });
        assert_eq!(
            refused(with(json!({ "expected": 1 }))),
            "its `expect` holds expected: 1, which is not read"
        );
        assert_eq!(
            refused(with(json!({ "status": "ok" }))),
            "its `expect` holds status: \"ok\", which is not read"
        );
        assert_eq!(
            refused(with(json!({ "expected_pattern": "a|b" }))),
            "its `expect` holds expected_pattern: \"a|b\", which is not read"
        );
        assert_eq!(
            refused(with(json!({ "output": ["a", 1] }))),
            "its `expect` holds output: [\"a\",1], which is not read"
        );
        assert_eq!(
            refused(json!({ "compile": request, "render": request })),
            "its `expect` is no object"
        );
        assert_eq!(
            refused(json!({ "compile": request, "expect": { "expected": "a" } })),
            "it holds a render exactly when it expects no parse error"
        );
        assert_eq!(
            refused(with(json!({ "parse_error": ["a"] }))),
            "it holds a render exactly when it expects no parse error"
        );
        assert_eq!(
            refused(json!({ "compile": { "template": "a" }, "render": request, "expect": {} })),
            "its `compile` is no request"
        );
        assert_eq!(spec("a", true, json!({ "expected": "a" })).expect().show(), ["\"a\""]);
    }

    /// The limit is liquid-spec's for one compile and for one render, and no spec of the tree
    /// comes near it.
    #[test]
    fn a_request_over_the_time_limit_fails_the_spec_whatever_it_answered() {
        assert_eq!(Adapter::new().limit, Duration::from_secs(3));
        let spec = spec("{{ 'a' }}", true, json!({ "expected": "a" }));
        let mut adapter = Adapter { server: Server::new(), limit: Duration::ZERO };
        assert_eq!(
            judge(&mut adapter, &spec, false),
            Err("compile took longer than 0 seconds".to_string())
        );
        let case = Case::read(&json!({
            "compile": { "template": "a", "options": {} },
            "render": { "environment": {}, "options": {} },
            "answers": ["a", "a", "a", "a"],
        }))
        .unwrap();
        let (mode, ruby) = case.modes().next().unwrap();
        assert_eq!(
            differs(&mut adapter, &case, mode, ruby, false),
            Some("compile took longer than 0 seconds".to_string())
        );

        // The render has the same limit: the compile is asked of a server in time, and the
        // render of one that has the template and no time.
        let mut adapter = Adapter::new();
        let template = adapter.compile(&spec.compile, &[]).unwrap().ok().unwrap();
        adapter.limit = Duration::ZERO;
        let rendered = adapter.render(template, spec.render.as_ref().unwrap(), &[]);
        assert_eq!(rendered.err().unwrap(), "render took longer than 0 seconds");
    }

    #[test]
    fn a_case_is_compared_as_ruby_compares_two_strings() {
        let case = |template: &str, answers: Json| {
            Case::read(&json!({
                "compile": { "template": template, "options": { "line_numbers": true } },
                "render": { "environment": { "n": 0 }, "options": { "registers": {} } },
                "answers": answers,
            }))
        };
        let differences = |case: &Case, active_support: bool| -> Vec<Option<String>> {
            let mut adapter = Adapter::new();
            let differs = |(mode, ruby)| differs(&mut adapter, case, mode, ruby, active_support);
            case.modes().map(differs).collect()
        };
        // What is raised is compared as `RAISED`, the class and the message, in the modes
        // that raise.
        let inline = "Liquid error (line 1): divided by 0";
        let raised = "RAISED Liquid::ZeroDivisionError: Liquid error (line 1): divided by 0";
        let divided = case("{{ 1 | divided_by: n }}", json!([inline, raised, inline, raised]));
        assert_eq!(differences(&divided.unwrap(), false), [None, None, None, None]);

        // The parse mode reaches the compile: only `strict` reads a name in bare brackets, and
        // what a compile raises is compared as `RAISED` in every mode.
        let bare = case("{{ ['n'] }}", json!(["0", "0", "0", "0"])).unwrap();
        let [strict2, strict2_raise, strict, strict_raise] = &differences(&bare, false)[..] else {
            panic!("four modes");
        };
        for refused in [strict2, strict2_raise] {
            let refused = refused.as_deref().unwrap();
            assert!(
                refused.starts_with("\"RAISED Liquid::SyntaxError: Liquid syntax error (line 1): ")
            );
        }
        assert_eq!((strict, strict_raise), (&None, &None));

        // The same bytes under another encoding are another string unless they are ASCII.
        let binary = |base64: &str| json!({ "base64": base64, "encoding": "ASCII-8BIT" });
        let ascii = case("a", json!([binary("YQ=="), "a", "a", "a"])).unwrap();
        assert_eq!(differences(&ascii, false), [None, None, None, None]);
        let accent = case("é", json!([binary("w6k="), "é", "é", "é"])).unwrap();
        assert_eq!(differences(&accent, false), [Some("\"é\"".to_string()), None, None, None]);

        // The setting reaches the render: only ActiveSupport takes a no-break space for blank.
        let blank = "{% if '\u{a0}' == blank %}y{% else %}n{% endif %}";
        let blank = case(blank, json!(["n", "n", "n", "n"])).unwrap();
        assert_eq!(differences(&blank, false), [None, None, None, None]);
        let on = Some("\"y\"".to_string());
        assert_eq!(differences(&blank, true), [on.clone(), on.clone(), on.clone(), on]);

        let labels: Vec<String> = blank.modes().map(|(mode, _)| mode.label()).collect();
        assert_eq!(labels, ["strict2", "strict2 raise", "strict", "strict raise"]);

        let unread = |record: Json| Case::read(&record).err().unwrap();
        assert_eq!(unread(json!({ "answers": ["a", "a", "a"] })), "it does not hold four answers");
        assert_eq!(
            unread(json!({ "answers": ["a", "a", "a", 1] })),
            "it does not hold four answers"
        );
        assert_eq!(
            unread(json!({ "compile": {}, "render": {}, "answers": ["", "", "", ""] })),
            "its `compile` is no request"
        );
    }

    /// Each line was asked of liquid-spec's own `compare_result`, `check_inline_error_patterns`,
    /// `check_output_patterns` and `compare_result_pattern` under Ruby 4.0.2, where an
    /// `ArgumentError` out of a match fails the spec.
    #[test]
    fn strings_that_are_not_utf8_text_are_read_as_ruby_reads_them() {
        let broken = |bytes: &[u8], encoding: &str| Text {
            bytes: bytes.to_vec(),
            encoding: encoding.to_string(),
        };
        assert!(binary(b"abc").same(&Text::utf8("abc")));
        assert!(!binary("é".as_bytes()).same(&Text::utf8("é")));
        assert!(!binary(b"ab\xff").same(&broken(b"ab\xff", "UTF-8")));
        assert!(broken(b"x", "US-ASCII").same(&binary(b"x")));
        assert!(!broken(b"\xff", "US-ASCII").same(&binary(b"\xff")));
        assert!(broken(b"", "UTF-16LE").same(&Text::utf8("")));
        assert!(!broken(b"a", "UTF-16LE").same(&Text::utf8("a")));

        // A binary string is matched byte for byte, and a broken one raises.
        let said = b"Liquid error (line 1): a\xffb";
        let patterns = ["A".to_string(), "liquid ERROR".to_string()];
        assert!(inline_error_holds(&binary(said), &patterns));
        assert!(output_holds(&binary(said), &patterns).is_ok());
        assert!(!inline_error_holds(&broken(said, "UTF-8"), &patterns));
        assert!(output_holds(&broken(said, "UTF-8"), &patterns).is_err());
        assert!(!inline_error_holds(&broken(said, "US-ASCII"), &patterns));
        // With no pattern nothing is matched, so nothing raises.
        assert!(inline_error_holds(&broken(said, "UTF-8"), &[]));
        assert!(output_holds(&broken(said, "UTF-8"), &[]).is_ok());
        assert!(!inline_error_holds(&binary(b"a\xffb"), &[]));

        // Two errors that differ before the message are the same error, in binary too.
        let other_line = b"Liquid error (line 7): a\xffb";
        assert!(equal(&binary(said), Some(&binary(other_line))).is_ok());
        assert!(equal(&binary(said), Some(&broken(other_line, "UTF-8"))).is_err());
        assert!(equal(&broken(said, "UTF-8"), Some(&broken(other_line, "UTF-8"))).is_err());
        assert!(equal(&broken(said, "UTF-8"), Some(&broken(said, "UTF-8"))).is_ok());
        let ascii = b"Liquid error (line 1): ab";
        assert!(equal(&binary(ascii), Some(&Text::utf8("Liquid error (line 7): ab"))).is_ok());
        // The one line Ruby answers the other way: it reads Shift_JIS, and passes this.
        let katakana = broken(b"\x83\x41 Liquid error (line 7): ab", "Shift_JIS");
        assert!(equal(&binary(ascii), Some(&katakana)).is_err());

        // `.` takes one byte of a binary string, and one character of UTF-8.
        let dot = Pattern::parse("^2.24$").unwrap();
        assert!(dot.matches(&binary(b"2\xff24")));
        assert!(!dot.matches(&broken(b"2\xff24", "UTF-8")));
        assert!(dot.matches(&Text::utf8("2é24")));
        assert!(!dot.matches(&binary("2é24".as_bytes())));
        assert!(!Pattern::parse("^\\d{4}$").unwrap().matches(&binary(b"20\xff24")));
    }

    /// Each line was asked of liquid-spec's own `compare_result` under Ruby 4.0.2.
    #[test]
    fn two_strings_that_differ_are_one_answer_only_as_two_liquid_errors() {
        let equal =
            |actual: &str, expected: &str| equal(&Text::utf8(actual), Some(&Text::utf8(expected)));
        assert_eq!(equal("Liquid error (line 1): x", "Liquid error (line 7): x"), Ok(()));
        // The same core, where one of the two does not say `Liquid error`, or neither does.
        assert_eq!(equal("note: x", "Liquid error (line 1): x"), Err("\"note: x\"".to_string()));
        assert!(equal("Liquid error (line 1): x", "note: x").is_err());
        assert!(equal("a: x", "b: x").is_err());
    }

    #[test]
    fn the_core_of_a_message_is_what_follows_its_first_mark() {
        let core = |text: &str| String::from_utf8(core_message(text.as_bytes()).to_vec()).unwrap();
        assert_eq!(core("Liquid error (line 1): divided by 0"), "divided by 0");
        assert_eq!(core("Liquid error: a: b"), "a: b");
        assert_eq!(core("x (line 1): y): z"), "y): z");
        // A `):` is looked for before a `:`, wherever the two stand.
        assert_eq!(core("Liquid::ArgumentError (line 1): invalid integer"), "invalid integer");
        assert_eq!(core("a: b): c"), "c");
        assert_eq!(core("a: b):"), "b):");
        assert_eq!(core("a):"), "a):");
        assert_eq!(core("a): \n "), "");
        assert_eq!(core(": \0 a \0"), "a");
        assert_eq!(core("a:\u{a0}b"), "\u{a0}b");
        assert_eq!(core("none"), "none");
        assert_eq!(core(""), "");
        assert!(holds(b"Unknown TAG", "unknown tag"));
        assert!(holds(b"anything", ""));
        assert!(!holds(b"unknown ta", "unknown tag"));
        assert!(!holds(b"", "a"));
    }

    #[test]
    fn a_pattern_in_another_form_is_not_read() {
        let refused = [
            "a|b", "(a)", "a+", "\\w", "[abc]", "a?", "", "^", "(?m)$", "a^", "$a", "[a-z]",
            "[9-2]", "a{2", "a{}", "a{x}", "a{2}*", "a**", "\\", "a\\", "é", "a{256}",
        ];
        for source in refused {
            assert!(Pattern::parse(source).is_none(), "{source}");
        }
    }

    #[test]
    fn a_pattern_matches_as_rubys_regexp_does() {
        let matches =
            |source: &str, text: &str| Pattern::parse(source).unwrap().matches(&Text::utf8(text));
        assert!(matches("^\\d{4}$", "2024"));
        assert!(matches("^\\d{4}$", "a\n2024\nb"));
        assert!(!matches("^\\d{4}$", "20245"));
        assert!(!matches("^\\d{4}$", "x2024"));
        assert!(matches("\\d{4}", "x20245"));
        assert!(matches("^20[2-9][0-9]$", "2099"));
        assert!(!matches("^20[2-9][0-9]$", "2019"));
        assert!(matches("a.*b", "a--b"));
        assert!(!matches("a.*b", "a\nb"));
        assert!(matches("(?m)a.*b", "a\nb"));
        assert!(matches("a{0}b", "b"));
        // The highest count that is read, which is the highest `spec/record.rb` admits.
        assert!(matches("^a{255}$", &"a".repeat(255)));
        assert!(!matches("^a{255}$", &"a".repeat(254)));
        assert!(matches("^a{002}$", "aa"));
        assert!(matches("^a*$", ""));
        assert!(!matches("^\\d$", "２"));
        // No line starts after the last line end of a text. One starts in a text that is
        // empty, and one after a line end that another follows.
        assert!(!matches("^\\d*$", "abc\n"));
        assert!(!matches("^-*$", "2024\n"));
        assert!(!matches("^a{0}$", "b\n"));
        assert!(matches("^\\d*$", ""));
        assert!(matches("^\\d*$", "\n"));
        assert!(matches("^\\d*$", "abc\n\n"));
        assert!(matches("^\\d*$", "abc\n\nd"));
    }

    #[test]
    fn the_summary_line_is_liquid_specs() {
        let mut all = Tally::skipping(292);
        for complexity in [10, 1000, 1000] {
            all.count(complexity, true, false);
        }
        assert_eq!(
            all.line(),
            "Complexity cleared: 100% (1000/1000) — 100% of specs passed (3/3, 292 skipped)."
        );

        // The lowest level with a failure decides, and the level below it is the one cleared.
        let mut some = Tally::skipping(0);
        for (complexity, passed) in
            [(10, true), (35, true), (40, false), (40, true), (100, true), (1000, false), (5, true)]
        {
            some.count(complexity, passed, false);
        }
        assert_eq!(
            some.line(),
            "Complexity cleared: 3.5% (35/1000) — 71.4% of specs passed (5/7, 2 failed)."
        );

        let mut first = Tally::skipping(1);
        first.count(10, false, false);
        assert_eq!(
            first.line(),
            "Complexity cleared: 0% (0/1000) — 0% of specs passed (0/1, 1 failed, 1 skipped)."
        );
        assert_eq!(
            Tally::default().line(),
            "Complexity cleared: 0% (0/1000) — 0% of specs passed (0/0)."
        );
    }

    #[test]
    fn a_listed_failure_is_in_neither_number_and_still_holds_its_level() {
        let mut tally = Tally::skipping(0);
        tally.count(10, true, false);
        tally.count(20, false, true);
        tally.count(30, true, true);
        assert_eq!(tally.line(), "Complexity cleared: 1% (10/1000) — 100% of specs passed (2/2).");
    }
}
