- **Stop every server and worker of 0.9 before you upgrade; this is not a rolling upgrade.** 0.9 cannot work on the upgraded
  database. On Kubernetes, scale the `Deployment` to `0` before you apply the upgrade `Job`. On a release older than 0.9, upgrade to
  0.9.1 first: this release stops otherwise.
- **Every tenant now lives in the one database (`DATABASE_URL`), and tenants are equals.** Clean up what the removed features left
  **before you stop 0.9.1**: this release cannot. `autoxide upgrade` (and `migrate up`) checks first and stops, with the database
  unchanged, while one of these is left, and names them (guardrails last, once the others are done). You can then start 0.9.1 again, finish, stop it, and upgrade again
  ([steps](https://github.com/thuongtamduy/autoxide/blob/main/docs/RUNBOOK.md#upgrading-from-09)):
  - a move of a tenant that is not over: `tenant move <tenant> --to <placement>` resumes it, `tenant move <tenant> --abort` gives it up;
  - a split or merge that is not over: `tenant split --resume <id>` or `tenant merge --resume <id>`. A request to split or merge that
    nobody started is dropped;
  - a copy left behind by `--keep-source` or by a move that was given up: `tenant purge-copy <tenant> --placement <placement>`
    (when that placement's database is gone for good:
    [runbook](https://github.com/thuongtamduy/autoxide/blob/main/docs/RUNBOOK.md#a-copy-on-a-placement-whose-database-is-gone));
  - a half-made tenant of a split that failed: erase it (`POST /api/v1/kernel/tenants/{id}/erase`);
  - a sandbox: in its tenant, or as platform staff with `kernel.tenants.manage`, `DELETE /api/v1/kernel/sandboxes/{id}`. A sandbox holds mail and webhooks back; turned into an ordinary
    tenant it would send them for real;
  - a guardrail: the tenant that set it removes it with `DELETE /api/v1/auth/guardrails/{tenant_id}`. Without it people in the child
    tenant can do more, so someone who may decide that has to;
  - a tenant on a placement other than `main`: `tenant move <tenant> --to main`, then `tenant purge-copy` if a copy is left. Resume a
    suspended tenant, move it, and suspend it again; erase an abandoned one. A tenant that came from a split (or was split) cannot move
    next to the other one, because both use the same role ids: merge one into the other and erase the merged one, or stay on 0.9.x.

  The databases those tenants had are not touched: delete them yourself once you no longer need them (a tenant erased there
  left the records the law makes you keep, such as its audit log), and the scheduled backups made of them
  (`kernel/backups/<placement>/` in the file storage), which nothing prunes any more. Restore one of those backups with the 0.9.1 binary.

  To keep databases per tenant, sandboxes or parent and child tenants, stay on 0.9.x.
- **Child tenants become independent tenants** and keep all their data. **Delegations end**: people of the former parent tenant can no
  longer enter the former child tenant. List them on 0.9 (`GET /api/v1/auth/delegations`) and give whoever still needs to get in an account
  in that tenant. When one of them later deletes the account they have in the former parent tenant, what they left in the former child
  tenant is erased only when they ask that tenant.
- **Webhooks that someone from outside set up in a former child tenant are paused** by the upgrade (`paused_reason`
  `creator_outside_tenant`), so that tenant's events no longer reach an address chosen by someone who lost access. That covers every
  endpoint of the whole tenant that people of the parent tenant, support or platform staff created, or were the last to change its address or events or to turn it on,
  also in a tenant a child tenant was merged into. **Tell those tenants**: the upgrade sends them no notice. Someone of the tenant looks at the address
  (`GET /api/v1/webhooks?status=disabled`), turns on those it wants (`PATCH` with `"disabled": false`) and sends what was missed, within
  `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` (`POST /api/v1/webhooks/{id}/recover` and `…/replay-skipped`). **Two kinds are not marked**, so check
  their address too: one whose events someone of the tenant changed, or that they turned on again, after the outsider set it up stays on, and one that was off
  before the upgrade keeps the reason it had.
  Links such a person handed out before (shared files, a finished data export) work until they expire or are revoked.
- An AI agent's command that someone from outside the tenant approved (a former parent
  tenant, platform support), and the agent did not run yet, has to be approved again by someone of the tenant.
- **Remove the settings that are gone** from your configuration: `AUTOXIDE_TENANCY_MAX_OPEN_DATABASES`,
  `AUTOXIDE_TENANCY_WRITE_CONNECTIONS`, `AUTOXIDE_TENANCY_READ_CONNECTIONS`, `AUTOXIDE_TENANCY_SQLITE_DIR`,
  `AUTOXIDE_WORKER_PLACEMENTS`, `AUTOXIDE_UNCHECKED_PLACEMENTS`, `AUTOXIDE_METRICS_MAX_DATABASE_LABELS`, `AUTOXIDE_TENANCY_SANDBOX_DAYS`, `AUTOXIDE_TENANCY_SANDBOX_MAX_PRODUCTS`.
- **Scripts**: drop `--all` from `migrate up`, `migrate status` and `backup`, `--placement` from `restore` and `tenant create`, and
  `--parallel` from `upgrade`. `upgrade` no longer exits with `3` or reports `partial`, and `upgrade --json` has a new shape.
- **Roles and API keys that list a removed permission** (`kernel.tenants.move`, `kernel.tenants.relocate`, `kernel.relocations.request`,
  `kernel.placements.read`, `kernel.sandboxes.*`, `auth.delegations.*`, `auth.guardrails.*`) keep working; the name grants nothing. Leave it
  out when you next save one, or the save answers 422 `unknown`; until then only a full administrator can give such a role to someone.
- **Someone who had every permission except some of those becomes a full administrator:** no permission is added, but nothing is held
  back any more, so they can give the role `admin` and act on other administrators. Before the upgrade look for roles whose `denies`
  name only those (`GET /api/v1/auth/roles`), held together with a role that has every permission. If the person must not be a full
  administrator, deny something else too, or take the wide role away.
- **Webhook receivers** that read `sandbox` in the body, and clients that read the header `Autoxide-Sandbox`: neither is sent any more.
- `rollback --to` brings the removed tables and columns back empty: sandboxes, delegations and guardrails of before are not restored, merged
  tenants stay `abandoned`, and the server no longer knows which tenants were split or merged. If you need any of that, restore the
  backup made before the upgrade instead.
