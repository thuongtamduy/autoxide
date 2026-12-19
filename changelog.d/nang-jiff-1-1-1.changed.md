- Truncating a timestamp before 1970 (`Timestamp::truncate_to`) now goes to the earlier instant, like Postgres
  `date_trunc`: `1969-12-31T23:59:59.999999999Z` to microseconds is `1969-12-31T23:59:59.999999Z`, no longer
  `1970-01-01T00:00:00Z`. This comes with `jiff` 1.1.1.
