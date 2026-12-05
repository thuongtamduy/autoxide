- Key store: `autoxide keys rotate-kek` running while a tenant is deleted can no longer write back the tenant key the
  deletion just destroyed (both take the key store's lock; a file that changed or vanished is not replaced), nor fail
  on it. The server refuses to start when `AUTOXIDE_KEY_STORE` is readable by other users (group bits are
  only reported by `autoxide doctor`). A tenant created while a
  key store is configured gets its tenant key right away. `autoxide doctor` (`kernel.keys`) also warns when audit chain
  keys depend on a master key kept in the database.
