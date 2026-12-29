- Deciding an approval request right after an AI agent asked works with a lagging read replica
  (`DATABASE_READ_URL`): the request is read from the primary. Deciding one a second time names its real status in
  `kernel.approval_decided`.
- An AI agent's approved command that was not sent again before `expires_at` now reads as `expired`, no longer
  `approved`, in `GET /api/v1/kernel/approvals` (its `status` filter included), `GET /api/v1/kernel/approvals/{id}` and the
  MCP tools.
- MCP tool `kernel.revoke_share` runs at once when an AI agent calls it, like `DELETE /api/v1/kernel/shares/{id}`:
  revoking only narrows access.
- MCP tools `kernel.decide_approval` and `kernel.export_tenant` are no longer listed for API keys and OAuth clients, which
  they always refused.
- OpenAPI: the `409` of every command that waits for a person names the codes of the approval step
  (`kernel.approval_invalid`, `kernel.approval_approver_revoked`), also where the command documents a `409` of its own.
- An approved command of an OAuth client runs without asking the client to confirm who it is, like one of an API key: the
  person who approved it confirmed when they did.
- Deleting an infected file through an approved command answers 403 `kernel.approval_too_narrow` when the AI agent holds
  `files.manage` now and did not when it asked, instead of 409 `files.quarantined`.
