- `Principal::grants()` returns no grant for a permission of a shareable kind when the caller is an API key "for
  selected records only", so a module filtering by grants itself reaches none of those records (fails closed).
  Sharing a record or revoking a share right after a write no longer answers 404 behind a lagging read replica.
