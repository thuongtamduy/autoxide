- A command an AI agent sends is checked against the tenant's plan before its approval: a command the plan refuses
  (`module_not_enabled`, `tenant_read_only`, `quota_exhausted`) no longer uses an approval up nor asks a person. MCP
  tools check in the same order.
- A byte that is not ASCII in `X-Forwarded-For`, `Forwarded` or `X-Forwarded-Host` no longer hides the part the trusted
  proxy added to the same line: rate limits and the request log keep the client's own address.
- A `,` or `;` inside a quoted value of `Forwarded` no longer starts a new element, and an empty `for=` written by the
  proxy no longer makes the server read the address the client wrote before it.
- Every write of `POST /api/v1/kernel/sync/batch` has its own row in the tenant's request log, with the support access or
  delegation it came through, also when a rate limit refused it or it could not be sent.
- Errors of the idempotency layer, the `429` of the limit per address, and writes of a sync batch that could not be sent
  are translated by `Accept-Language` and carry `Content-Language`. Sending again a request whose result was not kept
  answers in the language of that request.
- The preview of a notification template (`POST …/templates/{kind}/{channel}/{locale}/preview`) works with read-only
  access, like its MCP tool.
