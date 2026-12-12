- Modules `notes` and `webhooks`: creating a note or a webhook endpoint without `org_id` picks the unit the same way
  as every module (`Principal::default_unit`). A caller who works in several units gets 422 `org_required` (field
  `org_id`) instead of `notes.org_required` / `webhooks.org_required`; a caller without a grant of the permission
  gets 403 `permission_denied` at once instead of a later refusal at the tenant root; an API key for selected records
  only gets 403 `org_out_of_scope`, as when it names a unit; with a branch-bound API key whose owner holds the
  permission across the tenant, a new note goes to the key's unit instead of the tenant root (which the key cannot
  write).
- Kernel: `Principal::default_unit` is now `async` and takes a database handle (`read_latest()`). For an API key
  bound to a unit it counts only the part of each grant inside that unit: a grant covering the unit (`tenant`, or
  `subtree` at or above it) picks the unit itself, grants inside it pick their own unit, grants outside it are
  ignored, and 403 `org_out_of_scope` when none is left (before, a `subtree` grant above the key's unit picked a unit
  the key could not write, and grants outside the key's unit could force 422 `org_required`).
