- Full-text search in lists: `search` on `GET /api/v1/auth/users` (and the `list_users` MCP tool), `q` on
  `GET /api/v1/auth/end-users`, `GET /api/v1/organizations/units` and `GET /api/v1/organizations/groups`, and the
  `auth.user` source of the kernel's cross-module find now match by words: every word typed must start a word of
  the email, name or code, ignoring case and accents (`da lat` finds `Đà Lạt`). Best matches come first (the words
  as typed, then in any order), pages stay keyset (`cursor`, `count=true`), and the same rows come back on SQLite
  and Postgres. A full-text index (SQLite FTS5 / Postgres `pg_trgm`) serves large tables.
- Modules: `autoxide_kernel::unstable::search::{TextSearch, TextQuery, word_key, create_text_index,
  drop_text_index}` add the same search to a module's own list (see `docs/MODULE_GUIDE.md`).
