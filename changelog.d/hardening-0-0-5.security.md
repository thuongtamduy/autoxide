- Files sent as a stream (`/files/{id}/content`, `/download`, shared links) always carry `X-Content-Type-Options:
  nosniff` and the sandboxing `Content-Security-Policy`, even with `AUTOXIDE_HTTP_SECURITY_HEADERS=false`.
- SQLite: the migration lock file (`<database>.migrate-lock`) is created readable by its owner only (`0600`), like the
  database file; an existing one is tightened.
- Docs: `DEPLOY.md` explains when to set `AUTOXIDE_HTTP_TRUSTED_PROXIES` with `AUTOXIDE_HTTP_CLIENT_IP_HEADER`, and when
  to turn off `h2c` with `AUTOXIDE_HTTP_HTTP2=false`.
