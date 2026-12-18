- `autoxide secrets reseal` now encrypts again, in batches and in every database, every column a module declares
  sealed (`Relocation::sealed`, also on tables that stay on split / merge) and the placement connection URLs; modules
  no longer declare a `reseal_secrets` task. It then reports, for each key of `AUTOXIDE_SECRET_KEY_PREVIOUS`, whether
  a stored value still needs it. A value no configured key opens stops it with `kernel.reseal_unknown_key` or
  `kernel.reseal_unreadable`, naming the table, column and row.
