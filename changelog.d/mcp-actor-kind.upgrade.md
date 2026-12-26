- **Audit reports and event subscribers that look for AI agents** (missing from the notes of 0.7.0): `actor_kind` tells the
  credential, not the channel. A command sent through MCP with a person's own session keeps `actor_kind: "user"` and, since
  0.7.0, carries `details.access.via: "mcp"` in the audit log (`Actor::via_mcp` on events). A filter on `actor_kind = agent`
  alone misses these commands: also take the entries with `via: "mcp"`. Entries recorded before 0.7.0 have no mark.
