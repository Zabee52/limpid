# frozen_string_literal: true

# Renders templates with Ruby Liquid and with limpid, the way the specs run them: in both parse
# modes (strict2, strict) and both render modes (inline, raise), with line numbers. Prints the
# cases whose output, error class or error message differ. Run it through scripts/versus.
#
# The reference is plain Ruby Liquid, and limpid renders with its defaults. With the argument
# `--active-support` the reference has loaded ActiveSupport and limpid renders with
# `RenderOptions::active_support` on. The last line names the reference that answered.
#
# An argument is a template, or the path of a Ruby file whose value is an array of cases. A case
# is a template string or a hash:
#   { t: "{% render 'a' %}{{ x }}", env: { "x" => 1 }, fs: { "a" => "A" },
#     limits: { render_score_limit: 50 }, now: Time.utc(2024, 1, 1, 0, 1, 58) }
# `env` may be a lambda that returns the hash, for data Marshal cannot copy: each render calls it.
# `now` is the present for both sides, as the specs freeze it: Ruby's `Time.now`, and the
# `current_time` register limpid's clock is set from. Its zone is the zone limpid renders in, so
# run with `TZ=UTC` (or the zone of `now`) for Ruby to render in the same one.
#
# A file in a directory named `active_support_only` holds cases whose data only a Ruby with
# ActiveSupport can build. It is refused without `--active-support`.
#
# With `--record DIR` nothing is compared and no server runs: the reference's answers are
# written down. The arguments are then files of spec/cases and nothing else. Each becomes one
# file under DIR/cases/plain, or under DIR/cases/active_support with `--active-support`: a
# line that names the case file, the reference and what the recording was made from, then for
# each case the request limpid would be sent and the reference's answer in the four modes.
# scripts/record runs it for each reference.

require "bundler/setup"
require "liquid"
# Which Ruby answers. Without the flag it is the `liquid` gem and nothing else, which is what
# limpid renders by default. With it the reference has loaded ActiveSupport, as liquid-spec's
# own adapter for Ruby Liquid does (examples/liquid_ruby.rb), and limpid renders with
# `RenderOptions::active_support` on.
active_support = !ARGV.delete("--active-support").nil?
record_at = ARGV.index("--record")
record_to = record_at && (ARGV.slice!(record_at, 2)[1] || abort("versus: --record needs the directory to write to"))
# A Time that a case builds in the local zone crosses the wire in that zone, and a recording
# must not depend on where it is made.
ENV["TZ"] = "UTC" if record_to
require "active_support/all" if active_support
require "json"
require "liquid/spec/cli/adapter_dsl"
require "liquid/spec/json_rpc/adapter"
require "liquid/spec/lazy_spec"
# liquid-spec's runner loads its test drops and test filters once the adapter is set up
# (AdapterRunner#ensure_setup!), so the reference of a spec has them, and this one has them too:
# `json` and its relatives are filters on both sides, and a case can name `ToSDrop`.
require "liquid/spec/deps/liquid_ruby"

# The reference is the one that was asked for, after the requires and again after the last
# render: a library that loads ActiveSupport on the way would turn the plain reference into the
# other one without a word.
as_asked = lambda do
  loaded = !defined?(ActiveSupport).nil? || "".respond_to?(:blank?)
  next if loaded == active_support

  abort "versus: the reference has #{loaded ? "loaded" : "not loaded"} ActiveSupport, and the run asked for the opposite"
end
as_asked.call

root = File.expand_path("..", __dir__)
load File.join(root, "spec/adapter.rb")
if record_to
  # From here on an adapter's requests are kept instead of sent, and no server is started.
  require_relative "recording"
  Recording.start(root)
end
server = File.join(ENV.fetch("CARGO_TARGET_DIR", File.join(root, "target")), "debug/limpid-spec-server")
adapter = LimpidWire.adapter_class.new(server, timeout: 10)
adapter.start

