- `privacy`: the nightly job `privacy.forget_gone` acts on the record of an account deletion, kept by `auth` (table
  `auth_deleted_account`, the user id alone), and no longer on accounts it cannot find. A deletion counts for the tenant that
  carried it out, for a tenant split off after it and, for staff, for the tenants they may work in with that account; not for a
  tenant split off before it, which is a separate controller, also once the first one was merged into another. Someone who had an account
  in two tenants since a split is erased only where the deletion of the last one counts. For staff of a
  parent tenant, a deletion no longer counts in a tenant below once either of them, or one in between, was split or merged since. Restoring an older backup of the main database
  needs the module `privacy` left out only when a split or merge ran since that backup. Whoever has an account again after a restore is no
  longer taken for deleted.
- `privacy`: a split and a merge first erase what the tenants involved still hold of people who deleted their account, as the nightly
  job does, and wait for it. While that cannot be done, the run stays `planned` with nothing changed: one started through the API
  tries again every 5 minutes, one started with the command is resumed with `--resume`.
- A split or merge whose tenant is suspended before the run froze it waits until the tenant is active again. Its job no longer gives up.
  Whatever a run waits for, it becomes `failed` a day after it was planned (`tenancy.relocation_expired` when nothing carried it on), also one
  the command planned and nobody resumed.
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
