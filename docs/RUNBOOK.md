# Runbook

What to do when something goes wrong in production. Setup and routine operations: [`OPERATIONS.md`](OPERATIONS.md).

## Rules

1. **Contain first, explain later**: suspend a tenant, revoke a key, take a server out of rotation; then find the cause.
2. **Log what you do and when** (needed for the review and for a breach notice).
3. **No secrets, tokens or personal data** in tickets or chat; quote the `request_id` every error response carries.
4. **First command**: `autoxide doctor` (`--json` for scripts). It changes nothing and says what is wrong and how to fix it.

Below, `API` is the API address and `TOKEN` an access token with the permission named.

**Be ready before an incident:** alerts and dashboard loaded ([Monitoring](OPERATIONS.md#monitoring)); scheduled
backups copied off their storage and a restore practised ([steps](OPERATIONS.md#restoring-step-by-step)); two people
can sign in as platform staff and one can run `autoxide` on the server; `AUTOXIDE_SECRET_KEY` and
`AUTOXIDE_AUTH_TOKEN_SECRET` stored outside the repository and the backups.

## Alerts

Each rule in [`deploy/prometheus/autoxide-alerts.yml`](../deploy/prometheus/autoxide-alerts.yml) has an `action`
annotation. Thresholds are starting points: tune them after a few weeks.

| Alert | Fires on | Section |
| --- | --- | --- |
| `AutoxideDown` | a server does not answer the metrics scrape for 2 min | [Server down or no worker](#server-down-or-no-worker) |
| `AutoxideNoWorker` | no process exports the job backlog gauges for 5 min | [Server down or no worker](#server-down-or-no-worker) |
| `AutoxideHigh5xxRate` | 5xx above 2% for 10 min | [Server errors](#server-errors) |
| `AutoxideSlowP95` | p95 of a route slow for 10 min | [Slow requests and database connections](#slow-requests-and-database-connections) |
| `AutoxideDbPoolExhausted` | a pool 90% in use | [Slow requests and database connections](#slow-requests-and-database-connections) |
| `AutoxideJobsStuck`, `AutoxideEventsBacklog` | a job waiting over 10 min, events not delivered for 5 min | [Stuck queue and dead-letter queue](#stuck-queue-and-dead-letter-queue) |
| `AutoxideReadReplicaDown` | `database_read_replica_up` is 0 for 5 min | [Read replica down](#read-replica-down) |
| `AutoxideDeadLetterGrowing` | `jobs_dead` / `events_dead` rising | [Stuck queue and dead-letter queue](#stuck-queue-and-dead-letter-queue) |
| `AutoxideBackupTooOld`, `AutoxideBackupFailed`, `AutoxideBackupLeftOutTables` | no recent good backup, a failed run, tables left out | [Backups](#backups) |
| `AutoxideRateLimitedClients` | rate-limited requests above 1/s for 15 min | [Mass revocation](#mass-revocation-of-api-keys-and-sessions) |
| `AutoxideWebhooksFailing` | over 20% of webhook deliveries failing for 30 min | [Webhooks failing](#webhooks-failing) |
| `AutoxideMailHardBounces` | over 20 hard bounces per hour | [Mail bouncing](#mail-bouncing) |
| `AutoxidePersonalDataSweepIncomplete` | a module failed in the nightly sweep for deleted accounts | [Personal data left behind](#personal-data-left-behind) |

Worth a panel without an alert: `database_write_retries_total`, `kernel_request_log_dropped_total`,
`entitlement_denials_total`, `mcp_tool_calls_total`, `jobs_retried_total`, `backup_size_bytes`,
`backup_duration_seconds`.

`privacy_deletions_held_total`: deleting the data of someone who deleted their account has waited for over a day; it counts
once per retry (hourly). A module keeps failing on the `auth.user_deleted` event — read `last_error` of its delivery in
the log or in `kernel_event_deliveries`, and fix that module. Alert when `increase(privacy_deletions_held_total[3h]) > 0`: the law sets a deadline for a request to delete.

## Server down or no worker

Two alerts watch for silence, which the other rules cannot see: a server that is down exports nothing.

- **`AutoxideDown`**: Prometheus cannot scrape an instance (`up{job="autoxide"} == 0`; the rule assumes the scrape job is
  named `autoxide`). **Check:** is the process running (`systemctl status`, `docker ps`, `kubectl get pods`), does it
  answer `/health/live` (alive) and `/health/ready` (database reachable), and can Prometheus reach the metrics address
  (`AUTOXIDE_HTTP_METRICS`, `AUTOXIDE_HTTP_METRICS_ADDRESS`; a firewall or a wrong target also gives `up == 0`)? Start with
  the last log lines of the process (a crash, an out-of-memory kill, a refused migration: `autoxide doctor`).
  **Fix:** restart it; if it dies again, fix what the log says, or roll back
  ([An upgrade failed](#an-upgrade-failed-or-went-wrong)).
- **`AutoxideNoWorker`**: no process exports `jobs_pending`. Those backlog gauges are set only by a process that runs
  background work (`AUTOXIDE_PROCESS_ROLE` `all` or `worker`) with `AUTOXIDE_HTTP_METRICS` on, and they vanish when that
  process stops, so no series means no worker: jobs and events (mail, webhooks, notifications, retention) pile up
  unseen. **Check:** a process with role `all` or `worker` runs and Prometheus scrapes it; role `api` alone never
  exports them. **Fix:** start one, or scrape the one that runs. When every server is down both alerts fire: fix
  `AutoxideDown` first. Once a worker is back, the queue drains by itself ([Stuck queue](#stuck-queue-and-dead-letter-queue)).
  The alert cannot see a worker whose process lives but whose loop hangs: that shows as `AutoxideJobsStuck`.

## Server errors

- **Check:** search the logs for the `request_id`; `autoxide doctor` checks configuration, database, migrations,
  storage and mail.
- **Fix:** what the log says (database gone, disk full, an outside service down). An error inside the code is a bug:
  report it with the log lines, without secrets or personal data.

## Slow requests and database connections

- **Check:** `database_connections{state="in_use"}` against `database_connections_max` (requests waiting for a
  connection); PostgreSQL `pg_stat_activity` for long queries; the plan of the route's queries (`EXPLAIN ANALYZE` /
  SQLite `EXPLAIN QUERY PLAN`).
- **Fix:** a missing index goes in a new migration of the module owning the table. End what holds connections (slow
  query, stuck job) before raising `AUTOXIDE_DATABASE_READ_CONNECTIONS` / `AUTOXIDE_DATABASE_WRITE_CONNECTIONS`; every
  process opens that many, so keep the total under PostgreSQL's `max_connections`. SQLite has one write connection by
  design.

## Too many connections

- **Sign:** requests wait before any byte is answered; `/health/ready` slow or timing out.
- **Check:** `ss -tn state established '( sport = :8080 )' | wc -l` against `AUTOXIDE_HTTP_MAX_CONNECTIONS`; at the
  limit, new connections (health checks included) wait.
- **Refused at once instead** (the proxy answers 502, `http_connections_refused_total` rises): one address is at
  `AUTOXIDE_HTTP_MAX_CONNECTIONS_PER_IP` (default 256). Behind a proxy every connection is the proxy's: list it in
  `AUTOXIDE_HTTP_TRUSTED_PROXIES`, raise the limit, or set `0`
  ([OPERATIONS.md](OPERATIONS.md#reverse-proxy-and-client-addresses)).
- **Fix:** limit connections per client in the reverse proxy, then raise the setting with the open-file limit. Give the
  liveness probe a timeout and threshold that ride out a short saturation (e.g. 5 s × 3): a restart drops every
  connection, a failing readiness probe only takes the instance out of rotation.

## Database full

- **Sign:** "disk full" / "no space left on device" in the logs.
- **Check:** SQLite: size of the database and its `-wal` file (a long read such as a backup keeps `-wal` growing).
  PostgreSQL: `SELECT relname, pg_size_pretty(pg_total_relation_size(relid)) FROM pg_statio_user_tables ORDER BY
  pg_total_relation_size(relid) DESC LIMIT 10;`.
- **Fix:** free or add disk first. Finished jobs and delivered events are removed after 7 days by themselves; on
  PostgreSQL `VACUUM` a table after deleting much from it.

## Read replica down

`AutoxideReadReplicaDown`: the instance asks its read replica (`DATABASE_READ_URL`) every few seconds and it does not
answer. `/health/ready` still follows the main database only, so the instance keeps receiving traffic; requests that read
from the replica fail until it is back. Check the replica server and that `DATABASE_READ_URL` is right; to run without
it, unset `DATABASE_READ_URL` and restart (reads then use the main database). `autoxide doctor` reports the same as
`read_replica`.

## Personal data left behind

`AutoxidePersonalDataSweepIncomplete`: every night the job `privacy.forget_gone` asks each module whose data it holds, then
has the data of people who deleted their account erased. A module that returned an error, panicked or gave no answer in two minutes
was left out (`kernel_people_failures_total`, by `module`); the people of every other module were still handled.

- **Find it:** the warning `a module failed to list the people it holds data about` names the `module`, the error `code` and
  the `database_code`. The job itself is in `autoxide jobs failed privacy` once its retries ran out.
- **Fix** that module, then `autoxide jobs retry privacy <id>`, or wait for the next night: nothing is lost, only later. The
  law sets a deadline for a request to delete, so do not leave it for weeks.

## Stuck queue and dead-letter queue

1. **A worker runs?** At least one process with `AUTOXIDE_PROCESS_ROLE` `all` or `worker`: its `/health/ready` and logs.
2. **Which module?** `jobs_pending`, `jobs_oldest_pending_seconds` by `module`, or
   `curl -H "Authorization: Bearer $TOKEN" "$API/api/v1/kernel/ops/backlog"` (`kernel.ops.read`).
3. **Jobs that gave up:** `GET /api/v1/kernel/dead-letter/jobs?module=<module>` (`kernel.jobs.read`; MCP
   `kernel.list_dead_jobs`) lists a tenant's failed jobs with the last error. Fix the cause (SMTP password, partner
   down) **before** `POST /api/v1/kernel/dead-letter/jobs/<module>/<id>/retry` (`kernel.jobs.manage`; MCP
   `kernel.retry_dead_job`). Platform staff reach another tenant with the `Autoxide-Tenant` header. Jobs that belong to no
   tenant, or every tenant at once: `autoxide jobs failed [--module <module>] [--limit <n>]` and
   `autoxide jobs retry <module> <id>`.
4. **Events that gave up:** logs say `event delivery failed`. `GET /api/v1/kernel/dead-letter/events`
   (`kernel.jobs.read`; MCP `kernel.list_dead_event_deliveries`) lists each event one subscriber module never got,
   with `last_error`. After fixing, `POST /api/v1/kernel/dead-letter/events/<id>/retry` (`kernel.jobs.manage`; MCP
   `kernel.retry_dead_event_delivery`) delivers it to that module only, from its first attempt. A `<module>_events` row
   with `failed_at` could not be read at all (damaged payload, tenant gone).
6. **Still behind with a healthy worker:** raise `AUTOXIDE_JOBS_CONCURRENCY` or add workers.

## Backups

- **Check:** newest rows of `kernel_backups` (`status`, `error`, `left_out`), the log line `backup failed`, free space
  on the server (a backup is built in the temporary directory, as large as the database) and on the storage.
- **Fix:** what the error says (no `files` module, full disk, storage credentials). A `running` row whose process died
  is marked `failed` by the next run after 15 minutes. Tables left out: turn on the module that owns them or drop them
  ([backups](OPERATIONS.md#backups-and-recovery)). Meanwhile, `autoxide backup <directory>` by hand.

## Webhooks failing

Look at the tenants' failing endpoints (`GET /api/v1/webhooks`) and the `webhook delivery failed` log lines. A receiver
that is down is its owner's to fix.

## Mail bouncing

Check the SMTP account, then the sender domain. `autoxide doctor` (`smtp`) warns about a `localhost` sender and an
unencrypted SMTP server. Bounces and suppression per address: [guides/mail.md](guides/mail.md).

Receiving servers check three DNS records of the domain in `From` (and of the envelope sender,
`AUTOXIDE_MAIL_RETURN_PATH`); without them mail is refused or lands in spam:

1. **SPF** (TXT on the envelope sender's domain) lists who may send for it, e.g.
   `v=spf1 include:<your provider's SPF domain> -all`; your provider documents the `include`. One SPF record per domain.
2. **DKIM**: the relay signs each mail. Autoxide does not sign; turn signing on at your SMTP provider for the domain in
   `From` and publish the public key it gives you (TXT at `<selector>._domainkey.<domain>`).
3. **DMARC** (TXT at `_dmarc.<domain>`), e.g. `v=DMARC1; p=quarantine; rua=mailto:dmarc@<domain>`. It passes when the
   `From` domain matches the DKIM signing domain or the SPF domain, so keep `AUTOXIDE_MAIL_FROM` (and
   `AUTOXIDE_MAIL_RETURN_PATH`) on the domain your provider signs for. Start with `p=none` and read the reports.

A tenant with its own SMTP server (`mail.connection.smtp.url`) sends as `mail.connection.smtp.from`: the same three
records are that tenant's to set on its own domain. Check a domain with a mail tester or your provider's DNS check.

## The last administrator is gone

`autoxide doctor` warns when no active administrator exists. On the server (add `--tenant <slug>` for another
tenant):

```bash
autoxide user create --email you@example.com --name "Your Name" --admin   # new administrator, prints the password
autoxide user reset-mfa --email you@example.com                          # lost second factor
autoxide user remove-passkeys --email you@example.com                    # lost passkeys
```

Through the API: `DELETE /api/v1/auth/users/{id}/mfa` (`auth.users.manage`, step-up),
`DELETE /api/v1/auth/users/{id}/passkeys` (`auth.passkeys.manage`).

## A key leaked

Rotate at once; do not wait to be sure.

- **`AUTOXIDE_AUTH_TOKEN_SECRET`** (forges access tokens): new value (`openssl rand -base64 48`) on every server,
  restart, **without** the leaked one in `AUTOXIDE_AUTH_TOKEN_SECRET_PREVIOUS`. Access tokens die at once; refresh
  tokens stay valid — if they may be stolen too, see [mass revocation](#mass-revocation-of-api-keys-and-sessions).
- **`AUTOXIDE_SECRET_KEY`** (stored secrets, IP hashes): new value with the old in `AUTOXIDE_SECRET_KEY_PREVIOUS` on every
  server, restart, `autoxide secrets reseal` (and `autoxide keys rotate-kek` with a key store), remove the old, restart.
  Once `reseal` succeeds the leaked key is retired: a server started with it refuses to start (`kernel.secret_key_retired`).
  Old keys (`AUTOXIDE_SECRET_KEY_PREVIOUS`, a key generated earlier in the database) still verify tokens and webhook
  URLs until removed. `autoxide secrets remove-generated-key` removes a generated key left in the database once no
  encrypted value needs it (`autoxide doctor` warns while it stays). Older backups still open with the old key: delete them or guard them
  like the key. If the database or a backup leaked with it, treat the stored secrets as exposed: tenants rotate provider
  credentials and webhook secrets. IP-based counters restart.
- **Key store (`AUTOXIDE_KEY_STORE`)**: with the database and the master key it opens encrypted fields. Rotate the master
  key as above, `autoxide keys rotate-kek`, back up the key store, delete old key store backups.
- **API key**: `DELETE /api/v1/auth/all-api-keys/{id}` (`auth.users.manage`) or `DELETE /api/v1/auth/api-keys/{id}` (own);
  `POST /api/v1/auth/api-keys/{id}/rotate` replaces one.
- **Webhook secret**: rotate it through the API. **Provider credential**: change it at the provider, then in the
  tenant's settings.

## Mass revocation of API keys and sessions

When accounts or devices may be compromised and you cannot tell which:

- **Stop a tenant**: `autoxide tenant suspend <id-or-slug>` (every request 403; undo `resume`) or `PATCH
  /api/v1/kernel/tenants/{id}` `{"status": "suspended", "reason": "…"}` (`kernel.tenants.manage`). Readable but frozen:
  `autoxide tenant read-only` / `writable`.
- **One user**: `DELETE /api/v1/auth/users/{id}/sessions` (`auth.users.manage`); issued access tokens live until expiry
  (`AUTOXIDE_AUTH_ACCESS_TOKEN_SECONDS`, 15 min). `PATCH /api/v1/auth/users/{id}` to disable the account.
- **Every user of a tenant** (no single call):

  ```bash
  cursor=""
  while :; do
    page="$(curl -sf -H "Authorization: Bearer $TOKEN" "$API/api/v1/auth/users?limit=200${cursor:+&cursor=$cursor}")"
    jq -r '.data[].id' <<<"$page" | while read -r id; do
      curl -sf -X DELETE -H "Authorization: Bearer $TOKEN" "$API/api/v1/auth/users/$id/sessions" >/dev/null
    done
    cursor="$(jq -r '.pagination.next_cursor // empty' <<<"$page")"
    [ -n "$cursor" ] || break
  done
  ```

  Then rotate `AUTOXIDE_AUTH_TOKEN_SECRET` so access tokens die at once.
- **Every API key of a tenant**: the same loop over `GET /api/v1/auth/all-api-keys` with
  `DELETE /api/v1/auth/all-api-keys/{id}`; re-issue legitimate keys (`POST /api/v1/auth/api-keys`).
- **Rate-limit flood** (`AutoxideRateLimitedClients`): find the address, API key or tenant in the logs (`rate_limited`
  problems); fix or revoke a runaway integration, limit a flood in the reverse proxy.

Afterwards, read the audit log for what the credentials did ([lost data](#a-customer-reports-lost-data)).

## Restoring one tenant from a backup

No command restores one tenant into a live database (it would overwrite newer data of every tenant irreversibly).

- Restore into a temporary installation (empty database and storage, same `AUTOXIDE_SECRET_KEY`):
  `autoxide restore ./restore-dir`, `autoxide doctor`, `autoxide serve`. Read the tenant's data there (API, or
  `POST /api/v1/kernel/tenants/{id}/exports` with `kernel.data.export`, then `GET …/exports/{export_id}/content`) and put
  back what was lost through the live API (records, revisions, trash, CSV [imports](guides/bulk-import.md) where the module has them).
- Run the module's checks (`autoxide task <module>.<task>`) and tell the tenant what was restored and what is lost.

## An upgrade failed or went wrong

`autoxide upgrade --json` gives `outcome` and `rollback` ([reference](OPERATIONS.md#upgrading-with-one-command)). Full
errors, database addresses included, are in the command's log.

| Outcome (exit) | State | Do |
| --- | --- | --- |
| `refused` (1) | Nothing changed; old servers keep working | Fix what it names (release too old, `--confirm` a manual step, `kernel.database_newer`, failed backup), rerun |
| `failed` (1) | A migration failed; earlier ones stay applied | Keep old servers stopped; fix, rerun (applied ones are skipped), or follow `rollback` |
| `refused` (1), naming moves, splits or merges, sandboxes, guardrails, placements or plans | Nothing changed, no backup taken | [Upgrading from 0.9](#upgrading-from-09): do on the 0.9.1 servers what the message lists, upgrade again |
| done, but misbehaving | — | Stop servers; with the new binary `autoxide rollback --to <earlier> --dry-run`, then `--yes` ([rollback](OPERATIONS.md#rolling-back-to-an-earlier-release)). If it refuses, restore the upgrade's backup (`backup` in the report) |

### Upgrading from 0.9

Release 0.10 keeps every tenant in one database (`DATABASE_URL`) and makes all tenants equals: no sandboxes, no parent and child
tenants, no placements, no moves, splits or merges, and no plans (limits per tenant instead). It cannot finish or clean up what those left, so the upgrade checks first
and **stops, with the database unchanged**, while something of the table below exists. The error names each item.

1. **On a release older than 0.9?** Upgrade to 0.9.1 first (the upgrade stops otherwise, with the database unchanged); also from
   0.9.0 when something of the table below exists.
2. **While the 0.9.1 servers run**, do what the table says.
3. **Stop every 0.9 server and worker.** This upgrade is not a rolling one: 0.9 cannot work on the upgraded database.
4. `autoxide upgrade` with the new binary, then start the new servers (`--dry-run` tells whether it would stop, also while the 0.9.1
   servers still run). If it stops, the 0.9.1 servers can start again on the same
   database: finish what the error lists there, stop them, upgrade again.

| Left in 0.9 | Find it | End it on 0.9.1 | Why the upgrade does not do it for you |
| --- | --- | --- | --- |
| A move that is not over | the error | `autoxide tenant move <tenant> --to <placement>` resumes, `--abort` gives up | Only 0.9 knows how to finish it |
| A split or merge that is not over | the error | `autoxide tenant split --resume <id>` / `tenant merge --resume <id>` | as above |
| A copy of a tenant left on another placement | the error | `autoxide tenant purge-copy <tenant> --placement <placement>` (database gone for good: [below](#a-copy-on-a-placement-whose-database-is-gone)) | Nothing would know about the copy any more |
| A tenant left half-made by a failed split | the error | Erase it: `POST /api/v1/kernel/tenants/{id}/erase` | as above |
| A sandbox | `GET /api/v1/kernel/tenants/{id}/sandboxes` | In its tenant, or as platform staff with `kernel.tenants.manage`: `DELETE /api/v1/kernel/sandboxes/{id}` | A sandbox holds mail and webhooks back; as an ordinary tenant it would send them for real |
| A guardrail | `GET /api/v1/auth/guardrails` in each tenant with child tenants | The tenant that set it: `DELETE /api/v1/auth/guardrails/{tenant_id}`. That tenant was merged into another one: erase it (`POST /api/v1/kernel/tenants/{id}/erase`) | Without it people in the child tenant can do more: someone who may decide that has to |
| A tenant on a placement other than `main` | `GET /api/v1/kernel/tenants?expand=placement` | `autoxide tenant move <tenant> --to main`, then `tenant purge-copy` if a copy is left. Only an active tenant moves: resume a suspended one, move it, suspend it again; erase an abandoned one | Its data is in a database the new release does not open |
| As above, and the tenant came from a split, or was split | the error (`share ids with`) | `tenant move … --to main` fails: a split keeps the ids of the roles in both tenants. Merge one into the other (`autoxide tenant merge <tenant> --into <other> --under-org <unit> --reason <text>`), then erase the merged one. Without merging, suspend a tenant before you erase it. They cannot stay two tenants on the new release | as above |
| A tenant still `moving` or `maintenance` that no move, split or merge holds | the error | No command changes it. Find out why, back up, then on the main database: `UPDATE kernel_tenants SET status = 'active' WHERE slug = '<tenant>'` | The new release has no such status |
| A plan of a tenant that leaves out a module or a feature | the error | Suspend the tenants that must not get it, then set `modules` and `features` of the plan to `["*"]`: `PATCH /api/v1/kernel/plans/{plan}` ([changelog](../CHANGELOG.md)) | Every module is on for every tenant afterwards: API keys issued earlier would work again |
| A plan without a level that the default plan has | the error | Add the level to the plan (a number, or `null` for no limit); `PATCH` replaces the whole `limits` map | "No level" was decided by the server's configuration, which the upgrade cannot see |

Module `auth` checks guardrails after the kernel checked the rest: when both have something left, the second error comes once the
first list is done.

**Before you delete the database of a former placement:** a tenant erased there keeps the records the law makes you keep (the audit
log, documents) in that database, and the new release does not read them. Keep the database, or a backup of it, until their retention
period is over.

Rather keep tenants on databases of their own, sandboxes or parent and child tenants? Stay on 0.9.x.

These do not stop the upgrade, but change:

- **Child tenants** become independent tenants and keep all their data.
- **Delegations end.** People of the former parent tenant can no longer enter the former child tenant
  (`GET /api/v1/auth/delegations` on 0.9 lists who could). Whoever still needs to gets an account in that tenant
  ([invitation](OPERATIONS.md#accounts-of-a-tenant)).
- **Webhooks someone from outside set up in a former child tenant are paused** (`paused_reason` `creator_outside_tenant`; the
  upgrade logs a warning per tenant): endpoints of the whole tenant that people of the parent tenant, support or platform staff
  created, or were the last to change the address or events of or to turn on, also in a tenant a child tenant was merged into.
  - **Tell each tenant in the log**: the upgrade sends it no notice and writes nothing in its audit log.
  - Someone of the tenant (not support or platform staff: only a person of the tenant becomes answerable for the endpoint) goes
    through `GET /api/v1/webhooks?status=disabled` and checks the address; the audit log says who created the endpoint. They delete it, or turn it on
    (`PATCH` with `"disabled": false`) and, within `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS`, send what was missed:
    `POST /api/v1/webhooks/{id}/recover` (deliveries that were waiting) and `…/replay-skipped` (events since).
  - Two kinds are not marked, so check their addresses too: an endpoint made by someone from outside whose events a person
    of the tenant changed later, or that they turned on again, stays on, and one that was off before the upgrade keeps the `paused_reason` it had (or none).
  - `rollback` leaves the paused ones paused.
- **Links handed out before** by such people (shared files, a finished data export) work until they expire or are revoked.
- **Events recorded through a delegation and not delivered before the upgrade** appear in the audit log as `support` access.

#### A copy on a placement whose database is gone

A copy of a tenant on a placement whose database **no longer exists** needs no deleting. Make sure it is gone (not just unreachable: the copy would
stay there unnoticed), back up, then forget the copy on the main database and upgrade again:

```sql
UPDATE kernel_tenant_moves SET error = NULL, keep_source = FALSE
WHERE state IN ('done', 'aborted')
  AND tenant_id = (SELECT id FROM kernel_tenants WHERE slug = '<tenant>')
  AND (SELECT id FROM kernel_placements WHERE name = '<placement>') IN (from_placement_id, to_placement_id);
```

## A customer reports lost data

1. **Change nothing yet.** Note tenant, record, when it was last seen, who can act in the tenant.
2. **Find what happened.** Audit log (`audit.read`):
   `curl -H "Authorization: Bearer $TOKEN" "$API/api/v1/audit?subject=<record id>&limit=50"`, narrowed with `module`,
   `action`, `actor_user_id`, `actor_kind`. Request log: `GET /api/v1/kernel/devtools/requests`
   (`kernel.devtools.read`, `AUTOXIDE_REQUEST_LOG_DAYS`, 14). Server logs by `request_id` and `tenant_id`.
3. **Legitimate change**: undo from revisions or trash where the module keeps them, or write the old value from the
   audit entry back through the API.
4. **A credential that should not have acted**: [revoke](#mass-revocation-of-api-keys-and-sessions), then restore.
5. **No trace**: suspect the platform (`autoxide doctor`, `autoxide migrate status`, recent deployments, manual database
   access); [restore](#restoring-one-tenant-from-a-backup).
6. **Tell the customer** what was found, restored and lost. Personal data involved: [breaches](#personal-data-breaches).

## Personal data breaches

In Vietnam the report to the authority is due **72 hours after detection**. The `privacy` module keeps the breach
register: staff with `privacy.breaches.manage` record the breach at once (`POST /api/v1/privacy/breaches`); the server
sets the deadlines (72 hours for the authority, and for the people affected when location or biometric data is
concerned) and reminds the holders of `privacy.breaches.manage`. Record each notification when it is made. How:
[`PRIVACY.md`, Breach register](PRIVACY.md#breach-register). Without the `privacy` module, record it in your own
process. Find what was reached with the audit log
(`GET /api/v1/audit`), the request log (`GET /api/v1/kernel/devtools/requests`) and the server logs.

## After the incident

Within a week: what happened and when, how it was found, what was done, the cost, what changes (an alert, a check, a
step here). Fix this page where reality differed. A vulnerability in Autoxide goes through
[`SECURITY.md`](../.github/SECURITY.md), not a public issue.
