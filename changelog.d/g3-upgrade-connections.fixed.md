- `autoxide upgrade` no longer runs a busy PostgreSQL server out of connections: every program it builds in turn
  (the backup, the `--backup recent` check, `doctor`) now closes its connections to each tenant database (placement)
  when done, instead of keeping them until the command ends. Before, a tenant database could fail with
  "Connection pool timed out" and the upgrade end `partial`. New `DatabaseRegistry::close_placements` in the kernel.
