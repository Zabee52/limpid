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

require "bundler/setup"
require "liquid"
# Which Ruby answers. Without the flag it is the `liquid` gem and nothing else, which is what
# limpid renders by default. With it the reference has loaded ActiveSupport, as liquid-spec's
# own adapter for Ruby Liquid does (examples/liquid_ruby.rb), and limpid renders with
# `RenderOptions::active_support` on.
active_support = !ARGV.delete("--active-support").nil?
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
server = File.join(ENV.fetch("CARGO_TARGET_DIR", File.join(root, "target")), "debug/limpid-spec-server")
adapter = LimpidWire.adapter_class.new(server, timeout: 10)
adapter.start

verbose = ARGV.delete("-v")
cases = ARGV.flat_map do |arg|
  next [arg] unless File.file?(arg)

  # Data only a Ruby with ActiveSupport can build, such as a SafeBuffer: plain Ruby would be
  # answering about other data.
  if !active_support && File.basename(File.dirname(File.expand_path(arg))) == "active_support_only"
    abort "versus: #{arg} holds cases only a Ruby with ActiveSupport can be asked: add --active-support"
  end
  eval(File.read(arg), binding, arg) # rubocop:disable Security/Eval
end
abort "usage: scripts/versus [--active-support] [-v] TEMPLATE|CASES.rb ..." if cases.empty?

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
reference = active_support ? "Ruby Liquid #{Liquid::VERSION} with ActiveSupport #{ActiveSupport::VERSION::STRING}" : "plain Ruby Liquid #{Liquid::VERSION}"
puts "#{differences} differences in #{cases.size} cases against #{reference}"
adapter.shutdown
exit(differences.zero? ? 0 : 1)
