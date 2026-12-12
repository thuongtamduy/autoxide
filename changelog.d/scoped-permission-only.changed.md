- Modules `notes` and `webhooks`: creating a note or a webhook endpoint without `org_id` picks the unit the same way
  as every module (`Principal::default_unit`). A caller who works in several units gets 422 `org_required` (field
  `org_id`) instead of `notes.org_required` / `webhooks.org_required`; a caller without a grant of the permission
  (also an API key for selected records only) gets 403 `permission_denied` at once instead of a later refusal at the
  tenant root; with a branch-bound API key whose owner holds the permission across the tenant, a new note goes to the
  key's unit instead of the tenant root (which the key cannot write).
