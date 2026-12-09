- `autoxide backup` (and the backup `autoxide upgrade` takes first) no longer reports success while it leaves
  out tables that hold rows but belong to no module of the program (a module removed from the build, a table
  made by hand): it stops and names them, and `autoxide doctor` / `autoxide upgrade --dry-run` warn ahead.
  `--leave-out-unowned` (on `backup` and `upgrade`) backs up the rest and lists them under
  `left_out` in `backup.json`; `restore` reminds you. Scheduled backups leave them out with a logged warning,
  and `autoxide copy` warns that they stayed in the source.
- Sample module `notes` declares how its tables travel when a tenant is split or merged (`notes_note` and
  its change feed follow their organization unit), so a split or merge no longer has to guess them.
