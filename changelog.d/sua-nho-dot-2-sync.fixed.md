- Offline sync across a split or merge of tenants: a cursor older than the split or merge now answers
  `410 sync_cursor_expired` at the tenants whose data changed (the source of a split, the tenant receiving rows), so
  the device loads the list again. Before, the copied change rows kept their old IDs, older than the device's
  cursor: after a merge it never saw the records brought in, after a split it never got deletion marks. A read
  without a cursor starts after the split or merge.
