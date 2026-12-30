- SQLite: opening the database no longer fails with "database is locked" or waits while another process is writing.
  Gathering the query planner statistics is skipped then and done at a later opening or clean-up.
