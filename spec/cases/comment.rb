# The comment tag.
[
  # A comment counts as a block where blocks nest, though nothing in it is parsed: inside a
  # hundred of them it is too deep, in a template, in a `liquid` tag and in a partial.
  { t: "#{"{% if true %}" * 99}{% comment %}x{% endcomment %}ok#{"{% endif %}" * 99}" },
  { t: "#{"{% if true %}" * 100}{% comment %}x{% endcomment %}ok#{"{% endif %}" * 100}" },
  { t: "#{"{% if true %}" * 100}{% liquid\n comment\n x\n endcomment\n echo 'ok' %}#{"{% endif %}" * 100}" },
  { t: "[{% render 'c' %}]", fs: { "c" => "#{"{% if true %}" * 100}{% comment %}x{% endcomment %}ok#{"{% endif %}" * 100}" } },
  # `raw` and `doc` read their bodies the same way and are not counted.
  { t: "#{"{% if true %}" * 100}{% raw %}x{% endraw %}{% doc %}y{% enddoc %}{% # z %}ok#{"{% endif %}" * 100}" },
]
