//! `limpid-spec-server replay`: the spec run and the corpus, without Ruby.
//!
//! `scripts/record` asks Ruby once and writes `spec/recorded`. For every spec liquid-spec's
//! runner runs with `spec/adapter.rb` it holds the `compile` and the `render` request the
//! adapter sends and what the runner compares the answer with, and for every case of
//! `spec/cases` the request `spec/versus.rb` sends and what each of the two references
//! answers in the four modes. This module gives each request to [`Server::call`], which is
//! where the pipe leads, under both settings of `active_support` for a spec and under its
//! reference's setting for a case, and [`crate::judge`] decides about the answer.
//!
//! Nothing here knows a spec file, a suite, a feature or a test class: Ruby selected the
//! specs, read their YAML, built their objects and encoded them for the wire when it
//! recorded.
//!
//! The records are generated, and recording again is what vouches for them
//! (`scripts/record --check`). What is checked here are the accidents, each of which stops
//! the replay with its cause: a file a recording depends on that changed since, by the
//! checksums the manifest and each corpus record's first line hold; cases that were not
//! recorded from the same files as the specs, as a recording that stopped halfway or a merge
//! of two leaves them; a record file that is missing, added, cut or changed, by its own
//! checksum and counts; a case file without answers and answers without a case file; answers
//! filed under the other reference; and a tree with no spec, or no case for a reference. A
//! consistent edit of a record and of its checksums passes here.
//!
//! [`Server::call`]: crate::Server::call

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{fs, io, thread};

use serde_json::{Map, Value as Json, json};

use crate::judge::{self, Adapter, Case, Pattern, Tally, Text};

const USAGE: &str =
    "usage: limpid-spec-server replay [-n TEXT] [--list FILE] [-v] [--known-failures FILE]
                                 [--prune | --init]
  -n TEXT                only the specs whose name holds TEXT, and no case
  --list FILE            writes one line per spec to FILE: its file, its name, and `pass` or
                         `fail` with active_support off and with it on
  -v                     names each record on standard error before it runs
  --known-failures FILE  the list of specs that may fail, where it is not spec/known_failures.txt
  --prune                takes off that list the names that fail under no setting
  --init                 writes that list anew: every name that fails under a setting";

const RECORDED: &str = "spec/recorded";
const KNOWN_FAILURES: &str = "spec/known_failures.txt";
/// The first line of a list of known failures that `--prune` or `--init` writes.
const LIST_HEADER: &str = "# Specs limpid does not pass yet. Remove a name in the change that \
                           makes it pass; never add one.\n";
/// What every stale record ends in: only Ruby can say what the answers are now.
const RECORD_AGAIN: &str = "run scripts/record (it needs Ruby)";
/// Where a spec file is read, under the revision the manifest names: a record holds no hint.
const SPEC_FILES: &str = "https://github.com/Shopify/liquid-spec/blob";

/// What a recording is made from, beside liquid-spec's spec files and the case files, as
/// `INPUTS` of `spec/recording.rb` lists it. The manifest holds a checksum of each. The list
/// is here too because a manifest that named fewer files could say of fewer that they changed.
const INPUTS: [&str; 5] = [
    "spec/Gemfile.lock",
    "spec/adapter.rb",
    "spec/record.rb",
    "spec/recording.rb",
    "spec/versus.rb",
];

/// The folder of each reference's answers under `spec/recorded/cases`, and the setting of
/// `active_support` that follows that reference.
const REFERENCES: [(&str, bool); 2] = [("plain", false), ("active_support", true)];

/// A record that has not answered after this long hangs: the replay names it and stops.
const HANG_LIMIT: Duration = Duration::from_secs(30);
/// The stack of the thread the records run on. The server answers the pipe on its main
/// thread, which has 8 MiB on macOS and on Linux, and a deeply nested template must find the
/// same room here as there, whatever thread the replay was started on.
const STACK: usize = 8 << 20;

/// What a replay writes to the list of known failures once it knows which specs fail.
#[derive(Clone, Copy, PartialEq)]
enum Rewrite {
    /// The list without the names that fail under no setting.
    Prune,
    /// Every name that fails under a setting, whatever the list held: a new baseline.
    Init,
}

struct Options {
    /// The tree the records and what they were made from are read in.
    root: PathBuf,
    known_failures: Option<PathBuf>,
    rewrite: Option<Rewrite>,
    only: Option<String>,
    list: Option<PathBuf>,
    verbose: bool,
}

impl Options {
    /// The tree the replay was started for. cargo names this crate's directory to the program
    /// it starts, under `cargo run` and under `cargo test`, and that is the tree asked about.
    /// The directory the binary was compiled in is another one where two checkouts share a
    /// build directory, or where a checkout was moved with its own: cargo then starts the
    /// binary it has without compiling it again. So that directory stands only for a binary
    /// started by hand, which cargo names nothing to.
    fn of_this_tree() -> Options {
        let named = std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from);
        let root = named.unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR"))).join("../..");
        Options {
            root,
            known_failures: None,
            rewrite: None,
            only: None,
            list: None,
            verbose: false,
        }
    }

    fn read(args: &[String]) -> Result<Options, String> {
        let mut options = Options::of_this_tree();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let mut value = || args.next().cloned().ok_or_else(|| format!("{arg} needs a value"));
            match arg.as_str() {
                "-n" => options.only = Some(value()?),
                "--list" => options.list = Some(PathBuf::from(value()?)),
                "--known-failures" => options.known_failures = Some(PathBuf::from(value()?)),
                "--prune" | "--init" => {
                    let rewrite = if arg == "--init" { Rewrite::Init } else { Rewrite::Prune };
                    // The later of the two would decide, and say nothing of the earlier.
                    if options.rewrite.replace(rewrite).is_some_and(|other| other != rewrite) {
                        return Err("--prune and --init are one or the other".to_string());
                    }
                }
                "-v" => options.verbose = true,
                other => return Err(format!("{other} is not an argument of replay")),
            }
        }
        // `-n` judges a part of the specs: a prune would take every listed name outside that
        // part off the list, and a new baseline would hold that part's failures alone.
        if options.rewrite.is_some() && options.only.is_some() {
            return Err(
                "--prune and --init write the list from a whole run, without -n".to_string()
            );
        }
        Ok(options)
    }
}

/// A file of the tree, by its path from the root.
fn read(root: &Path, path: &str) -> Result<Vec<u8>, String> {
    fs::read(root.join(path)).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => format!("{path} is missing: {RECORD_AGAIN}"),
        _ => format!("{path}: {error}"),
    })
}

/// The lines of a record file, each a JSON value beside its number in the file.
fn lines(bytes: &[u8], path: &str, first: usize) -> Result<Vec<(usize, Json)>, String> {
    let lines = bytes.split(|byte| *byte == b'\n').enumerate().filter(|(_, line)| !line.is_empty());
    lines
        .map(|(index, line)| {
            let number = index.saturating_add(first);
            let value = serde_json::from_slice(line);
            Ok((number, value.map_err(|error| format!("{path} line {number}: {error}"))?))
        })
        .collect()
}

/// FNV-1a over 64 bits, as `Recording.checksum` of `spec/recording.rb` writes it. It notices a
/// file that changed and a record that was cut. It is no signature.
fn checksum(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// The record files under a directory of the tree, by their paths from it.
fn record_files(root: &Path, dir: &str) -> Result<BTreeSet<String>, String> {
    fn walk(at: &Path, prefix: &str, found: &mut BTreeSet<String>) -> io::Result<()> {
        for entry in fs::read_dir(at)? {
            let entry = entry?;
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if entry.file_type()?.is_dir() {
                walk(&entry.path(), &format!("{name}/"), found)?;
            } else if name.ends_with(".jsonl") {
                found.insert(name);
            }
        }
        Ok(())
    }
    let mut found = BTreeSet::new();
    walk(&root.join(dir), "", &mut found).map_err(|error| format!("{dir}: {error}"))?;
    Ok(found)
}

fn field<'a>(json: &'a Json, key: &str) -> Option<&'a str> {
    json.get(key).and_then(Json::as_str)
}

fn count(json: &Json, key: &str) -> Option<usize> {
    json.get(key).and_then(Json::as_u64).and_then(|count| usize::try_from(count).ok())
}

/// One spec the runner ran.
struct Spec {
    /// Its spec file under liquid-spec's `specs`, as the manifest names it.
    file: String,
    name: String,
    complexity: u64,
    record: judge::Spec,
}

struct Specs {
    run: Vec<Spec>,
    /// The names of the specs the runner left out.
    skipped: Vec<String>,
    /// liquid-spec's revision, when it was installed from one.
    revision: Option<String>,
}

/// The manifest of the spec records.
struct Manifest {
    /// From the root.
    path: String,
    json: Json,
    /// One checksum of what the specs were recorded from, as `Recording.made_from` of
    /// `spec/recording.rb` writes it into the first line of every corpus record.
    made_from: String,
}

impl Manifest {
    /// Read after checking that nothing the recording was made from has changed since.
    fn load(root: &Path) -> Result<Manifest, String> {
        let path = format!("{RECORDED}/liquid-spec/manifest.json");
        let json = serde_json::from_slice(&read(root, &path)?)
            .map_err(|error| format!("{path}: {error}"))?;
        let mut manifest = Manifest { path, json, made_from: String::new() };
        let recorded = manifest.object("inputs")?;
        if let Some(other) = recorded.keys().find(|input| !INPUTS.contains(&input.as_str())) {
            return Err(format!(
                "{} names {other} as a file the specs were recorded from, and `INPUTS` of \
                 replay.rs does not",
                manifest.path
            ));
        }
        let mut inputs = String::new();
        for input in INPUTS {
            let now = checksum(&read(root, input)?);
            match recorded.get(input).and_then(Json::as_str) {
                None => {
                    return Err(format!(
                        "{} holds no checksum of {input}: {RECORD_AGAIN}",
                        manifest.path
                    ));
                }
                Some(then) if then != now => {
                    return Err(format!(
                        "{input} changed after the specs were recorded: {RECORD_AGAIN}"
                    ));
                }
                Some(_) => inputs.push_str(&format!("{input} {now}\n")),
            }
        }
        manifest.made_from = checksum(inputs.as_bytes());
        Ok(manifest)
    }

