- Audit: the data upgrade `u0003_unkeyed_hashes` removes the data of entries an older version wrote with SHA-256 hashes
  (who did what and when stays, the chain still checks). It cannot be rolled back once it removed data. A tenant whose
  audit chain does not verify is left as it is: the doctor check `audit.unkeyed_hashes` reports what remains, and
  `autoxide task audit.clear_unkeyed_hashes confirm=true` removes it once the chain is repaired.
