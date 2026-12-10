- Erasing a tenant (`POST /api/v1/kernel/tenants/{id}/erase`) now also deletes the copies of its
  data that earlier moves left at other placements (`keep_source` copies not purged yet, aborted
  moves whose target could not be cleaned), listed in the new `copies` field; it opens the tenant's
  database from its latest placement, not a cached one; it is refused with `409 tenant_erase_moving`
  while a move or split / merge of the tenant is unfinished, and with
  `503 tenant_erase_copy_unreachable` (nothing deleted) when a placement holding a copy cannot be
  reached. A merged tenant and a tenant never provisioned can be erased as they are; a tenant still
  being provisioned (a sandbox setup job running, or a provisioning that progressed in the last 10
  minutes) answers `409 tenant_erase_provisioning`.
- A move's `keep_source` becomes `false` once the copy at `from` is purged or cleaned by a later
  move.
- `PATCH /api/v1/kernel/tenants/{id}`: a deleted or merged tenant can no longer be changed or reopened
  (`409 tenant_status_final`); a tenant being provisioned or in maintenance (split / merge) cannot
  change status by hand (`409 tenant_status_locked`). Provisioning a deleted or merged tenant is
  refused.
- Merging a tenant now deletes every row the merged tenant still had in its database (temporary
  tables, settings already present at the receiving tenant, queues), except the tables kept by law
  and its queues and keys; its unfinished jobs and undelivered events are dead-lettered instead of
  running under the merged tenant.
- A split / merge checks the tenant's queues again after waiting for every server to see the freeze,
  and drains again when work arrived meanwhile, instead of copying with work still queued.
- A sandbox follows a plan change of its source tenant at once instead of keeping the old
  entitlements until its cache entry expires; a sandbox can never be made from a tenant that points to
  another one, and broken data where sandboxes point to each other no longer makes entitlement reads
  loop forever.