    /// A part every manifest has. One without it was written by another recorder.
    fn object(&self, key: &str) -> Result<&Map<String, Json>, String> {
        let object = self.json.get(key).and_then(Json::as_object);
        object.ok_or_else(|| format!("{} holds no `{key}`: {RECORD_AGAIN}", self.path))
    }
}

/// The spec records, checked against their manifest: every file it names is there with the
/// bytes and the counts it names, and no other file is.
fn load_specs(root: &Path, manifest: &Manifest) -> Result<Specs, String> {
    let dir = format!("{RECORDED}/liquid-spec");
    let revision = manifest.json.get("liquid_spec").and_then(|gem| field(gem, "revision"));
    let mut specs =
        Specs { run: Vec::new(), skipped: Vec::new(), revision: revision.map(str::to_string) };
    let mut named = BTreeSet::new();
    for (file, counts) in manifest.object("files")? {
        let record = format!("{}.jsonl", file.strip_suffix(".yml").unwrap_or(file));
        let path = format!("{dir}/{record}");
        let bytes = read(root, &path)?;
        if field(counts, "checksum") != Some(&checksum(&bytes)) {
            return Err(format!("{path} is not what scripts/record wrote: {RECORD_AGAIN}"));
        }
        let (ran, skipped) = (specs.run.len(), specs.skipped.len());
        for (number, line) in lines(&bytes, &path, 1)? {
            let unread = |why: String| format!("{path} line {number} is not a record: {why}");
            let name = field(&line, "name").ok_or_else(|| unread("it has no name".to_string()))?;
            if field(&line, "skip").is_some() {
                specs.skipped.push(name.to_string());
                continue;
            }
            let complexity = line.get("complexity").and_then(Json::as_u64);
            specs.run.push(Spec {
                file: file.clone(),
                name: name.to_string(),
                complexity: complexity.ok_or_else(|| unread("it has no complexity".to_string()))?,
                record: judge::Spec::read(&line).map_err(unread)?,
            });
        }
        let counted = (count(counts, "run"), count(counts, "skipped"));
        let held = (specs.run.len().checked_sub(ran), specs.skipped.len().checked_sub(skipped));
        if counted != held {
            return Err(format!(
                "{path} does not hold the specs its manifest counts: {RECORD_AGAIN}"
            ));
        }
        named.insert(record);
    }
    if let Some(added) = record_files(root, &dir)?.difference(&named).next() {
        return Err(format!("{dir}/{added} is not named in the manifest: {RECORD_AGAIN}"));
    }
    let counted = (count(&manifest.json, "run"), count(&manifest.json, "skipped"));
    if counted != (Some(specs.run.len()), Some(specs.skipped.len())) {
        return Err(format!("{dir} does not hold the specs its manifest counts: {RECORD_AGAIN}"));
    }
    // A manifest and records emptied together agree with each other, and a run of nothing
    // passes.
    if specs.run.is_empty() {
        return Err(format!("{dir} holds no spec: {RECORD_AGAIN}"));
    }
    Ok(specs)
}

/// liquid-spec's own answers for the rules `judge.rs` ports, which must be the port's too:
/// a port that reads an answer another way would pass or fail specs liquid-spec does not.
fn check_scoring(root: &Path, manifest: &Manifest) -> Result<(), String> {
    let path = format!("{RECORDED}/scoring.jsonl");
    let bytes = read(root, &path)?;
    let answers = lines(&bytes, &path, 1)?;
    let recorded = manifest.json.get("scoring").unwrap_or(&Json::Null);
    if field(recorded, "checksum") != Some(&checksum(&bytes))
        || count(recorded, "answers") != Some(answers.len())
    {
        return Err(format!("{path} is not what scripts/record wrote: {RECORD_AGAIN}"));
    }
    // An emptied file whose count and checksum were brought along agrees with its manifest,
    // and no answer would hold the port to nothing.
    if answers.is_empty() {
        return Err(format!("{path} holds no answer: {RECORD_AGAIN}"));
    }
    let mut differing = Vec::new();
    for (number, asked) in &answers {
        let text = |key: &str| field(asked, key).unwrap_or("");
        let part = |key: &str| asked.get(key).and_then(Json::as_u64).unwrap_or(0);
        let here = match text("rule") {
            "core" => json!(std::str::from_utf8(judge::core_message(text("text").as_bytes())).ok()),
            "holds" => json!(judge::holds(text("text").as_bytes(), text("pattern"))),
            "pattern" => {
                let pattern = Pattern::parse(text("pattern"));
                json!(pattern.map(|pattern| pattern.matches(&Text::utf8(text("text")))))
            }
            "percent" => json!(judge::percent(part("part"), part("whole"))),
            rule => {
                return Err(format!("{path} line {number} asks for {rule}, which is not ported"));
            }
        };
        if asked.get("answer") != Some(&here) {
            differing.push(format!("\n  line {number}: {asked}, and here {here}"));
        }
    }
    if differing.is_empty() {
        return Ok(());
    }
    let shown: String = differing.iter().take(10).map(String::as_str).collect();
    Err(format!(
        "{} of the {} answers in {path} are not what judge.rs answers:{shown}",
        differing.len(),
        answers.len()
    ))
}

/// The cases of one case file.
struct CaseFile {
    /// The case file, from the root.
    source: String,
    cases: Vec<Case>,
}

/// The cases one reference answered.
struct Corpus {
    /// The reference, as `spec/versus.rb` names it in its last line.
    reference: String,
    files: Vec<CaseFile>,
}

impl Corpus {
    fn cases(&self) -> usize {
        self.files.iter().map(|file| file.cases.len()).sum()
    }
}

/// The case files a reference is asked, in the order `scripts/record` passes them to the
/// recorder: those of `spec/cases`, and of the reference that has loaded ActiveSupport also
/// those only it can be asked. They are what the shell finds for `*.rb` there, which is no
/// name that begins with a dot.
fn case_files(root: &Path, active_support: bool) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    for dir in ["spec/cases", "spec/cases/active_support_only"] {
        let mut files = Vec::new();
        let entries = fs::read_dir(root.join(dir)).map_err(|error| format!("{dir}: {error}"))?;
        for entry in entries {
            let name = entry.map_err(|error| format!("{dir}: {error}"))?.file_name();
            let name = name.to_string_lossy();
            if name.ends_with(".rb") && !name.starts_with('.') {
                files.push(format!("{dir}/{name}"));
            }
        }
        files.sort();
        found.extend(files);
        if !active_support {
            break;
        }
    }
    Ok(found)
}

/// One reference's corpus records, checked: each file holds what its first line says, was
/// answered by the reference of its folder from the case file as it is now and from what the
/// specs were recorded from, and the files are those of the reference's case files.
fn load_cases(
    root: &Path,
    folder: &str,
    active_support: bool,
    made_from: &str,
) -> Result<Corpus, String> {
    let dir = format!("{RECORDED}/cases/{folder}");
    let sources = case_files(root, active_support)?;
    let mut reference: Option<String> = None;
    let mut answered = BTreeMap::new();
    for record in record_files(root, &dir)? {
        let path = format!("{dir}/{record}");
        let bytes = read(root, &path)?;
        let cut = bytes.iter().position(|byte| *byte == b'\n').map(|at| at.saturating_add(1));
        let (head, body) = bytes.split_at_checked(cut.unwrap_or(0)).unwrap_or((&[], &bytes));
        let header: Json =
            serde_json::from_slice(head).map_err(|error| format!("{path} line 1: {error}"))?;
        let written = || format!("{path} is not what scripts/record wrote: {RECORD_AGAIN}");

        // The folder decides the setting the cases are rendered with, so the reference that
        // answered must be the folder's.
        let answered_by = field(&header, "reference").filter(|name| !name.is_empty());
        let answered_by = answered_by.ok_or_else(written)?;
        if header.get("active_support") != Some(&Json::Bool(active_support)) {
            return Err(format!(
                "{path} does not say that its cases are rendered with {}, as those of {dir} \
                 are: it was answered by {answered_by}",
                setting(active_support)
            ));
        }
        match &reference {
            Some(other) if other != answered_by => {
                return Err(format!(
                    "{dir} holds the answers of two references: {other} and {answered_by}"
                ));
            }
            _ => reference = Some(answered_by.to_string()),
        }

        let source = format!("spec/cases/{}.rb", record.strip_suffix(".jsonl").unwrap_or(&record));
        if !sources.contains(&source) {
            return Err(format!(
                "{path} holds answers and {source} is no case file: {RECORD_AGAIN}"
            ));
        }
        if field(&header, "source_checksum") != Some(&checksum(&read(root, &source)?)) {
            return Err(format!(
                "{source} changed after its answers were recorded: {RECORD_AGAIN}"
            ));
        }
        // The manifest vouches that the specs were recorded from the files as they are. A
        // recording of the cases is another run of Ruby, and must say for itself what it was
        // made from.
        if field(&header, "inputs_checksum") != Some(made_from) {
            return Err(format!(
                "{path} and the spec records were not recorded from the same {}: {RECORD_AGAIN}",
                INPUTS.join(", ")
            ));
        }
        let cases = lines(body, &path, 2)?;
        if field(&header, "source") != Some(&source)
            || field(&header, "checksum") != Some(&checksum(body))
            || count(&header, "cases") != Some(cases.len())
        {
            return Err(written());
        }
        let cases = cases.iter().map(|(number, case)| {
            Case::read(case).map_err(|why| format!("{path} line {number} is not a record: {why}"))
        });
        answered
            .insert(source.clone(), CaseFile { source, cases: cases.collect::<Result<_, _>>()? });
    }
    let mut corpus = Corpus { reference: reference.unwrap_or_default(), files: Vec::new() };
    for source in sources {
        let Some(file) = answered.remove(&source) else {
            return Err(format!("{source} has no recorded answers in {dir}: {RECORD_AGAIN}"));
        };
        corpus.files.push(file);
    }
    // Case files and records removed together agree with each other, and no difference in no
    // case passes.
    if corpus.cases() == 0 {
        return Err(format!("{dir} holds no case: {RECORD_AGAIN}"));
    }
    Ok(corpus)
}

