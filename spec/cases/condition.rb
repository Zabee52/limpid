# Conditions: `<` and its relatives, `==`, `contains`, `blank`.
noon = Time.utc(2024, 2, 29, 12)
day = Date.new(2024, 2, 29)
[
  # A Time and a Date are Comparable: ordered against a value they have no order with they
  # raise, where nil, an array or a drop makes the condition false.
  { t: "{% if t < 5 %}y{% else %}n{% endif %}", env: { "t" => noon } },
  { t: "{% if 5 < t %}y{% else %}n{% endif %}", env: { "t" => noon } },
  { t: "{% if t > 'a' %}y{% else %}n{% endif %}", env: { "t" => noon } },
  { t: "{% if t >= 1.5 %}y{% endif %}{% if t < big %}y{% endif %}", env: { "t" => noon, "big" => 2**70 } },
  { t: "{% if t < d %}y{% else %}n{% endif %}", env: { "t" => noon, "d" => day } },
  { t: "{% if d < t %}y{% else %}n{% endif %}", env: { "t" => noon, "d" => day } },
  { t: "{% if d > 'a' %}y{% else %}n{% endif %}", env: { "d" => day } },
  { t: "{% if t > nope %}y{% else %}n{% endif %}{% if t < list %}y{% else %}n{% endif %}", env: { "t" => noon, "list" => [1] } },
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

  # `blank` is Ruby's `/\A\s*\z/`, whose `\s` is ASCII's: no Unicode space is blank.
  { t: "{% if s == blank %}blank{% else %}not{% endif %}", env: { "s" => " \t\r\n\v\f" } },
  { t: "{% if s == blank %}blank{% else %}not{% endif %}", env: { "s" => "\u00a0" } },
  { t: "{% if s != blank %}not{% else %}blank{% endif %}", env: { "s" => "\u3000" } },
  { t: "{% case s %}{% when blank %}blank{% else %}not{% endcase %}", env: { "s" => " \u2028 " } },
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
]
