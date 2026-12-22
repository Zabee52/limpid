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
]
