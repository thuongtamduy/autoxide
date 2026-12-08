- `automations`: a rule belongs to the person who created it, so depth `own` of `automations.read` /
  `automations.manage` / `automations.run` reaches only the rules one created (the list, reading, changing and
  running). Running a rule by hand, retrying a run and deciding on a step that waits for approval use the write
  check, so they also refuse an inactive unit (403 `org_frozen`).
- `support`: a saved reply belongs to the person who created it, so depth `own` of `support.settings.manage`
  changes or deletes only one's own saved replies (older saved replies without a creator need a wider depth).
  The SLA check no longer marks a ticket late when it was solved or closed a moment before.
- `catalog`: starting a product draft from images uses the write check (403 `org_frozen` in an inactive unit).
- Background jobs of `automations`, `support` and `catalog` read the rows that lead to a write from the latest
  commit instead of a read replica that may lag behind.
