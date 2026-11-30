- Kernel: `numbering::next` works on a tenant handle of `db` (`tenant.db().begin_write()`): its upsert now filters
  the existing row by tenant, so the runtime tenant guard no longer refuses it with `internal_error`.
