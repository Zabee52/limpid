# What becomes of an error raised while a filter runs, whatever the filter.
day = Date.new(2024, 2, 29)
noon = Time.utc(2024, 2, 29, 13, 5, 9)
nan = Float::NAN
unordered = -> { { "l" => [ArrayDrop.new([1, "a"]), ArrayDrop.new([1, "a"])] } }
loader = -> { { "l" => [LoaderDrop.new([1])] } }
[
  # Ruby's own ArgumentError is Liquid's argument error once it leaves a filter, and prints its
  # message: the strainer rescues it around every filter. A Date against a NaN raises it from
  # the comparison, in each filter that compares, and so does a Time with ActiveSupport, which
  # gives it Date's comparison. In plain Ruby a Time has no order with a number: `sort` raises
  # `cannot sort values of incompatible types`, and a filter that asks `==` finds no match.
  { t: "{{ l | sort | size }}", env: { "l" => [day, nan] } },
  { t: "{{ l | sort | size }}", env: { "l" => [noon, nan] } },
  { t: "{{ l | sort | size }}", env: { "l" => [nan, day] } },
  { t: "{{ l | sort: 'at' | size }}", env: { "l" => [{ "at" => day }, { "at" => nan }] } },
  { t: "{{ l | sort: 'at' | size }}", env: { "l" => [{ "at" => noon }, { "at" => nan }] } },
  { t: "{{ l | where: 'at', nan | size }}", env: { "l" => [{ "at" => day }], "nan" => nan } },
  { t: "{{ l | where: 'at', day | size }}", env: { "l" => [{ "at" => nan }], "day" => day } },
  { t: "{{ l | find: 'at', nan }}", env: { "l" => [{ "at" => day }], "nan" => nan } },
  { t: "{{ l | find_index: 'at', nan }}", env: { "l" => [{ "at" => noon }], "nan" => nan } },
  { t: "{{ l | has: 'at', nan }}", env: { "l" => [{ "at" => day }], "nan" => nan } },
  { t: "{{ l | reject: 'at', nan | size }}", env: { "l" => [{ "at" => noon }], "nan" => nan } },

  # A tag that runs a filter is no different from `{{ }}`, nor is a partial.
  { t: "{% assign x = l | sort %}[{{ x }}]|{% echo l | sort %}", env: { "l" => [noon, nan] } },
  { t: "{% capture c %}{{ l | sort }}{% endcapture %}[{{ c }}]|{% liquid\n echo l | sort\n%}", env: { "l" => [day, nan] } },
  { t: "{% render 'p', l: l %}|{% include 'p' %}", env: { "l" => [day, nan] }, fs: { "p" => "{{ l | sort }}" } },

  # The error is any ArgumentError, whatever raised it while the filter ran: a method of a
  # drop that a filter calls for a property, which sorts what has no order or takes arguments.
  { t: "{{ l | map: 'sort' }}|{{ l | map: 'max' }}|{{ l | where: 'sort' | size }}|{{ l | sort: 'min' | size }}", env: unordered },
  { t: "{{ l | map: 'load_slice' }}|{{ l | sum: 'load_slice' }}|{{ l | find: 'load_slice', 1 }}", env: loader },
  { t: "{{ l | uniq: 'load_slice' | size }}|{{ l | compact: 'load_slice' | size }}", env: loader },

  # Nothing rescues it outside a filter: the same method read by name is `internal`, and so
  # is a Date against the NaN in `contains` and `case`, with ActiveSupport and without.
  { t: "{{ l.first.sort }}|{% for d in l %}{{ d.min }}{% endfor %}", env: unordered },
  { t: "{{ l.first.load_slice }}|{{ l.first.load_slice | upcase }}|{{ 'a' | append: l.first.load_slice }}", env: loader },
  { t: "{% if l contains nan %}y{% else %}n{% endif %}|{% case day %}{% when nan %}y{% else %}n{% endcase %}", env: { "l" => [day], "day" => day, "nan" => nan } },

  # An error of another class of Ruby's stays `internal` inside a filter, and a Liquid error
  # stays itself.
  { t: "{{ l | map: 'runtime_error' }}|{{ l | map: 'standard_error' }}|{{ l | map: 'argument_error' }}", env: -> { { "l" => [ErrorDrop.new] } } },
  { t: "{{ 1 | fake_ruby_error_filter }}|{{ 1 | raisy }}|{{ 1.5 | round: 99999999999999999999 }}|{{ bad | rstrip }}", env: { "bad" => "\xffa" } },
]
