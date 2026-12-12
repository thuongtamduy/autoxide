- HTTP server: a connection with no request in progress is closed after 30 seconds over HTTP/2 too (it already was
  over HTTP/1), and HTTP/1 request headers must fit in 32 KiB (`431` otherwise).
- Tenant data exports: creating, listing, reading, downloading and linking exports of a suspended tenant, or of one
  under maintenance, answer like every other tenant route (`tenant_suspended`, `tenant_maintenance`).
- SQLite: the database file (and its `-wal` / `-shm` files) is created readable only by its owner; an existing file
  readable by other users is restricted when the server opens it. The systemd example in `docs/DEPLOY.md` sets
  `UMask=0077`.
