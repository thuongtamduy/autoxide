- Dates up to 9999-12-31 are read back from PostgreSQL; a row holding one no longer makes every query of its table fail.
  `Timestamp::MAX` is now stored and read back on PostgreSQL too.
