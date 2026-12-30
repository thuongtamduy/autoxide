- SQLite: opening the database while another process is writing no longer fails at once with "database is locked".
  Gathering the query planner statistics is skipped then and done at a later opening or clean-up.
