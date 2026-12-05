- Tenant exports: a run marked `failed` while its worker was still writing (lost lease) no longer leaves its file
  behind; the daily `kernel.clean_exports` job also lists each tenant's `exports/` files and deletes those whose
  export is not `pending`, `running` or `ready`.
