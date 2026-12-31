- While a tenant is read-only, a person can approve an AI agent's command (or an MCP call that waits for approval) that is
  marked `allowed_while_read_only`; before, it could be asked but `POST /api/v1/kernel/approvals/{id}/approve` answered 403
  `tenant_read_only`. Any other request still answers that, and now says so in the API document: it keeps waiting and can
  be approved once the tenant is writable again. Rejecting a request always works, over REST and MCP. New column
  `kernel_approval_requests.while_read_only` (migration `kernel/m0016_approval_while_read_only`); requests asked before the
  upgrade wait until the tenant is writable, or can be rejected so that the agent asks again.
