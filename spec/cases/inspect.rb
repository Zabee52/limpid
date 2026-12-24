# How a value prints when it is nested in an array or a hash, in Liquid's form and in Ruby's own.

names = [:a, :A, :a?, :a!, :a=, :"a?=", :+, :[], :[]=, :<=>, :===, :!, :+@, :"&&", :"=", :"a b", :"", :"9", :é, :"→", :$a, :$1, :$~, :"$-w", :"$-", :@a, :@@a, :"@1", :"@a=", :"a\n", :"!a"]
keys = { :"→" => 1, :"a b" => 2, :a? => 3, :"a=" => 4, :"9x" => 5, :"x²" => 6, "s" => :sym, :+ => 7, :$a => 8, :@a => 9, :! => 10, :A => 11 }
[
  # A symbol is bare when Ruby's parser reads it as one: an operator, a variable, an identifier.
  { t: "{{ h }}", env: { "h" => { "k" => names } } },

  # Ruby's own `inspect` writes a symbol key bare when it reads as a label, in `cycle` and in
  # a test drop whose `to_s` is its value's.
  { t: "{% cycle h %}", env: { "h" => keys } },
  { t: "{{ d }}", env: { "d" => ValueDrop.new([keys]) } },

  # A Date nested in a hash or in an array of one prints as Ruby's `Date#inspect`, as in
  # `#<Date: 2024-02-29 ((2460370j,0s,0n),+0s,2299161j)>`: its Julian day number, and the day
  # of calendar reform that `Date.new` gives. With ActiveSupport it prints `Thu, 29 Feb 2024`.
  { t: "{{ h }}", env: { "h" => { "on" => Date.new(2024, 2, 29), "then" => [Date.new(1600, 1, 2), Date.new(12345, 12, 31)] } } },

  # A hash subclass nested in an array or a hash is inspected as the hash it is, in Ruby's form.
  { t: "{{ t }}", env: { "t" => ToSDrop.new("to_s" => { "top" => HashWithCustomToS.new("a" => 1, :b => 2), "in_array" => [HashWithoutCustomToS.new("a" => 1, :b => 2)] }) } },

  # A string escapes the separators and the code points Unicode sets aside as no character.
  { t: "{{ h }}", env: { "h" => { "k" => "a\u2028b\u2029c\uFFFFd\uFDD0e\u{1FFFE}f\u200Bg\u00A0h" } } },
]
