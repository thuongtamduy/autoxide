- HTTP server: at most `AUTOXIDE_HTTP_MAX_CONNECTIONS_PER_IP` (default `256`, `0` = off) open connections from one
  IPv4 address or IPv6 /56 block, counted by the connection's own address; a connection over it is closed at once and
  counted in `http_connections_refused_total`. Connections from `AUTOXIDE_HTTP_TRUSTED_PROXIES` are not counted. One
  client can no longer hold every slot of `AUTOXIDE_HTTP_MAX_CONNECTIONS` with idle connections. Behind a reverse
  proxy that is not listed in `AUTOXIDE_HTTP_TRUSTED_PROXIES`, raise the limit or set `0`.
- HTTP server: a new connection must send its first byte within `AUTOXIDE_HTTP_FIRST_BYTE_SECONDS` (default `10`),
  separate from the 30 seconds allowed to finish the request headers.
- Module `webhooks`: the delivery client also checks the address each connection actually reached and drops it
  before sending when it is not public (unless `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true`), as the kernel's
  client for tenant-chosen addresses does.
