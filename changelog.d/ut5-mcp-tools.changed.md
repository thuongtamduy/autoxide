- MCP: `version` is accepted with or without its quotes; `precondition_failed` over MCP tells the agent to pass the new
  `version` instead of sending `If-Match`; a reused `Idempotency-Key` on `tools/call` is a tool error
  (`idempotency_key_reused`, `isError`) instead of a bare HTTP 422; `auth.create_api_key` and `auth.rotate_api_key`
  are hidden from API keys (they always fail for them); `invoices.create_draft` reports a wrong kind, currency and
  line values in one answer. `docs/guides/mcp.md` explains `reference` versus `Idempotency-Key`, hidden tools and the
  first steps over REST.
