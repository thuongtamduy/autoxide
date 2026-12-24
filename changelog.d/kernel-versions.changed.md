- An AI agent must send `If-Match` when it asks to delete a plan, a tenant setting or a tenant's plan (428
  `kernel.approval_version_required`).
- `cargo xtask check` (`mcp-parity`): a tool whose REST operation takes `If-Match` must take `version`.
