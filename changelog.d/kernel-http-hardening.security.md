- HTTP server: a connection where no request is running and no response is sending data for 30 seconds is closed,
  over HTTP/1 and HTTP/2 (dropped 30 seconds later if it does not close). Request headers must fit in 32 KiB over
  HTTP/1 (`431` otherwise) and HTTP/2. HTTP/2 uses smaller per-connection buffers (256 KiB stream window, 512 KiB
  connection window, 100 concurrent streams) and no longer offers WebSocket over HTTP/2 (RFC 8441); WebSocket over
  HTTP/1 is unchanged.
- Tenant data exports: creating, listing, reading, downloading and linking exports of a suspended tenant, or of one
  under maintenance, answer like every other tenant route (`tenant_suspended`, `tenant_maintenance`). Platform staff
  who entered a suspended tenant can still export it.
- SQLite: the database file (and its `-wal` / `-shm` files) is created readable only by its owner; an existing file
  readable by other users is restricted when the server opens it. The systemd example in `docs/DEPLOY.md` sets
  `UMask=0077`.
