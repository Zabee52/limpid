//! Lets liquid-spec drive the engine: JSON-RPC 2.0, one object per line, on stdin and stdout.

use std::collections::HashMap;
use std::io::{self, BufRead, Write};
use std::sync::Arc;

use limpid::legacy::{Cx, Error, Host, Kind, Limits, Map, Scope, Template, Value};
use serde_json::{Value as Json, json};

const LIMITS: Limits = Limits { steps: 5_000_000, output: 16 << 20, value: 4 << 20, depth: 100 };

struct Compiled {
    template: Template,
    partials: Partials,
}

struct Partials(HashMap<String, Arc<Template>>);

impl Host for Partials {
    fn snippet(&self, name: &str) -> Option<Arc<Template>> {
        self.0.get(name).cloned()
    }
}

fn value(json: &Json) -> Value {
    match json {
        Json::Null => Value::Nil,
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(n) => n.as_i64().map_or_else(|| Value::Float(n.as_f64().unwrap_or(0.0)), Value::Int),
        Json::String(s) => Value::str(s),
        Json::Array(items) => Value::array(items.iter().map(value).collect()),
        Json::Object(o) => Value::object(o.iter().map(|(k, v)| (k.as_str(), value(v)))),
    }
}

fn error(e: &Error) -> Json {
    let kind = if e.kind == Kind::Syntax { "parse_error" } else { "render_error" };
    json!({ "type": kind, "message": e.message, "line": e.line })
}

fn compile(params: &Json) -> Result<Compiled, Error> {
    let template = Template::parse("template", params["template"].as_str().unwrap_or(""))?;
    let mut partials = HashMap::new();
    for (name, src) in params["filesystem"].as_object().into_iter().flatten() {
        let short = name.strip_suffix(".liquid").unwrap_or(name);
        let parsed = Template::parse(short, src.as_str().unwrap_or(""))?;
        partials.insert(short.to_string(), Arc::new(parsed));
    }
    Ok(Compiled { template, partials: Partials(partials) })
}

fn render(compiled: &Compiled, params: &Json) -> Result<String, Error> {
    let globals: Map = match value(&params["environment"]) {
        Value::Object(o) => (*o).clone(),
        _ => Map::new(),
    };
    let mut cx = Cx::new(&compiled.partials, &globals, LIMITS);
    cx.render(&compiled.template, &mut Scope::default())?;
    Ok(cx.out)
}

fn main() -> io::Result<()> {
    let mut templates: Vec<Compiled> = Vec::new();
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let Ok(request) = serde_json::from_str::<Json>(&line?) else { continue };
        let params = &request["params"];
        let result = match request["method"].as_str() {
            Some("initialize") => json!({ "version": "1.0", "implementation": "limpid", "features": [] }),
            Some("compile") => match compile(params) {
                Ok(c) => {
                    templates.push(c);
                    json!({ "template_id": (templates.len() - 1).to_string() })
                }
                Err(e) => json!({ "template_id": null, "error": error(&e) }),
            },
            Some("render") => {
                let id = params["template_id"].as_str().and_then(|s| s.parse::<usize>().ok());
                match id.and_then(|i| templates.get(i)).map(|c| render(c, params)) {
                    Some(Ok(output)) => json!({ "output": output, "errors": [] }),
                    Some(Err(e)) => json!({ "output": null, "error": error(&e) }),
                    None => json!({ "output": null, "error": { "type": "render_error", "message": "unknown template" } }),
                }
            }
            Some("quit") => break,
            _ => continue,
        };
        writeln!(out, "{}", json!({ "jsonrpc": "2.0", "id": request["id"], "result": result }))?;
        out.flush()?;
    }
    Ok(())
}
