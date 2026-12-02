- The default search index (`AUTOXIDE_SEARCH_BACKEND=database`) narrows "contains" searches of three
  characters or more with a trigram index on the unaccented text: SQLite FTS5 (`trigram` tokenizer) and
  Postgres `pg_trgm` (installed by the migration when the database role may; without it the search runs
  as before). Results are unchanged; rare words no longer scan the whole tenant.
