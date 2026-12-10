- Erasing a tenant (`POST /api/v1/kernel/tenants/{id}/erase`) now also deletes the copies of its
  data that earlier moves left at other placements (`keep_source`, aborted moves), listed in the new
  `copies` field; it is refused with `409 tenant_erase_moving` while a move or split / merge of the
  tenant is unfinished, and with `503 tenant_erase_copy_unreachable` (nothing deleted) when a placement
  holding a copy cannot be reached.
- `PATCH /api/v1/kernel/tenants/{id}`: a deleted or merged tenant can no longer be changed or reopened
  (`409 tenant_status_final`); a tenant being provisioned can only be suspended, and a tenant in
  maintenance (split / merge) cannot change status by hand (`409 tenant_status_locked`).
- A sandbox follows a plan change of its source tenant at once instead of keeping the old
  entitlements until its cache entry expires; a sandbox can never be made from a tenant that points to
  another one, and broken data where sandboxes point to each other no longer makes entitlement reads
  loop forever (the default plan applies).
