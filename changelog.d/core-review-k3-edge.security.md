- WebSocket events: a frame is limited to the message size (16 KiB) instead of 16 MiB, resending the current
  subscription keeps the stream, and changing it opens a new stream at most once a second.
- With trusted proxy ranges set (`AUTOXIDE_HTTP_TRUSTED_PROXIES`), where a forwarded host can pick the tenant,
  every response carries `Vary: forwarded, x-forwarded-host`, so a cache in front cannot serve it for another host.
