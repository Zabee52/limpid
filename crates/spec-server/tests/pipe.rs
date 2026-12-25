//! The pipe itself. `replay` asks the server inside its own process, so this is what still
//! starts the binary the way liquid-spec and `scripts/versus` start it: one request a line on
//! its standard input, one answer a line on its standard output, until `quit`.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

use serde_json::{Value as Json, json};

#[test]
fn the_binary_answers_a_line_for_a_line_until_quit() {
    let mut server = Command::new(env!("CARGO_BIN_EXE_limpid-spec-server"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = server.stdin.take().unwrap();
    let mut output = BufReader::new(server.stdout.take().unwrap());
    let mut ask = |id: u64, method: &str, params: Json| -> Json {
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        // A blank line follows each request, and the server passes over it: the next answer
        // read is the next request's.
        writeln!(input, "{request}\n").unwrap();
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };

    let started = ask(1, "initialize", json!({}));
    assert_eq!(started["result"]["implementation"], "limpid");
    let compiled = ask(
        2,
        "compile",
        json!({ "template": "{{ 'a' | upcase }}{{ b }}", "options": { "line_numbers": true } }),
    );
    let rendered = ask(
        3,
        "render",
        json!({
            "template_id": compiled["result"]["template_id"],
            "environment": { "b": 1 },
            "options": { "registers": {} },
        }),
    );
    assert_eq!(rendered["id"], 3);
    assert_eq!(rendered["result"], json!({ "output": "A1", "errors": [] }));

    writeln!(input, "{}", json!({ "jsonrpc": "2.0", "id": 4, "method": "quit" })).unwrap();
    assert!(server.wait().unwrap().success());
    // Nothing was answered to `quit`, nor to a blank line.
    let mut rest = String::new();
    output.read_line(&mut rest).unwrap();
    assert_eq!(rest, "");
}

#[test]
fn an_argument_that_is_no_command_is_refused() {
    let server = Command::new(env!("CARGO_BIN_EXE_limpid-spec-server"))
        .arg("replya")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(server.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&server.stderr).contains("replya is not a command"));
}
