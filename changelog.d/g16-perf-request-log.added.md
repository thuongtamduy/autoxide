- `AUTOXIDE_REQUEST_LOG_READS` (`auto`, `all`, `none`) chooses which successful reads the per-tenant request log keeps.
  The default `auto` keeps only writes, errors and MCP tool calls when the tenant's database is SQLite (every log row
  waits for the single writer) and everything on PostgreSQL; set `all` to keep the previous behaviour on SQLite.
- `scripts/loadtest.sh` reports the server's CPU milliseconds per request, and `LOADTEST_ONLY=find` measures
  cross-module search under load.
