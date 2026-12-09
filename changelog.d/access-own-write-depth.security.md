- Depth `own` now limits writes to the branch of the unit where it is granted: creating, moving, changing or deleting
  one's own record at a unit outside that branch answers 403 `org_out_of_scope`; managing the shares of such a record
  answers 404 as if it did not exist (sharing it with oneself no longer reopens writing). Reading one's own records is unchanged (they stay visible wherever they sit). New
  `Principal::require_write_at_unlocked` for the early write check before an upload or a provider call.
