- Tenant merge: a merge that would leave the receiving tenant above `AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS` webhook endpoints
  (`webhooks.merge_endpoint_cap`) or above its plan's `webhooks.endpoints` (`webhooks.merge_endpoint_limit`) is refused,
  with how many to delete in the message: the dry run lists it as a
  blocking reason, the start refuses, and an endpoint created after the plan stops the run at the end of the freeze
  step, before anything is copied (the tenants are served again). Before, every endpoint of the merged tenant moved
  over whatever the cap.
- Tenant split: the dry run counts the audit entries that go by subject in the database (one row per distinct
  subject) instead of reading every entry's subject: measured on 1 million entries, 4.0 s → 1.05 s on SQLite and
  1.35 s → 0.47 s on PostgreSQL.
- Kernel (unstable): a module can refuse a whole split / merge run with a `RelocationCheck` contributed in `start`.
