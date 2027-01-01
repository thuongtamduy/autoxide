# Audit log

The `audit` module keeps an **append-only record of every change**: who (person, AI agent, program, platform staff,
system), what, to which record, when, before and after. No module calls it: it writes one entry per event every module
emits about its own changes, so a new module is audited without changing `audit`.

## Reading the log

Endpoint details (filters, paging, errors): OpenAPI under `/api/v1/audit`; MCP tools `audit.list_entries`,
`audit.get_entry`, `audit.verify_chain`, `audit.get_verification`.

| What | REST | Permission |
|---|---|---|
| List / one entry | `GET /api/v1/audit`, `GET /api/v1/audit/{id}` | `audit.read` |
| Export (NDJSON / CSV) | `GET /api/v1/audit/export?format=ndjson\|csv` | `audit.read` |
| Tamper check: start / latest result | `POST` / `GET /api/v1/audit/verification` | `audit.verify` at the root unit |
| Recent activity as sentences | `GET /api/v1/audit/activity` | signed in |
| Activity of one record | `GET /api/v1/kernel/records/{kind}/{id}/activity` | able to read the record; lines about sharing it: able to list its shares; an event its module limits (`EventInfo::activity_only_for`): one of its permissions across the tenant; never who read its sensitive data |

- Filters (AND, same on list, export and tool): `actor_user_id`, `actor_kind` (`user`, `agent`, `service`, `support`,
  `app`, `system`, `public`; `scim` finds entries of 0.9 and earlier), `subject` (`auth.user:<id>`), `action` (event
  name), `module`, `from` (included) / `to` (excluded). A nonsensical value answers `422 validation_failed` listing
  every problem, never an empty list. `include=actor` (tool `include_actor`) adds who made each change.
- `details.access` tells how the actor came in, when not plainly: `kind` and `id` of a support grant, automation
  run or OAuth grant, and `via: "mcp"` when the call went through the MCP endpoint. `actor_kind` tells the credential, so an
  agent using a person's own session is `user` with `via: "mcp"`: to find everything agents did, take `actor_kind=agent` and
  the entries with that mark (no filter for it: read `details.access.via` of the list or the export).
- Export: oldest first, same filters, reach and masking as the list; CSV cells that a spreadsheet would read as a
  formula get a `'` prefix, as in [bulk export](guides/bulk-export.md). At most 20000 entries and 32 MB of before / after / details, else
  `422 audit.export_too_large`: split the period.

### Who sees what

`audit.read` is granted at a unit like any data permission; each entry keeps the unit of its record (`org_id`; the
root unit for records of no unit):

- `tenant`: every entry; `subtree` / `unit`: entries about records at that unit (and below); `own`: changes the caller
  made.
- An entry out of reach does not exist for you (left out; `GET …/{id}` → 404). An API key "for selected records only"
  sees no entry (entries hold data of every record).
- Before / after of an event carrying personal data is `null` unless you also hold that module's unmasked-personal-data
  permission **at the entry's unit**.
- An event that no running module declares (its module was turned off or removed) shows its name, who, when and which
  record, but no before / after / details, to anyone and in every export: nothing says any more whether it carries
  personal data. The content is still stored; turn the module on again to see it. Only a person's own data export still
  holds the changes to their account.

## Tamper evidence

