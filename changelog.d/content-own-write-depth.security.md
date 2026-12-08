- `content`: writes on posts and pages follow the depth `own` write rule. With `content.write`, `content.publish` or
  `content.delete` held at depth `own`, changing, publishing, unpublishing, archiving, moving, deleting, requesting
  review, setting terms or authors, taking the edit lock, restoring a revision, scheduling, or asking the AI to edit or
  translate one's own entry whose unit is outside the branch of the grant answers 403 `org_out_of_scope` (before, only
  the read rule was checked, so one's own entries could be changed at any unit). The entry stays readable there
  (by id, in lists, through a preview link). The write is checked again inside its transaction, so an inactive unit
  answers 403 `org_frozen` even when a lagging read replica has not seen the change yet.
- `content`: a preview link (`POST /entries/{id}/preview-token`) is a read: it is no longer refused on an inactive unit.
- `content`: an entry whose author account was deleted (no `created_by`) belongs to nobody: depth `own` no longer
  reaches it at the grant's unit (before, it could be opened, changed and deleted by id while lists hid it).
- `content`: `PATCH /entries/{id}/layout` checks permission and scope before reading the draft, so the result of a
  JSON Patch `test` operation or `If-Match` no longer tells a caller without access anything about the entry.
- `content`: a scheduled publish or unpublish checks again when it runs that the person who scheduled it may still
  publish the entry and that its unit is active; otherwise the schedule fails with `content.schedule_blocked` and
  nothing changes. The check uses the person's standing permissions (the time window of a membership is not applied
  at run time: they chose the time) bounded by a permission snapshot kept with the schedule (new column
  `content_schedules.principal`), so the limits of the API key used still apply and a revoked key stops the schedule.
  A schedule made by someone who is not a member of the tenant (support access, parent tenant) no longer runs.
  A schedule whose run keeps failing for another reason (database, sign-in service) fails on its last attempt
  instead of staying pending.
- `content`: deleting an entry and scheduling one check the caller's scope before `If-Match`, so a caller who cannot
  see the entry gets 404 instead of 412.
