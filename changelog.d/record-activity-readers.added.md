- Modules can limit who sees an event in a record's activity: `EventInfo::activity_only_for(&[…])` shows it only to
  callers who hold one of the listed permissions across the whole tenant, in
  `GET /api/v1/kernel/records/{kind}/{id}/activity` and the tool `kernel.get_record_activity`. It applies to lines
  already recorded. The program refuses to start when a listed permission is not declared, when the event's `activity`
  or `streamable` permission is not in the list, or when the event is also declared `to_audience`.
