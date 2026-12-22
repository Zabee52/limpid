# The `date` filter.

[
  # `%Z` is the zone's name: `UTC` for a time in UTC, and nothing for one made with an offset,
  # zero or not.
  { t: "{{ t }}|{{ t | date: '%Z|%z' }}", env: { "t" => Time.new(2024, 1, 1, 0, 0, 0, "+00:00") } },
  { t: "{{ t }}|{{ t | date: '%Z|%z' }}", env: { "t" => Time.utc(2024, 1, 1) } },
  { t: "{{ t }}|{{ t | date: '%Z|%z' }}", env: { "t" => Time.new(2024, 1, 1, 0, 0, 0, "+09:00") } },
]
