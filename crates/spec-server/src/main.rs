//! Lets liquid-spec drive the engine: JSON-RPC 2.0, one object per line, on stdin and stdout.
//!
//! The protocol is liquid-spec's `docs/json-rpc-protocol.md`. The server is a host like any
//! other: it uses the engine through its public API alone.
//!
//! One option of `render` is this server's own: `active_support`, a boolean, which is
//! `RenderOptions::active_support` for that render. `spec/adapter.rb` sends it, and a render
//! without it has the engine's default. The server's own Ruby, in the modules `json`, `ruby`
//! and `filters`, follows the same option.
//!
//! | Module | Holds |
//! |---|---|
//! | [`wire`] | The typed wire format: values in, output and errors out |
//! | [`ruby`] | How a Ruby object answers Liquid: a class as a table of methods, and its instances |
//! | [`drops`] | liquid-spec's test drops, each as such a class |
//! | [`markers`] | The values of the wire markers `Class`, `BigDecimal` and `Circular` |
//! | [`filters`] | liquid-spec's test filters |
//! | [`json`] | The `json` test filter, as the json gem writes and as ActiveSupport does |
//! | [`files`] | A spec's partials |
//! | [`replay`] | `limpid-spec-server replay`: the recorded requests of the specs and the cases, asked of the server without the pipe |
//! | [`judge`] | liquid-spec's verdict on an answer, ported |

mod drops;
mod files;
mod filters;
mod json;
mod judge;
mod markers;
mod replay;
mod ruby;
mod wire;

#[cfg(test)]
mod bridge_tests;

use std::io::{self, BufRead, Write};
use std::process::ExitCode;
use std::sync::Arc;

use limpid::error::invalid_template_encoding;
use limpid::value::Date;
use limpid::{
    Environment, Limits, ParseMode, ParseOptions, Partials, RenderMode, RenderOptions, Template,
    Timestamp, Value,
};
use serde_json::{Value as Json, json};

use files::Files;

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// What a spec's template factory puts in front of a partial's name.
const FACTORY_PREFIX: &str = "some/path/";

/// A request that does not follow the protocol: a JSON-RPC error, not a Liquid one.
struct Refusal {
    code: i64,
    message: String,
}

fn invalid_params(message: impl Into<String>) -> Refusal {
    Refusal { code: INVALID_PARAMS, message: format!("Invalid params: {}", message.into()) }
}

struct Compiled {
    template: Template,
    files: Option<Files>,
}

struct Server {
    env: Environment,
    templates: Vec<Compiled>,
}

impl Server {
    fn new() -> Server {
        Server { env: filters::register(Environment::builder()).build(), templates: Vec::new() }
    }

    fn call(&mut self, method: &str, params: &Json) -> Result<Json, Refusal> {
        match method {
            "initialize" => {
                Ok(json!({ "version": "1.0", "implementation": "limpid", "features": [] }))
            }
            "compile" => self.compile(params),
            "render" => self.render(params),
            _ => Err(Refusal {
                code: METHOD_NOT_FOUND,
                message: format!("Method not found: {method}"),
            }),
        }
    }

    fn compile(&mut self, params: &Json) -> Result<Json, Refusal> {
        let source = wire::text(&params["template"])
            .ok_or_else(|| invalid_params("`template` must be a string"))?;
        let options = &params["options"];
        let mode = match options["error_mode"].as_str() {
            None => ParseMode::default(),
            Some("strict2") => ParseMode::Strict2,
            Some("strict") => ParseMode::Strict,
            Some(other) => {
                return Err(invalid_params(format!("error_mode `{other}` is not supported")));
            }
        };
        let options = ParseOptions {
            mode,
            line_numbers: options["line_numbers"].as_bool().unwrap_or(false),
            ..ParseOptions::default()
        };
        let files = match &params["filesystem"] {
            Json::Null => None,
            filesystem => Some(files(filesystem)?),
        };
        let parsed = match source.as_str() {
            Some(source) => self.env.parse(source, &options),
            None => Err(invalid_template_encoding()),
        };
        Ok(match parsed {
            Ok(template) => {
                self.templates.push(Compiled { template, files });
                json!({ "template_id": self.templates.len().saturating_sub(1).to_string() })
            }
            Err(error) => json!({ "template_id": null, "error": wire::error(&error) }),
        })
    }

