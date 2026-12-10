- `GET /api/v1/kernel/records/{kind}/{id}/activity` answers 404 `kernel.record_history_unavailable`
  in a program without the `audit` module (it answered an empty page), and hides the personal data of
  a record in the activity sentences from callers without the module's personal-data permission.
- Module `audit`: `org_id` of an entry is always set (`null` no longer appears).
