# Audit log

The `audit` module keeps an **append-only record of every change**: who did it (a person, an AI agent,
another program, platform staff, the system), what happened, to which record, when, and the state before
and after. No module calls it: every module emits events about its own changes, and the audit log writes
one entry per event. A module you add is audited without changing `audit`.

## Reading the log

| What | REST | MCP tool | Permission |
|---|---|---|---|
| List, newest first, paged | `GET /api/v1/audit` | `audit.list_entries` | `audit.read` |
| One entry | `GET /api/v1/audit/{id}` | `audit.get_entry` | `audit.read` |
| Export a period as a file | `GET /api/v1/audit/export` | — (use `list_entries`) | `audit.read` |
| Check nothing was tampered with | `GET /api/v1/audit/verification` | `audit.verify_chain` | `audit.verify` |
| Recent activity as sentences | `GET /api/v1/audit/activity` | — | signed in |
| Activity of one record | `GET /api/v1/kernel/records/{kind}/{id}/activity` | — | able to read the record |

Filters combine with AND, the same on the list, the export and the tool:

| Filter | Example |
|---|---|
| `actor_user_id` | changes made by this user |
| `actor_kind` | `agent,service` — `user`, `agent`, `service`, `support`, `app`, `scim`, `system`, `public` |
| `subject` | `auth.user:<id>` — changes to one record |
| `action` | `auth.user_updated` — one kind of change (event name) |
| `module` | `auth` |
| `from`, `to` | `2026-12-01T00:00:00Z` — when the change happened; `from` included, `to` excluded |

`include=actor` (tool: `include_actor: true`) adds the display name of who made each change. A filter
value that makes no sense (an unknown kind of actor, `to` not after `from`, a malformed `subject`)
answers `422 validation_failed` with every problem at once, never an empty list.

### Who sees what

`audit.read` is granted **at a unit of the organization tree**, like any data permission. Each entry
remembers the unit of the record it is about (`org_id`; the tenant's root unit for records that belong
to no unit):

- at depth `tenant`: every entry of the tenant;
- at depth `subtree` / `unit`: entries about records at that unit (and the units below it);
- at depth `own`: the entries of changes the caller made.

An entry outside your reach does not exist for you: the list leaves it out and `GET /api/v1/audit/{id}`
answers 404. An API key "for selected records only" sees no entry at all: an entry holds data of every
record, not only the shared ones. The before / after values of an event that carries personal data are left out (`null`) unless
you also hold that module's permission to read unmasked personal data **at the entry's unit**.

### Export

`GET /api/v1/audit/export?format=ndjson|csv` returns one file, oldest entry first, with the same filters,
reach and masking as the list. NDJSON has one JSON object per line (the fields of the API); CSV has a
header row and the before / after / details values as JSON text. A cell that a spreadsheet would read as a
formula (starting with `=`, `+`, `-`, `@`) is prefixed with `'`. At most 20000 entries and 32 MB of before / after / details per
file: more answers `422 audit.export_too_large` — split the period with `from` / `to`.

## Tamper evidence

Entries of a tenant form a **hash chain**: each entry carries an HMAC-SHA256 of its content and of the
entry before it, under a key of the tenant that the database does not hold in clear. Changing, removing or
inserting an entry breaks the chain from that point. When `AUTOXIDE_AUDIT_ANCHOR_DIR` (or a connector
module) is set, a job signs a **checkpoint** of every chain every 15 minutes and stores it outside the
database, so even rebuilding the whole chain is detected (see [OPERATIONS](OPERATIONS.md#keys-for-encrypted-data-and-the-audit-log)).

Three ways to check:

- `GET /api/v1/audit/verification` (permission `audit.verify` at the tenant's root unit; not through an
  API key for selected records) or the tool `audit.verify_chain`: checks
  the caller's tenant and answers `intact` with the number of entries, or `broken` with the first entry
  that does not match and why. It reads the whole log, so it is slow on a large tenant; it changes nothing.
- `autoxide doctor`: checks every tenant and the latest checkpoint.
- the task `audit.verify_anchors`: checks every tenant against every checkpoint.

To rotate the chain key of every tenant, stop every server writing to the database, then run
`autoxide task audit.rotate_chain_key confirm=true`. It first checks every chain and the latest
checkpoint (and changes nothing if one does not match), then, for each tenant, retires the key, signs
again with the new key the proofs kept for deleted accounts (the record, kept past the retention period,
that their entries were erased on purpose) and adds an entry `audit.chain_key_changed`. From then on only
proofs signed with the key in use count when the chain is checked. If the task stopped half way, new
entries and the retention purge are refused and `autoxide doctor` reports it: run the task again with
`resume=true` — only if you started that rotation yourself (with no checkpoint store, also
`without_checkpoints=true`). Audit events refused meanwhile are delivered again, and land among the failed
events after 10 attempts.

## Sensitive data in entries

- A field whose name says it holds a secret is stored as `"[redacted]"`, at any depth of the payload: a
  name with one of the words `password`, `passwd`, `passphrase`, `secret`, `token`, `apikey`, `otp`,
  `totp`, `pin`, `cvv`, `cvc`, `credential(s)`, `cookie`, `authorization`, or the pairs `api key`,
  `private key`, `access key`, `signing key`, `secret key`, `encryption key`, `recovery code(s)`,
  `card number` — words split at `_`, `-` and camelCase, so `client_secret`, `refreshToken`,
  `password_hash` and `pin_code` all count. A name whose last word only describes the secret (`id`,
  `ids`, `at`, `count`, `changed`, `kind`, `type`, `name`, `expires`, `hint`, `set`, `enabled`, e.g.
  `token_id`, `password_changed_at`) and a `true` / `false` / `null` value are kept. Modules should
  never put secrets in events; this is the safety net.
- Email addresses of people without an account (invitations, failed deliveries) are stored only as a
  SHA-256 hash.
- When an account is deleted, the before / after / details values of every entry about it are erased; who
  did what and when stays, and the chain still checks.

## How long entries are kept

`AUTOXIDE_AUDIT_RETENTION_MONTHS` months (default and minimum 12; a month counts as 31 days). Decree
333/2026/ND-CP (in force from 19/08/2026, detailing the Cybersecurity Law 116/2025/QH15) requires system
logs to stay retrievable for at least 12 months (Article 16, clause 6, point c; Article 20, clause 3), so a
lower value stops the program at startup; set more when another law asks you to keep records longer.

A daily job (`audit.purge`) removes older entries from the **start** of each tenant's chain, in batches,
never from the middle. Before removing a batch it checks it against the chain (a batch that was tampered
with is not removed, and the job fails); the chain head then records, under its signature, where the
removed part ended, so `GET /api/v1/audit/verification`, `autoxide doctor` and the checkpoints keep
checking the rest. The verification answers `removed_before` when entries were removed. The entry of an
account deletion stays until the erased entries after it are old enough too. Personal data inside entries
is limited as described above, following the storage-limitation principle of the Personal Data Protection
Law 91/2025/QH15.

## For module authors

Nothing to call. Declare your events (`Manifest::events`), write them in the same transaction as the
change (`Outbox::record`) with `{"before": …, "after": …}` and the record's `org_id`, and they appear in
the log. Mark an event whose payload carries personal data with `EventInfo::personal(…)`, and give it a
sentence with `EventInfo::activity(…)` to show it in recent activity.