    fn render(&self, params: &Json) -> Result<Json, Refusal> {
        let id = &params["template_id"];
        let index = id.as_str().and_then(|id| id.parse::<usize>().ok());
        let compiled = index
            .and_then(|index| self.templates.get(index))
            .ok_or_else(|| invalid_params(format!("unknown template_id {id}")))?;
        let globals = match wire::value(&params["environment"]) {
            Value::Nil => Value::hash::<&str>([]),
            globals => globals,
        };
        let options = &params["options"];
        let registers = &options["registers"];
        let prefix =
            registers["template_factory"].as_bool().unwrap_or(false).then_some(FACTORY_PREFIX);
        let partials = compiled
            .files
            .as_ref()
            .map(|files| Arc::new(files.named_with_prefix(prefix)) as Arc<dyn Partials>);
        let (now, utc_offset) = match registers["current_time"].as_str() {
            Some(text) => {
                let (now, offset) = iso8601(text).ok_or_else(|| {
                    invalid_params(format!("registers.current_time `{text}` is not ISO 8601"))
                })?;
                (Some(now), offset)
            }
            None => (None, 0),
        };
        let mut render_options = RenderOptions {
            mode: if options["strict_errors"].as_bool().unwrap_or(false) {
                RenderMode::Raise
            } else {
                RenderMode::Inline
            },
            limits: limits(&options["resource_limits"]),
            partials,
            now,
            utc_offset,
            ..RenderOptions::default()
        };
        // A render that does not name the option has the engine's default.
        match &options["active_support"] {
            Json::Null => {}
            Json::Bool(on) => render_options.active_support = *on,
            _ => return Err(invalid_params("options.active_support must be true or false")),
        }
        Ok(match compiled.template.render(&globals, render_options) {
            Ok(rendered) => {
                let mut result = wire::output(&rendered.output, rendered.encoding);
                result.insert(
                    "errors".to_string(),
                    rendered.errors.iter().map(wire::error).collect(),
                );
                Json::Object(result)
            }
            Err(error) => json!({ "output": null, "error": wire::error(&error) }),
        })
    }
}

/// A spec's partials. `_error-message`, as in the specs' own files, is the wording for a
/// template that is not there.
fn files(filesystem: &Json) -> Result<Files, Refusal> {
    let Value::Hash(entries) = wire::value(filesystem) else {
        return Err(invalid_params("`filesystem` must map names to templates"));
    };
    let mut templates = Vec::new();
    let mut missing = None;
    for (name, source) in entries.iter() {
        let (Some(name), Some(source)) =
            (name.as_str().and_then(|name| name.as_str()), source.as_str())
        else {
            return Err(invalid_params("`filesystem` must map names to templates"));
        };
        if name == "_error-message" {
            missing = Some(source.to_string_lossy().into_owned());
        } else {
            templates.push((name.to_string(), source.clone()));
        }
    }
    Ok(Files::new(templates, missing))
}

/// Ruby Liquid's resource limits, under the names of its `ResourceLimits`.
fn limits(limits: &Json) -> Limits {
    let limit = |name: &str| limits[name].as_u64();
    Limits {
        render_score: limit("render_score_limit"),
        cumulative_render_score: limit("cumulative_render_score_limit"),
        render_length: limit("render_length_limit"),
        assign_score: limit("assign_score_limit"),
        cumulative_assign_score: limit("cumulative_assign_score_limit"),
    }
}

