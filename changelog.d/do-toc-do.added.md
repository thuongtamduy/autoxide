- `scripts/loadtest.sh`: `LOADTEST_ONLY=queries` (PostgreSQL with `pg_stat_statements`) counts the SQL statements
  each hot path runs per request (`scripts/load-queries.py`: sign-in, refresh, token and API key checks, lists at 5
  and 50 rows to show N+1, create with `Idempotency-Key`, write with an event, MCP, GraphQL); the default run also
  measures the organization, webhook and notification inbox lists, GraphQL and a create with `Idempotency-Key`.
