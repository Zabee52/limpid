//! `limpid-spec-server replay` as a command: its arguments, what it prints and how it exits.
//! What a replay checks and how it judges is tested where it is written, in `src/replay.rs`
//! and `src/judge.rs`.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value as Json;

/// The tree the tests were started for: cargo names this crate's directory to a test it starts,
/// as it names it to the binary, and a test started by hand is in the tree it was built in.
fn root() -> PathBuf {
    let named = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
    named.unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR"))).join("../..")
}

/// Under `-v` a record is named before it runs, so that the last name printed is the record
/// a stack overflow or a hang stopped at.
#[test]
fn one_spec_is_replayed_by_name_and_named_before_it_runs() {
    // The first spec of the tree's records, whatever liquid-spec calls it.
    let recorded = root().join("spec/recorded/liquid-spec");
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

/// `--prune` writes the list it read, says so above the last lines, and those are about the
/// list as it left it.
#[test]
fn a_prune_takes_a_name_off_the_list_and_says_so() {
    // The tree's own list, with one name more that no spec has.
    let known = std::fs::read_to_string(root().join("spec/known_failures.txt")).unwrap();
    let list = Path::new(env!("CARGO_TARGET_TMPDIR")).join("replay-prune.txt");
    std::fs::write(&list, format!("{known}a name no recorded spec has\n")).unwrap();

    let replay = Command::new(env!("CARGO_BIN_EXE_limpid-spec-server"))
        .args(["replay", "--prune", "--known-failures"])
        .arg(&list)
        .output()
        .unwrap();
    let printed = String::from_utf8(replay.stdout).unwrap();
    assert!(replay.status.success(), "{printed}{}", String::from_utf8_lossy(&replay.stderr));
    let printed: Vec<&str> = printed.lines().collect();
    assert_eq!(printed.len(), 6, "{printed:?}");
    assert_eq!(printed[0], "names pruned: 1");
    assert!(printed[5].ends_with(", now passing 0, regressions 0"), "{printed:?}");

    let names = |list: &str| -> Vec<String> {
        let names = list.lines().filter(|line| !line.is_empty() && !line.starts_with('#'));
        names.map(str::to_string).collect()
    };
    assert_eq!(names(&std::fs::read_to_string(&list).unwrap()), names(&known));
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

/// cargo starts the binary it has without compiling it again, also where the build directory
/// is shared by two checkouts and where a checkout was moved with its own. The tree that is
/// replayed must then be the one cargo names, not the one the binary was compiled in: here a
/// tree with no records, which cannot pass for this one.
#[test]
fn the_tree_cargo_names_is_replayed_and_not_the_one_the_binary_was_compiled_in() {
    let other = Path::new(env!("CARGO_TARGET_TMPDIR")).join("replay-another-tree");
    std::fs::create_dir_all(other.join("crates/spec-server")).unwrap();
    std::fs::create_dir_all(other.join("spec")).unwrap();
    std::fs::write(other.join("spec/known_failures.txt"), "").unwrap();

    let replay = Command::new(env!("CARGO_BIN_EXE_limpid-spec-server"))
        .arg("replay")
        .env("CARGO_MANIFEST_DIR", other.join("crates/spec-server"))
        .output()
        .unwrap();
    assert_eq!(replay.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(replay.stderr).unwrap(),
        "replay: spec/recorded/liquid-spec/manifest.json is missing: run scripts/record (it needs Ruby)\n"
    );
    assert_eq!(replay.stdout, b"");
}
