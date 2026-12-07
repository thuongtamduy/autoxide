- `autoxide restore`: a backup whose files do not add up to `file_bytes`, or that holds a file name the file
  storage cannot use, is refused before the target is touched; a database that does not hold the rows its
  manifest lists makes the restore fail and empties the target again; files already copied by a restore that
  fails are removed from the storage.
- Kernel: the approval inbox filters what the caller may see in the database, so many newer requests they cannot
  decide no longer hide theirs; custom field values longer than the 400-character index no longer fail on
  PostgreSQL (the index keeps the first 400 characters), and too long `min`, `max` or `reference_kind` values are
  validation errors.
- CLI commands (`user`, `tenant`, `keys`, `secrets`, `task`) no longer hide a finished result, such as a
  generated password, when closing the database connections fails afterwards.
