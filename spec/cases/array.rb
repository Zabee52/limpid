# Array filters.
noon = Time.utc(2024, 2, 29, 13, 5, 9)
in_seoul = Time.new(2024, 2, 29, 22, 5, 9, "+09:00")
day = Date.new(2024, 2, 29)
# A drop that counts its `to_liquid` calls, behind an item that matches.
counted = -> { { "arr" => [{ "x" => 1 }, ToSDrop.new("foo" => 0)] } }
[
  # `uniq` keys an item by Ruby's `eql?`: equal times are one item, equal dates, and the two zeros.
  { t: "{{ l | uniq | size }}", env: { "l" => [noon, Time.utc(2024, 2, 29, 13, 5, 9), in_seoul] } },
  { t: "{{ l | uniq | join: ',' }}", env: { "l" => [day, Date.new(2024, 2, 29)] } },
  { t: "{{ rows | uniq: 'on' | size }}", env: { "rows" => [{ "on" => day }, { "on" => Date.new(2024, 2, 29) }] } },
  { t: "{{ l | uniq | join: ',' }}", env: { "l" => [-0.0, 0.0, 1, 1.0] } },

  # A filter iterates a Time as `Time#to_a`, and a Date as one item.
  { t: "{{ t | join: ' ' }}|{{ t | sum }}|{{ t | size }}|{{ t | first }}", env: { "t" => noon } },
  { t: "{{ t | join: ' ' }}", env: { "t" => in_seoul } },
  { t: "{{ d | join: ' ' }}|{{ d | sum }}|{{ d | map: 'year' | size }}", env: { "d" => day } },

  # `sort` orders a Date against a number, which a number does not do against a Date. In plain
  # Ruby a Time has no order with a number or a Date: `sort` raises `cannot sort values of
  # incompatible types`, and `where` finds no Time equal to a Date. With ActiveSupport a Time
  # has the order a Date has with a number, and a Time and a Date have one with each other.
  { t: "{{ l | sort | join: ',' }}", env: { "l" => [day, 0] } },
  { t: "{{ l | sort | join: ',' }}", env: { "l" => [day, 5, 2460369.5] } },
  { t: "{{ l | sort | join: ',' }}", env: { "l" => [noon, 5] } },
  { t: "{{ l | sort | join: ',' }}", env: { "l" => [5, noon] } },
  { t: "{{ l | sort | join: ',' }}", env: { "l" => [noon, day] } },
  { t: "{{ l | sort | join: ',' }}", env: { "l" => [Date.new(2024, 3, 1), noon] } },
  { t: "{{ l | where: 'on', 2460369.5 | size }}", env: { "l" => [{ "on" => day }, { "on" => 1 }] } },
  { t: "{{ l | where: 'on', d | size }}", env: { "l" => [{ "on" => day }, { "on" => Time.utc(2024, 2, 29) }, { "on" => noon }], "d" => day } },

  # An item's property that is a string is Ruby's `String#[]`: the key when the string holds it.
  { t: "{{ l | map: 'aab' | join: ',' }}|{{ l | map: '' | join: ',' }}|{{ l | map: bad | join: ',' }}", env: { "l" => ["aaab", "ab", ""], "bad" => "\xff" } },

  # An item that is Liquid's `self` has its own `[]`, a variable lookup: a name nobody set is
  # nil, the name `self` that nothing is set under gives it again, and in a partial it still
  # reads the variables of the template it came from.
  { t: "[{{ self | map: 'self' }}|{{ self | map: 'self' | map: 'a' }}|{{ self | where: 'self' | size }}|{{ self | map: 'missing' }}]", env: { "a" => "A" } },
  { t: "{% assign s = self %}{% render 'p', s: s %}", env: { "a" => "A" },
    fs: { "p" => "[{{ s | map: 'self' | map: 'a' }}|{{ self | map: 's' | map: 'a' }}|{{ self | map: 'a' }}]" } },

  # `find`, `has` and `find_index` convert an item when they reach it, and none after a match.
  { t: "{{ arr | find: 'x', 1 | size }}|{{ arr | last }}", env: counted.call },
  { t: "{{ arr | has: 'x', 1 }}|{{ arr | last }}", env: counted.call },
  { t: "{{ arr | find_index: 'x', 1 }}|{{ arr | last }}", env: counted.call },
  { t: "{{ arr | find: 'x', 2 }}|{{ arr | last }}", env: counted.call },
  { t: "{{ arr | where: 'x', 1 | size }}|{{ arr | last }}", env: counted.call },
]
