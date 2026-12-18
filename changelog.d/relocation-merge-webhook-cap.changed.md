- Tenant merge: a merge that would leave the receiving tenant above `AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS` webhook endpoints
  (`webhooks.merge_endpoint_cap`) or above its plan's `webhooks.endpoints` (`webhooks.merge_endpoint_limit`) is refused,
  with how many to delete in the message: the dry run lists it as a
  blocking reason, the start refuses, and an endpoint created after the plan stops the run at the end of the freeze
  step, before anything is copied (the tenants are served again). Before, every endpoint of the merged tenant moved
  over whatever the cap. The check holds while the `webhooks` module is turned off too.
- Tenant split / merge: the plan usage of the receiving tenant is counted again from its records right after the
  switch, and a split's source tenant once its moved rows are cleaned (before, it stayed at the old count until the
  plan upkeep job ran).
- Tenant split / merge: work of turned-off modules marked failed by a run that then fails at the freeze step waits again
  for its module.
- Tenant split: the dry run counts the audit entries that go by subject in the database (one row per distinct
  subject) instead of reading every entry's subject: measured on 1 million entries, 4.0 s → 1.05 s on SQLite and
  1.35 s → 0.47 s on PostgreSQL.
- Kernel (unstable): a module can refuse a whole split / merge run with a `RelocationCheck` contributed in `start`, or
  registered in `Module::dormant` with `DormantContext::relocation_check` while it is turned off;
  `Entitlements::recount` lets a usage provider count again after a run.
