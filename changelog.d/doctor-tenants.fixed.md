- `autoxide doctor` and the check at the end of `autoxide upgrade` cover every tenant on every placement when
  `AUTOXIDE_TENANCY_MODE=multi`: the checks of modules looked at the main database only, and `audit.chain` failed for a tenant that had
  been erased.
- `AUTOXIDE_WORKER_PLACEMENTS` no longer narrows a command. On a server that runs the jobs of some placements only, `doctor`,
  `keys rotate-kek`, `task` and the others skipped the placements it leaves out.
