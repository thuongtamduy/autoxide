- Tenant exports: a run marked `failed` while its worker was still writing (lost lease) no longer leaves its file
  behind; the daily `kernel.clean_exports` job also lists each tenant's `exports/` files and deletes those whose
  export is not `pending`, `running` or `ready`.
- Erasing a tenant is refused (`tenant_export_running`) while one of its exports is `pending` / `running`, or was
  cancelled or failed less than 10 minutes ago: the export job could otherwise write its file after the erasure
  cleaned the tenant's storage. A running export whose row disappeared stops and deletes its file.
- A deleted or merged tenant can no longer be exported (`tenant_not_found`; a queued run fails): the export would
  have written new events and a file after the erasure.
