- Erasing a tenant keeps it from being provisioned or erased by another party until it is over; the second one
  answers `tenant_erase_provisioning`, and a suspended tenant cannot be resumed meanwhile (`tenant_provisioning_busy`). A
  server that stalls while it erases commits nothing once another one has taken over, whatever
  `AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS` is.
- `JobHandler::gave_up` runs again when the process stopped before it was over; it must be safe to repeat.
- `autoxide jobs retry` also takes jobs that belong to no tenant.
- A failed job that is queued again while it is being ended keeps the outcome of its new run.
- The key store: a command that waits more than 10 seconds for its lock fails and says so, and erasing a tenant destroys its
  key only while no one was given that key again. A key provider of your own implements `tenant_key_version`, and
  `destroy_tenant_key` takes the version. A key destroyed on one server is noticed by the others.
- `keys init` stops with `tenant_provisioning_busy` at a tenant that is being provisioned or erased; run it again once that is
  over.
- A webhook from a provider that the tenant of its address does not accept always answers `401 inbound.refused`;
  `503 inbound.not_accepted`, used after a split or a merge, is gone.
