- Audit: the data upgrade `u0003_unkeyed_hashes` removes the data of entries an older version wrote with SHA-256 hashes
  (who did what and when stays, the chain still checks). It checks the whole audit chain of each tenant that has such
  entries, so the upgrade takes longer on a large audit log, and it cannot be rolled back once it removed data. A tenant whose
  audit chain does not verify is left as it is: the doctor check `audit.unkeyed_hashes` reports what remains, and
  `autoxide task audit.clear_unkeyed_hashes confirm=true` (servers stopped) removes it once the chain is repaired.
  Both read the entries in batches; running the task while `audit.rotate_chain_key` runs loses no proof (on SQLite,
  run them one after the other).
