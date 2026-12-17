- `AUTOXIDE_LOG_LEVEL` takes comma-separated directives, a default level plus `target=level` for chosen crates or
  modules (`info,autoxide_notes=debug,hyper=warn`), so one module can be logged in detail without the debug output of
  the HTTP and TLS libraries; `off` is accepted as a level. A value that does not parse stops the server at start with
  an error naming the bad directive. See `docs/OPERATIONS.md#logs`.
