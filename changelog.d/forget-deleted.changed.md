- `privacy`: the nightly job `privacy.forget_gone` acts on the record of an account deletion, kept by `auth` (table
  `auth_deleted_account`, the user id alone), and no longer on accounts it cannot find. A deletion counts for the tenant that
  carried it out, for a tenant split off after it and, for staff, for the tenants they may work in with that account; not for a
  tenant split off before it, which is a separate controller, also once the first one was merged into another. Someone who had an account
  in two tenants since a split is erased only where the deletion of the last one counts. For staff of a
  parent tenant, a deletion no longer counts in a tenant below once either of them, or one in between, was split or merged since. Restoring an older backup of the main database no longer
  needs the module `privacy` left out.
- `privacy`: a split and a merge first erase what the tenants involved still hold of people who deleted their account, as the nightly
  job does, and wait for it. While that cannot be done, the run stays `planned` with nothing changed: one started through the API
  tries again every 5 minutes, one started with the command is resumed with `--resume`.
- A split or merge whose tenant is suspended before the run froze it waits until the tenant is active again. Its job no longer gives up.
  Whatever a run waits for, it becomes `failed` a day after it was planned (`tenancy.relocation_expired` when nothing carried it on), also one
  the command planned and nobody resumed.
- A split or merge whose step keeps failing after the tenants froze goes on by itself once the step succeeds, without `--resume`. After an
  hour of failures it becomes `failed` and the tenants serve again, unless the merged rows are already at the receiving tenant.
- A split that fails deletes the tenant it was creating, so the branch can be split again. The next split of a branch also deletes what a
  failed split of an earlier release left (a tenant `provisioning` with the id of the branch).
- Two merges that would together put a tenant below itself no longer run at the same time. A child tenant created below the merged tenant
  during the merge no longer keeps the merge from ending.
- While a split or merge waits for the queued work of its tenants, its job leaves its place to that work
  (`AUTOXIDE_JOBS_CONCURRENCY=1` no longer makes every run time out).
- A split or merge checks again, right before it freezes the tenants, what was checked when it was planned: the branch, the receiving unit,
  the slug, the databases. When one of them is gone it becomes `failed` and the tenants keep serving. A run that is only planned no longer
  keeps a suspended tenant from being erased.
- Two splits or merges of one tenant started at the same moment: the second is refused with `409 tenancy.relocation_in_progress`.
- The job of a split or merge may run for a day, instead of the few minutes other jobs get.
- A split, merge or tenant move whose step ran out of time can be taken over by another server two minutes later, also while the server that
  ran it is still up.
- `autoxide_kernel::unstable::accounts::AccountPresence::gone` and `forget_gone` name people whose account was deleted, not every id
  without an account.
- `privacy`: staff can record a request, a consent or a birth date for a person without an account in the tenant as soon as any module of
  it holds data about them, not only `privacy`. When a module cannot answer whether it does, the call fails with
  `503 kernel.subject_data_failed`: send it again.
- `files`: when tenants are merged and the virus scan of a file failed at one of them while the other still waits for its result, the
  file is scanned again by itself. Before, it stayed `scan_failed` until staff asked.
