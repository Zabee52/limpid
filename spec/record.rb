# frozen_string_literal: true

# Records the spec run. liquid-spec's own runner selects and prepares every spec, with
# spec/adapter.rb as it is, and the pipe to the server is replaced by one that keeps what the
# adapter would send. Each spec's requests are written beside what the runner compares the
# answer with, and each spec the runner leaves out beside the reason. No server runs.
#
# Run it through scripts/record, which finds Ruby and the gems:
#   bundle exec ruby spec/record.rb [DIR]     DIR is spec/recorded unless given
#
# It writes, each of them whole:
#   DIR/liquid-spec/<suite>/<file>.jsonl  one line per spec of the spec file, in the file's
#                                         order and without line numbers, so that a spec
#                                         added upstream is one new line. A spec that ran:
#                                         name, complexity, compile, render, expect. One that
#                                         did not: name, skip.
#   DIR/liquid-spec/manifest.json         what was recorded, from what and by which Ruby, and
#                                         the counts and the checksum of each record file
#   DIR/liquid-spec/LICENSE.txt           liquid-spec's licence: the records hold its
#                                         templates, data and answers
#   DIR/scoring.jsonl                     liquid-spec's own answers for the rules that
#                                         crates/spec-server/src/judge.rs ports
#
# The same records are replayed with `active_support` off and on, so they hold neither.

require "json"
require "set"
require "fileutils"
require "liquid/spec/cli"
require "liquid/spec/json_rpc/adapter"
require_relative "recording"

ROOT = File.expand_path("..", __dir__)
abort "usage: bundle exec ruby spec/record.rb [DIR]" if ARGV.size > 1
OUT = File.expand_path(ARGV.fetch(0, File.join(ROOT, "spec/recorded")))

# The two `generate:` specs draw a number when they load. They draw the same one in every
# recording, so that recording again writes the same bytes.
SEED = 86

# liquid-spec's runner.rb, as judge.rs was read against it. A verdict depends on limpid's
# answer and cannot be recorded, so judge.rs is a port of this file's `run_single_spec` and of
# what it calls, and a runner that changed may judge another way. When this stops a recording:
# read the file's diff against judge.rs, bring the port along, and only then write the new
# checksum here.
RUNNER = "lib/liquid/spec/cli/runner.rb"
RUNNER_CHECKSUM = "1917d4e40e3fbbcc"

# The methods of liquid-spec's runner that the recorder wraps or asks. None is public, so one
# that is gone must stop the recording: a wrapper of a method nobody calls records nothing.
RUNNER_METHODS = [
  :run_single_spec, :count_unrunnable_specs, :determine_suites, :print_run_summary, :results_log_path,
  :expand_error_mode_variants, :declared_error_modes,
  :extract_core_message, :check_output_patterns, :compare_result_pattern, :format_percent,
].freeze

Recording.start(ROOT)
# The adapter reads this variable, and one left in the caller's shell must not decide.
ENV.delete("LIMPID_ACTIVE_SUPPORT")
runner = Liquid::Spec::CLI::Runner
gone = RUNNER_METHODS.reject { |name| runner.respond_to?(name, true) }
abort "record: liquid-spec's runner no longer has #{gone.join(", ")}: read the new runner and bring spec/record.rb along" unless gone.empty?
gem_root = Gem.loaded_specs.fetch("liquid-spec").full_gem_path
found = Recording.checksum(File.binread(File.join(gem_root, RUNNER)))
unless found == RUNNER_CHECKSUM
  abort "record: liquid-spec's #{RUNNER} is not the file crates/spec-server/src/judge.rs was read against: " \
    "its checksum is #{found}, and RUNNER_CHECKSUM in spec/record.rb is #{RUNNER_CHECKSUM}. " \
    "Read its diff, bring judge.rs along, then write the new checksum"
end

