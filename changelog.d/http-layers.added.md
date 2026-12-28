- `Routes::reads_only()`: a module declares that a `POST` changes nothing, so callers with read-only access may call it
  and it runs while the tenant is read-only.
- OpenAPI extension `x-session-only: true` on an endpoint only a signed-in person may call: the document then does not
  list `apiKey` for it.
