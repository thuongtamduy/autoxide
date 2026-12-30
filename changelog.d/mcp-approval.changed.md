- MCP: `kernel.decide_approval` only rejects. Approving through MCP answers `kernel.approval_outside_mcp`, whoever is
  signed in: a person approves in the app (`POST /api/v1/kernel/approvals/{id}/approve`).
- Approvals: an approved command of an AI agent answers `kernel.approval_too_narrow` when what the agent and the approver
  may both do no longer opens the endpoint, before its handler runs.
