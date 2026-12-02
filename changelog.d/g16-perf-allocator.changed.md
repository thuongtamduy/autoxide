- The `autoxide` binary uses jemalloc as its memory allocator (not on Windows MSVC): about twice the requests per
  second on authenticated reads and MCP calls on a 4-core machine (`GET /auth/me`: SQLite 2,175 → 4,798 requests/s,
  PostgreSQL 1,983 → 3,786). Pooled database connections are pinged only after 30 seconds idle instead of before
  every query. Binaries built from the library with their own `main` keep their own allocator.
- `GET /api/v1/kernel/find` asks at most two search sources at a time and checks plans and permissions once per
  request, so many concurrent searches no longer drain the read pool for other requests.
- A write with an `Idempotency-Key` authenticates the caller once instead of twice.
- `autoxide serve` frees the structured OpenAPI document after building the router (it serves the prebuilt JSON),
  lowering memory at idle.