/// The record the worker is at, for the watcher to name.
struct Progress {
    at: Mutex<(String, Instant)>,
    verbose: bool,
}

impl Progress {
    fn starts(&self, record: String) {
        // A stack that overflows ends the process without a word: the last name printed is
        // then the record that did it.
        if self.verbose {
            eprintln!("{record}");
        }
        if let Ok(mut at) = self.at.lock() {
            *at = (record, Instant::now());
        }
    }

    fn at(&self) -> (String, Instant) {
        match self.at.lock() {
            Ok(at) => at.clone(),
            Err(poisoned) => poisoned.into_inner().clone(),
        }
    }
}

/// Runs the work that walks records on a thread of its own, and watches it: a record that
/// does not come back within the limit, or that brings the thread down, ends the work with
/// the record's name.
fn watched<T: Send + 'static>(
    limit: Duration,
    verbose: bool,
    work: impl FnOnce(&Progress) -> T + Send + 'static,
) -> Result<T, String> {
    let progress = Arc::new(Progress { at: Mutex::new((String::new(), Instant::now())), verbose });
    let (done, finished) = mpsc::channel();
    let worker = {
        let progress = Arc::clone(&progress);
        // The watcher may have given up: then nobody takes the result.
        move || drop(done.send(work(&progress)))
    };
    let spawned = thread::Builder::new().stack_size(STACK).spawn(worker);
    spawned.map_err(|error| format!("no thread to run the records on: {error}"))?;
    loop {
        match finished.recv_timeout(Duration::from_millis(20)) {
            Ok(result) => return Ok(result),
            Err(RecvTimeoutError::Timeout) => {
                let (record, since) = progress.at();
                if since.elapsed() > limit {
                    return Err(format!("{record} has not answered for {limit:?}"));
                }
            }
            // The thread is gone and sent nothing: it panicked, and has said how itself.
            Err(RecvTimeoutError::Disconnected) => {
                return Err(format!("the replay stopped at {}", progress.at().0));
            }
        }
    }
}

/// One spec under one setting: `None` when it passed, and else what limpid answered.
type Verdict = Option<String>;

fn setting(active_support: bool) -> &'static str {
    if active_support { "active_support on" } else { "active_support off" }
}

/// The verdict on every spec under one setting, in the records' order. One server answers the
/// whole run, as one answers liquid-spec's.
fn judge_specs(specs: &Specs, active_support: bool, progress: &Progress) -> Vec<Verdict> {
    let mut adapter = Adapter::new();
    let verdicts = specs.run.iter().map(|spec| {
        progress.starts(format!("{}: {}: {}", setting(active_support), spec.file, spec.name));
        judge::judge(&mut adapter, &spec.record, active_support).err()
    });
    verdicts.collect()
}

/// Every answer of a corpus that limpid does not give under a setting, as `scripts/versus`
/// prints a difference, with the case's file and its place there.
fn replay_cases(corpus: &Corpus, active_support: bool, progress: &Progress) -> Vec<String> {
    let mut differences = Vec::new();
    let mut adapter = Adapter::new();
    for file in &corpus.files {
        for (index, case) in file.cases.iter().enumerate() {
            let place = format!("{}#{index}", file.source);
            progress.starts(format!("{}: {place}", setting(active_support)));
            for (mode, ruby) in case.modes() {
                let Some(limpid) = judge::differs(&mut adapter, case, mode, ruby, active_support)
                else {
                    continue;
                };
                differences.push(format!(
                    "DIFF [{}] {place} {}\n   ruby:   {}\n   limpid: {limpid}",
                    mode.label(),
                    case.template(),
                    ruby.show(),
                ));
            }
        }
    }
    differences
}

/// The list of known failures: where it is, and how a message names it.
struct List {
    path: PathBuf,
    /// From the root, or as it was given to `--known-failures`.
    named: String,
}

/// The names a list of known failures holds: one a line, as liquid-spec reads the file.
fn known_failures(list: &List) -> Result<BTreeSet<String>, String> {
    let text = fs::read_to_string(&list.path).map_err(|error| match error.kind() {
        io::ErrorKind::NotFound => {
            format!("{}, the list of known failures, is missing", list.named)
        }
        _ => format!("{}: {error}", list.named),
    })?;
    // Ruby's `strip`.
    let names =
        text.lines().map(|line| line.trim_matches(['\0', '\t', '\n', '\u{b}', '\u{c}', '\r', ' ']));
    let names = names.filter(|name| !name.is_empty() && !name.starts_with('#'));
    Ok(names.map(str::to_string).collect())
}

/// What the list of known failures makes of the verdicts under the two settings. The list is
/// one list of names, and each setting's run is held to it as liquid-spec holds a run: a
/// failure that is not listed fails the run, and so does a listed spec that passes.
struct Reckoning {
    /// The count with `active_support` off, and with it on.
    tallies: [Tally; 2],
    /// The names that fail under a setting and are not listed.
    regressions: BTreeSet<String>,
    /// The listed names that fail under no setting: the list must lose them.
    passing: BTreeSet<String>,
    /// The listed names no recorded spec has. liquid-spec passes over such a name, and the
    /// list must lose it too.
    unknown: BTreeSet<String>,
    /// The listed names that pass and fail: under one setting only, or as one of two specs
    /// of the name. Listed, the passing run fails, and not listed, the failing one.
    torn: BTreeSet<String>,
}

impl Reckoning {
    /// `judged` holds each spec's name, complexity and whether it passed under each setting,
    /// and `recorded` the name of every spec the runner ran.
    fn of<'a>(
        judged: impl Iterator<Item = (&'a str, u64, [bool; 2])>,
        recorded: &BTreeSet<&str>,
        known: &BTreeSet<String>,
        skipped: u64,
    ) -> Reckoning {
        let mut reckoning = Reckoning {
            tallies: [Tally::skipping(skipped), Tally::skipping(skipped)],
            regressions: BTreeSet::new(),
            passing: BTreeSet::new(),
            unknown: BTreeSet::new(),
            torn: BTreeSet::new(),
        };
        // For each name, whether a spec of that name passes under a setting, and whether one
        // fails.
        let mut names: BTreeMap<&str, (bool, bool)> = BTreeMap::new();
        for (name, complexity, passed) in judged {
            let (passes, fails) = names.entry(name).or_default();
            for (tally, passed) in reckoning.tallies.iter_mut().zip(passed) {
                tally.count(complexity, passed, known.contains(name));
                *passes |= passed;
                *fails |= !passed;
            }
        }
        for (name, (passes, fails)) in names {
            let held = match (known.contains(name), passes, fails) {
                (false, _, true) => &mut reckoning.regressions,
                (true, true, false) => &mut reckoning.passing,
                (true, true, true) => &mut reckoning.torn,
                _ => continue,
            };
            held.insert(name.to_string());
        }
        let unknown = known.iter().filter(|name| !recorded.contains(name.as_str()));
        reckoning.unknown = unknown.cloned().collect();
        reckoning
    }

    fn clean(&self) -> bool {
        [&self.regressions, &self.passing, &self.unknown, &self.torn]
            .iter()
            .all(|names| names.is_empty())
    }

    /// What is wrong with the list, a line for each name.
    fn lines(&self) -> Vec<String> {
        let listed = |names: &BTreeSet<String>, what: &'static str| {
            let line =
                move |name: &String| format!("{name} is listed as a known failure and {what}");
            names.iter().map(line).collect::<Vec<_>>()
        };
        [
            listed(&self.passing, "passes: take it off the list"),
            listed(&self.unknown, "no recorded spec has that name: take it off the list"),
            listed(
                &self.torn,
                "passes under one setting or as one of two specs of that name, and fails as \
                 the other: the replay fails with the name listed and without, until both pass",
            ),
        ]
        .concat()
    }

    /// The line `scripts/known-failures` prints: how long the list is, how many of its names
    /// it must lose, and how many names fail without being on it.
    fn line(&self, known: &BTreeSet<String>) -> String {
        format!(
            "known failures {}, now passing {}, regressions {}",
            known.len(),
            self.passing.len().saturating_add(self.unknown.len()),
            self.regressions.len()
        )
    }
}

/// A failing spec, for a reader who has only the records: what was asked, what was expected,
/// what limpid answered, and where the spec is written with its hint.
fn failure(specs: &Specs, spec: &Spec, active_support: bool, listed: bool, limpid: &str) -> String {
    let mut block = format!(
        "FAIL{} [{}] {}: {} (complexity {})\n   template: {}",
        if listed { ", listed" } else { "" },
        setting(active_support),
        spec.file,
        spec.name,
        spec.complexity,
        spec.record.template(),
    );
    for expected in spec.record.expect().show() {
        block.push_str(&format!("\n   expected: {expected}"));
    }
    block.push_str(&format!("\n   limpid:   {limpid}"));
    if let Some(revision) = &specs.revision {
        block.push_str(&format!("\n   spec:     {SPEC_FILES}/{revision}/specs/{}", spec.file));
    }
    block
}

/// Writes the list of known failures as `--prune` or `--init` leaves it, given the names that
/// fail under a setting, and returns its names with what was done. A prune keeps the listed
/// names that fail, so it never adds one, and with nothing to take off it leaves the file as
/// it is.
fn rewrite_list(
    rewrite: Rewrite,
    list: &List,
    known: BTreeSet<String>,
    failing: &BTreeSet<&str>,
) -> Result<(BTreeSet<String>, Option<String>), String> {
    let kept: BTreeSet<String> = match rewrite {
        Rewrite::Prune => {
            known.iter().filter(|name| failing.contains(name.as_str())).cloned().collect()
        }
        Rewrite::Init => failing.iter().map(|name| name.to_string()).collect(),
    };
    if rewrite == Rewrite::Prune && kept == known {
        return Ok((kept, None));
    }
    let names: String = kept.iter().map(|name| format!("{name}\n")).collect();
    fs::write(&list.path, format!("{LIST_HEADER}{names}"))
        .map_err(|error| format!("{}: {error}", list.named))?;
    let wrote = match rewrite {
        Rewrite::Prune => format!("names pruned: {}", known.len().saturating_sub(kept.len())),
        Rewrite::Init => format!("names written: {}", kept.len()),
    };
    Ok((kept, Some(wrote)))
}

