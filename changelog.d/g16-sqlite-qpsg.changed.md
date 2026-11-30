- SQLite: the bundled SQLite is now built with `SQLITE_ENABLE_QPSG` (set in `.cargo/config.toml`), so it reuses
  compiled statements instead of re-compiling most of them on every run. Results are unchanged; on SQLite an
  authenticated `GET /api/v1/auth/me` costs about 45% less CPU (about 1.8x the requests per second on the same
  machine), and list endpoints 25–40% less. `autoxide doctor` warns when the binary's SQLite lacks the flag.
  If you build a binary outside this repository (a workspace of your own with extra modules), copy
  `.cargo/config.toml` from `examples/external-module` or set `LIBSQLITE3_FLAGS="-DSQLITE_ENABLE_QPSG"` when building.
