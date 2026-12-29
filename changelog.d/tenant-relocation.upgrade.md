- **Finish or give up every move, split and merge of tenants before you upgrade.** This release cannot. `autoxide upgrade` (and
  `migrate up`) stops before it changes anything when it finds one of these, and names each with what to do on the release you have:
  - a move that is not over: `tenant move <tenant> --to <placement>` resumes it, `tenant move <tenant> --abort` gives it up;
  - a split or merge that is not over: `tenant split --resume <id>` or `tenant merge --resume <id>`;
  - a copy left behind by `--keep-source` or by a move that was given up: `tenant purge-copy <tenant> --placement <placement>`;
  - a half-made tenant of a split that failed: erase it (`POST /api/v1/kernel/tenants/{id}/erase`).

  A request of a tenant's administrator to split or merge that nobody started is dropped.
- **Servers of 0.9 still running after the upgrade** go on serving, but cannot move, split, merge or erase a tenant: replace them soon.
- **A tenant that was merged into another** has status `abandoned` instead of `merged`: it still serves nobody, cannot be resumed, and can only be
  erased. Its rows are with the tenant that received them.
- **Addresses that led to the receiving tenant of a merge, or to the new tenant of a split, no longer do.** This concerns links in mails already sent
  (unsubscribe, consent), file and share links, and webhook addresses made for the tenant the data left. Copy the webhook addresses
  of the tenant that has the data (`GET /api/v1/kernel/connections/webhooks`) into the provider's settings before you upgrade.
- **Apps that sync offline.** A cursor from before a split or merge no longer answers `410 sync_cursor_expired` for that reason. If one finished less than
  `AUTOXIDE_SYNC_RETENTION_DAYS` ago, upgrade after that time, or set the setting to fewer days than have passed since until every
  app has synced again.
- **Files after a merge.** A record that shows a private file it only borrowed from another record stops showing it. Someone who may see the
  file attaches it again.
- **To change a tenant's placement from now on**, create a new tenant on the placement you want and carry the data over with the exports and imports of
  the modules; no command copies a whole tenant
  ([how](https://github.com/thuongtamduy/autoxide/blob/main/docs/OPERATIONS.md#a-tenant-on-its-own-database)).
- **Roles and guardrails that list a removed permission** (`kernel.tenants.move`, `kernel.tenants.relocate`, `kernel.relocations.request`)
  keep working; the name grants nothing. Leave it out when you next save one, or the save answers 422 `unknown`.
- `rollback --to` brings the removed tables back empty. Merged tenants stay `abandoned`, and the server no longer knows which tenants
  were split or merged: restore the backup made before the upgrade instead if you need that.
