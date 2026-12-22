#!/usr/bin/env ruby
# frozen_string_literal: true

# Lets liquid-spec drive limpid over JSON-RPC. The protocol is in `liquid-spec docs json-rpc-protocol`.
#
# The settings below match liquid-spec's own adapter for Ruby Liquid (examples/liquid_ruby.rb), so
# limpid is judged on every spec the reference implementation runs. A feature goes in
# `missing_features` only when Ruby Liquid's adapter leaves it out too.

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

DEFAULT_COMMAND = File.expand_path("../target/debug/limpid-spec-server", __dir__)
DEFAULT_TIMEOUT = 2  # seconds - increase if your server needs more time

LiquidSpec.setup do |ctx|
  require "liquid"
  require "liquid/spec/json_rpc/adapter"

  # CLI --command flag overrides DEFAULT_COMMAND
  command = LiquidSpec.cli_options[:command] || DEFAULT_COMMAND
  timeout = LiquidSpec.cli_options[:timeout]&.to_i || DEFAULT_TIMEOUT

  ctx[:adapter] = Liquid::Spec::JsonRpc::Adapter.new(command, timeout: timeout)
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
