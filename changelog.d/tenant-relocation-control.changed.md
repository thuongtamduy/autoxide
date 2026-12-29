- Splitting, merging and moving tenants: a tenant takes part in one unfinished run at a time, also when several are started
  at once; a split takes the id and slug of its new tenant when it starts.
- A split or merge that meets a refusal before the switch, or one step of which keeps failing for an hour while its tenants
  are out of service, ends as `failed` with the reason and its tenants serve again. Its background job goes on until the run is
  over, also when the command that started it was closed after the freeze, and gives its place to other jobs while it waits for the queues of the tenants. Two merges that would together
  put a tenant below itself run one after the other. A branch whose split failed can be split again. The jobs that move, split and merge tenants and migrate placements may run 24
  hours per try.
- Moving a tenant to a placement where another tenant holds the ids of its rows is refused with
  `tenant_move_rows_refused`; the dry run names the table.
- Splitting, merging and moving tenants: a server that stalls while it runs a step commits nothing once another one has
  taken the run over, whatever `AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS` is.
- `purge-copy` keeps the tenant from being moved, seeded again or erased while it runs, and a tenant that is being seeded
  again cannot be moved (`tenant_provisioning_busy`).
- Erasing a tenant keeps it from being provisioned, moved or erased by another party until it is over; the second one
  answers `tenant_erase_provisioning`, and a suspended tenant cannot be resumed meanwhile (`tenant_provisioning_busy`).
- A split whose cancellation stopped half-way copies again when it is resumed.
- `placement storage` is refused with `tenant_placement_storage_moving` while an unfinished move goes to or from the
  placement, and with `tenant_placement_storage_in_use` also while a copy of a tenant's data is kept there (`--force`
  skips both).
- `JobHandler::gave_up` runs again when the process stopped before it was over; it must be safe to repeat. While the
  tenant is being moved it waits for the end of the move. A split or merge waits for it as for work that is due.
- `autoxide jobs retry` also takes jobs that belong to no tenant (moves, splits and merges).
- A failed job that is queued again while it is being ended keeps the outcome of its new run.
- Creating a sandbox while the tenant's database is being upgraded answers `tenancy.sandbox_database_behind` instead of
  `tenant_placement_behind`.
- Audit entries about an account keep their content when the account was deleted at one tenant before a merge brought it
  back.
- Creating a tenant below one that is not set up yet, merged, deleted or set aside to be deleted is refused with
  `tenant_parent_unavailable`; erasing a tenant that still has tenants below it is refused with `tenant_has_children`.
- The administrators of a tenant no longer see the name of a placement, or what its database or file storage answered, in a
  split or merge of their tenant (`placement` is empty once the run starts); platform staff do.
- The key store: a command that waits more than 10 seconds for its lock fails and says so, and erasing a tenant destroys its
  key only while no one was given that key again. A key provider of your own implements `tenant_key_version`, and
  `destroy_tenant_key` takes the version. A key destroyed on one server is noticed by the others.
- `keys init` stops with `tenant_provisioning_busy` at a tenant that is being provisioned or erased; run it again once that is
  over.
