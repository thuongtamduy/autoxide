- The default search index (`AUTOXIDE_SEARCH_BACKEND=database`) narrows "contains" searches of three
  characters or more with a trigram index: SQLite FTS5 (`trigram` tokenizer) and Postgres `pg_trgm`
  (installed by the migration when the database role may; without it, searches stay correct and scan).
  Results are unchanged.
