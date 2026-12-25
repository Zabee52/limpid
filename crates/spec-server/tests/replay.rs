//! `limpid-spec-server replay` as a command: its arguments, what it prints and how it exits.
//! What a replay checks and how it judges is tested where it is written, in `src/replay.rs`
//! and `src/judge.rs`.

use std::path::Path;
use std::process::Command;

use serde_json::Value as Json;

/// Under `-v` a record is named before it runs, so that the last name printed is the record
/// a stack overflow or a hang stopped at.
#[test]
fn one_spec_is_replayed_by_name_and_named_before_it_runs() {
    // The first spec of the tree's records, whatever liquid-spec calls it.
    let recorded = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../spec/recorded/liquid-spec");
    let manifest = std::fs::read_to_string(recorded.join("manifest.json")).unwrap();
    let manifest: Json = serde_json::from_str(&manifest).unwrap();
    let ran = |(_, counts): &(&String, &Json)| counts["run"].as_u64() > Some(0);
    let (file, _) = manifest["files"].as_object().unwrap().iter().find(ran).unwrap();
    let records = std::fs::read_to_string(recorded.join(file.replace(".yml", ".jsonl"))).unwrap();
    let record = records.lines().find(|line| line.contains("\"compile\"")).unwrap();
    let record: Json = serde_json::from_str(record).unwrap();
    let name = record["name"].as_str().unwrap();

    let list = Path::new(env!("CARGO_TARGET_TMPDIR")).join("replay-by-name.tsv");
    let replay = Command::new(env!("CARGO_BIN_EXE_limpid-spec-server"))
        .args(["replay", "-v", "-n", name, "--list"])
        .arg(&list)
        .output()
        .unwrap();
    let (printed, named) =
        (String::from_utf8(replay.stdout).unwrap(), String::from_utf8(replay.stderr).unwrap());
    assert!(replay.status.success(), "{printed}{named}");

    // Every spec whose name holds the text ran, under both settings, and no case did.
    let listed = std::fs::read_to_string(&list).unwrap();
    let listed: Vec<&str> = listed.lines().collect();
    assert!(listed.contains(&format!("{file}\t{name}\tpass\tpass").as_str()), "{listed:?}");
    let named: Vec<&str> = named.lines().collect();
    assert_eq!(named.len(), listed.len().checked_mul(2).unwrap(), "{named:?}");
    assert!(named.contains(&format!("active_support off: {file}: {name}").as_str()), "{named:?}");
    assert!(named.contains(&format!("active_support on: {file}: {name}").as_str()), "{named:?}");
    let last: Vec<&str> = printed.lines().collect();
    assert_eq!(last.len(), 3, "{printed}");
    assert!(last[0].starts_with("active_support off: Complexity cleared: "), "{printed}");
    assert!(last[1].starts_with("active_support on: Complexity cleared: "), "{printed}");
    assert!(last[2].starts_with("known failures "), "{printed}");
}

#[test]
fn an_argument_the_replay_does_not_take_is_refused_with_the_usage() {
    let replay = Command::new(env!("CARGO_BIN_EXE_limpid-spec-server"))
        .args(["replay", "--fast"])
        .output()
        .unwrap();
    assert_eq!(replay.status.code(), Some(2));
    let said = String::from_utf8(replay.stderr).unwrap();
    assert!(said.starts_with("replay: --fast is not an argument of replay\nusage: "), "{said}");
    assert_eq!(replay.stdout, b"");

    let replay = Command::new(env!("CARGO_BIN_EXE_limpid-spec-server"))
        .args(["replay", "-n", "a name no recorded spec has"])
        .output()
        .unwrap();
    assert_eq!(replay.status.code(), Some(1));
    let said = String::from_utf8(replay.stderr).unwrap();
    assert_eq!(said, "replay: no recorded spec has \"a name no recorded spec has\" in its name\n");
}
