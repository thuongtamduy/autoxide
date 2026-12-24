- An AI agent must say which version it read (`If-Match`; MCP: `version`) with every command that waits for a person's
  approval and changes or deletes an existing record, else 428 `kernel.approval_version_required`: the person approves the
  version the agent saw. New for: deleting a plan, a tenant setting or a tenant's plan; completing, filing or discarding a
  `privacy` dossier, closing or lifting a request, confirming its contact address, publishing a notice; deleting a webhook
  endpoint, a template draft or a published template; the `auth` commands listed under module `auth`.
- `cargo xtask check` (`mcp-parity`): a tool whose REST operation takes `If-Match` must take `version`.
