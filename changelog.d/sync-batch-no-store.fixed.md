- `POST /api/v1/kernel/sync/batch`: the answer of the batch carries `Cache-Control: no-store` and is not kept for its
  `Idempotency-Key` header. Send a batch again with a new header and the same `idempotency_key` on each write: done
  work is not repeated.
- A redirect with `Cache-Control: no-store` is not kept for its `Idempotency-Key`, like a success.
- `Routes::no_store` / `Routes::no_index` on the root routes (outside `/api/v1`) also mark the responses that never
  reach the route, as for the routes of a module.