/// What a replay has to say.
struct Report {
    /// Each difference, each failure and each name the list is wrong about.
    found: Vec<String>,
    /// What `--prune` or `--init` did to the list, when it wrote it.
    wrote: Option<String>,
    /// What a pull request quotes: the corpus against each reference, the score under each
    /// setting, and the known failures.
    last: Vec<String>,
    /// Whether every recorded spec and case has its answer.
    clean: bool,
}

/// Replays the records. `Err` is a replay that could not be made: a record that is stale or
/// changed, or a record that hangs.
fn run(options: &Options) -> Result<Report, String> {
    let root = &options.root;
    let list = match &options.known_failures {
        Some(path) => List { path: path.clone(), named: path.display().to_string() },
        None => List { path: root.join(KNOWN_FAILURES), named: KNOWN_FAILURES.to_string() },
    };
    let mut known_failures = match options.rewrite {
        // A new baseline replaces the list without reading it.
        Some(Rewrite::Init) => BTreeSet::new(),
        _ => known_failures(&list)?,
    };
    let manifest = Manifest::load(root)?;
    let mut specs = load_specs(root, &manifest)?;
    check_scoring(root, &manifest)?;
    let recorded: BTreeSet<String> = specs.run.iter().map(|spec| spec.name.clone()).collect();
    let mut corpora = Vec::new();
    match &options.only {
        Some(text) => {
            specs.run.retain(|spec| spec.name.contains(text.as_str()));
            specs.skipped.retain(|name| name.contains(text.as_str()));
            if specs.run.is_empty() {
                return Err(format!("no recorded spec has {text:?} in its name"));
            }
        }
        None => {
            for (folder, active_support) in REFERENCES {
                let corpus = load_cases(root, folder, active_support, &manifest.made_from)?;
                corpora.push((corpus, active_support));
            }
        }
    }

    let (specs, corpora) = (Arc::new(specs), Arc::new(corpora));
    let (verdicts, differences) = watched(HANG_LIMIT, options.verbose, {
        let (specs, corpora) = (Arc::clone(&specs), Arc::clone(&corpora));
        move |progress| {
            let verdicts = [false, true].map(|setting| judge_specs(&specs, setting, progress));
            let replay =
                |(corpus, setting): &(Corpus, bool)| replay_cases(corpus, *setting, progress);
            (verdicts, corpora.iter().map(replay).collect::<Vec<_>>())
        }
    })?;

    let [off, on] = &verdicts;
    let judged = || specs.run.iter().zip(off.iter().zip(on));
    let mut report = Report { found: Vec::new(), wrote: None, last: Vec::new(), clean: true };
    // The list is written before anything is said about it: what the replay prints, and how
    // it exits, is then true of the tree it leaves.
    if let Some(rewrite) = options.rewrite {
        let fails = |(_, (off, on)): &(&Spec, (&Verdict, &Verdict))| off.is_some() || on.is_some();
        let failing = judged().filter(fails).map(|(spec, _)| spec.name.as_str()).collect();
        (known_failures, report.wrote) = rewrite_list(rewrite, &list, known_failures, &failing)?;
    }

    for ((corpus, _), differences) in corpora.iter().zip(&differences) {
        report.found.extend(differences.iter().cloned());
        report.clean &= differences.is_empty();
        report.last.push(format!(
            "{} differences in {} cases against {}",
            differences.len(),
            corpus.cases(),
            corpus.reference
        ));
    }

    for (spec, (off, on)) in judged() {
        let listed = known_failures.contains(&spec.name);
        for (active_support, verdict) in [(false, off), (true, on)] {
            // On a whole run a listed failure is expected and says nothing. Under `-n` it is
            // the spec that was asked for.
            if let Some(limpid) = verdict
                && (!listed || options.only.is_some())
            {
                report.found.push(failure(&specs, spec, active_support, listed, limpid));
            }
        }
    }
    let reckoning = Reckoning::of(
        judged().map(|(spec, (off, on))| {
            (spec.name.as_str(), spec.complexity, [off.is_none(), on.is_none()])
        }),
        &recorded.iter().map(String::as_str).collect(),
        &known_failures,
        u64::try_from(specs.skipped.len()).unwrap_or(u64::MAX),
    );
    report.found.extend(reckoning.lines());
    report.clean &= reckoning.clean();

    if let Some(path) = &options.list {
        let verdict = |verdict: &Verdict| if verdict.is_none() { "pass" } else { "fail" };
        let line = |(spec, (off, on)): (&Spec, (&Verdict, &Verdict))| {
            format!("{}\t{}\t{}\t{}\n", spec.file, spec.name, verdict(off), verdict(on))
        };
        let list: String = judged().map(line).collect();
        fs::write(path, list).map_err(|error| format!("{}: {error}", path.display()))?;
    }

    for (tally, active_support) in reckoning.tallies.iter().zip([false, true]) {
        report.last.push(format!("{}: {}", setting(active_support), tally.line()));
    }
    report.last.push(reckoning.line(&known_failures));
    Ok(report)
}

