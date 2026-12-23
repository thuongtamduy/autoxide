- Modules in another repository: declare every job kind the module queues for a tenant in `Manifest::relocation`
  (`follow_jobs`, `copy_jobs`, `stay_jobs` or `ephemeral_jobs`). Without it a split or merge still runs, but warns when such jobs wait,
  and the test kit's `relocation_violations` lists the kinds.
