- Module `address`: the `ETag` of the public list endpoints now changes when a list takes effect, not only when one is
  imported (it combines the list in force on the `as_of` day with the latest imported list), so a cached copy gets 200
  instead of 304 on the effective date. With the default `as_of`, `Cache-Control: max-age` is cut at midnight in Vietnam.
