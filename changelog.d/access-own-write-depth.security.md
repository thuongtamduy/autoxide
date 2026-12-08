- Depth `own` now limits writes to the branch of the unit where it is granted: creating, moving, changing or deleting
  one's own record at a unit outside that branch answers 403 `org_out_of_scope`; managing the shares of such a record
  answers 404 as if it did not exist (sharing it with oneself no longer reopens writing). Reading one's own records is unchanged (they stay visible wherever they sit). New
  `Principal::require_write_at_unlocked` for the early write check before an upload or a provider call.
- Writes in `media` (direct upload start, purge), `conversations` (send, close, assign, block, AI draft, escalate,
  callbacks, recording deletion) and `support` (AI draft, staff-opened ticket, assignee check) use the write check, so
  they also refuse an inactive unit (403 `org_frozen`).
- `media`: setting or suggesting an image's alt text now checks the item's unit (404 outside the read scope, 403
  outside the write scope) instead of only holding `media.write` somewhere.
