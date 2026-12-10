- `autoxide restore`: a backup of an installation that ran fewer modules (for example `AUTOXIDE_MODULES=core`)
  restores with a build that runs more of them. The row counts of the backup are now checked on its own schema,
  before the modules it does not have are added (whose data upgrades write into kernel tables), and before the
  target database is touched: a damaged backup is refused with the target left untouched.
