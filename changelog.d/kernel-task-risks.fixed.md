- Module `compliance`: an identity verification started in a sandbox now completes by itself with the
  fake result, instead of staying `pending` forever.
- Tenant data export: a failed run is retried by its job (3 attempts) and only the last failure marks it
  `failed`; cancelling again writes the `kernel.tenant_export_cancelled` event if writing it failed
  the first time, exactly once.
- Tenant move: a move whose background job ran out of retries is marked `gave_up: true`, and its MCP task
  fails instead of staying `working` forever; starting the move again resumes it and clears the flag.
- MCP tasks of a tenant export report `ttlMs` (the export's retention) instead of `null`.
- REST and MCP refuse in the same order: a module outside the tenant's plan (`module_not_enabled`) or a
  read-only tenant (`tenant_read_only`) is reported before an exhausted request quota (`quota_exhausted`).
