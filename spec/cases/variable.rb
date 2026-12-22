# Variable lookups.
noon = Time.utc(2024, 2, 29, 13)
day = Date.new(2024, 2, 29)
[
  # A hash finds a key by Ruby's `eql?`: a Time by its instant, a Date by its day, 0.0 by -0.0.
  { t: "{{ h[k] }}|{{ h[d] }}|{% if h contains k %}has{% endif %}",
    env: { "h" => { noon => "found", day => "day" }, "k" => Time.new(2024, 2, 29, 22, 0, 0, "+09:00"), "d" => Date.new(2024, 2, 29) } },
  { t: "{{ h[z] }}|{{ h[one] }}", env: { "h" => { 0.0 => "zero", 1 => "one" }, "z" => -0.0, "one" => 1.0 } },
  # A Time and a Date have no properties.
  { t: "[{{ t.year }}][{{ t.size }}][{{ t[0] }}][{{ d.month }}][{{ d.first }}]", env: { "t" => noon, "d" => day } },
  # An array takes an index that fits a machine word, and Ruby's RangeError is no Liquid error.
  { t: "[{{ arr[big] }}]", env: { "arr" => [1, 2], "big" => 2**70 } },
  { t: "[{{ arr[most] }}][{{ arr[least] }}][{{ h[big] }}][{{ s[big] }}]",
    env: { "arr" => [1, 2], "h" => { "a" => 1 }, "s" => "abc", "big" => 2**70, "most" => 2**63 - 1, "least" => -(2**63) } },
]
