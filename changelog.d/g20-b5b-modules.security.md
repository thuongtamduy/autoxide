- `automations`: a rule belongs to the person who created it, and its runs belong to the same person, so depth
  `own` of `automations.read` / `automations.manage` / `automations.run` reaches only the rules one created and
  their runs (reading, changing, running by hand, retrying, deciding on a step that waits for approval). The list
  of runs is still filtered by unit only. Running a rule by hand, retrying a run and deciding on a step that waits
  for approval use the write check, so they also refuse an inactive unit (403 `org_frozen`).
- `support`: a saved reply belongs to the person who created it, so depth `own` of `support.settings.manage`
  changes, moves or deletes only one's own saved replies (older saved replies without a creator need a wider
  depth). A ticket belongs to its assignee: with depth `own`, an unassigned ticket can no longer be read or
  answered one by one (the list already left it out). The SLA check no longer marks a ticket late when it was
  solved or closed a moment before.
- `catalog`: starting a product draft from images in a named unit (`org_id`) uses the write check (403
  `org_frozen` in an inactive unit).
- Background jobs of `analytics`, `automations`, `support` and `catalog` read the rows that lead to a write from
  the latest commit instead of a read replica that may lag behind.
