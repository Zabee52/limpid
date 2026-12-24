# Conditions: `<` and its relatives, `==`, `contains`, `blank`.
noon = Time.utc(2024, 2, 29, 12)
day = Date.new(2024, 2, 29)
[
  # A Time and a Date are Comparable: ordered against a value they have no order with they
  # raise, where nil, an array or a drop makes the condition false. A Date has an order with a
  # number, read as an astronomical Julian day, and a number has none with a Date or a Time.
  # In plain Ruby a Time has an order with a Time alone: against a number or a Date it raises
  # `comparison of Time with 5 failed`, and a Date raises against a Time. ActiveSupport gives
  # a Time the order a Date has with a number, and gives a Time and a Date one with each
  # other, where the Date's day starts at midnight UTC.
  { t: "{% if t < 5 %}y{% else %}n{% endif %}", env: { "t" => noon } },
  { t: "{% if 5 < t %}y{% else %}n{% endif %}", env: { "t" => noon } },
  { t: "{% if t > 'a' %}y{% else %}n{% endif %}", env: { "t" => noon } },
  { t: "{% if t >= 1.5 %}y{% endif %}{% if t < big %}y{% endif %}", env: { "t" => noon, "big" => 2**70 } },
  { t: "{% if t < d %}y{% else %}n{% endif %}", env: { "t" => noon, "d" => day } },
  { t: "{% if d < t %}y{% else %}n{% endif %}", env: { "t" => noon, "d" => day } },
  { t: "{% if d > 'a' %}y{% else %}n{% endif %}", env: { "d" => day } },
  { t: "{% if t > nope %}y{% else %}n{% endif %}{% if t < list %}y{% else %}n{% endif %}", env: { "t" => noon, "list" => [1] } },
  # In plain Ruby a Time equals a Time alone: against a Date or a number `==`, `case` and
  # `contains` find no match and raise nothing. With ActiveSupport a Time's `==` is its `<=>`:
  # it equals the Date and the number it is level with, and a float as near as the nearest
  # float to its day, some forty microseconds.
  { t: "{% if t == 2460370 %}y{% else %}n{% endif %}{% if 2460370 == t %}y{% else %}n{% endif %}{% if t == 2460370.5 %}y{% else %}n{% endif %}", env: { "t" => noon } },
  { t: "{% if t == d %}y{% else %}n{% endif %}{% if d == t %}y{% else %}n{% endif %}{% if d >= t %}y{% else %}n{% endif %}", env: { "t" => Time.new(2024, 2, 29, 9, 0, 0, "+09:00"), "d" => day } },
  { t: "{% if t == f %}y{% else %}n{% endif %}{% if u > f %}y{% else %}n{% endif %}", env: { "t" => Time.utc(2024, 2, 29, 13, 5, 9), "u" => Time.at(1709211909, 500_000_000, :nsec), "f" => 2460370.0 + (3909.0 / 86400) } },
  { t: "{% case t %}{% when d %}d{% when 2460369.5 %}half{% else %}no{% endcase %}{% if l contains d %}y{% endif %}", env: { "t" => Time.utc(2024, 2, 29), "d" => day, "l" => [Time.utc(2024, 2, 29)] } },
  # Against a NaN the comparison raises inside Ruby's Date, which names the class of its own
  # number, and only `<` and its relatives make the error Liquid's. A Time gets there with
  # ActiveSupport alone. In plain Ruby its `<` raises `comparison of Time with NaN failed`,
  # and a NaN is not equal to it.
  { t: "{% if t < nan %}y{% else %}n{% endif %}", env: { "t" => Time.utc(2024, 2, 29, 13, 5, 9), "nan" => Float::NAN } },
  { t: "{% if t < nan %}y{% else %}n{% endif %}", env: { "t" => noon, "nan" => Float::NAN } },
  { t: "{% if d == nan %}y{% else %}n{% endif %}", env: { "d" => day, "nan" => Float::NAN } },
  { t: "{% if nan == t %}y{% else %}n{% endif %}", env: { "t" => noon, "nan" => Float::NAN } },
  # A Date reads a number as an astronomical Julian day, on its left side only.
  { t: "{% if d > 5 %}y{% else %}n{% endif %}{% if d < 2460370 %}y{% else %}n{% endif %}", env: { "d" => day } },
  { t: "{% if d == 2460369.5 %}y{% else %}n{% endif %}{% if 2460369.5 == d %}y{% else %}n{% endif %}", env: { "d" => day } },
  { t: "{% if 5 < d %}y{% else %}n{% endif %}", env: { "d" => day } },
  { t: "{% if 1.5 < d %}y{% else %}n{% endif %}", env: { "d" => day } },
  # Two times are equal when they are one instant, and two dates when they are one day.
  { t: "{% if t == u %}y{% else %}n{% endif %}{% if t <= u %}y{% else %}n{% endif %}", env: { "t" => noon, "u" => Time.new(2024, 2, 29, 21, 0, 0, "+09:00") } },
  { t: "{% case d %}{% when e %}same{% else %}other{% endcase %}", env: { "d" => day, "e" => Date.new(2024, 2, 29) } },

  # Two strings of the same bytes whose encodings cannot be compared are not equal, and Ruby
  # orders them by encoding: binary, then UTF-8, then US-ASCII.
  { t: "{% if u < b %}lt{% endif %}{% if u > b %}gt{% endif %}{% if u <= b %}le{% endif %}{% if u == b %}eq{% endif %}", env: { "u" => "é", "b" => "é".b } },
  { t: "{% if u < a %}lt{% endif %}{% if u > a %}gt{% endif %}{% if u == a %}eq{% endif %}", env: { "u" => "é", "a" => "é".dup.force_encoding("US-ASCII") } },
  { t: "{% if u < b %}lt{% endif %}{% if u >= b %}ge{% endif %}{% if u == b %}eq{% endif %}", env: { "u" => "e", "b" => "e".b } },

  # `blank` in plain Ruby is Liquid's own `/\A\s*\z/`: ASCII's white space, so a no-break
  # space is not blank. With ActiveSupport it is `/\A[[:space:]]*\z/`: Unicode's white space
  # in UTF-8, which a zero-width space is not, and ASCII's in a string of bytes.
  { t: "{% if s == blank %}blank{% else %}not{% endif %}", env: { "s" => " \t\r\n\v\f" } },
  { t: "{% if s == blank %}blank{% else %}not{% endif %}", env: { "s" => "\u00a0" } },
  { t: "{% if s != blank %}not{% else %}blank{% endif %}", env: { "s" => "\u3000" } },
  { t: "{% case s %}{% when blank %}blank{% else %}not{% endcase %}", env: { "s" => " \u2028 " } },
  { t: "{% if s == blank %}blank{% else %}not{% endif %}", env: { "s" => "\u0085\u1680\u2000\u200a\u2029\u202f\u205f" } },
  { t: "{% if s == blank %}blank{% else %}not{% endif %}", env: { "s" => "\u200b" } },
  { t: "{% if s == blank %}blank{% else %}not{% endif %}", env: { "s" => "\u00a0".b } },
  # A regular expression refuses a string that is not text, and nothing makes the error Liquid's.
  { t: "{% if s == blank %}blank{% else %}not{% endif %}", env: { "s" => "a\xffb" } },
  { t: "{% if blank == s %}blank{% else %}not{% endif %}", env: { "s" => " \xff".dup.force_encoding("US-ASCII") } },
  { t: "{% if s == blank %}blank{% else %}not{% endif %}", env: { "s" => " \xff ".b } },

  # `contains` finds no needle that is not text in its encoding, unless the two encodings
  # cannot be joined, when the bytes are searched.
  { t: "{% if s contains s %}y{% else %}n{% endif %}", env: { "s" => "a\xffb" } },
  { t: "{% if s contains n %}y{% else %}n{% endif %}", env: { "s" => "a\xffb", "n" => "\xff".b } },
  { t: "{% if s contains n %}y{% else %}n{% endif %}", env: { "s" => "é\xff".b, "n" => "é" } },
  { t: "{% if s contains n %}y{% else %}n{% endif %}", env: { "s" => "abc", "n" => "\xff".dup.force_encoding("US-ASCII") } },
  { t: "{% if s contains 'b' %}y{% else %}n{% endif %}", env: { "s" => "a\xffb" } },
  { t: "{% if s contains 'aab' %}y{% endif %}{% if s contains '' %}e{% endif %}{% if s contains 'aac' %}n{% endif %}", env: { "s" => "aaabaaaabaab" } },

  # Ruby's own `Range#include?` finds no range in a range: in plain Ruby every answer here is
  # `n`. ActiveSupport's takes a range: one that does not run backwards, starts within this
  # one and does not end past it.
  { t: "{% if (1..5) contains (2..3) %}y{% else %}n{% endif %}{% if (1..5) contains (5..5) %}y{% else %}n{% endif %}{% if (1..5) contains (2..6) %}y{% else %}n{% endif %}" },
  { t: "{% if (1..5) contains (0..3) %}y{% else %}n{% endif %}{% if (1..5) contains (3..2) %}y{% else %}n{% endif %}{% if (5..1) contains (3..2) %}y{% else %}n{% endif %}" },
  { t: "{% if x contains (1..4) %}y{% else %}n{% endif %}{% if x contains (1..5) %}y{% else %}n{% endif %}{% if x contains x %}y{% else %}n{% endif %}{% if (1..4) contains x %}y{% else %}n{% endif %}{% if (1..3) contains x %}y{% else %}n{% endif %}", env: { "x" => (1...5) } },
  # With ActiveSupport an endless range is within an endless one only, and one that leaves its
  # end out does not hold one that keeps it.
  { t: "{% if (1..5) contains e %}y{% else %}n{% endif %}{% if e contains (3..9) %}y{% else %}n{% endif %}{% if e contains (1..9) %}y{% else %}n{% endif %}{% if e contains e %}y{% else %}n{% endif %}{% if e contains x %}y{% else %}n{% endif %}{% if x contains e %}y{% else %}n{% endif %}{% if x contains x %}y{% else %}n{% endif %}{% if e contains l %}y{% else %}n{% endif %}",
    env: { "e" => (2..), "x" => (2...), "l" => (1..) } },
]
