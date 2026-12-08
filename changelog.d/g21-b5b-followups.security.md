- `automations`: a run records the person who created its rule (`rule_owner`, filled for older runs by migration
  `m0008_run_owner`), so with depth `own` the list of runs and the work items "runs waiting for approval" and "rules
  that paused themselves" leave out the runs and rules of other people's rules.
