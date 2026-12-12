- An approval request for an AI agent's command now carries `details`: every query parameter and body field of the
  command (and the full path when the summary cuts it), read from exactly the bytes the agent must send again, each
  value as JSON. Secrets are masked: fields the request schema marks `writeOnly` or `format: password`, and declared
  fields named like a password, token, API key or card; keys of a free-form object (such as message parameters) stay
  visible. Nothing is cut: a command too large to show in full (over 50 fields or 32 KiB) is refused with 422.
  `details` is shown only when reading one request (`GET /api/v1/kernel/approvals/{id}`, new MCP tool
  `kernel.get_approval`, the 202, the answer to a decision), to the credential that asked and to people who may
  decide it; lists leave it out. It is cleared 30 days after the request expired (job `kernel.clean_approvals`) and
  when the account of the person who asked is deleted (their waiting commands then expire), and is part of that
  person's data export (`approval_requests`).