/// `limpid-spec-server replay`: exits 0 when every recorded spec and case has its answer, 1
/// when one has not or the records cannot be replayed, and 2 for arguments it does not take.
pub fn main(args: &[String]) -> ExitCode {
    let options = match Options::read(args) {
        Ok(options) => options,
        Err(why) => {
            eprintln!("replay: {why}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&options) {
        Ok(report) => {
            // The lines a pull request quotes are printed here and nowhere else, so that a
            // line that is missing cannot pass for one that is there.
            let lines = report.found.iter().chain(&report.wrote).chain(&report.last);
            lines.for_each(|line| println!("{line}"));
            if report.clean { ExitCode::SUCCESS } else { ExitCode::FAILURE }
        }
        Err(why) => {
            eprintln!("replay: {why}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// The whole replay, as `scripts/gate` runs it: every recorded spec under both settings
    /// and every recorded case under its reference's setting, held to the tree's list of
    /// known failures.
    #[test]
    fn every_recorded_spec_and_case_has_its_answer() {
        let report = run(&Options::of_this_tree()).unwrap();
        assert!(report.clean, "{}", report.found.join("\n"));
        let begins = [
            "0 differences in ",
            "0 differences in ",
            "active_support off: Complexity cleared: ",
            "active_support on: Complexity cleared: ",
            "known failures ",
        ];
        assert_eq!(report.last.len(), begins.len(), "{:?}", report.last);
        for (line, begins) in report.last.iter().zip(begins) {
            assert!(line.starts_with(begins), "{line}");
        }
    }

    /// The setting reaches the engine and the folders are not interchangeable: were the
    /// replay to render one reference's cases under the other's setting, it would not pass.
    #[test]
    fn each_references_answers_differ_under_the_other_setting() {
        let root = Options::of_this_tree().root;
        let made_from = Manifest::load(&root).unwrap().made_from;
        for (folder, active_support) in REFERENCES {
            let corpus = load_cases(&root, folder, active_support, &made_from).unwrap();
            let crossed =
                move |progress: &Progress| replay_cases(&corpus, !active_support, progress);
            let differences = watched(HANG_LIMIT, false, crossed).unwrap();
            assert!(!differences.is_empty(), "{folder} under the other setting has every answer");
        }
    }

    #[test]
    fn the_ported_rules_answer_as_liquid_spec_does() {
        let root = Options::of_this_tree().root;
        check_scoring(&root, &Manifest::load(&root).unwrap()).unwrap();
    }

    #[test]
    fn the_checksum_is_fnv_1a_over_64_bits() {
        assert_eq!(checksum(b""), "cbf29ce484222325");
        assert_eq!(checksum(b"a"), "af63dc4c8601ec8c");
        assert_eq!(checksum(b"foobar"), "85944171f73967e8");
    }

    const PLAIN: &str = "plain Ruby Liquid 0";
    const WITH_ACTIVE_SUPPORT: &str = "Ruby Liquid 0 with ActiveSupport 0";

    /// A small tree as `scripts/record` leaves one, in a directory of its own.
    struct Tree {
        root: PathBuf,
    }

    impl Drop for Tree {
        fn drop(&mut self) {
            drop(fs::remove_dir_all(&self.root));
        }
    }

    fn spec(name: &str, template: &str, expected: &str) -> Json {
        json!({
            "name": name,
            "complexity": 10,
            "compile": { "template": template, "options": { "error_mode": "strict2", "line_numbers": true } },
            "render": { "environment": {}, "options": { "strict_errors": true, "registers": {} } },
            "expect": { "expected": expected },
        })
    }

    fn case(template: &str, answer: &str) -> Json {
        json!({
            "compile": { "template": template, "options": { "line_numbers": true } },
            "render": { "environment": {}, "options": { "registers": {} } },
            "answers": [answer, answer, answer, answer],
        })
    }

    fn jsonl(records: &[Json]) -> String {
        records.iter().map(|record| format!("{record}\n")).collect()
    }

    impl Tree {
        /// Two specs that pass and one that was skipped, in two spec files, and one case
        /// file for both references beside one for the reference with ActiveSupport alone.
        fn recorded() -> Tree {
            static TREES: AtomicUsize = AtomicUsize::new(0);
            let name = format!(
                "limpid-replay-{}-{}",
                std::process::id(),
                TREES.fetch_add(1, Ordering::Relaxed)
            );
            let tree = Tree { root: std::env::temp_dir().join(name) };
            for input in INPUTS {
                tree.write(input, input);
            }
            tree.write(KNOWN_FAILURES, "# Specs limpid does not pass yet.\n");
            tree.write("spec/cases/a.rb", "[\"{{ 1 | plus: 1 }}\"]\n");
            tree.write("spec/cases/active_support_only/b.rb", "[\"{{ 2 | plus: 2 }}\"]\n");
            tree.write(
                &format!("{RECORDED}/scoring.jsonl"),
                &jsonl(&[
                    json!({ "rule": "core", "text": "Liquid error (line 1): a", "answer": "a" }),
                    json!({ "rule": "holds", "pattern": "a", "text": "A", "answer": true }),
                    json!({ "rule": "pattern", "pattern": "^\\d$", "text": "12", "answer": false }),
                    json!({ "rule": "percent", "part": 1, "whole": 3, "answer": "33.3%" }),
                ]),
            );
            tree.record_specs(&[
                (
                    "basics/one.yml",
                    &[
                        spec("upcase", "{{ 'a' | upcase }}", "A"),
                        json!({ "name": "left_out", "skip": "needs shopify_tags" }),
                    ],
                ),
                ("basics/two.yml", &[spec("plus", "{{ 1 | plus: 1 }}", "2")]),
            ]);
            tree.record_cases(
                "plain",
                "a",
                &tree.header("a", false),
                &[case("{{ 1 | plus: 1 }}", "2")],
            );
            let with = tree.header("a", true);
            tree.record_cases("active_support", "a", &with, &[case("{{ 1 | plus: 1 }}", "2")]);
            let only = tree.header("active_support_only/b", true);
            let cases = [case("{{ 2 | plus: 2 }}", "4"), case("{{ 3 | plus: 3 }}", "6")];
            tree.record_cases("active_support", "active_support_only/b", &only, &cases);
            tree
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.root.join(path)).unwrap()
        }

        fn remove(&self, path: &str) {
            fs::remove_file(self.root.join(path)).unwrap();
        }

        /// Writes each spec file's records, and a manifest that agrees with them, with the
        /// input files and with the scoring file as they are.
        fn record_specs(&self, files: &[(&str, &[Json])]) {
            let mut manifest = json!({
                "liquid_spec": { "version": "0", "revision": "0123abc" },
                "inputs": {},
                "run": 0,
                "skipped": 0,
                "scoring": {},
                "files": {},
            });
            for input in INPUTS {
                manifest["inputs"][input] = json!(checksum(self.read(input).as_bytes()));
            }
            let scoring = self.read(&format!("{RECORDED}/scoring.jsonl"));
            manifest["scoring"] = json!({ "answers": scoring.lines().count(), "checksum": checksum(scoring.as_bytes()) });
            let skipped = |record: &&Json| record.get("skip").is_some();
            let all = || files.iter().flat_map(|(_, records)| records.iter());
            manifest["run"] = json!(all().filter(|record| !skipped(record)).count());
            manifest["skipped"] = json!(all().filter(skipped).count());
            for (file, records) in files {
                let text = jsonl(records);
                self.write(
                    &format!("{RECORDED}/liquid-spec/{}", file.replace(".yml", ".jsonl")),
                    &text,
                );
                manifest["files"][file] = json!({
                    "run": records.iter().filter(|record| !skipped(record)).count(),
                    "skipped": records.iter().filter(skipped).count(),
                    "checksum": checksum(text.as_bytes()),
                });
            }
            self.write_manifest(&manifest);
        }

        fn manifest(&self) -> Json {
            serde_json::from_str(&self.read(&format!("{RECORDED}/liquid-spec/manifest.json")))
                .unwrap()
        }

        fn write_manifest(&self, manifest: &Json) {
            self.write(
                &format!("{RECORDED}/liquid-spec/manifest.json"),
                &format!("{manifest:#}\n"),
            );
        }

        /// One checksum of the input files as they are, as a recording writes it.
        fn made_from(&self) -> String {
            let sum = |input: &&str| format!("{input} {}\n", checksum(self.read(input).as_bytes()));
            checksum(INPUTS.iter().map(sum).collect::<String>().as_bytes())
        }

        /// The first line of a case file's record, as the reference of that setting writes
        /// it, without the two fields that depend on the cases.
        fn header(&self, name: &str, active_support: bool) -> Json {
            let source = format!("spec/cases/{name}.rb");
            json!({
                "source_checksum": checksum(self.read(&source).as_bytes()),
                "inputs_checksum": self.made_from(),
                "source": source,
                "reference": if active_support { WITH_ACTIVE_SUPPORT } else { PLAIN },
                "active_support": active_support,
            })
        }

        fn record_cases(&self, folder: &str, name: &str, header: &Json, cases: &[Json]) {
            let body = jsonl(cases);
            let mut header = header.clone();
            header["cases"] = json!(cases.len());
            header["checksum"] = json!(checksum(body.as_bytes()));
            self.write(
                &format!("{RECORDED}/cases/{folder}/{name}.jsonl"),
                &format!("{header}\n{body}"),
            );
        }

        fn options(&self) -> Options {
            Options { root: self.root.clone(), ..Options::of_this_tree() }
        }

        fn replay(&self) -> Result<Report, String> {
            run(&self.options())
        }

        /// Why the tree cannot be replayed.
        fn refused(&self) -> String {
            self.replay().err().expect("a replay that cannot be made")
        }
    }

    #[test]
    fn a_small_tree_is_replayed_and_ends_in_the_five_lines() {
        let tree = Tree::recorded();
        let report = tree.replay().unwrap();
        assert!(report.clean);
        assert_eq!(report.found, [] as [&str; 0]);
        assert_eq!(
            report.last,
            [
                "0 differences in 1 cases against plain Ruby Liquid 0",
                "0 differences in 3 cases against Ruby Liquid 0 with ActiveSupport 0",
                "active_support off: Complexity cleared: 1% (10/1000) — 100% of specs passed (2/2, 1 skipped).",
                "active_support on: Complexity cleared: 1% (10/1000) — 100% of specs passed (2/2, 1 skipped).",
                "known failures 0, now passing 0, regressions 0",
            ]
        );
    }

    #[test]
    fn a_record_file_that_changed_stops_the_replay() {
        let tree = Tree::recorded();
        let path = format!("{RECORDED}/liquid-spec/basics/one.jsonl");
        tree.write(&path, &tree.read(&path).replace("\"A\"", "\"a\""));
        assert_eq!(
            tree.refused(),
            "spec/recorded/liquid-spec/basics/one.jsonl is not what scripts/record wrote: run scripts/record (it needs Ruby)"
        );
    }

    /// A checksum that was brought along does not hide a line that is gone: the manifest
    /// counts the specs of each file, and all of them.
    #[test]
    fn a_record_file_cut_short_stops_the_replay_though_its_checksum_was_fixed() {
        let tree = Tree::recorded();
        let path = format!("{RECORDED}/liquid-spec/basics/one.jsonl");
        let cut = jsonl(&[spec("upcase", "{{ 'a' | upcase }}", "A")]);
        tree.write(&path, &cut);
        let mut manifest = tree.manifest();
        manifest["files"]["basics/one.yml"]["checksum"] = json!(checksum(cut.as_bytes()));
        tree.write_manifest(&manifest);
        assert_eq!(
            tree.refused(),
            "spec/recorded/liquid-spec/basics/one.jsonl does not hold the specs its manifest counts: run scripts/record (it needs Ruby)"
        );

        manifest["files"]["basics/one.yml"]["skipped"] = json!(0);
        tree.write_manifest(&manifest);
        assert_eq!(
            tree.refused(),
            "spec/recorded/liquid-spec does not hold the specs its manifest counts: run scripts/record (it needs Ruby)"
        );
    }

    #[test]
    fn a_record_file_that_is_gone_or_that_no_manifest_names_stops_the_replay() {
        let tree = Tree::recorded();
        tree.remove(&format!("{RECORDED}/liquid-spec/basics/two.jsonl"));
        assert_eq!(
            tree.refused(),
            "spec/recorded/liquid-spec/basics/two.jsonl is missing: run scripts/record (it needs Ruby)"
        );

        let tree = Tree::recorded();
        tree.write(&format!("{RECORDED}/liquid-spec/basics/three.jsonl"), "");
        assert_eq!(
            tree.refused(),
            "spec/recorded/liquid-spec/basics/three.jsonl is not named in the manifest: run scripts/record (it needs Ruby)"
        );
    }

    #[test]
    fn an_input_that_changed_after_the_recording_stops_the_replay() {
        for input in INPUTS {
            let tree = Tree::recorded();
            tree.write(input, "changed");
            assert_eq!(
                tree.refused(),
                format!(
                    "{input} changed after the specs were recorded: run scripts/record (it needs Ruby)"
                )
            );
        }
        let tree = Tree::recorded();
        let mut manifest = tree.manifest();
        manifest.as_object_mut().unwrap().remove("inputs");
        tree.write_manifest(&manifest);
        assert_eq!(
            tree.refused(),
            "spec/recorded/liquid-spec/manifest.json holds no `inputs`: run scripts/record (it needs Ruby)"
        );
    }

    /// Which files are checked is not left to the manifest: one that named fewer of them, or
    /// none, would let the others change unseen.
    #[test]
    fn a_manifest_that_does_not_name_the_inputs_of_a_recording_stops_the_replay() {
        let tree = Tree::recorded();
        let mut manifest = tree.manifest();
        manifest["inputs"].as_object_mut().unwrap().remove("spec/adapter.rb");
        tree.write_manifest(&manifest);
        tree.write("spec/adapter.rb", "changed");
        assert_eq!(
            tree.refused(),
            "spec/recorded/liquid-spec/manifest.json holds no checksum of spec/adapter.rb: run scripts/record (it needs Ruby)"
        );
        manifest["inputs"] = json!({});
        tree.write_manifest(&manifest);
        assert_eq!(
            tree.refused(),
            "spec/recorded/liquid-spec/manifest.json holds no checksum of spec/Gemfile.lock: run scripts/record (it needs Ruby)"
        );

        // A recorder whose list grew writes a name the replay would not check.
        let tree = Tree::recorded();
        let mut manifest = tree.manifest();
        manifest["inputs"]["spec/another.rb"] = json!(checksum(b""));
        tree.write_manifest(&manifest);
        assert_eq!(
            tree.refused(),
            "spec/recorded/liquid-spec/manifest.json names spec/another.rb as a file the specs were recorded from, and `INPUTS` of replay.rs does not"
        );
    }

    /// The specs and each reference's cases are recorded by three runs of Ruby. Here the
    /// specs were recorded again after `spec/versus.rb` changed and the cases were not, which
    /// is what a recording that stops after its first part leaves, and a merge of two
    /// branches that each recorded: every checksum agrees with its file, and the answers are
    /// not the ones the tree's own `spec/versus.rb` writes.
    #[test]
    fn cases_that_were_not_recorded_from_what_the_specs_were_stop_the_replay() {
        let tree = Tree::recorded();
        tree.write("spec/versus.rb", "changed");
        let mut manifest = tree.manifest();
        manifest["inputs"]["spec/versus.rb"] = json!(checksum(b"changed"));
        tree.write_manifest(&manifest);
        let refused = |folder: &str, name: &str| {
            format!(
                "spec/recorded/cases/{folder}/{name}.jsonl and the spec records were not \
                 recorded from the same spec/Gemfile.lock, spec/adapter.rb, spec/record.rb, \
                 spec/recording.rb, spec/versus.rb: run scripts/record (it needs Ruby)"
            )
        };
        assert_eq!(tree.refused(), refused("plain", "a"));

        // Each record says for itself what it was made from.
        let again = [case("{{ 1 | plus: 1 }}", "2")];
        tree.record_cases("plain", "a", &tree.header("a", false), &again);
        assert_eq!(tree.refused(), refused("active_support", "a"));
        tree.record_cases("active_support", "a", &tree.header("a", true), &again);
        assert_eq!(tree.refused(), refused("active_support", "active_support_only/b"));
        let only = tree.header("active_support_only/b", true);
        tree.record_cases("active_support", "active_support_only/b", &only, &again);
        assert!(tree.replay().unwrap().clean);
    }

    #[test]
    fn a_case_file_that_changed_after_the_recording_stops_the_replay() {
        let tree = Tree::recorded();
        tree.write("spec/cases/a.rb", "[\"{{ 1 | plus: 1 }}\"] # a comment\n");
        assert_eq!(
            tree.refused(),
            "spec/cases/a.rb changed after its answers were recorded: run scripts/record (it needs Ruby)"
        );
    }

    /// `scripts/record` gives the recorder what the shell finds for `spec/cases/*.rb`, which
    /// is no name that begins with a dot. Such a file is never recorded, so the replay must
    /// not ask for its answers.
    #[test]
    fn a_file_the_recorder_is_not_given_is_no_case_file() {
        let tree = Tree::recorded();
        tree.write("spec/cases/.a.rb.swp.rb", "[]\n");
        tree.write("spec/cases/active_support_only/.b.rb", "[]\n");
        tree.write("spec/cases/notes.txt", "");
        assert!(tree.replay().unwrap().clean);
    }

    #[test]
    fn a_case_file_without_answers_and_answers_without_a_case_file_stop_the_replay() {
        let tree = Tree::recorded();
        tree.write("spec/cases/c.rb", "[]\n");
        assert_eq!(
            tree.refused(),
            "spec/cases/c.rb has no recorded answers in spec/recorded/cases/plain: run scripts/record (it needs Ruby)"
        );

        let tree = Tree::recorded();
        tree.remove("spec/cases/active_support_only/b.rb");
        assert_eq!(
            tree.refused(),
            "spec/recorded/cases/active_support/active_support_only/b.jsonl holds answers and spec/cases/active_support_only/b.rb is no case file: run scripts/record (it needs Ruby)"
        );

        // The cases only a Ruby with ActiveSupport can be asked have no answer of the other.
        let tree = Tree::recorded();
        let header = tree.header("active_support_only/b", false);
        tree.record_cases("plain", "active_support_only/b", &header, &[case("a", "a")]);
        assert_eq!(
            tree.refused(),
            "spec/recorded/cases/plain/active_support_only/b.jsonl holds answers and spec/cases/active_support_only/b.rb is no case file: run scripts/record (it needs Ruby)"
        );
    }

    #[test]
    fn answers_filed_under_the_other_reference_stop_the_replay() {
        let tree = Tree::recorded();
        tree.record_cases("plain", "a", &tree.header("a", true), &[case("{{ 1 | plus: 1 }}", "2")]);
        let other = "spec/recorded/cases/plain/a.jsonl does not say that its cases are rendered with active_support off, as those of spec/recorded/cases/plain are: it was answered by ";
        assert_eq!(tree.refused(), format!("{other}Ruby Liquid 0 with ActiveSupport 0"));

        // The name of the reference is not what is read: the setting is.
        let mut header = tree.header("a", false);
        header["active_support"] = json!(true);
        tree.record_cases("plain", "a", &header, &[case("{{ 1 | plus: 1 }}", "2")]);
        assert_eq!(tree.refused(), format!("{other}plain Ruby Liquid 0"));

        let tree = Tree::recorded();
        let mut header = tree.header("a", true);
        header["reference"] = json!("Ruby Liquid 1 with ActiveSupport 0");
        tree.record_cases("active_support", "a", &header, &[case("{{ 1 | plus: 1 }}", "2")]);
        assert_eq!(
            tree.refused(),
            "spec/recorded/cases/active_support holds the answers of two references: Ruby Liquid 1 with ActiveSupport 0 and Ruby Liquid 0 with ActiveSupport 0"
        );
    }

    #[test]
    fn a_corpus_record_that_is_not_what_its_first_line_says_stops_the_replay() {
        let written = "spec/recorded/cases/plain/a.jsonl is not what scripts/record wrote: run scripts/record (it needs Ruby)";
        let path = format!("{RECORDED}/cases/plain/a.jsonl");

        let tree = Tree::recorded();
        tree.write(&path, &tree.read(&path).replace("\"2\",\"2\"", "\"2\",\"3\""));
        assert_eq!(tree.refused(), written);

        let tree = Tree::recorded();
        let mut header = tree.header("a", false);
        header["source"] = json!("spec/cases/b.rb");
        tree.record_cases("plain", "a", &header, &[case("{{ 1 | plus: 1 }}", "2")]);
        assert_eq!(tree.refused(), written);

        // A case that is gone with its checksum brought along: the first line counts them.
        let tree = Tree::recorded();
        let mut header = tree.header("a", false);
        header["cases"] = json!(1);
        header["checksum"] = json!(checksum(b""));
        tree.write(&path, &format!("{header}\n"));
        assert_eq!(tree.refused(), written);

        let tree = Tree::recorded();
        let mut short = case("{{ 1 | plus: 1 }}", "2");
        short["answers"] = json!(["2", "2", "2"]);
        tree.record_cases("plain", "a", &tree.header("a", false), &[short]);
        assert_eq!(
            tree.refused(),
            "spec/recorded/cases/plain/a.jsonl line 2 is not a record: it does not hold four answers"
        );
    }

    /// Records emptied together with their counts and checksums agree with each other. A
    /// replay of nothing must not pass for one of everything.
    #[test]
    fn a_tree_with_no_spec_or_with_no_case_for_a_reference_stops_the_replay() {
        let tree = Tree::recorded();
        tree.remove(&format!("{RECORDED}/liquid-spec/basics/two.jsonl"));
        tree.record_specs(&[(
            "basics/one.yml",
            &[json!({ "name": "left_out", "skip": "needs shopify_tags" })],
        )]);
        assert_eq!(
            tree.refused(),
            "spec/recorded/liquid-spec holds no spec: run scripts/record (it needs Ruby)"
        );

        let tree = Tree::recorded();
        tree.remove(&format!("{RECORDED}/liquid-spec/basics/one.jsonl"));
        tree.remove(&format!("{RECORDED}/liquid-spec/basics/two.jsonl"));
        tree.record_specs(&[]);
        assert_eq!(
            tree.refused(),
            "spec/recorded/liquid-spec holds no spec: run scripts/record (it needs Ruby)"
        );

        let tree = Tree::recorded();
        tree.record_cases("plain", "a", &tree.header("a", false), &[]);
        assert_eq!(
            tree.refused(),
            "spec/recorded/cases/plain holds no case: run scripts/record (it needs Ruby)"
        );

        let tree = Tree::recorded();
        tree.remove("spec/cases/a.rb");
        tree.remove(&format!("{RECORDED}/cases/plain/a.jsonl"));
        tree.remove(&format!("{RECORDED}/cases/active_support/a.jsonl"));
        assert_eq!(
            tree.refused(),
            "spec/recorded/cases/plain holds no case: run scripts/record (it needs Ruby)"
        );
    }

    #[test]
    fn a_scoring_file_that_changed_or_that_the_port_answers_otherwise_stops_the_replay() {
        let written = "spec/recorded/scoring.jsonl is not what scripts/record wrote: run scripts/record (it needs Ruby)";
        let tree = Tree::recorded();
        let path = format!("{RECORDED}/scoring.jsonl");
        tree.write(&path, &tree.read(&path).replace("33.3%", "33%"));
        assert_eq!(tree.refused(), written);

        // Answers that are gone with the checksum brought along: the manifest counts them.
        let asked = jsonl(&[json!({ "rule": "percent", "part": 1, "whole": 3, "answer": "33%" })]);
        tree.write(&path, &asked);
        let mut manifest = tree.manifest();
        manifest["scoring"]["checksum"] = json!(checksum(asked.as_bytes()));
        tree.write_manifest(&manifest);
        assert_eq!(tree.refused(), written);

        manifest["scoring"]["answers"] = json!(1);
        tree.write_manifest(&manifest);
        assert_eq!(
            tree.refused(),
            "1 of the 1 answers in spec/recorded/scoring.jsonl are not what judge.rs answers:\n  line 1: {\"answer\":\"33%\",\"part\":1,\"rule\":\"percent\",\"whole\":3}, and here \"33.3%\""
        );

        // No answer, with the count and the checksum brought along, holds the port to nothing.
        tree.write(&path, "");
        manifest["scoring"] = json!({ "answers": 0, "checksum": checksum(b"") });
        tree.write_manifest(&manifest);
        assert_eq!(
            tree.refused(),
            "spec/recorded/scoring.jsonl holds no answer: run scripts/record (it needs Ruby)"
        );
    }

    /// The tree's specs and cases all pass, so nothing else shows what a failure prints.
    #[test]
    fn a_failure_and_a_difference_are_printed_and_each_fails_the_replay() {
        let tree = Tree::recorded();
        let wrong = [case("{{ 1 | plus: 1 }}", "3")];
        tree.record_cases("plain", "a", &tree.header("a", false), &wrong);
        let diff = |mode: &str| {
            format!(
                "DIFF [{mode}] spec/cases/a.rb#0 \"{{{{ 1 | plus: 1 }}}}\"\n   ruby:   \"3\"\n   limpid: \"2\""
            )
        };
        let report = tree.replay().unwrap();
        assert!(!report.clean);
        assert_eq!(
            report.found,
            [diff("strict2"), diff("strict2 raise"), diff("strict"), diff("strict raise")]
        );
        assert_eq!(report.last[4], "known failures 0, now passing 0, regressions 0");

        tree.record_specs(&[
            ("basics/one.yml", &[spec("upcase", "{{ 'a' | upcase }}", "a")]),
            ("basics/two.yml", &[spec("plus", "{{ 1 | plus: 1 }}", "2")]),
        ]);
        let report = tree.replay().unwrap();
        assert!(!report.clean);
        let fail = |setting: &str| {
            format!(
                "FAIL [active_support {setting}] basics/one.yml: upcase (complexity 10)\n   \
                 template: \"{{{{ 'a' | upcase }}}}\"\n   expected: \"a\"\n   limpid:   \"A\"\n   \
                 spec:     https://github.com/Shopify/liquid-spec/blob/0123abc/specs/basics/one.yml"
            )
        };
        assert_eq!(
            report.found,
            [
                diff("strict2"),
                diff("strict2 raise"),
                diff("strict"),
                diff("strict raise"),
                fail("off"),
                fail("on"),
            ]
        );
        assert_eq!(
            report.last,
            [
                "4 differences in 1 cases against plain Ruby Liquid 0",
                "0 differences in 3 cases against Ruby Liquid 0 with ActiveSupport 0",
                "active_support off: Complexity cleared: 0% (0/1000) — 50% of specs passed (1/2, 1 failed).",
                "active_support on: Complexity cleared: 0% (0/1000) — 50% of specs passed (1/2, 1 failed).",
                "known failures 0, now passing 0, regressions 1",
            ]
        );
    }

    /// Only ActiveSupport takes a no-break space for blank, so this spec tells the run under
    /// one setting from the run under the other.
    #[test]
    fn the_specs_are_judged_under_each_setting_by_itself() {
        let tree = Tree::recorded();
        let blank = "{% if '\u{a0}' == blank %}y{% else %}n{% endif %}";
        tree.record_specs(&[
            ("basics/one.yml", &[spec("blank", blank, "n")]),
            ("basics/two.yml", &[spec("plus", "{{ 1 | plus: 1 }}", "2")]),
        ]);
        let list = Some(tree.root.join("list.tsv"));
        let report = run(&Options { list, ..tree.options() }).unwrap();
        assert!(!report.clean);
        assert_eq!(report.found.len(), 1);
        assert!(
            report.found[0]
                .starts_with("FAIL [active_support on] basics/one.yml: blank (complexity 10)\n")
        );
        assert!(report.found[0].contains("\n   expected: \"n\"\n   limpid:   \"y\"\n"));
        assert_eq!(
            report.last[2..],
            [
                "active_support off: Complexity cleared: 1% (10/1000) — 100% of specs passed (2/2).",
                "active_support on: Complexity cleared: 0% (0/1000) — 50% of specs passed (1/2, 1 failed).",
                "known failures 0, now passing 0, regressions 1",
            ]
        );
        assert_eq!(
            tree.read("list.tsv"),
            "basics/one.yml\tblank\tpass\tfail\nbasics/two.yml\tplus\tpass\tpass\n"
        );
    }

    #[test]
    fn the_list_of_known_failures_is_read_from_the_tree_unless_another_is_named() {
        let tree = Tree::recorded();
        tree.record_specs(&[("basics/one.yml", &[spec("upcase", "{{ 'a' | upcase }}", "a")])]);
        tree.remove(&format!("{RECORDED}/liquid-spec/basics/two.jsonl"));
        assert!(!tree.replay().unwrap().clean);

        // A listed failure passes the replay, and is in neither number of the score.
        tree.write(KNOWN_FAILURES, "# a comment\n\n  upcase  \n");
        let report = tree.replay().unwrap();
        assert!(report.clean);
        assert_eq!(report.found, [] as [&str; 0]);
        assert_eq!(
            report.last[2..],
            [
                "active_support off: Complexity cleared: 0% (0/1000) — 0% of specs passed (0/0).",
                "active_support on: Complexity cleared: 0% (0/1000) — 0% of specs passed (0/0).",
                "known failures 1, now passing 0, regressions 0",
            ]
        );

        tree.write("elsewhere.txt", "");
        let elsewhere = Some(tree.root.join("elsewhere.txt"));
        let report = run(&Options { known_failures: elsewhere, ..tree.options() }).unwrap();
        assert!(!report.clean);
        assert_eq!(report.last[4], "known failures 0, now passing 0, regressions 1");

        // A list that is not there is named as it was asked for: from the root, or as given.
        let nowhere = Some(PathBuf::from("no/such/list.txt"));
        assert_eq!(
            run(&Options { known_failures: nowhere, ..tree.options() }).err().unwrap(),
            "no/such/list.txt, the list of known failures, is missing"
        );
        tree.remove(KNOWN_FAILURES);
        assert_eq!(
            tree.refused(),
            "spec/known_failures.txt, the list of known failures, is missing"
        );
    }

    #[test]
    fn only_the_specs_whose_name_holds_the_text_are_replayed_and_no_case() {
        let tree = Tree::recorded();
        tree.write(KNOWN_FAILURES, "plus\n");
        let list = tree.root.join("list.tsv");
        let only = |text: &str| Options {
            only: Some(text.to_string()),
            list: Some(list.clone()),
            ..tree.options()
        };
        let report = run(&only("upca")).unwrap();
        assert!(report.clean);
        assert_eq!(
            report.last,
            [
                "active_support off: Complexity cleared: 1% (10/1000) — 100% of specs passed (1/1).",
                "active_support on: Complexity cleared: 1% (10/1000) — 100% of specs passed (1/1).",
                "known failures 1, now passing 0, regressions 0",
            ]
        );
        assert_eq!(tree.read("list.tsv"), "basics/one.yml\tupcase\tpass\tpass\n");

        // The spec that was asked for is listed and passes: the list is wrong about it.
        let report = run(&only("plus")).unwrap();
        assert!(!report.clean);
        assert_eq!(
            report.found,
            ["plus is listed as a known failure and passes: take it off the list"]
        );
        assert_eq!(report.last[2], "known failures 1, now passing 1, regressions 0");

        assert_eq!(
            run(&only("minus")).err().unwrap(),
            "no recorded spec has \"minus\" in its name"
        );

        // A whole run writes every spec, in the records' order.
        let whole = Options { list: Some(list.clone()), ..tree.options() };
        assert!(!run(&whole).unwrap().clean);
        assert_eq!(
            tree.read("list.tsv"),
            "basics/one.yml\tupcase\tpass\tpass\nbasics/two.yml\tplus\tpass\tpass\n"
        );
    }

    /// A listed failure is printed when it is the spec that was asked for.
    #[test]
    fn a_listed_failure_says_nothing_on_a_whole_run_and_is_printed_when_asked_for() {
        let tree = Tree::recorded();
        tree.record_specs(&[
            ("basics/one.yml", &[spec("upcase", "{{ 'a' | upcase }}", "a")]),
            ("basics/two.yml", &[spec("plus", "{{ 1 | plus: 1 }}", "2")]),
        ]);
        tree.write(KNOWN_FAILURES, "upcase\n");
        let report = tree.replay().unwrap();
        assert!(report.clean);
        assert_eq!(report.found, [] as [&str; 0]);

        let asked = Options { only: Some("upcase".to_string()), ..tree.options() };
        let report = run(&asked).unwrap();
        assert!(report.clean);
        assert_eq!(report.found.len(), 2);
        assert!(
            report.found[0].starts_with("FAIL, listed [active_support off] basics/one.yml: upcase")
        );
    }

    fn reckon(judged: &[(&str, u64, [bool; 2])], known: &[&str]) -> Reckoning {
        let known: BTreeSet<String> = known.iter().map(|name| name.to_string()).collect();
        let recorded = judged.iter().map(|(name, ..)| *name).collect();
        Reckoning::of(judged.iter().copied(), &recorded, &known, 0)
    }

    fn names(names: &BTreeSet<String>) -> Vec<&str> {
        names.iter().map(String::as_str).collect()
    }

    #[test]
    fn a_failure_that_is_not_listed_fails_the_run_and_a_listed_one_does_not() {
        let judged = [("a", 10, [true, true]), ("b", 20, [false, false]), ("c", 30, [true, true])];
        let unlisted = reckon(&judged, &[]);
        assert!(!unlisted.clean());
        assert_eq!(names(&unlisted.regressions), ["b"]);
        assert_eq!(unlisted.lines(), [] as [&str; 0]);
        assert_eq!(
            unlisted.tallies[0].line(),
            "Complexity cleared: 1% (10/1000) — 66.7% of specs passed (2/3, 1 failed)."
        );

        // Listed, it is in neither number of the line, and its level is still not cleared.
        let listed = reckon(&judged, &["b"]);
        assert!(listed.clean());
        for tally in &listed.tallies {
            assert_eq!(
                tally.line(),
                "Complexity cleared: 1% (10/1000) — 100% of specs passed (2/2)."
            );
        }
        let known = ["b".to_string()].into();
        assert_eq!(listed.line(&known), "known failures 1, now passing 0, regressions 0");

        // One setting is enough to fail.
        let half = reckon(&[("a", 10, [true, false])], &[]);
        assert!(!half.clean());
        assert_eq!(names(&half.regressions), ["a"]);
        assert_eq!(
            half.tallies[0].line(),
            "Complexity cleared: 1% (10/1000) — 100% of specs passed (1/1)."
        );
        assert_eq!(
            half.tallies[1].line(),
            "Complexity cleared: 0% (0/1000) — 0% of specs passed (0/1, 1 failed)."
        );
    }

    #[test]
    fn a_listed_name_that_passes_or_that_no_spec_has_fails_the_run() {
        let judged = [("a", 10, [true, true]), ("b", 20, [false, false])];
        let known = ["a", "b", "gone"];
        let reckoning = reckon(&judged, &known);
        assert!(!reckoning.clean());
        assert_eq!(names(&reckoning.passing), ["a"]);
        assert_eq!(names(&reckoning.unknown), ["gone"]);
        assert_eq!(
            reckoning.lines(),
            [
                "a is listed as a known failure and passes: take it off the list",
                "gone is listed as a known failure and no recorded spec has that name: take it off the list",
            ]
        );
        let known = known.iter().map(|name| name.to_string()).collect();
        assert_eq!(reckoning.line(&known), "known failures 3, now passing 2, regressions 0");

        assert!(!reckon(&[("b", 20, [false, false])], &["b", "gone"]).clean());
        assert!(!reckon(&judged, &["a", "b"]).clean());
        assert!(reckon(&judged, &["b"]).clean());
    }

    /// liquid-spec holds each run to the list by itself, and matches the list by name.
    #[test]
    fn a_listed_name_that_passes_under_one_setting_or_as_one_of_two_specs_fails_the_run() {
        let torn = "passes under one setting or as one of two specs of that name, and fails as the other: the replay fails with the name listed and without, until both pass";
        let one_setting = reckon(&[("a", 10, [false, true])], &["a"]);
        assert!(!one_setting.clean());
        assert_eq!(names(&one_setting.torn), ["a"]);
        assert_eq!(one_setting.lines(), [format!("a is listed as a known failure and {torn}")]);
        // It is not a name the list can lose: without it the other setting's run fails.
        let known = ["a".to_string()].into();
        assert_eq!(one_setting.line(&known), "known failures 1, now passing 0, regressions 0");
        assert_eq!(names(&reckon(&[("a", 10, [false, true])], &[]).regressions), ["a"]);

        let two_specs = [("a", 10, [true, true]), ("a", 20, [false, false])];
        assert_eq!(names(&reckon(&two_specs, &["a"]).torn), ["a"]);
        assert_eq!(names(&reckon(&two_specs, &[]).regressions), ["a"]);
        let both_pass = [("a", 10, [true, true]), ("a", 20, [true, true])];
        assert_eq!(names(&reckon(&both_pass, &["a"]).passing), ["a"]);
    }

    /// A tree where `upcase` and `downcase` fail under both settings, `blank` fails with
    /// `active_support` on alone, and `plus` passes.
    fn tree_with_failures() -> Tree {
        let tree = Tree::recorded();
        tree.record_specs(&[
            (
                "basics/one.yml",
                &[
                    spec("upcase", "{{ 'a' | upcase }}", "a"),
                    spec("blank", "{% if '\u{a0}' == blank %}y{% else %}n{% endif %}", "n"),
                    spec("downcase", "{{ 'A' | downcase }}", "A"),
                ],
            ),
            ("basics/two.yml", &[spec("plus", "{{ 1 | plus: 1 }}", "2")]),
        ]);
        tree
    }

    const TORN: &str = "blank is listed as a known failure and passes under one setting or as \
                        one of two specs of that name, and fails as the other: the replay fails \
                        with the name listed and without, until both pass";

    #[test]
    fn a_prune_keeps_the_names_that_are_listed_and_fail() {
        let tree = tree_with_failures();
        let prune = || run(&Options { rewrite: Some(Rewrite::Prune), ..tree.options() }).unwrap();
        tree.write(KNOWN_FAILURES, "# a list written by hand\nupcase\nblank\nplus\ngone\n");
        let report = prune();
        // `plus` passes and no spec is called `gone`. `downcase` fails and was not listed: a
        // prune does not list it.
        assert_eq!(tree.read(KNOWN_FAILURES), format!("{LIST_HEADER}blank\nupcase\n"));
        assert_eq!(report.wrote.as_deref(), Some("names pruned: 2"));

        // What is said is said of the list as it is now.
        assert!(!report.clean);
        assert_eq!(report.found.len(), 3, "{:?}", report.found);
        assert!(report.found[0].starts_with("FAIL [active_support off] basics/one.yml: downcase"));
        assert!(report.found[1].starts_with("FAIL [active_support on] basics/one.yml: downcase"));
        assert_eq!(report.found[2], TORN);
        assert_eq!(report.last[4], "known failures 2, now passing 0, regressions 1");

        // With nothing to take off, the file is left as it is.
        let by_hand = "# a list written by hand\nupcase\n\nblank\n";
        tree.write(KNOWN_FAILURES, by_hand);
        let report = prune();
        assert_eq!(tree.read(KNOWN_FAILURES), by_hand);
        assert_eq!(report.wrote, None);
        assert_eq!(report.last[4], "known failures 2, now passing 0, regressions 1");
    }

    #[test]
    fn a_new_baseline_lists_every_name_that_fails_whatever_the_list_held() {
        let tree = tree_with_failures();
        let init = || run(&Options { rewrite: Some(Rewrite::Init), ..tree.options() }).unwrap();
        tree.write(KNOWN_FAILURES, "plus\ngone\n");
        let report = init();
        assert_eq!(tree.read(KNOWN_FAILURES), format!("{LIST_HEADER}blank\ndowncase\nupcase\n"));
        assert_eq!(report.wrote.as_deref(), Some("names written: 3"));
        // A name that fails under one setting is listed, and the replay still fails on it.
        assert!(!report.clean);
        assert_eq!(report.found, [TORN]);
        assert_eq!(
            report.last[2..],
            [
                "active_support off: Complexity cleared: 0% (0/1000) — 100% of specs passed (2/2).",
                "active_support on: Complexity cleared: 0% (0/1000) — 100% of specs passed (1/1).",
                "known failures 3, now passing 0, regressions 0",
            ]
        );

        // The list it replaces is not read, and need not be there. Without a failure the
        // list is its first line.
        let tree = Tree::recorded();
        tree.remove(KNOWN_FAILURES);
        let report = run(&Options { rewrite: Some(Rewrite::Init), ..tree.options() }).unwrap();
        assert!(report.clean);
        assert_eq!(tree.read(KNOWN_FAILURES), LIST_HEADER);
        assert_eq!(report.wrote.as_deref(), Some("names written: 0"));
    }

    #[test]
    fn the_list_that_was_named_is_the_list_that_is_written() {
        let tree = tree_with_failures();
        tree.write(KNOWN_FAILURES, "upcase\n");
        tree.write("elsewhere.txt", "upcase\nplus\n");
        let elsewhere = Some(tree.root.join("elsewhere.txt"));
        let options =
            Options { known_failures: elsewhere, rewrite: Some(Rewrite::Prune), ..tree.options() };
        run(&options).unwrap();
        assert_eq!(tree.read("elsewhere.txt"), format!("{LIST_HEADER}upcase\n"));
        assert_eq!(tree.read(KNOWN_FAILURES), "upcase\n");
    }

    #[test]
    fn the_arguments_are_read_and_another_one_is_refused() {
        let read = |args: &[&str]| {
            Options::read(&args.iter().map(|arg| arg.to_string()).collect::<Vec<_>>())
        };
        let options =
            read(&["-n", "upcase", "--list", "list.tsv", "-v", "--known-failures", "none.txt"])
                .ok()
                .unwrap();
        assert_eq!(options.only.as_deref(), Some("upcase"));
        assert_eq!(options.list.as_deref(), Some(Path::new("list.tsv")));
        assert_eq!(options.known_failures.as_deref(), Some(Path::new("none.txt")));
        assert!(options.verbose);
        let options = read(&[]).ok().unwrap();
        assert!(options.only.is_none() && options.list.is_none() && !options.verbose);
        assert!(options.known_failures.is_none() && options.rewrite.is_none());
        assert!(read(&["--prune"]).ok().unwrap().rewrite == Some(Rewrite::Prune));
        assert!(read(&["--init", "-v"]).ok().unwrap().rewrite == Some(Rewrite::Init));
        assert_eq!(read(&["--fast"]).err().unwrap(), "--fast is not an argument of replay");
        assert_eq!(read(&["-n"]).err().unwrap(), "-n needs a value");
        // The names of the specs that did not run would be pruned as failing no more, and a
        // new baseline would hold a part of the failures.
        let whole = "--prune and --init write the list from a whole run, without -n";
        assert_eq!(read(&["--prune", "-n", "upcase"]).err().unwrap(), whole);
        assert_eq!(read(&["-n", "upcase", "--init"]).err().unwrap(), whole);
        // The later of the two would decide, and a command that reads as a prune would write
        // a new baseline.
        let either = "--prune and --init are one or the other";
        assert_eq!(read(&["--prune", "--init"]).err().unwrap(), either);
        assert_eq!(read(&["--init", "-v", "--prune"]).err().unwrap(), either);
    }

    /// No record of the tree comes near the limit, so the watcher is shown one that does.
    #[test]
    fn a_record_that_does_not_come_back_is_named() {
        let hangs = |progress: &Progress| {
            progress.starts("active_support off: basics/one.yml: first".to_string());
            progress.starts("active_support off: basics/one.yml: endless".to_string());
            thread::sleep(Duration::from_secs(2));
        };
        assert_eq!(
            watched(Duration::from_millis(100), false, hangs).err().unwrap(),
            "active_support off: basics/one.yml: endless has not answered for 100ms"
        );

        // Only the record that hangs needs a short limit.
        let returns = |progress: &Progress| {
            progress.starts("a record".to_string());
            7
        };
        assert_eq!(watched(HANG_LIMIT, false, returns), Ok(7));
    }

    /// The engine does not panic. Were it to, the replay must say where.
    #[test]
    fn a_record_that_brings_the_thread_down_is_named() {
        let falls = |progress: &Progress| {
            progress.starts("active_support on: spec/cases/a.rb#3".to_string());
            panic!("a panic the watcher reports");
        };
        assert_eq!(
            watched(Duration::from_secs(5), false, falls).err().unwrap(),
            "the replay stopped at active_support on: spec/cases/a.rb#3"
        );
    }
}
