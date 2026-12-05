- Tenant exports: a run marked `failed` while its worker was still writing (lost lease) no longer leaves its file
  behind; the daily `kernel.clean_exports` job also lists each tenant's `exports/` files and deletes those whose
  export is not `pending`, `running` or `ready`.
- Erasing a tenant deletes its export rows before its files: an export job still writing deletes its own file
  once its row is gone.
- A deleted or merged tenant can no longer be exported (`tenant_not_found`; a queued run fails): the export would
  have written new events and a file after the erasure.
