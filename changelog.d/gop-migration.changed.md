- Migrations: the kernel and every built-in module now have one migration each, `m0001_create_<module>`, that
  creates their tables in their current shape (the audit module keeps its data upgrade `u0001_sign_chain_heads`).
  A module creates the kernel's helper tables inside its own migration: `migration::helper_tables(plan, …)` /
  `drop_helper_tables` for the event and job tables, and `create_table` / `drop_table` of `unstable::throttle`,
  `tokens`, `antispam`, `sync`, `upload` (`create_uploads_table`) and `tenancy::distribution` (`create_tables`).
  Tests build such a migration with `autoxide_testkit::migration(name, up, down)`.
- On SQLite, the columns `auth_totp.secret` and `webhooks_endpoint.secret` are declared `text`, as on PostgreSQL.
- Wording: descriptions of sandboxes, relocation and event audiences say "end user" instead of "buyer" / "customer".