module Recorder
  # What `expected_pattern` may be: judge.rs has a matcher for these forms and no other. An
  # optional `(?m)`, an optional `^`, then atoms, then an optional `$`. An atom is `\d`, `.`,
  # a range of digits such as `[2-9]`, or a letter, a digit, a space, a colon or a hyphen,
  # and may be followed by `*` or by a count such as `{4}`.
  ATOM = /(?:\\d|\.|\[\d-\d\]|[A-Za-z0-9 :-])(?:\*|\{\d+\})?/
  READABLE_PATTERN = /\A(?:\(\?m\))?\^?(?:#{ATOM.source})+\$?\z/
  # The highest count the matcher reads: `Count` of judge.rs is a byte.
  MAX_COUNT = 255
  # The keys of `errors`. The runner judges by the first three and never reads the other two.
  PATTERN_KEYS = ["parse_error", "render_error", "output"].freeze
  UNREAD_KEYS = ["line", "position"].freeze

  # One line of a record file, with the spec file it belongs to and the spec's line there.
  Line = Struct.new(:file, :at, :text, :skip)

  @lines = []
  @suites = {}
  @refused = []
  @scored = { texts: [], literals: [], patterns: [] }

  class << self
    # The lines of the specs that ran and of those that did not; why each suite ran or not;
    # what cannot be recorded, which stops the recording once the runner is done; and the
    # texts and patterns of the specs, which the scoring fixtures are made from.
    attr_reader :lines, :suites, :refused, :scored
    # The two counts of the runner's own summary.
    attr_accessor :counted

    # The spec's file as the records name it: `basics/cycle.yml`.
    def file(spec)
      spec.source_file.to_s.delete_prefix("#{Liquid::Spec::SPEC_DIR}/")
    end

    def refuse(spec, why)
      @refused << "#{file(spec)}: #{spec.name}: #{why}"
    end

    # Whether the matcher of judge.rs reads the pattern. It reads no count above its highest,
    # and no range whose first digit is above its second, which Ruby refuses as well.
    def readable?(pattern)
      pattern.match?(READABLE_PATTERN) &&
        pattern.scan(/\{(\d+)\}/).all? { |(count)| count.to_i <= MAX_COUNT } &&
        pattern.scan(/\[(\d)-(\d)\]/).all? { |low, high| low <= high }
    end

    def add(spec, record)
      # The runner also takes the specs of `./specs` in the directory it starts in.
      unless spec.source_file.to_s.start_with?("#{Liquid::Spec::SPEC_DIR}/")
        refuse(spec, "it is not one of liquid-spec's own specs, which are in #{Liquid::Spec::SPEC_DIR}")
      end
      # Written now, as the pipe would have carried it, and not once the run is over.
      @lines << Line.new(file(spec), spec.line_number, Recording.line(record), record.key?("skip"))
    end

    def ran(spec)
      record = { "name" => spec.name, "complexity" => spec.complexity || 1000 }
      methods = Recording.sent.map(&:first)
      unless [["compile"], ["compile", "render"]].include?(methods)
        refuse(spec, "the adapter sent #{methods.empty? ? "nothing" : methods.join(", ")}, and a record holds one compile and at most one render")
      end
      Recording.sent.each do |method, params|
        if method == "render" && params["options"].key?("active_support")
          refuse(spec, "its render names active_support, which the replay adds in the pass that has it on")
        end
        # The server names a template when it compiles it, so the record holds no id.
        record[method] = params.reject { |key, _| key == "template_id" }
      end
      record["expect"] = expectation(spec)
      add(spec, record)
    end

    # What the runner compares the answer with, in the forms judge.rs reads. Another form is
    # refused: the port would pass over it, and the spec would pass or fail for no reason.
    def expectation(spec)
      expect = {}
      if spec.expected.is_a?(String)
        expect["expected"] = Recording.text(spec.expected)
        @scored[:texts] << expect["expected"] if expect["expected"].is_a?(String) && spec.expected.include?("Liquid error")
      elsif !spec.expected.nil?
        refuse(spec, "expected is a #{spec.expected.class}, and only a String is recorded")
      end
      if spec.expected_pattern.is_a?(String) && readable?(spec.expected_pattern)
        expect["expected_pattern"] = spec.expected_pattern
        @scored[:patterns] << spec.expected_pattern
      elsif !spec.expected_pattern.nil?
        refuse(spec, "expected_pattern #{spec.expected_pattern.inspect} has a form the matcher of judge.rs does not read")
      end
      errors = spec.errors.transform_keys(&:to_s)
      unread = errors.keys - PATTERN_KEYS - UNREAD_KEYS
      refuse(spec, "errors holds #{unread.join(", ")}, which judge.rs does not read") unless unread.empty?
      PATTERN_KEYS.each do |key|
        next unless errors.key?(key)

        expect[key] = Array(errors[key])
        # Ruby matches a pattern without regard to case by Unicode's rules and judge.rs by
        # ASCII's, which are the same rules only for an ASCII pattern.
        literal, other = expect[key].partition { |pattern| pattern.is_a?(String) && pattern.ascii_only? }
        @scored[:literals].concat(literal)
        other.each { |pattern| refuse(spec, "errors.#{key} holds #{pattern.inspect}, and only an ASCII String is recorded") }
      end
      expect
    end
  end
end

module RecordRunner
  def run_single_spec(spec, config)
    Recording.sent.clear
    result = super
    Recorder.ran(spec)
    result
  end

  # The runner only counts the specs it cannot run. The record names each with the reason, so
  # that the count is a list, and a spec that moves between run and skipped is a changed line.
  def count_unrunnable_specs(specs, missing_features)
    missing = Set.new(missing_features.map(&:to_sym))
    named = 0
    specs.each do |spec|
      variants = expand_error_mode_variants([spec])
      reason =
        if variants.empty?
          "declares only #{declared_error_modes(spec).join(", ")}"
        elsif variants.all? { |variant| variant.skipped_by?(missing) }
          "needs #{(variants.flat_map(&:features) & missing.to_a).sort.join(", ")}"
        end
      next unless reason

      named += 1
      Recorder.add(spec, { "name" => spec.name, "skip" => reason })
    end
    counted = super
    Recorder.refused << "the recorder names #{named} skipped specs where liquid-spec counts #{counted}" unless named == counted
    counted
  end

  def determine_suites(config, missing_features)
    chosen = super
    Liquid::Spec::Suite.all.each do |suite|
      Recorder.suites[suite.id.to_s] =
        if chosen.include?(suite) then "run"
        elsif !suite.default? then "not a default suite"
        else "needs #{(suite.features & missing_features.map(&:to_sym)).sort.join(", ")}"
        end
    end
    chosen
  end

  def print_run_summary(total_passed:, total_failed:, total_errors:, total_skipped:, **rest)
    Recorder.counted = { "run" => total_passed + total_failed + total_errors, "skipped" => total_skipped }
    super
  end

  # Every run of the runner appends a line per spec to a log in /tmp, which is for real runs.
  def results_log_path = File::NULL
end
runner.singleton_class.prepend(RecordRunner)

# The runner reports on the canned answers, which says nothing, and exits 1 over them.
stdout = $stdout.dup
$stdout.reopen(File::NULL, "w")
begin
  srand(SEED)
  # As scripts/spec starts it.
  Liquid::Spec::CLI.run(["run", File.join(ROOT, "spec/adapter.rb"), "--timeout=10"])
rescue SystemExit
  # Whether the run reached its end is told by the counts of its summary, below.
ensure
  $stdout.reopen(stdout)
end

recorded = { "run" => Recorder.lines.count { |line| !line.skip }, "skipped" => Recorder.lines.count(&:skip) }
if Recorder.counted.nil?
  Recorder.refused << "liquid-spec's run stopped before its summary, after #{recorded["run"]} specs"
elsif Recorder.counted != recorded
  Recorder.refused << "liquid-spec's summary counts #{Recorder.counted} and the recorder has #{recorded}"
elsif recorded["run"].zero?
  Recorder.refused << "liquid-spec ran no spec"
end
refused = Recorder.refused.uniq
unless refused.empty?
  more = refused.size > 20 ? ["and #{refused.size - 20} more"] : []
  abort((refused.first(20) + more).map { |why| "record: #{why}" }.join("\n"))
end

# One record file per spec file, in the spec file's order.
files = Recorder.lines.each_with_index.sort_by { |line, index| [line.file, line.at || 0, index] }.map(&:first).group_by(&:file)

# liquid-spec's own answers for the rules judge.rs ports: the core of an error's message, a
# literal pattern of `errors`, an `expected_pattern` and the percentage of the summary line.
# They are asked about the texts and patterns the specs hold, and about texts that lie close
# to a wrong answer.
ask = ->(name, *arguments) { runner.send(name, *arguments) }
spec_with = ->(**fields) { Liquid::Spec::LazySpec.new(name: "scoring", template: "", **fields) }
texts = Recorder.scored[:texts] + [
  "", ":", "):", "a:", "a):", "a): ", "a):  \n ", "a:b:c", "a): b): c", "x (line 1): y: z", ": \0 a \0", "a:\n\nb\n", "a):\tb \r\n",
  "Liquid error (line 1): Could not find asset foo", "Liquid error: Could not find asset foo", "no colon here", "trailing colon:",
  "a) : b", " ): lead", "é): ü ", "a:\u00a0b", "a:\vb\f", "tab\t:\tsep", "a: b\0", "a):\0b",
  "Liquid::SyntaxError", "NoMethodError", "Liquid syntax error (line 1): Unknown tag 'nope'",
  # A `:` in front of the `):`, which is looked for first.
  "Liquid::ArgumentError (line 1): invalid integer", "a: b (c): d", "a: b): c",
]
scoring = texts.uniq.map { |text| { "rule" => "core", "text" => text, "answer" => ask.call(:extract_core_message, text) } }
Recorder.scored[:literals].uniq.each do |literal|
  patterns = spec_with.call(errors: { "output" => [literal] }).error_patterns(:output)
  near = [literal, literal.upcase, literal.downcase, literal.swapcase, literal[0...-1], "x#{literal}y", "#{literal[0]} #{literal[1..]}"]
  near.uniq.each do |text|
    holds = ask.call(:check_output_patterns, text, patterns)[:status] == :pass
    scoring << { "rule" => "holds", "pattern" => literal, "text" => text, "answer" => holds }
  end
end
near = [
  "", "2024", "20245", "x2024", "2024\n", "a\n2024\nb", "1999", "2019", "2099", "2024-01-01", "2024-01-01 00:01:58", "2024-01-01T00:01:58",
  "1704067318", "17040673189", "170406731", "a1704067318", "1704067318\nx", "x\n1704067318", "２０２４", "2024-1-01", "2024-01-01 0:01:58",
  "row1col1acol2brow2col1ccol2d", "row1\ncol1\na\ncol2\nb\nrow2\ncol1\nc\ncol2\nd", "row1 col1 a col2 b row2 col1 c", "col1 row1 a",
  "row1col1ccol2dcol3e", "row1 col1 c col2 d col3",
  "<tr class=\"row1\">\n<td class=\"col1\">a</td><td class=\"col2\">b</td></tr>\n<tr class=\"row2\"><td class=\"col1\">c</td><td class=\"col2\">d</td></tr>\n",
]
Recorder.scored[:patterns].uniq.each do |pattern|
  spec = spec_with.call(expected_pattern: pattern)
  near.each do |text|
    matches = ask.call(:compare_result_pattern, text, spec)[:status] == :pass
    scoring << { "rule" => "pattern", "pattern" => pattern, "text" => text, "answer" => matches }
  end
end
[[5276, [0, 1, 2637, 2638, 4931, 5238, 5239, 5270, 5271, 5273, 5275, 5276]], [1000, [0, 5, 35, 124, 125, 126, 995, 999, 1000]],
 [8, 0..8], [16, 0..16], [3, 0..3], [7, 0..7], [40, 0..40]].each do |whole, parts|
  parts.each { |part| scoring << { "rule" => "percent", "part" => part, "whole" => whole, "answer" => ask.call(:format_percent, part, whole) } }
end
scoring = scoring.map { |answer| Recording.line(answer) }.join

revision = lambda do |name|
  source = Gem.loaded_specs.fetch(name).source
  source.revision if source.respond_to?(:revision)
end
manifest = {
  "recorded_by" => "scripts/record",
  "liquid_spec" => { "version" => Liquid::Spec::VERSION, "revision" => revision.call("liquid-spec") },
  "liquid" => { "version" => Liquid::VERSION, "revision" => revision.call("liquid") },
  "ruby" => RUBY_VERSION,
  "seed" => SEED,
  # The case files are named in the corpus records, each in its own.
  "inputs" => Recording.inputs(ROOT),
  "missing_features" => LiquidSpec.config.missing_features.map(&:to_s),
  "suites" => Recorder.suites.sort.to_h,
  **recorded,
  "scoring" => { "answers" => scoring.count("\n"), "checksum" => Recording.checksum(scoring) },
  "files" => files.transform_values do |lines|
    { "run" => lines.count { |line| !line.skip }, "skipped" => lines.count(&:skip), "checksum" => Recording.checksum(lines.map(&:text).join) }
  end,
}

# Another Ruby may word an error another way, and the records name the Ruby that wrote them.
# A manifest that is missing or cannot be read names none, and must not stop the recording
# that replaces it: a merge can leave one in conflict.
before = File.join(ROOT, "spec/recorded/liquid-spec/manifest.json")
ruby = begin
  JSON.parse(File.read(before))["ruby"]
rescue StandardError
  nil
end
if ruby && ruby != RUBY_VERSION
  warn "record: this is Ruby #{RUBY_VERSION} and spec/recorded was written by Ruby #{ruby}: the records " \
    "differ at least in that name, and their diff shows whether an answer differs too"
end

FileUtils.rm_rf([File.join(OUT, "liquid-spec"), File.join(OUT, "scoring.jsonl")])
files.each do |file, lines|
  path = File.join(OUT, "liquid-spec", file.sub(/\.yml\z/, ".jsonl"))
  FileUtils.mkdir_p(File.dirname(path))
  File.binwrite(path, lines.map(&:text).join)
end
File.binwrite(File.join(OUT, "liquid-spec/manifest.json"), JSON.pretty_generate(manifest) << "\n")
FileUtils.cp(File.join(gem_root, "LICENSE.txt"), File.join(OUT, "liquid-spec/LICENSE.txt"))
File.binwrite(File.join(OUT, "scoring.jsonl"), scoring)
warn "recorded #{recorded["run"]} specs and #{recorded["skipped"]} skipped ones from #{files.size} files, to be replayed with active_support off and on"
