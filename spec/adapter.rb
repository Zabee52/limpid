#!/usr/bin/env ruby
# frozen_string_literal: true

# Lets liquid-spec drive limpid over JSON-RPC. The protocol is in `liquid-spec docs json-rpc-protocol`.
#
# The settings below match liquid-spec's own adapter for Ruby Liquid (examples/liquid_ruby.rb), so
# limpid is judged on every spec the reference implementation runs. A feature goes in
# `missing_features` only when Ruby Liquid's adapter leaves it out too.
#
# liquid-spec's stock JSON transport replaces bytes that are not UTF-8, turns hash keys into
# strings and sends Ruby's `inspect` text for typed hashes. So values cross the pipe in the typed
# form of LimpidWire, which `crates/spec-server/src/wire.rs` documents and reads, and errors come
# back with the class Ruby Liquid would raise.
#
# The adapter does not load ActiveSupport. Whether the engine renders with
# `RenderOptions::active_support` on is one key of a render's options on the wire:
# `scripts/spec --active-support` turns it on for a spec run, and spec/versus.rb names it on
# every render.

require "date"
require "time"
require "liquid/spec/cli/adapter_dsl"

# `--json` raises when a failing spec holds bytes that are not UTF-8, so those bytes become `?`.
module ScrubRunJson
  def run_entry_json(entry)
    scrub = lambda do |value|
      case value
      when String then value.dup.force_encoding(Encoding::UTF_8).scrub("?")
      when Hash then value.to_h { |k, v| [scrub.call(k), scrub.call(v)] }
      when Array then value.map(&scrub)
      else value
      end
    end
    scrub.call(super)
  end
end
Liquid::Spec::CLI::Runner.singleton_class.prepend(ScrubRunJson) if defined?(Liquid::Spec::CLI::Runner)

# The typed wire format, as `crates/spec-server/src/wire.rs` reads it.
module LimpidWire
  MARK = "_ruby_type"
  INT64 = (-(2**63)..(2**63 - 1))

  # The exceptions the server reports, raised under the class name Ruby Liquid would use: the
  # runner judges an error by that name and by its message.
  ERROR_CLASSES = Hash.new do |classes, name|
    classes[name] = Class.new(StandardError) do
      define_singleton_method(:name) { name }
      define_singleton_method(:to_s) { name }
      define_singleton_method(:inspect) { name }
    end
  end

  module_function

  # Whether a spec run renders with `RenderOptions::active_support` on. `scripts/spec
  # --active-support` sets the variable. A render that names the option itself, as
  # spec/versus.rb does, does not look here.
  def active_support?
    case ENV["LIMPID_ACTIVE_SUPPORT"]
    when nil, "", "0" then false
    when "1" then true
    else abort "LIMPID_ACTIVE_SUPPORT is #{ENV["LIMPID_ACTIVE_SUPPORT"].inspect}: 1 turns active_support on, 0 or nothing leaves it off"
    end
  end

  def wrap(obj, seen = {}.compare_by_identity)
    case obj
    when nil, true, false then obj
    when Integer then INT64.cover?(obj) ? obj : { MARK => "Integer", "value" => obj.to_s }
    when Float then obj.finite? ? obj : { MARK => "Float", "value" => obj.to_s }
    when Symbol then { MARK => "Symbol", "value" => string(obj.to_s.force_encoding(Encoding::UTF_8)) }
    when String then obj.instance_of?(String) ? string(obj) : object(obj, seen, string(String.new(obj)))
    when Hash
      nested(obj, seen) do
        hash = { MARK => "Hash", "pairs" => obj.map { |key, value| [wrap(key, seen), wrap(value, seen)] } }
        obj.instance_of?(Hash) ? hash : object(obj, seen, hash)
      end
    when Array
      nested(obj, seen) do
        items = obj.map { |value| wrap(value, seen) }
        obj.instance_of?(Array) ? items : object(obj, seen, items)
      end
    when Range
      { MARK => "Range", "begin" => wrap(obj.begin, seen), "end" => wrap(obj.end, seen), "exclude_end" => obj.exclude_end? }
    when Time then { MARK => "Time", "iso8601" => obj.iso8601(9), "utc_offset" => obj.utc_offset, "zone" => obj.zone }
    when Date then { MARK => "Date", "iso8601" => obj.iso8601 }
    when Module then { MARK => "Class", "name" => obj.name.to_s }
    else
      if defined?(BigDecimal) && obj.is_a?(BigDecimal)
        # ActiveSupport makes "F" the default of `to_s`, so both notations are asked for by name.
        { MARK => "BigDecimal", "value" => obj.to_s("E"), "plain" => obj.to_s("F") }
      else
        nested(obj, seen) { object(obj, seen) }
      end
    end
  end

  # A structure that holds itself cannot cross as JSON: the inner reference is marked, with how
  # many arrays, hashes and objects up from it the structure is, 1 for the one it stands in.
  def nested(obj, seen)
    return { MARK => "Circular", "up" => seen.size - seen.keys.index { |open| open.equal?(obj) } } if seen.key?(obj)

    seen[obj] = true
    begin
      yield
    ensure
      seen.delete(obj)
    end
  end

  def string(str)
    return str if str.encoding == Encoding::UTF_8 && str.valid_encoding?

    { MARK => "String", "base64" => [str].pack("m0"), "encoding" => str.encoding.name }
  end

  # Any other object: its class and instance variables, and for a subclass of String, Array or
  # Hash the plain value underneath. `crates/spec-server/src/drops.rs` rebuilds it.
  def object(obj, seen, base = nil)
    ivars = obj.instance_variables.reject { |name| name == :@context }.map do |name|
      [name.to_s.delete_prefix("@"), wrap(obj.instance_variable_get(name), seen)]
    end
    marker = { MARK => "Object", "class" => obj.class.name.to_s, "ivars" => ivars }
    marker["base"] = base unless base.nil?
    marker
  end

  # A spec's partials, with its wording for a missing one under the key the spec files use.
  def files(file_system)
    templates = file_system.respond_to?(:to_h) ? file_system.to_h : {}
    message = file_system.instance_variable_get(:@error_message)
    templates = templates.merge("_error-message" => message) if message
    wrap(templates)
  end

  # The file system travels with compile, and a template factory only as the fact that there is one.
  def registers(registers)
    registers.each_with_object({}) do |(key, value), wire|
      case key.to_s
      when "file_system" then next
      when "template_factory" then wire["template_factory"] = true
      when "current_time" then wire["current_time"] = value.is_a?(Time) ? value.iso8601(9) : value.to_s
      else wire[key.to_s] = wrap(value)
      end
    end
  end

  def output(result)
    return result["output"] || "" unless result.key?("output_base64")

    result["output_base64"].unpack1("m").force_encoding(result["encoding"] || Encoding::BINARY)
  end

  def raise_error(error)
    raise ERROR_CLASSES[error["class"] || "Liquid::Error"], error["message"].to_s
  end

  # Defined on first use, once liquid-spec's JSON-RPC adapter is loaded.
  def adapter_class
    @adapter_class ||= Class.new(Liquid::Spec::JsonRpc::Adapter) do
      def compile(source, options = {})
        wire_options = {}
        mode = options[:error_mode] || options["error_mode"]
        wire_options["error_mode"] = mode.to_s if mode
        wire_options["line_numbers"] = true if options[:line_numbers] || options["line_numbers"]
        params = { "template" => LimpidWire.wrap(source), "options" => wire_options }
        file_system = options[:file_system] || options["file_system"]
        params["filesystem"] = LimpidWire.files(file_system) if file_system

        result = request("compile", params)
        LimpidWire.raise_error(result["error"]) if result["error"]
        result["template_id"]
      end

      def render(template_id, environment, options = {})
        wire_options = {}
        strict = options.key?(:strict_errors) ? options[:strict_errors] : options["strict_errors"]
        wire_options["strict_errors"] = !!strict unless strict.nil?
        limits = options[:resource_limits] || options["resource_limits"]
        wire_options["resource_limits"] = limits.to_h { |name, limit| [name.to_s, limit] } if limits
        registers = options[:registers] || options["registers"]
        wire_options["registers"] = LimpidWire.registers(registers) if registers
        on = options.key?(:active_support) ? options[:active_support] : LimpidWire.active_support?
        wire_options["active_support"] = true if on
        params = { "template_id" => template_id, "environment" => LimpidWire.wrap(environment), "options" => wire_options }

        result = request("render", params)
        LimpidWire.raise_error(result["error"]) if result["error"]
        LimpidWire.output(result)
      end

      private

      def request(method, params)
        @subprocess.initialize! unless @subprocess.running?
        response = @subprocess.send_request(method, params)
        raise_protocol_error(response) if Liquid::Spec::JsonRpc::Protocol.error?(response)
        response["result"] || {}
      rescue Liquid::Spec::JsonRpc::SubprocessError => e
        raise Liquid::Spec::JsonRpc::SubprocessError, wrap_with_spec_context(e.message)
      end
    end
  end
