# liquid-spec's test drops and test filters, which the spec server ports.
require "liquid/spec/deps/liquid_ruby"

[
  # `sort`, `min` and `max` of an Enumerable drop are Ruby's, and so is the error they raise:
  # it names the two items in the order Ruby compared them.
  { t: "{{ d.sort | join: ',' }}|{{ d.min }}|{{ d.max }}", env: { "d" => ArrayDrop.new([3, 1, 2]) } },
  { t: "{{ d.sort }}", env: { "d" => ArrayDrop.new(["a", 1, 2]) } },
  { t: "{{ d.sort }}", env: { "d" => ArrayDrop.new([1, :a]) } },
  { t: "{{ d.max }}", env: { "d" => ArrayDrop.new([1, nil]) } },

  # The `json` test filter writes the digits `Float#to_s` writes, the even one of a tie.
  { t: "{{ x | json }}|{{ x }}", env: { "x" => 999999999999996.25 } },
]
