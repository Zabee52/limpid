# String filters.
[
  # An empty pattern matches between characters, and Ruby's `gsub` steps over a sequence the
  # string ends in the middle of as one character. A broken byte elsewhere is one step.
  { t: "[{{ s | replace: '', '-' }}]", env: { "s" => "a\xE3\x81" } },
  { t: "[{{ s | replace: '', '-' }}]", env: { "s" => "a\xE3b\xF0\x9F\x98" } },
  { t: "[{{ s | replace: '', '-' }}]", env: { "s" => "a\xE0\x80" } },
  { t: "[{{ s | replace_first: '', '-' }}][{{ s | remove: '' }}][{{ s | split: '' | join: '-' }}]", env: { "s" => "a\xE3\x81" } },
  # A search goes on from where a partial match leaves it.
  { t: "{{ s | replace: 'aab', 'x' }}|{{ s | replace_last: 'aab', 'x' }}|{{ s | split: 'aab' | join: ',' }}", env: { "s" => "aaabaaaabaab" } },

  # The lookups `.first` and `.last` answer on a string: a character, and for the empty string
  # an empty one. Liquid's own lookup answers them, so plain Ruby gives the same.
  { t: "[{{ s.first }}][{{ s.last }}][{{ e.first }}][{{ e.last }}][{{ u.first }}][{{ u.last }}]", env: { "s" => "abc", "e" => "", "u" => "\u00e9t\u00e9" } },

  # ActiveSupport's SafeBuffer, the string `html_safe` gives. What Ruby joins to it or puts into
  # it is escaped first, unless that is html safe too, and the result is html safe again.
  { t: "{{ s | append: '<' }}|{{ s | append: s | append: '>' }}|{{ s | append: 1.5 | append: '&' }}", env: { "s" => "a&amp;<b>".html_safe } },
  { t: "{{ '<' | prepend: s }}|{{ s | prepend: '<' | append: '<' }}|{{ '<' | append: s | append: '<' }}", env: { "s" => "a&amp;<b>".html_safe } },
  { t: "{{ s | truncate: 6, '&' }}|{{ s | truncate: 6, s }}|{{ s | truncate: 2, '<<<<' }}|{{ '&&&&&&&&&&' | truncate: 6, s | append: '<' }}", env: { "s" => "a&amp;<b> c d".html_safe } },
  { t: "{{ s | replace_last: 'a', '<' | append: '<' }}|{{ s | remove_last: 'a' | append: '<' }}|{{ '<a' | replace_last: 'a', s | append: '<' }}", env: { "s" => "a&amp;<b>".html_safe } },
  # A piece cut out of one is html safe, and so is the string a filter hands back as it took it.
  { t: "{{ s | slice: 0, 3 | append: '<' }}|{{ s | first | append: '<' }}|{{ s | last | append: '<' }}|{{ s.first | append: '<' }}|{{ s | slice: 99 | append: '<' }}", env: { "s" => "a&amp;<b>".html_safe } },
  { t: "{{ e | first | append: '<' }}|{{ e | last | append: '<' }}|{{ e.first | append: '<' }}|{{ e.last | append: '<' }}|{{ e | slice: 0 | append: '<' }}|{{ e | truncate: 5 | append: '<' }}", env: { "e" => "".html_safe } },
  { t: "{{ s | truncate: 99 | append: '<' }}|{{ s | truncatewords: 9 | append: '<' }}|{{ s | replace_last: 'z', 'y' | append: '<' }}|{{ s | default: 'x' | append: '<' }}|{{ nil | default: s | append: '<' }}", env: { "s" => "a b".html_safe } },
  { t: "{{ s | escape | append: '<' }}|{{ s | h | append: '<' }}|{{ s | url_encode | append: '<' }}|{{ s | url_decode | append: '<' }}|{{ u | url_decode | append: '<' }}|{{ u | escape | append: '<' }}", env: { "s" => "abc".html_safe, "u" => "a%3Cb+c&".html_safe } },
  { t: "{% assign t = s %}{% for i in a %}{{ i | append: '<' }}{% endfor %}|{{ t | append: '<' }}|{{ a | sort | first | append: '<' }}", env: { "s" => "abc".html_safe, "a" => ["x".html_safe, "y"] } },
  # Every other filter makes a new string, changed or not, and so does what a template prints.
  { t: "{{ s | upcase | append: '<' }}|{{ s | strip | append: '<' }}|{{ s | replace: 'z', 'y' | append: '<' }}|{{ s | remove_first: 'z' | append: '<' }}|{{ s | strip_newlines | append: '<' }}|{{ s | newline_to_br | append: '<' }}", env: { "s" => "abc".html_safe } },
  { t: "{{ s | truncatewords: 1, '&' | append: '<' }}|{{ s | split: ' ' | first | append: '<' }}|{{ a | join: s | append: '<' }}|{{ s | escape_once | append: '<' }}|{% capture c %}{{ s }}{% endcapture %}{{ c | append: '<' }}", env: { "s" => "a b".html_safe, "a" => ["x".html_safe, "y".html_safe] } },
  # One that stopped being html safe joins as any string, and a test filter can ask which it is.
  { t: "{{ u | append: '<' }}|{{ u | html_safe_in_ruby? }}{{ s | html_safe_in_ruby? }}{{ 'a' | html_safe_in_ruby? }}{{ 1 | html_safe_in_ruby? }}{{ nil | html_safe_in_ruby? }}|{{ s | slice: 0 | html_safe_in_ruby? }}{{ s | upcase | html_safe_in_ruby? }}|{{ s | fakey | append: '<' }}",
    env: -> { { "s" => "a".html_safe, "u" => "a".html_safe.tap { |b| b.instance_variable_set(:@html_unsafe, true) } } } },
]
