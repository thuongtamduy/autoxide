- Key hierarchy for data at rest: tenant keys kept in a key store outside the database (`AUTOXIDE_KEY_STORE`), data
  keys wrapped in `kernel_data_keys`, and the commands `autoxide keys init`, `autoxide keys status` and
  `autoxide keys rotate-kek`. Erasing a tenant destroys its key. `autoxide doctor` checks that every recorded tenant key
  is in the key store, unchanged, and that the key store is private. See "Keys for encrypted data and the audit log"
  in `docs/DEPLOY.md`.