Entries of a tenant form a **hash chain**: each carries an HMAC-SHA256 of its content and of the previous entry, under
a per-tenant key the database does not hold in clear; changing, removing or inserting an entry breaks the chain from
there. With `AUTOXIDE_AUDIT_ANCHOR_DIR` (or a connector module) a job signs a **checkpoint** of every chain every 15
minutes outside the database, so even a rebuilt chain is detected (setup:
[OPERATIONS](OPERATIONS.md#keys-for-encrypted-data-and-the-audit-log)).

Checks (all read-only):

- `POST /api/v1/audit/verification` / tool `audit.verify_chain` queues a check of the caller's tenant (job
  `audit.verify_chain`: it reads the whole log, so it runs in the background); `GET` / tool `audit.get_verification`
  returns the latest result: `intact` with the entry count, `broken` with the first bad entry and why, or `unchecked`;
  `removed_before` after a purge; `pending` while a check waits or runs. The stored result is signed with the tenant's
  chain key: changed in the database, it reads as `broken`. Not through an API key for selected records.
- Job `audit.scheduled_check`: each tenant once a week on its own, at night (01:00 to 05:00 Vietnam time, a seventh of
  the tenants per night), also while the tenant is read-only. A tenant checked by hand a few days before is skipped.
- `autoxide doctor`: every tenant and the latest checkpoint.
- Task `audit.verify_anchors`: every tenant against every checkpoint.

A check that finds the chain broken, by schedule or by hand, records the event **`audit.chain_broken`**
(`broken_sequence`, `checked_at`): subscribe to it, or send it to a webhook, to be told. Later checks of the same damage
do not repeat it; an earlier entry breaking too, or a break after the chain was intact again, does.

**Rotate the chain key** of every tenant: stop every server writing to the database, then
`autoxide task audit.rotate_chain_key confirm=true`. It first checks every chain and the latest checkpoint (any
mismatch → changes nothing); then per tenant retires the key, re-signs with the new key the proofs kept for deleted
accounts (records, kept past retention, that their entries were erased on purpose) and the proofs of entries whose data
the upgrade `u0003_unkeyed_hashes` removed, and adds `audit.chain_key_changed`.
Afterwards only proofs signed with the current key count. If it stopped half way, new entries and the retention purge
are refused and `autoxide doctor` reports it: rerun with `resume=true` — only if you started that rotation yourself
(with no checkpoint store, also `without_checkpoints=true`). Audit events refused meanwhile are redelivered and land
among failed events after 10 attempts.

## Sensitive data in entries

- **Secrets** are stored as `"[redacted]"` at any depth: field names containing a word `password`, `passwd`,
  `passphrase`, `secret`, `token`, `apikey`, `otp`, `totp`, `pin`, `cvv`, `cvc`, `credential(s)`, `cookie`,
  `authorization`, or a pair `api key`, `private key`, `access key`, `signing key`, `secret key`, `encryption key`,
  `recovery code(s)`, `card number` (words split at `_`, `-`, camelCase: `client_secret`, `refreshToken`,
  `password_hash`, `pin_code`). Kept: a name whose last word only describes the secret (`id`, `ids`, `at`, `count`,
  `changed`, `kind`, `type`, `name`, `expires`, `hint`, `set`, `enabled`: `token_id`, `password_changed_at`) and
  `true` / `false` / `null` values. This is a safety net: modules must never put secrets in events.
- Fields an event declares `hashed` (emails of people without an account in invitations, verified phone numbers) are
  stored only as a keyed hash per tenant: `hmac:<hex>`, HMAC-SHA256 with a key derived from the server's root key for
  that tenant. The same value gives the same hash within a tenant (entries can be matched), another value or tenant
  another hash; a new root key gives new hashes. Entries an older version wrote with a plain SHA-256 (`sha256:`) have their data
  removed by the data upgrade `u0003_unkeyed_hashes`, which keeps the chain checkable (a signed proof per entry); as
  when an account is deleted, the entry keeps who did what, when and the request origin, but loses `access` (it lies in
  `details`). A
  tenant whose chain or chain key does not verify is left as it is: the `audit.unkeyed_hashes` doctor check counts
  what remains; once the chain is repaired, stop every server and run
  `autoxide task audit.clear_unkeyed_hashes confirm=true`: it checks each such tenant's whole chain while holding its
  head (so no server may write). It reads the entries in batches of 500, but checks and changes one tenant in one
  transaction (the check must hold the chain head). Running it while `audit.rotate_chain_key` runs loses no proof: the
  rotation's last batches check the proofs again from the start and sign again, a batch at a time, any proof signed with
  the key just retired; the task reads the keys again while they keep changing under it, up to five rounds, then reports
  the tenant as not finished ("run the task again", not a broken chain). On SQLite run them one after the other: the rotation waits for the
  single write connection and can time out, leaving a rotation to finish with `resume=true`. The upgrade checks the
  whole chain of every tenant that has such entries, so it takes longer on a large audit log, and it cannot be rolled
  back once it removed data. Keep the root key out of
  the database (`AUTOXIDE_SECRET_KEY`): with the key stored in the database, a copy of the database holds both.
- Account deleted → before / after / details of every entry about it are erased; who did what and when stays, and the
  chain still checks.
- **Request origin:** an entry recorded during an API request keeps its request id, client IP address and source port
  (`origin`; filter `request_id=` to match the server's request log). This is the system log of sign-ins
  (`auth.signed_in`, `auth.signed_out`…) and changes the law requires (Decree 333/2026/ND-CP Article 16(6)(b)–(c)): it
  is kept for the whole retention period, also after the account or the tenant is deleted, and signed so a change
  shows as `broken`. IP and port are personal data: shown only with `audit.read_origin` at the root unit.

## How long entries are kept

`AUTOXIDE_AUDIT_RETENTION_MONTHS` (default and minimum 12; a month = 31 days; lower stops the program at startup).
Basis: Decree 333/2026/ND-CP (in force 19/08/2026, detailing Cybersecurity Law 116/2025/QH15) requires system logs
retrievable for at least 12 months (Article 16, clause 6, point c; Article 20, clause 3). Set more when another law
asks for longer.

Daily job `audit.purge` removes old entries from the **start** of each tenant's chain, in batches, never the middle.
Each batch is checked against the chain first (a tampered batch is not removed and the job fails); the chain head then
records, under its signature, where the removed part ended, so verification, `doctor` and checkpoints still check the
rest. An account-deletion entry is removed like any other; first its signed proof is saved in the `audit_forgotten` table (never purged), so erased entries after it still verify. Personal data in entries
is limited as above, per the storage-limitation principle of the Personal Data Protection Law 91/2025/QH15.

## For module authors

Nothing to call: declare events (`Manifest::events`), write them in the change's transaction (`Outbox::record`) with
`{"before": …, "after": …}` and the record's `org_id`. Mark personal-data payloads with `EventInfo::personal(…)`; add
`EventInfo::activity(…)` to show a sentence in recent activity.

`EventInfo::activity_only_for(…)` limits who sees the event in a record's activity. It does not limit:

- the audit log (`audit.read`);
- recent activity and the real-time stream, which apply the event's own permission with its scope (one unit can be enough);
- the export of a person's own data (`GET /api/v1/auth/me/export`): events about their account and those they caused.