verbose = ARGV.delete("-v")
cases_in = lambda do |path|
  # Data only a Ruby with ActiveSupport can build, such as a SafeBuffer: plain Ruby would be
  # answering about other data.
  if !active_support && File.basename(File.dirname(File.expand_path(path))) == "active_support_only"
    abort "versus: #{path} holds cases only a Ruby with ActiveSupport can be asked: add --active-support"
  end
  eval(File.read(path), binding, path) # rubocop:disable Security/Eval
end
# A recording reads its files itself, each of them twice.
cases = record_to ? [] : ARGV.flat_map { |arg| File.file?(arg) ? cases_in.call(arg) : [arg] }
abort "usage: scripts/versus [--active-support] [-v] TEMPLATE|CASES.rb ..." if cases.empty? && !record_to

def at(now)
  return yield unless now

  real = Time.method(:now)
  Time.define_singleton_method(:now) { now }
  begin
    yield
  ensure
    Time.define_singleton_method(:now, real)
  end
end

# Fresh data for one render, so that a drop that counts its calls starts from nothing.
def environment(kase)
  kase[:env].respond_to?(:call) ? kase[:env].call : Marshal.load(Marshal.dump(kase[:env] || {}))
end

def reference(kase, mode, raise_mode, files)
  template = Liquid::Template.parse(kase[:t], line_numbers: true, error_mode: mode)
  limits = kase[:limits] && Liquid::ResourceLimits.new({}).tap do |l|
    kase[:limits].each { |key, value| l.send(:"#{key}=", value) }
  end
  context = Liquid::Context.build(
    static_environments: environment(kase),
    registers: Liquid::Registers.new(files ? { file_system: files } : {}),
    rethrow_errors: raise_mode,
    resource_limits: limits,
  )
  at(kase[:now]) { template.render(context) }
rescue Exception => e # rubocop:disable Lint/RescueException
  "RAISED #{e.class.name}: #{e.message}"
end

def limpid(adapter, kase, mode, raise_mode, files, active_support)
  options = { line_numbers: true, error_mode: mode }
  options[:file_system] = files if files
  id = adapter.compile(kase[:t], options)
  render_options = { strict_errors: raise_mode, registers: (files ? { file_system: files } : {}), active_support: active_support }
  render_options[:resource_limits] = kase[:limits] if kase[:limits]
  render_options[:registers][:current_time] = kase[:now] if kase[:now]
  adapter.render(id, environment(kase), render_options)
rescue Exception => e # rubocop:disable Lint/RescueException
  "RAISED #{e.class.name}: #{e.message}"
end

answered_by = active_support ? "Ruby Liquid #{Liquid::VERSION} with ActiveSupport #{ActiveSupport::VERSION::STRING}" : "plain Ruby Liquid #{Liquid::VERSION}"

# One case as a record holds it: the request `limpid` sends, less the three option values that
# are the mode and the setting, and the string `reference` answers in each of the four modes,
# in the order they are asked in. The request must be the same in the four modes.
def record_of(adapter, kase, active_support, where)
  kase = { t: kase } if kase.is_a?(String)
  requests = []
  answers = []
  [:strict2, :strict].each do |mode|
    [false, true].each do |raise_mode|
      files = kase[:fs] && Liquid::Spec::LazySpec::SimpleFileSystem.new(kase[:fs])
      answers << Recording.text(reference(kase, mode, raise_mode, files))
      Recording.sent.clear
      canned = limpid(adapter, kase, mode, raise_mode, files, active_support)
      unless canned == "" && Recording.sent.map(&:first) == ["compile", "render"]
        abort "record: #{where}: the adapter did not send one compile and one render: #{canned}"
      end
      (_, compile), (_, render) = Recording.sent
      requests << {
        "compile" => compile.merge("options" => compile["options"].except("error_mode")),
        "render" => render.except("template_id").merge("options" => render["options"].except("strict_errors", "active_support")),
      }
    end
  end
  unless requests.map { |request| JSON.generate(request) }.uniq.size == 1
    abort "record: #{where}: its data differs from one render to the next, so one request cannot stand for the four modes"
  end
  Recording.line(requests.first.merge("answers" => answers))
