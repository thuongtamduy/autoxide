- **Breaking:** a signed-in `POST` must send `Idempotency-Key` (a new random UUID per request, the same one on a
  retry); without it the answer is `400` with code `idempotency_key_required`. OpenAPI marks the header required on
  those operations. `PUT`, `PATCH` and `DELETE` keep it optional; MCP (`/mcp`) is unchanged. The TypeScript and
  Python SDKs send a new key on every `POST` you do not give one for, and keep it for the retry after a token refresh.