end

DEFAULT_COMMAND = File.expand_path("../target/debug/limpid-spec-server", __dir__)
DEFAULT_TIMEOUT = 2  # seconds - increase if your server needs more time

LiquidSpec.setup do |ctx|
  require "liquid"
  require "liquid/spec/json_rpc/adapter"

  # CLI --command flag overrides DEFAULT_COMMAND
  command = LiquidSpec.cli_options[:command] || DEFAULT_COMMAND
  timeout = LiquidSpec.cli_options[:timeout]&.to_i || DEFAULT_TIMEOUT

  # The score is the same with the option off and on, so the run says which one it sends. The
  # line goes to stderr, which leaves the output of `--json` as it is.
  warn "limpid: active_support #{LimpidWire.active_support? ? "on" : "off"}"

  ctx[:adapter] = LimpidWire.adapter_class.new(command, timeout: timeout)
  ctx[:adapter].start

  # Features reported by the subprocess are informational. Spec
  # selection is controlled by config.missing_features below.
  ctx[:features] = ctx[:adapter].features

  at_exit { ctx[:adapter]&.shutdown }
end

LiquidSpec.configure do |config|
  config.error_modes = [:strict2, :strict]
  config.render_error_modes = [:raise, :inline]
  config.missing_features = [
    :self_environment_shadowing,
    :drop_class_output,
    :shopify_tags,
    :shopify_objects,
    :shopify_filters,
    :shopify_includes,
    :shopify_blank,
    :shopify_error_handling,
    :shopify_error_format,
    :shopify_string_access,
    :range_resource_limits,
    :strict2_blank_body_errors,
  ]
end

LiquidSpec.compile do |ctx, source, options|
  ctx[:adapter].spec_context = ctx
  ctx[:template_id] = ctx[:adapter].compile(source, options)
end

# Render errors are raised by default (strict_errors: true). Only specs
# that opt into render_errors set strict_errors to false.
LiquidSpec.render do |ctx, assigns, options|
  ctx[:adapter].spec_context = ctx
  ctx[:adapter].render(ctx[:template_id], assigns, options)
end
