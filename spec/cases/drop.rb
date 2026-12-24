# liquid-spec's test drops and test filters, which the spec server ports.

[
  # `sort`, `min` and `max` of an Enumerable drop are Ruby's, and so is the error they raise:
  # it names the two items in the order Ruby compared them.
  { t: "{{ d.sort | join: ',' }}|{{ d.min }}|{{ d.max }}", env: { "d" => ArrayDrop.new([3, 1, 2]) } },
  { t: "{{ d.sort }}", env: { "d" => ArrayDrop.new(["a", 1, 2]) } },
  { t: "{{ d.sort }}", env: { "d" => ArrayDrop.new([1, :a]) } },
  { t: "{{ d.max }}", env: { "d" => ArrayDrop.new([1, nil]) } },

  # The `json` test filter writes the digits `Float#to_s` writes, the even one of a tie.
  { t: "{{ x | json }}|{{ x }}", env: { "x" => 999999999999996.25 } },

  # It is `to_json`. The json gem's refuses a float that is not finite, with
  # `JSON::GeneratorError`, and writes a BigDecimal as Ruby's `to_s`, `0.1e31`. ActiveSupport's
  # escapes `<`, `>`, `&` and the two Unicode line separators, and writes a float that is not
  # finite as null, a BigDecimal in its plain notation, and an object that is no drop as the
  # hash of its instance variables.
  { t: "{{ x | json }}", env: { "x" => ["<a>&\u2028\u2029", Float::NAN, -Float::INFINITY, BigDecimal("2"), FakeDropObject.new] } },
  { t: "{{ x | json }}|{{ y | json }}|{{ 1.0 | divided_by: 0 | json }}", env: { "x" => BigDecimal("1e30"), "y" => BigDecimal("NaN") } },
  # What the json gem does not refuse it writes as it is: the five characters, and a BigDecimal
  # inside the data as the string of Ruby's `to_s`, `"0.2e1"` and `"NaN"`. ActiveSupport's
  # writes that string in plain notation, `"2.0"`, and null for one that is not finite.
  { t: "{{ x | json }}", env: { "x" => ["<a>&\u2028\u2029", BigDecimal("2"), BigDecimal("NaN")] } },
  # A Time has `to_a` and a Date is its text. As a key each is its `to_s`.
  { t: "{{ x | json }}", env: { "x" => [Time.utc(2024, 2, 29, 13, 5, 9), Date.new(2024, 2, 29), { Time.utc(2024, 2, 29) => 1, Date.new(2024, 2, 29) => 2 }] } },
  # Two keys written as one string are the json gem's error, which shows the hash as Ruby
  # inspects it, and so is a string that is not text.
  { t: "{{ x | json }}", env: { "x" => { 1 => "a", "1" => "b" } } },
  { t: "{{ x | json }}", env: { "x" => { "k" => { :a => 1, "a" => [:b, Time.utc(2024, 2, 29)] } } } },
  { t: "{{ x | json }}", env: { "x" => "a\xffb".dup.force_encoding("US-ASCII") } },

  # A test filter that interpolates a BigDecimal writes its `to_s`: the scientific notation,
  # `0.15e1`, which ActiveSupport makes the plain one, `1.5`. One that inspects it writes the
  # scientific one either way.
  { t: "{{ x | asset_url }}|{{ 'a' | args_to_s: h }}", env: { "x" => BigDecimal("1.5"), "h" => { "k" => BigDecimal("1.5") } } },

  # `html_safe?` is ActiveSupport's: false for a string, true for a number, false for nil. In
  # plain Ruby nothing here has the method, and each call raises `NoMethodError`.
  { t: "{{ 'a' | html_safe_in_ruby? }}{{ 1 | html_safe_in_ruby? }}{{ nil | html_safe_in_ruby? }}" },
]
