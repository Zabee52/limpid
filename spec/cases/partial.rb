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
]
