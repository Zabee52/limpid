# How a value prints when it is nested in an array or a hash, in Liquid's form and in Ruby's own.
require "liquid/spec/deps/liquid_ruby"

names = [:a, :A, :a?, :a!, :a=, :"a?=", :+, :[], :[]=, :<=>, :===, :!, :+@, :"&&", :"=", :"a b", :"", :"9", :é, :"→", :$a, :$1, :$~, :"$-w", :"$-", :@a, :@@a, :"@1", :"@a=", :"a\n", :"!a"]
keys = { :"→" => 1, :"a b" => 2, :a? => 3, :"a=" => 4, :"9x" => 5, :"x²" => 6, "s" => :sym, :+ => 7, :$a => 8, :@a => 9, :! => 10, :A => 11 }
[
  # A symbol is bare when Ruby's parser reads it as one: an operator, a variable, an identifier.
  { t: "{{ h }}", env: { "h" => { "k" => names } } },

  # Ruby's own `inspect` writes a symbol key bare when it reads as a label, in `cycle` and in
  # a test drop whose `to_s` is its value's.
  { t: "{% cycle h %}", env: { "h" => keys } },
  { t: "{{ d }}", env: { "d" => ValueDrop.new([keys]) } },

  # A string escapes the separators and the code points Unicode sets aside as no character.
  { t: "{{ h }}", env: { "h" => { "k" => "a\u2028b\u2029c\uFFFFd\uFDD0e\u{1FFFE}f\u200Bg\u00A0h" } } },
]
