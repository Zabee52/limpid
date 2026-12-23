# Partials: `include` and `render`.
[
  # The reference parses a partial, when a render first needs it, with the parse context of the
  # template, and no parse resets that context's trim flag. So the text a partial starts with
  # loses its leading whitespace when the last tag or output the parser read before it ended in
  # `-%}` or `-}}`: the end of the template, the end of the partial parsed before it, or the
  # token at which that partial's parse failed. Text after the dash clears the flag.
  { t: "{% include 'p' -%}", fs: { "p" => " x" } },
  { t: "{% render 'p' %}{{ 1 -}}", fs: { "p" => " x" } },
  { t: "{% render 'p' %}{{ 1 -}} ", fs: { "p" => " x" } },
  { t: "{% render 'a' %}|{% render 'p' %}|{% render 'q' %}", fs: { "a" => "A{{ 1 -}}", "p" => " x", "q" => " y" } },
  { t: "{% render 'a' %}", fs: { "a" => "A{% render 'p' -%}", "p" => " x" } },
  { t: "{% render 'e' %}[{% render 'p' %}][{% render 'q' %}]", fs: { "e" => "{% nosuchtag -%}", "p" => " x", "q" => " y" } },

  # `with` or `for` and then the literal nil, null or false is a clause that was not written:
  # include falls back to the variable named like the partial, and render sets nothing.
  { t: "{% include 'p' with false %}|{% include 'p' with nil %}|{% include 'p' with null as x %}|{% include 'p' for nil %}|{% include 'p' for false as x %}",
    fs: { "p" => "[{{ p }}/{{ x }}]" }, env: { "p" => "var", "x" => "X" } },
  { t: "{% render 'c' for false as item %}|{% render 'c' with nil as item %}|{% render 'c' with false %}|{% render 'c' for null %}", fs: { "c" => "[{{ item }}/{{ c }}]" } },
  # A variable that holds nil or false is a clause.
  { t: "{% include 'p' with n %}|{% include 'p' with f %}|{% render 'p' with f as x %}|{% render 'p' for f as x %}",
    fs: { "p" => "[{{ p }}/{{ x }}]" }, env: { "p" => "var", "x" => "X", "n" => nil, "f" => false } },
]