/// Reads `2024-01-01T00:01:58Z` or `2024-01-01T09:01:58.5+09:00`: the instant, and the zone in
/// seconds east of UTC.
fn iso8601(text: &str) -> Option<(Timestamp, i32)> {
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<u32>().ok();
    let literal = |at: usize, expected: &str| text.get(at..at.saturating_add(1)) == Some(expected);
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    let shaped = literal(4, "-")
        && literal(7, "-")
        && literal(10, "T")
        && literal(13, ":")
        && literal(16, ":");
    if !shaped {
        return None;
    }
    let rest = text.get(19..)?;
    let (fraction, zone) = rest.split_at(rest.find(['Z', '+', '-'])?);
    let nanos = match fraction.strip_prefix('.') {
        Some(digits) if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) => {
            format!("{digits:0<9}").get(..9)?.parse::<u32>().ok()?
        }
        Some(_) => return None,
        None if fraction.is_empty() => 0,
        None => return None,
    };
    let offset = match zone {
        "Z" => 0,
        _ => {
            let east = if zone.starts_with('-') { -1i32 } else { 1 };
            let hours =
                zone.get(1..3)?.parse::<i32>().ok().filter(|hours| (0..24).contains(hours))?;
            let minutes =
                zone.get(4..6)?.parse::<i32>().ok().filter(|minutes| (0..60).contains(minutes))?;
            if zone.get(3..4) != Some(":") || zone.len() != 6 {
                return None;
            }
            hours.checked_mul(3600)?.checked_add(minutes.checked_mul(60)?)?.checked_mul(east)?
        }
    };
    // The calendar is the engine's: the day, then the time of day in that zone.
    let day = Date::new(i64::from(year), month, day)?;
    let moment = day.at(hour, minute, second, nanos, offset)?;
    Some((Timestamp { seconds: moment.unix_seconds()?, nanos }, offset))
}

/// Answers one line. `None` when the line needs no answer.
fn answer(server: &mut Server, line: &[u8]) -> Option<Json> {
    let refuse = |id: &Json, refusal: Refusal| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": refusal.code, "message": refusal.message } });
    let Ok(request) = serde_json::from_slice::<Json>(line) else {
        return Some(refuse(
            &Json::Null,
            Refusal { code: PARSE_ERROR, message: "Parse error".to_string() },
        ));
    };
    let id = request.get("id");
    let Some(method) = request.get("method").and_then(Json::as_str) else {
        let refusal =
            Refusal { code: INVALID_REQUEST, message: "Invalid Request: no method".to_string() };
        return Some(refuse(id.unwrap_or(&Json::Null), refusal));
    };
    let result = server.call(method, request.get("params").unwrap_or(&Json::Null));
    // A notification has no id and gets no answer.
    let id = id?;
    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(refusal) => refuse(id, refusal),
    })
}

fn is_quit(line: &[u8]) -> bool {
    serde_json::from_slice::<Json>(line)
        .is_ok_and(|request| request.get("method").and_then(Json::as_str) == Some("quit"))
}

/// Without an argument the server answers liquid-spec on its pipe. With the first argument
/// `replay` it asks itself what `scripts/record` wrote down, and what follows is the replay's.
fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.split_first() {
        Some((command, rest)) if command == "replay" => replay::main(rest),
        Some((other, _)) => {
            eprintln!(
                "limpid-spec-server: {other} is not a command: there is `replay`, and no argument for the pipe"
            );
            ExitCode::from(2)
        }
        None => match serve() {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("limpid-spec-server: {error}");
                ExitCode::FAILURE
            }
        },
    }
}

