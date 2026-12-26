- `openapi`, `mcp-manifest`, `events-manifest` and `graphql-schema` (and `cargo autoxide check`, which runs them) no longer need a
  value for the settings a module requires: a required setting that is not set reads as its `Setting::with_example`, a secret
  without one as a random text. The server still refuses to start without them.
