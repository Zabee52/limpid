# frozen_string_literal: true

# The work behind scripts/queue: joins spec/known_failures.txt with liquid-spec's own spec files.

require "liquid"
require "liquid/spec"

list = ARGV.shift
known = File.readlines(list, chomp: true).reject { |line| line.empty? || line.start_with?("#") }.to_set

wanted = { tags: [], filters: [], matches: [] }
names_only = summary = false
until ARGV.empty?
  case (arg = ARGV.shift)
  when "--tag" then wanted[:tags] << ARGV.shift
  when "--filter" then wanted[:filters] << ARGV.shift
  when "--match" then wanted[:matches] << Regexp.new(ARGV.shift)
  when "--names" then names_only = true
  when "--summary" then summary = true
  else abort("unknown option #{arg}")
  end
end

def sources(spec)
  files = spec.raw_filesystem.is_a?(Hash) ? spec.raw_filesystem.values : []
  ([spec.template] + files).map(&:to_s).join("\n").scrub("?")
end

def tags_of(text)
  text.scan(/\{%-?\s*(\w+|#)/).flatten.reject { |t| t.start_with?("end") }.uniq
end

def filters_of(text)
  text.scan(/\|\s*([a-z_0-9]+)/).flatten.uniq
end

failing = Liquid::Spec::SpecLoader.load_all(suite: :all).select { |spec| known.include?(spec.name) }
failing = failing.uniq { |spec| [spec.name, spec.source_file, spec.line_number] }

selected = failing.select do |spec|
  text = sources(spec)
  where = "#{spec.name}\n#{spec.source_file}\n#{text}"
  (wanted[:tags] - tags_of(text)).empty? &&
    (wanted[:filters] - filters_of(text)).empty? &&
    wanted[:matches].all? { |regex| where.match?(regex) }
end
selected.sort_by! { |spec| [spec.complexity || 1000, spec.name] }

if summary
  count = ->(of) { selected.flat_map { |spec| send(of, sources(spec)) }.tally.sort_by { |_, n| -n } }
  puts "#{selected.size} failing specs"
  puts "by file:"
  selected.map { |spec| spec.source_file.to_s.split("/specs/").last }.tally.sort_by { |_, n| -n }
    .each { |file, n| puts format("  %5d  %s", n, file) }
  puts "by tag used:"
  count.call(:tags_of).each { |name, n| puts format("  %5d  %s", n, name) }
  puts "by filter used:"
  count.call(:filters_of).each { |name, n| puts format("  %5d  %s", n, name) }
elsif names_only
  puts selected.map(&:name)
else
  selected.each do |spec|
    file = spec.source_file.to_s.split("/specs/").last
    template = spec.template.to_s.scrub("?").gsub("\n", "\\n")
    template = "#{template[0, 117]}..." if template.size > 120
    puts format("%4d  %s  (%s:%s)\n      %s", spec.complexity || 1000, spec.name, file, spec.line_number, template)
  end
  puts "#{selected.size} failing specs"
end
