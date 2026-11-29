- `RelocateTable::copy` and `RelocateTable::clean` (which take the database library's transaction) are deprecated:
  implement `copy_into` and `clean_from`, which take `db::AllTenantsTx`. A table that still implements only the old
  methods keeps working until they are removed in a later minor release.