fn serve() -> io::Result<()> {
    let mut server = Server::new();
    let mut input = io::stdin().lock();
    let mut out = io::stdout().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.read_until(b'\n', &mut line)? == 0 || is_quit(&line) {
            return Ok(());
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        if let Some(reply) = answer(&mut server, &line) {
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(server: &mut Server, request: Json) -> Json {
        answer(server, request.to_string().as_bytes()).expect("an answer")
    }

    fn request(method: &str, params: Json) -> Json {
        json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })
    }

    #[test]
    fn compiles_and_renders() {
        let mut server = Server::new();
        let compiled = ask(
            &mut server,
            request(
                "compile",
                json!({
                    "template": "{{ greeting | upcase }} {% include 'who' %}",
                    "options": { "error_mode": "strict", "line_numbers": true },
                    "filesystem": { "Who": "{{ name }}" },
                }),
            ),
        );
        let id = compiled["result"]["template_id"].clone();
        let rendered = ask(
            &mut server,
            request(
                "render",
                json!({
                    "template_id": id,
                    "environment": { "greeting": "hello", "name": "world" },
                    "options": { "strict_errors": true, "registers": { "current_time": "2024-01-01T00:01:58Z" } },
                }),
            ),
        );
        assert_eq!(rendered["result"], json!({ "output": "HELLO world", "errors": [] }));
    }

    #[test]
    fn a_syntax_error_is_a_result_and_a_bad_request_is_a_protocol_error() {
        let mut server = Server::new();
        let compile = json!({ "template": "{% nope %}", "options": { "line_numbers": true } });
        let compiled = ask(&mut server, request("compile", compile));
        assert_eq!(compiled["result"]["error"]["class"], "Liquid::SyntaxError");
        assert_eq!(
            compiled["result"]["error"]["message"],
            "Liquid syntax error (line 1): Unknown tag 'nope'"
        );

        assert_eq!(
            ask(&mut server, request("compile", json!({})))["error"]["code"],
            INVALID_PARAMS
        );
        assert_eq!(
            ask(&mut server, request("render", json!({ "template_id": "99" })))["error"]["code"],
            INVALID_PARAMS
        );
        let compiled = ask(&mut server, request("compile", json!({ "template": "a" })));
        let id = compiled["result"]["template_id"].clone();
        let options = json!({ "active_support": "yes" });
        let render = json!({ "template_id": id, "environment": {}, "options": options });
        assert_eq!(ask(&mut server, request("render", render))["error"]["code"], INVALID_PARAMS);
        assert_eq!(
            ask(&mut server, request("dance", json!({})))["error"]["code"],
            METHOD_NOT_FOUND
        );
        assert_eq!(
            answer(&mut server, b"{ not json").expect("an answer")["error"]["code"],
            PARSE_ERROR
        );
        assert!(answer(&mut server, br#"{"jsonrpc":"2.0","method":"dance"}"#).is_none());
    }

    #[test]
    fn a_value_the_server_cannot_rebuild_fails_only_when_used() {
        let mut server = Server::new();
        let environment =
            json!({ "ok": 1, "odd": { "_ruby_type": "Object", "class": "Mystery", "ivars": [] } });
        let mut render = |template: &str| {
            let compiled = ask(&mut server, request("compile", json!({ "template": template })));
            let id = compiled["result"]["template_id"].clone();
            let params = json!({ "template_id": id, "environment": environment });
            ask(&mut server, request("render", params))["result"]["output"].clone()
        };
        assert_eq!(render("{{ ok }}"), "1");
        assert_eq!(render("{{ odd }}"), "Liquid error: internal");
    }

    #[test]
    fn reads_iso8601() {
        assert_eq!(
            iso8601("2024-01-01T00:01:58Z"),
            Some((Timestamp { seconds: 1_704_067_318, nanos: 0 }, 0))
        );
        assert_eq!(
            iso8601("2024-01-01T09:01:58.5+09:00"),
            Some((Timestamp { seconds: 1_704_067_318, nanos: 500_000_000 }, 32_400))
        );
        assert_eq!(
            iso8601("1969-12-31T23:59:59-00:00"),
            Some((Timestamp { seconds: -1, nanos: 0 }, 0))
        );
        assert_eq!(iso8601("yesterday"), None);
        // A day or a time of day the calendar does not have is no clock.
        assert_eq!(iso8601("2023-02-29T00:00:00Z"), None);
        assert_eq!(iso8601("2024-02-29T24:00:00Z"), None);
        assert_eq!(
            iso8601("2024-02-29T23:59:59.25-05:30"),
            Some((Timestamp { seconds: 1_709_270_999, nanos: 250_000_000 }, -19_800))
        );
    }
}
