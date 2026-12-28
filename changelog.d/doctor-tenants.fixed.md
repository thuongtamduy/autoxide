- `autoxide doctor` and the check at the end of `autoxide upgrade` cover every tenant on every placement when
  `AUTOXIDE_TENANCY_MODE=multi`: the checks of modules looked at the main database only, and `audit.chain` failed for a tenant that had
  been erased.
