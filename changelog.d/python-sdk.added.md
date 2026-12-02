- A typed Python SDK in `sdk/python/` (Python 3.11+, standard library only, not on PyPI yet), generated from
  `docs/openapi.json` by `cargo xtask sdk`: one method per operation named by its `operationId`, `TypedDict`s for
  every schema, `paginate`, `request` with the status and `ETag`, idempotency keys, `If-Match`, and an automatic
  token refresh shared by concurrent requests. Each release attaches its wheel (`pip install <URL>`).