end

# The record of one case file, and where it goes under the reference's directory. The file is
# read and asked twice, the second time as if more than a year later, and must say the same
# both times. An answer or data that follows the clock, or that holds what every process
# makes anew, would be another at the next recording.
def record_file(arg, root, cases_in, adapter, active_support, answered_by)
  # `scripts/versus` renders an argument that is no file as a template, and a wrong path must
  # not be recorded as a case.
  abort "record: #{arg} is not a file, and only the cases of a file are recorded" unless File.file?(arg)
  held = "#{File.realpath(root)}/spec/cases/"
  path = File.realpath(arg)
  abort "record: #{arg} is not under spec/cases, where the case file of a record is looked for" unless path.start_with?(held)
  name = path.delete_prefix(held)

  first, again = [nil, Time.now + (400 * 86_400) + (13 * 3600) + (17 * 60) + 29].map do |now|
    at(now) do
      cases = cases_in.call(arg)
      abort "record: #{arg} is not a file of cases: its value is no Array but #{cases.inspect}" unless cases.is_a?(Array)
      cases.each_with_index.map { |kase, index| record_of(adapter, kase, active_support, "#{arg}##{index}") }
    end
  end
  differs = (0...[first.size, again.size].max).find { |index| first[index] != again[index] }
  if differs
    abort "record: #{arg}##{differs}: asked again as if 400 days later, Ruby answers another thing or the case holds other data, " \
      "so it cannot be recorded. An answer that follows the clock needs `now:`, and one that holds an object's address or " \
      "a random draw cannot be a case.\n  first: #{first[differs]}  again: #{again[differs]}"
  end

  header = {
    "source" => "spec/cases/#{name}",
    "source_checksum" => Recording.checksum(File.binread(path)),
    "inputs_checksum" => Recording.made_from(root),
    "reference" => answered_by,
    "active_support" => active_support,
    "ruby" => RUBY_VERSION,
    "cases" => first.size,
    "checksum" => Recording.checksum(first.join),
  }
  [name.sub(/\.rb\z/, ".jsonl"), Recording.line(header) + first.join]
end

if record_to
  abort "record: no file of cases was given" if ARGV.empty?
  written = ARGV.map { |arg| record_file(arg, root, cases_in, adapter, active_support, answered_by) }
  as_asked.call
  # The directory is written whole, so that a case file that is gone leaves no record behind.
  directory = File.join(record_to, "cases", active_support ? "active_support" : "plain")
  FileUtils.rm_rf(directory)
  written.each do |name, record|
    FileUtils.mkdir_p(File.dirname(File.join(directory, name)))
    File.binwrite(File.join(directory, name), record)
  end
  warn "recorded #{written.sum { |_, record| record.count("\n") - 1 }} cases in four modes each, answered by #{answered_by}"
  exit
end

differences = 0
cases.each do |kase|
  kase = { t: kase } if kase.is_a?(String)
  [:strict2, :strict].each do |mode|
    [false, true].each do |raise_mode|
      files = kase[:fs] && Liquid::Spec::LazySpec::SimpleFileSystem.new(kase[:fs])
      expected = reference(kase, mode, raise_mode, files)
      actual = limpid(adapter, kase, mode, raise_mode, files, active_support)
      same = expected == actual
      differences += 1 unless same
      next if same && !verbose

      puts "#{same ? "same" : "DIFF"} [#{mode}#{raise_mode ? " raise" : ""}] #{kase[:t].inspect}"
      puts "   ruby:   #{expected.inspect}"
      puts "   limpid: #{actual.inspect}" unless same
    end
  end
end
as_asked.call
puts "#{differences} differences in #{cases.size} cases against #{answered_by}"
adapter.shutdown
exit(differences.zero? ? 0 : 1)
