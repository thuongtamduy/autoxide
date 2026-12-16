- Module `address`: the `ETag` of the public list endpoints is now the version of the list in force on the `as_of` day
  (default: today in Vietnam). A list imported ahead of its effective date no longer changes the `ETag` early, and when
  the date arrives the `ETag` changes with the data, so a cached copy gets 200 instead of 304.
