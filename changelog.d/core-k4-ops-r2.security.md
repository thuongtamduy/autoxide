- Kernel: an automation rule never runs a tool meant only for a person signed in with a password, or one that
  returns a secret (new error `kernel.tool_session_only`); `POST /api/v1/me/can` checks the permission before a
  plan limit and only looks at limits of the permission's own module, so it no longer shows usage to people who
  cannot act on it; `POST /api/v1/kernel/exports` answers 403 before listing the columns of a list the caller
  may not export.
- `autoxide restore` reads each file of the backup only if it is still the file that was checked (same device,
  inode and size), so swapping files or directories of the backup while it is restored cannot bring other files
  of the server into the file storage; it refuses a backup that holds the scheduled backups' place
  (`kernel/backups/`), or files for a placement that has no file storage of its own; and a failed restore no
  longer deletes files that were in the storage before it started.
