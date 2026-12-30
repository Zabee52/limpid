//! Exercise root parsing separately from rendering. A stack overflow aborts the subprocess.
use std::collections::HashMap;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use limpid::{Environment, ErrorKind, ParseMode, ParseOptions, RenderMode, RenderOptions, Value};

fn nested(blocks: usize, depth: usize, range: bool) -> String {
    let (start, end) = if range { ("(", "..1)") } else { ("x[", "]") };
    format!(
        "{}{{{{ {}x{} }}}}{}",
        "{% if true %}".repeat(blocks),
        start.repeat(depth),
        end.repeat(depth),
        "{% endif %}".repeat(blocks),
    )
}

fn check_depths() {
    let env = Environment::builder().build();
    for mode in [ParseMode::Strict2, ParseMode::Strict] {
        let options = ParseOptions { mode, ..ParseOptions::default() };
        for range in [false, true] {
            for blocks in [99, 100] {
                assert!(env.parse(&nested(blocks, 100, range), &options).is_ok());
            }
            for (blocks, depth) in [(101, 100), (100, 101)] {
                let result = env.parse(&nested(blocks, depth, range), &options);
                assert!(matches!(result, Err(error) if error.kind() == ErrorKind::StackLevel));
            }
        }
    }
}

#[test]
fn combined_depth_on_small_stacks() {
    const CHILD: &str = "LIMPID_PARSE_STACK_CHILD";
    if std::env::var_os(CHILD).is_some() {
        for kib in [256, 128] {
            eprintln!("parsing on a {kib} KiB caller");
            thread::Builder::new()
                .stack_size(kib << 10)
                .spawn(check_depths)
                .unwrap()
                .join()
                .unwrap();
        }
        return;
    }
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", stringify!(combined_depth_on_small_stacks), "--nocapture"])
        .env(CHILD, "1")
        .spawn()
        .unwrap();
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "parser subprocess: {status}");
            return;
        }
        if start.elapsed() > Duration::from_secs(15) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("parser subprocess timed out");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn partial_sources_keep_the_same_depth_limits_on_the_render_stack() {
    let files = HashMap::from([
        ("ok".to_string(), nested(100, 100, false).replacen("true", "false", 1)),
        ("deep".to_string(), nested(100, 101, true)),
    ]);
    let env = Environment::builder().partials(files).build();
    let render = |source| {
        env.parse(source, &ParseOptions::default()).unwrap().render(
            &Value::Nil,
            RenderOptions { mode: RenderMode::Raise, ..RenderOptions::default() },
        )
    };
    assert_eq!(render("{% render 'ok' %}done").unwrap().output, b"done");
    let error = render("{% include 'deep' %}").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::StackLevel);
    assert_eq!(error.template_name(), Some("deep"));
}
