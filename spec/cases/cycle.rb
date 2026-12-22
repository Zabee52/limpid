# The cycle tag.
[
  # A named group is found by Ruby's `eql?` on the name's value: one instant in two zones is
  # one group, and so are the two zeros.
  { t: "{% cycle a: 1, 2 %}{% cycle b: 1, 2 %}", env: { "a" => Time.utc(2024, 2, 29, 13), "b" => Time.new(2024, 2, 29, 22, 0, 0, "+09:00") } },
  { t: "{% cycle a: 1, 2 %}{% cycle b: 1, 2 %}", env: { "a" => Date.new(2024, 2, 29), "b" => Date.new(2024, 2, 29) } },
  { t: "{% cycle z: 1, 2 %}{% cycle nz: 1, 2 %}", env: { "z" => 0.0, "nz" => -0.0 } },
  { t: "{% cycle a: 1, 2 %}{% cycle b: 1, 2 %}", env: { "a" => [[1, [2]]], "b" => [[1, [2]]] } },
]
