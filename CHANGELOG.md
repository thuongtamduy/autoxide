# Changelog

Notable changes to Autoxide. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html): while the version is `0.x`, any
release may contain breaking changes, which are always listed under **Changed** or **Removed**
(see [`docs/COMPATIBILITY.md`](https://github.com/thuongtamduy/autoxide/blob/main/docs/COMPATIBILITY.md)).

## [Unreleased]

## [0.0.8] - 2026-12-15

### Added

- Module `notifications`: a group notification can go to every member of a unit instead of the holders
  of a permission: `POST /api/v1/notifications/messages/group` and the MCP tool `send_group_notification`
  take `members: true` (without `permission`), with `include_below` for the whole branch; Rust callers use
  `HolderGroup::members(unit)`. Same permission rule (`notifications.send_group` at the unit, at the root with
  `include_below`), same `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` limit; only the number of people is returned.
- Kernel (experimental tier): `PermissionHolders::members` with `MemberQuery` lists the members of a unit (accounts
  with a membership there, optionally below); module `auth` provides it, `autoxide-testkit`'s `FakeHolders::join`
  fakes it. Module `auth` adds the index `auth_user_role_org_user_idx`.
- Module `privacy`: data subjects without an account can make requests (see, correct, delete…) through a link mailed
  to them: `GET /api/v1/privacy/subjects/{id}/request-token` (or `SubjectConsents::request_token`) gives a signed
  token valid 30 days, and the public `POST /api/v1/privacy/subject-requests` records the request with the same legal
  deadlines and reminders. Staff record requests received in person or on paper for them with `POST /requests`.
  A child's request names the parent or guardian making it (`guardian`), except to withdraw consent, restrict or
  object. Erasing a subject closes their open requests.

### Changed

- Module `notifications`: reminders of `privacy` statutory deadlines now go to the people who hold the permission that
  handles them through a membership at the tenant's root (`privacy.requests.manage` for data subject requests,
  `privacy.breaches.manage` for breaches), found through `PermissionHolders`. When nobody holds it, or no module lists
  permission holders, every tenant admin gets the reminder as before.

### Security

- Module `notifications`: the `dedupe_key` of a sent notification is now unique per kind **and recipient**
  (migration `m0006_dedupe_per_recipient`, column `notifications_messages.recipient_key`). Before, a caller
  with `notifications.send` could tell who the tenant admins are, or who already got a key, by reusing a
  key for another recipient (`tenant_admins` with key `K`, then `user_id = X` with key `K:X`, returned the
  old message only when X was an admin). Retrying the same request with the same key still sends nothing new;
  the same key to another recipient is now a new notification. REST, MCP and manual email alike. Raw
  addresses are kept only as a SHA-256 hash in `recipient_key`, replaced by the retention purge like `address`.
- Module `notifications`: `POST /messages/{id}/retry` and the MCP tool `notifications.retry_message` now also need
  `notifications.messages.read`, since the answer is the send log row (recipient and address); with only
  `notifications.send`, retrying the messages of a `tenant_admins` send revealed the admins' email addresses.
- Module `notifications`: the hourly per-recipient limit counts `tenant_admins` and group sends apart from direct
  sends, so a `throttled` skip no longer tells whether a user is an admin or in a group.
- Module `notifications`: a group send's `dedupe_key` is now unique per kind and group (permission or
  `members`, unit, `include_inherited`, `include_below`). Before, the same kind and key sent to another group
  answered `queued: false` and sent nothing, which told the caller that someone had used that key for some group.
  Repeating, after upgrading from 0.0.7, exactly a group send made with 0.0.7 sends it to the group once more.
- Module `auth`: when a used refresh token of an MCP / OAuth client is sent again, the approval is revoked as before
  and now also records `auth.oauth_refresh_token_reused` and mails the person who approved the client (the client's
  name, never the token; at most one mail per person per hour). The client still gets a plain `invalid_grant`.

## [0.0.7] - 2026-12-15

### Added

- Module `address`: conversion table from the administrative units before 2025-07-01 (province, district, commune) to the
  units in force from that day, from the statistics office's official file (10,571 old-to-new pairs, shipped with the
  server). `GET /api/v1/address/unit-mappings` (filters `old_province`, `old_district`, `old_commune`, `new_commune`),
  MCP tool `address.list_unit_mappings` and `AdministrativeUnits::replacements` for other modules; a commune split over
  several new ones or merged into one gives one item per pair. Run `autoxide task address.import` to load it.
- Module `files`: a file can be attached to a record of another module (`autoxide_files::api::Attachments`, record
  key `<module>.<kind>:<id>`). The owning module checks access to its record, then lists and opens the record's files;
  attaching also needs the right to see the file. `GET /api/v1/files` and the MCP tool `list_files` take
  `attached_to` to list, among the files you may see, those attached to one record. A record's removal (its
  `Removed` lifecycle event, or `detach_record`) detaches its files. Events `files.file_attached`, `files.file_detached`.
- Module `files`: permanent public share links (`permanent: true`, no `expires_at`), for profile pictures and product
  images, need the new permission `files.share_permanent` as well as `files.share`; they work until revoked. Without
  `max_downloads`, their downloads are not counted (no write or audit event per view).
- Module `notifications`: send a notification to everyone who holds a permission at an organization unit ("everyone
  who approves orders at branch A"): `POST /api/v1/notifications/messages/group`, MCP tool
  `send_group_notification`, and `Recipient::Holders(HolderGroup)` for other modules. Needs `notifications.send` and
  the new unit-scoped permission `notifications.send_group` at that unit (at the tenant's root to include the units
  below). The people are looked up in a background job page by page; each goes through their own preferences, quiet
  hours and consent, never gets the same send twice, and is never listed back (only the count). A `dedupe_key` may no
  longer start with `~` (kept for keys the server makes). At most
  `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` people (default 1000) per send (`notifications.group_too_large`); without
  a module that lists permission holders (`auth`) the send is refused (`notifications.group_unavailable`).
- Kernel (experimental, `unstable::access`): `PermissionHolders` lists, one keyset page at a time, the accounts that
  hold a permission at an organization unit — exactly those for whom the permission check at that unit passes, with
  options for grants held only at the unit or anywhere below it. Module `auth` provides it; `autoxide-testkit` has
  `FakeHolders` for module tests.
- Module `privacy`: consent of people without an account. A subject is an email address, phone number, contact id or
  user id (`POST /api/v1/privacy/subjects/resolve`); emails and phone numbers are normalized and kept only as a
  per-tenant keyed hash, never returned. Staff record and read their consents under `/api/v1/privacy/subjects/{id}`,
  export them and erase them (`privacy.subject_erased`); other modules use `api::SubjectConsents`. A signed token puts a
  withdrawal link in mails (`POST /api/v1/privacy/withdrawals`, no sign-in, can only withdraw). MCP tools mirror the
  endpoints.
- Module `privacy`: children's consent (Law 91/2025/QH15 Article 24, Decree 330/2026/ND-CP Article 60). With a birth
  date recorded (`PUT /api/v1/privacy/subjects/{id}/birth-date`), a child's consent counts only with a parent's or
  guardian's (`guardian` on the consent), and from the age set by law with the child's own as well. The age thresholds
  are rules with an effective date (`children` in `GET /api/v1/privacy/rules`). A withdrawal by anyone ends both
  consents. Consent answers show `requires`, `guardian_granted` and the history shows `party`.
- Module `privacy`: `privacy.consent_recorded` now carries `subject_id`, `subject_kind` and `party`; `user_id` is
  `null` for a person without an account.

### Changed

- Module `address`: the shipped Vietnamese list now follows the 2026 changes, as dated lists imported oldest first by
  `autoxide task address.import`: Đồng Nai becomes a city and 10 of its communes become wards (2026-04-30, NQ
  237/NQ-UBTVQH16 and 30/2026/QH16), Quảng Ninh becomes a city (2026-09-01, NQ 36/2026/QH16), Bắc Ninh becomes a city and
  12 of its communes become wards (2026-09-20, NQ 388/NQ-UBTVQH16 and 39/2026/QH16). Codes are unchanged; only names and
  `kind` change, and `as_of` returns the earlier names before each date. Run `autoxide task address.import` again to
  pick them up.
- Module `files`: when a user account is deleted, the files that user uploaded and that are attached to a record of
  another module are kept for the record's owner, with `owner_id` cleared (`null`); their other files are deleted as
  before. `owner_id` of a file and of the `files.*` event payloads, and `expires_at` of a share link, can now be `null`.

### Fixed

- Kernel: in a tenant that has not built an organization tree yet, a grant of depth `subtree` at the tenant's root
  now covers the root itself, as `unit`, `own` and `tenant` there already did and as it does once the tree exists,
  both in per-record checks and in list filters. `PermissionHolders` of module `auth` lists those holders too. Nothing
  else widens: a `subtree` grant at a unit that is not in the tree still covers nothing.

### Security

- Module `auth`: when a refresh token of a session that was already ended (from the session list, by a password
  change, by an administrator…) and not yet expired is sent again, event `auth.revoked_refresh_token_used` is recorded
  and the account owner gets a security mail (at most one per account per hour). Nothing is recorded when the session
  ended because the holder of its live token signed out with it. Using a recovery code records
  `auth.recovery_code_used` (`after.remaining`) and mails the owner. The client still gets
  `auth.invalid_refresh_token`; a refresh that loses a race with sign-out or revocation now gets it too, instead of
  `auth.refresh_token_reused`. Migration `m0008_refresh_signed_out` adds `signed_out` to `auth_refresh_token`.
- Module `auth`: the account owner gets a security mail (English or Vietnamese) when two-step sign-in is turned on
  or off, recovery codes are replaced, a passkey is added, an API key is created, an outside sign-in (OIDC) is
  linked, or a used refresh token is sent again. Mail is sent after the change commits, once per event (at most one
  refresh-token mail per account per hour), never to a self-registered account with an unverified email, and never
  carries a token, code or API key. Event `auth.refresh_token_reused` now carries `after.session_id`;
  `auth.mfa_disabled` is recorded only when confirmed two-step sign-in is removed and carries `after.locked_out`.
- Module `notifications`: a notification link is now checked strictly. A relative link must be a clean path
  (`/orders/1`: no `//` or `\` at the start, no `\` anywhere, no control characters, no encoded `/` or `\` first),
  so `/\evil.com` can no longer redirect a reader to another site. An absolute link must be `https` and point to
  the host of `AUTOXIDE_HTTP_PUBLIC_URL` or a host listed in the new `AUTOXIDE_NOTIFICATIONS_LINK_HOSTS`.
- Module `notifications`: a relative link is joined with the site address in email, digest, SMS and push, so
  the recipient gets a working link; the in-app inbox keeps the relative link.
- Module `organizations`: `GET /units/{id}/ancestors` and the MCP tool `list_unit_ancestors` returned every field of
  each unit above, so someone allowed to read one department saw the details (code, status, status reason, timestamps)
  of all its parents. They now return only `id`, `name` and `unit_type` of each parent (enough for a path such as
  "Company › Branch › Department"); read a unit itself for the rest.

## [0.0.6] - 2026-12-14

### Added

- Benchmark tooling: `scripts/bench-seed.sh large` fills every official module's own tables with millions of rows
  (`autoxide task <module>.bench_seed`, binary built with `--features bench-seed`; batched, SQLite and PostgreSQL),
  with neighbour tenants; `scripts/loadtest.sh` gains `LOADTEST_ONLY=modules` (hot paths of every module),
  `LOADTEST_ONLY=plans` (query plans of the main lists) and `LOADTEST_SEEDED` (measure again on a seeded database).
  Numbers in `docs/BENCHMARKS.md`.
- Documentation website: the Rust API reference (rustdoc of `autoxide-kernel`, `autoxide-testkit` and `autoxide`) is
  published under each version at `/<tag>/api/`; `latest/api/` points to the newest release.

### Changed

- Module `auth`: `PUT /users/{id}/memberships` refuses to add or change a membership at a unit that is not active
  (archived, suspended) with 403 `org_frozen`; keeping or removing one there still works.
- Scheduled backups wait `AUTOXIDE_BACKUP_FIRST_DELAY_MINUTES` (default 10, plus up to a quarter of random jitter,
  never more than half the interval) after a process starts before they run. They can copy rows in batches that rest
  between them, keeping `AUTOXIDE_BACKUP_SPEED_PERCENT` of the time (default 50 on SQLite, 100 on PostgreSQL); the
  backup is still read in one snapshot. `autoxide backup` and `autoxide upgrade --backup` keep copying at full speed.
- Module `notifications`: `GET /me/inbox/unread-count` counts from an index alone (migration
  `m0005_unread_count_index` replaces `notifications_inbox_unread_idx` with `(tenant_id, user_id, read_at, done, id)`).
  On 1 000 000 inbox rows the count for a user with 6 000 unread items drops from 11.4 ms to 0.17 ms on SQLite and from
  1.0 ms to 0.54 ms on PostgreSQL.
- Module `webhooks`: the event fan-out reads only endpoints that are on or were turned off within
  `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS`; endpoints turned off longer ago are no longer read for each event.
- `GET /api/v1/auth/memberships/counts` (and MCP `auth.count_memberships`) pages by keyset over the organization
  units, by unit id: each page counts only its units and their ancestors, instead of reading the whole tree. The
  root is no longer forced first. Kernel: `OrgTree::units_page` and `OrgTree::ancestors_of`; `OrgTree::pairs` is
  removed.
- `GET /api/v1/auth/delegations/tenants` (and MCP `auth.list_child_tenants`) lists the tenants below in tree order
  (each right after its parent, siblings by id) with a new `depth` field, paged by keyset on a new index; the
  16-level limit is gone. The tenant register stores each tenant's path in the tenant tree (`kernel_tenants.path`,
  filled by migration `m0005_tenant_path`). Kernel: `TenantDirectory::tenant_descendants_page` replaces
  `TenantDirectory::tenant_descendants`. Tenant ancestors (delegation and guardrail checks) are read from the
  same path, so a chain deeper than 16 levels is no longer cut short.
- The tenant tree is at most 32 levels deep (the root tenant is level 1). Creating a tenant under a level-32 parent,
  or a split or merge that would go deeper, fails with 409 `tenant_too_deep`.
- MCP tools: the step-up check of a tool with several permissions no longer depends on their order, as in REST;
  a tool declared only with `or_requires` still needs one of its permissions.
- Kernel MCP: `Tool::or_requires` can be called more than once, so a tool accepts the same list of
  alternative permissions as its REST endpoint (`Tool::alternatives`, `Tool::permissions`); `tools/list`
  names every one of them. `notifications.get_notification_branding` now accepts
  `notifications.templates.manage` too, like `GET /api/v1/notifications/branding`.
- Kernel MCP: `autoxide_kernel::mcp::language()` is public, so a module's tool answers in the language of
  the caller (`Accept-Language`), as REST does. The `auth` tools `create_role`, `replace_role` and
  `list_permissions` use it.
- Module `auth`: creating or accepting an invitation to a unit that is not active (archived, suspended) answers 403
  `org_frozen`.
- Module `auth`: creating a SCIM token, an invitation or a sign-in provider (or changing one), or approving a SCIM
  group member, after entering the tenant through a delegation or support access answers 403
  `auth.home_account_required` (a SCIM token was refused with 401 `auth.session_ended`; an invitation was created but
  could never be accepted).
- Module `auth`: `MembershipResponse` gains `tenant_wide_permissions`: the permissions its roles grant at scope
  `tenant`, which apply across the whole tenant even when the membership is at another unit (empty at the root).
- A key listed twice in `Find::newest_per` now returns its row once (was: twice). The webhook endpoint list builds a much smaller statement for each page's latest deliveries.

### Fixed

- Module `auth`: on SQLite, `GET /api/v1/auth/me`, the MCP tool `auth.whoami` and sign-in no longer read every
  membership of the tenant to work out whether the caller's roles require two-step sign-in; the check now reads only
  the caller's own memberships and second factors.
- Module `webhooks`: `GET /api/v1/webhooks` (and the MCP list tool) no longer reads the whole delivery history of the
  endpoints on the page to find each one's latest delivery; the cost now follows the page size (about 30% more
  requests per second at 7 600 deliveries, more with a longer history).
- Module `webhooks`: a delivery whose host name resolves only to private or loopback addresses now fails at once with
  that reason in `last_error` instead of being retried for about a day and a half. Such failures, and those of a URL
  that is itself a private address, now count as final failures for the endpoint pause rule. The address is still
  checked at every connection; resend with `redeliver` or `recover` once it is fixed.
- Module `auth`: the OpenAPI description of `GET /api/v1/auth/oauth/authorize` now matches the server: every invalid
  request answers 400 (codes `auth.oauth_client_invalid`, `auth.oauth_redirect_invalid`, `auth.oauth_request_invalid`)
  and is never redirected back to the client.
- Module `files`: multipart uploads to S3-compatible stores that write XML character references (MinIO writes the
  ETag quotes as `&#34;`) now complete; `ListParts` answers and S3 error messages decode named, decimal and
  hexadecimal entities.

### Security

- HTTP server: at most `AUTOXIDE_HTTP_MAX_CONNECTIONS_PER_IP` (default `256`, `0` = off) open connections from one
  IPv4 address or IPv6 /56 block, counted by the connection's own address; a connection over it is closed at once and
  counted in `http_connections_refused_total`. Connections from `AUTOXIDE_HTTP_TRUSTED_PROXIES` are not counted. One
  client can no longer hold every slot of `AUTOXIDE_HTTP_MAX_CONNECTIONS` with idle connections. Behind a reverse
  proxy that is not listed in `AUTOXIDE_HTTP_TRUSTED_PROXIES`, raise the limit or set `0`.
- HTTP server: a new connection must send its first byte within `AUTOXIDE_HTTP_FIRST_BYTE_SECONDS` (default `10`),
  separate from the 30 seconds allowed to finish the request headers.
- Module `webhooks`: the delivery client also checks the address each connection actually reached and drops it
  before sending when it is not public (unless `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS=true`), as the kernel's
  client for tenant-chosen addresses does.
- Files sent as a stream (`/files/{id}/content`, `/download`, shared links) always carry `X-Content-Type-Options:
  nosniff` and the sandboxing `Content-Security-Policy`, even with `AUTOXIDE_HTTP_SECURITY_HEADERS=false`.
- SQLite: the migration lock file (`<database>.migrate-lock`) is created readable by its owner only (`0600`), like the
  database file; an existing one is tightened.
- Docs: `DEPLOY.md` explains when to set `AUTOXIDE_HTTP_TRUSTED_PROXIES` with `AUTOXIDE_HTTP_CLIENT_IP_HEADER`, and when
  to turn off `h2c` with `AUTOXIDE_HTTP_HTTP2=false`.
- Module `auth`: a SCIM token, a sign-in provider's account linking and an invitation's acceptance now act within the
  guardrails the parent tenant sets, re-checked on every use (a guardrail set after the token was created applies
  from the next request; other servers see it within 30 seconds); `GET /scim/tokens` reports
  `creator_status: missing_permission` when a guardrail removes `auth.scim.manage`.
- Module `auth`: SCIM `PATCH` checks its body before reading the resource, applies its operations outside the write
  transaction (the last of three tries under the lock, so concurrent writes never fail it), matches entries in linear
  time and limits entries per request (`members` ≤ 1000, `emails` and other list values ≤ 100) and in the result
  (`members` ≤ 10 000, `emails` ≤ 100), and the work of an operation on a large list (entries walked times filter
  clauses, and bytes copied into entries by a sub-attribute or filtered write); beyond is `400 invalidValue`.
- Module `auth`: in a guardrailed tenant, a permission the guardrail cuts from a person counts as theirs, when
  checking who may give, delegate or edit a role or act on another account, only if their own lasting roles hold it:
  an administrator can again manage other administrators (session or SCIM token), while someone whose role holds
  everything inside a narrow guardrail cannot act on administrators nor give permissions outside the guardrail (a
  delegation counted those as held). Approving a role activation follows the same rule; delegating the `admin` role
  needs all permissions, not only every permission known today.
- Multi-tenant: with a credential, an `Autoxide-Tenant` header naming a tenant that does not exist answers `403`
  with code `tenant_mismatch`, like a tenant the caller cannot enter; only platform staff with
  `kernel.tenants.read` still get `404` `tenant_not_found`.
- Module `notifications`: email sent to a user account is linked to that account in the `mail` log
  (`Mail::to_user`), so it is part of the person's data export and is deleted with the account.
- Every JSON array (items) and object (keys) in a request body read by the kernel (`ValidJson`) and in MCP tool
  arguments now holds at most 1000, nested ones counted one by one; over it the answer is `422` with code
  `too_many_items`, naming the array or object in `errors`. An input type that needs more declares
  `#[validate(max_items = N)]`; its OpenAPI operation shows `x-max-items: N`, and each MCP tool's `inputSchema`
  shows the cap as `maxItems` / `maxProperties`.

## [0.0.5] - 2026-12-13

### Added

- Module `address`: MCP tool `get_unit` (same service as `GET /api/v1/address/units/{code}`).
- Each field of an approval request's `details` may carry `labels`: readable names of the record IDs it holds
  (e.g. the unit behind `org_id` / `org_ids`), only for records the reader may see, read when shown and never stored.
  Modules provide them with `StartContext::record_labels` (unstable tier); the `organizations` module names units.
- Module `auth`: an approval request shows the name of the account next to `user_id` / `user_ids` (with its email for
  readers with `auth.read_personal`) and the role name next to `role_id` / `role_ids`, to readers allowed to see them.
  The password and confirmation-token fields of passkey and two-step setup requests are `writeOnly` in the OpenAPI
  document.
- Module `auth`: the MCP tool `list_users` takes `status` (`active` / `disabled`) and `include: "roles"`, like
  `GET /api/v1/auth/users`.
- Module `auth`: MCP tools `activate_role`, `list_my_role_activations`, `get_my_role_activation`,
  `end_my_role_activation`, `list_role_activations`, `mark_emergency_account`, `unmark_emergency_account`,
  `list_oauth_grants`, `revoke_oauth_grant`, `list_child_tenants`, `resend_email_verification`,
  `resend_user_email_verification`, `list_user_passkeys`, `list_guardrails`, `list_scim_groups`,
  `list_scim_group_mappings` and `list_scim_tokens`. Each runs the same service with the same permission as its REST
  endpoint; tools that need a password session are not offered to API keys and OAuth clients.
- Module `auth`: read-only permissions `auth.passkeys.read`, `auth.guardrails.read`, `auth.scim.read` and
  `auth.oauth_grants.read`. `GET /api/v1/auth/users/{id}/passkeys`, `GET /api/v1/auth/guardrails`,
  `GET /api/v1/auth/scim/tokens`, `GET /api/v1/auth/scim/groups`, `GET /api/v1/auth/scim/group-mappings` and
  `GET /api/v1/auth/oauth-grants` accept the read permission or the matching `.manage` one;
  `GET /api/v1/auth/delegations/tenants` accepts `auth.delegations.read` or `auth.delegations.manage`.
- Self-registered accounts whose email was never confirmed and that nobody ever signed in to are deleted after
  AUTOXIDE_AUTH_UNVERIFIED_SIGNUP_DAYS days (default 7; `0` keeps them).
- `files.upload_file` MCP tool: add a file of up to 512 KiB in one call with its content as base64, checked, scanned and
  counted against the quota like an upload started with `files.start_upload`. MCP-only clients can now add files.
- Module contract: a module can use another module's trait "if present" — `Manifest::optional::<dyn Trait>()` with
  `StartContext::optional`, and `Manifest::provides::<dyn Trait>()` on the provider, which then starts first whatever
  the registration order.
- Module `files`: virus scanners plug in as modules through `autoxide_files::api::Scanner` (e.g. a ClamAV or cloud
  scanner connector in its own repository). Without one, the built-in clamd connector
  (`AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS`) works as before; setting both is a startup error.
- Module `audit`: a checkpoint store module (`dyn AuditAnchor`) and `AUTOXIDE_AUDIT_ANCHOR_DIR` together are now a
  startup error instead of the module silently winning.
- Module start: a module that asked for a trait with `StartContext::require` and found nothing makes the start fail if
  another module publishes that trait later, instead of running without it.
- Kernel: the dead-letter queue over REST and MCP, within the caller's tenant. `GET /api/v1/kernel/dead-letter/jobs`
  and `POST /api/v1/kernel/dead-letter/jobs/{module}/{id}/retry` list and queue again a module's jobs that failed for
  good; `GET /api/v1/kernel/dead-letter/events` and `POST /api/v1/kernel/dead-letter/events/{id}/retry` do the same
  for event deliveries to one subscriber (event `kernel.event_delivery_retried`). Reading needs `kernel.jobs.read`,
  retrying `kernel.jobs.manage`; MCP tools `kernel.list_dead_jobs`, `kernel.retry_dead_job`,
  `kernel.list_dead_event_deliveries`, `kernel.retry_dead_event_delivery`.
- Kernel MCP tools for REST endpoints that had none: `kernel.list_jobs`, `kernel.get_job`, `kernel.retry_job`,
  `kernel.list_work`, `kernel.count_work`, `kernel.find_records`, `kernel.get_record_activity`,
  `kernel.list_record_types`, `kernel.list_ops_alerts`. Each calls the same service as REST, with the same permission
  and paging parameters.
- Kernel upgrades of helper tables: when the kernel changes a helper table (`<module>_jobs`, `<module>_events`), it
  adds a step `h0001_<what>` to every module whose migration creates that table, right after that migration,
  recorded in the module's own `<module>_migrations` (modules of other repositories included, with no new migration
  of theirs). `migrate status` lists it; `migrate down` and backups treat it like any other step. `rollback --to` follows the
  kernel's release for these steps (also for modules the release file does not track), and reverting the migration
  that creates the table reverts them too.
  Migration names starting with `h` and a digit are reserved for these steps.
- `h0001_jobs_dead_letter_idx`: a partial index on `<module>_jobs` for the dead-letter list of a tenant
  (`GET /api/v1/kernel/dead-letter/jobs`), so it no longer sorts every failed job of the tenant.
- Setting `AUTOXIDE_HTTP_HTTP2` (default `true`): `false` serves HTTP/1.1 only on the API port, for a reverse proxy
  that talks HTTP/1.1 to Autoxide.
- Account mails (email verification, password reset, sign-in link, email-change notice) have their own
  sending budget per tenant (AUTOXIDE_MAIL_ACCOUNT_PER_MINUTE, default 30; AUTOXIDE_MAIL_ACCOUNT_PER_HOUR, default 300):
  a burst of other mail no longer delays them past the expiry of their link. Modules mark such a mail with
  `Mail::account()` (`MailPriority::Account`, unstable tier). Verification mails of self-registered accounts not yet
  confirmed keep using the ordinary budget.
- Module `mail`: deleting a user account (`auth.user_deleted`) deletes the mail log entries and bounce records linked
  to it, also while the module is turned off; a spam complaint or manual suppression stays, unlinked from the account.
  A sender links a mail to the recipient's account with `Mail::to_user`; the personal data export lists linked mail
  and bounces even after the person changed their email, and shows every linked bounce record under `bounces`
  (was the single `bounce`).
- Module `notifications`: MCP tools for every remaining endpoint, with the same permission, input and paging as REST:
  `get_notification_message`, `send_platform_notice`, `count_my_unread_notifications`,
  `list_my_notification_preferences`, `set_my_notification_preferences`, `get_web_push_key`,
  `add_my_push_subscription`, `remove_my_push_subscription`, `add_my_device_token`, `remove_my_device_token`,
  `get_notification_template_draft`, `delete_notification_template_draft` (refuses an AI agent, like REST),
  `list_notification_template_versions`, `test_send_notification_template`, `get_notification_branding` (needs `notifications.templates.read` or `notifications.branding.manage`) and
  `set_notification_branding`. Publishing, unpublishing and rolling back a template stay REST only.
- Module `notifications`: the send log has an index for each of its filters (`status`, `kind`, `channel`, `user_id`)
  that matches its order (new migration `m0004_message_list_indexes`).
- Module `privacy`: a request to restrict (`restrict`) or object to (`object`) processing now takes effect when it is
  recorded: `Consents::has_consent` answers `false` and the new `Consents::is_restricted` answers `true` for its purpose
  (no purpose: every purpose) until the request is rejected or the person consents to that purpose again; completing
  the request keeps it in force; a type implementing `Consents` must implement `is_restricted` (no default). Event
  `privacy.processing_restricted` (`autoxide_privacy::api::restriction` reads it); `effective` in the consent lists
  follows the same rule. **After upgrading**, `restrict` / `object` requests that were
  already completed take effect too: they block their purpose until the person consents to it again.
- Module `privacy`: a request to delete closes with proof, in its `privacy.request_updated` event and the subject's data
  export: the account deletion event that closed it, or — when staff close it as `completed` — who confirmed it and
  which modules still held data in the person's export then.
- Module `audit`: the personal data export (`GET /api/v1/auth/me/export`) includes the person's audit entries — what
  they did (without before / after values) and the changes to their own account.
- Module `audit`: every export of the audit log is recorded as event `audit.log_exported` (who, filters, format, number
  of entries), and so lands in the audit log itself; MCP tool `list_activity`, the same answer as
  `GET /api/v1/audit/activity`.
- Module `mail`: the personal data export includes the person's current address, its bounce / suppression record and
  the log of mail sent to it (masked recipient, template, status — never subject or body).
- Module `privacy`: rejecting a `restrict` / `object` request, or its cancellation when the account is deleted, records
  event `privacy.processing_resumed` (`autoxide_privacy::api::PROCESSING_RESUMED`; `restriction` reads it too).
- Module `privacy`: `POST /api/v1/privacy/requests/{id}/lift` and MCP tool `privacy.lift_privacy_restriction` lift a
  completed `restrict` / `object` request with a reason (`privacy.requests.manage`); the request becomes `lifted` and
  `privacy.processing_resumed` is emitted. Request events carry `lifted_at` / `lifted_by`. After an account deletion,
  every request of that person has `subject_deleted_at` set (and `resolution` "The account and its data were
  deleted.") and can no longer be lifted (`409 privacy.request_subject_deleted`).
- **privacy**: 19 more MCP tools for `privacy` (purposes and notices, consent history, recording consent for a person, requests, breaches, dossiers, legal deadlines), same permissions, scope and agent approval as REST. `export_privacy_request_data` stays approval-gated for agents.
- Module `privacy`: when an account is locked out because someone else may have held it (`auth.access_revoked`,
  reason `locked_out`), the consents recorded before are voided: a withdrawal with `channel: "voided"` is added to the
  history and `privacy.consent_recorded` is emitted.
- Webhooks MCP now covers every endpoint operation: `list_event_types`, `get_endpoint`, `create_endpoint`, `update_endpoint`, `delete_endpoint` and `rotate_secret` (same permission, step-up and results as REST; the ones that return a secret are never replayed by idempotency). List tools take `order`.
- `GET /api/v1/webhooks/deliveries` (and `list_deliveries`) filter by `event_name` and by creation time (`from` inclusive, `to` exclusive); new indexes keep the list ordered and fast.
- Module `webhooks`: events an endpoint would have received while turned off (by a person or by the server) are kept
  as deliveries with status `skipped`, not sent, during the first `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` days it is
  off. `POST /api/v1/webhooks/{id}/replay-skipped` (MCP tool
  `replay_skipped`) queues them again once the endpoint is on: 100 per call, each one once even when called again or
  at the same time, needs a recent sign-in, an AI agent needs a person's approval, and it shares the hourly limit of
  `recover`. The delivery list filters on `status=skipped`.

### Changed

- Module `address`: importing a correction list with the same effective date as the list in use now rewrites that
  list's units in place instead of failing on the `(country, code, valid_from)` key; a list older than the one in use
  is refused (`address.import_older`). The list in use is the one with the latest effective date.
- Module `address`: `GET /api/v1/address/units` is paged in code order like the province and commune lists (`order`
  `asc` / `desc`, new index). "Today" is the date in Vietnam (+07:00), not in UTC.
- Module `address`: `GET /api/v1/address/units`, `GET /api/v1/address/units/{code}` and `POST /api/v1/address/validate`
  accept `as_of`; so do the MCP tools `search_units` and `validate_address`, and `AdministrativeUnits::validate`
  (new `as_of` argument).
- auth: secret fields of request bodies (invitation, API key, service-account key, account deletion, re-authentication,
  OAuth token, revoke and consent bodies) are marked `writeOnly` in the OpenAPI document.
- auth: new migration `m0005_list_indexes` adds indexes so every paginated list (users, end users, API keys,
  memberships, sessions, invitations, passkeys, role activations, emergency accounts, support requests, guardrails)
  reads its pages straight from an index on SQLite and Postgres.
- auth: new migration `m0006_delegation_role_index` indexes the live delegations of a role, read on every request
  that enters a child tenant by delegation and by `GET /api/v1/auth/me/tenants`.
- Module `auth`: the MCP tools `create_invitation` and `resend_invitation` take an optional `language` (`en`, `vi`,
  or an `Accept-Language` value) for the mail; without it the mail uses the caller's account language, else
  English (REST without `Accept-Language` always sends English). `create_invitation` always sent English before.
- Module `auth`: deleting another user's account (`DELETE /api/v1/auth/users/{id}`, MCP `delete_user`) and enabling a
  disabled end-user account (`PATCH /api/v1/auth/end-users/{id}`, MCP `update_end_user`) need a recent sign-in
  (step-up), like enabling a staff account. Checks before acting on another account read the latest committed data.
- Module `auth`: the platform tenant no longer grants delegations (422, field code `auth.delegation_from_platform`);
  platform staff enter tenants with support access, and older platform delegations neither open a tenant nor appear in
  `GET /api/v1/auth/me/tenants`. A child tenant can revoke a delegation it received with
  `DELETE /api/v1/auth/delegations/{id}` (MCP `revoke_delegation`). Entering a child tenant
  applies a role's latest rules, such as a newly required second factor, at once.
- `AUTOXIDE_HTTP_METRICS=true` without `AUTOXIDE_HTTP_METRICS_ADDRESS` now stops the server at start with an error: `/metrics` has no authentication and is no longer served on the public port.
- `/health/ready` follows the main database only; a dead read replica no longer fails readiness (gauge `database_read_replica_up`).
- Secret settings (`DATABASE_URL`, `AUTOXIDE_SECRET_KEY`, SMTP URL, `AWS_SECRET_ACCESS_KEY`, …) can be read from a file with `<NAME>_FILE`.
- OpenTelemetry: `OTEL_TRACES_SAMPLER`, `OTEL_TRACES_SAMPLER_ARG` and `OTEL_EXPORTER_OTLP_HEADERS` are supported.
- `compose.yml` loads the address reference data on start; the Kubernetes example creates the first administrator, loads the reference data and restricts who can reach the pods.
- Reads that decide a write now see the latest commit when the read connection is a lagging replica: attaching a
  domain to an organization unit, and the file storage usage reported to plans. The tenant-wide trash list of `files`
  has a matching index (new migration), and organization reads no longer run an extra query to check the root unit.
- The MCP guide now says approval is declared per endpoint (`x-approval`), not for every `DELETE`, and shows curl calls for `initialize`, `tools/list` and `tools/call` with an `Idempotency-Key`.
- Tenant data exports: creating a download link for a suspended tenant answers `tenant_suspended` (links work only
  while the tenant is active); platform staff download a suspended tenant's export with the signed-in `content`
  endpoint.
- MCP: a tool error `precondition_failed` (stale `version`) carries `current`, the record as it is now, and its
  `version`, as the REST `412` carries `current` and `ETag`.
- `GET /api/v1/kernel/devtools/requests` and the MCP tool `kernel.request_log` report every problem of the filters
  and the paging parameters in one `422`.
- `POST /api/v1/kernel/tenants/{id}/erase` reports every problem of `confirm`, `reason` and the tenant in one `422`.
- Kernel: a page ordered by a sort column (`Find::page_by`, `Find::page_by_keyed`) for a caller who sees their own
  records plus records shared with them runs as two index-driven queries, as the default page already did. Module
  `notes`: a list sorted by `title` or `updated` for such a user no longer reads every note of the tenant.
- Module `notes`: the list of notes takes `sort` (`created`, `updated`, `title`) and `q` (search in the title), on
  REST and in the tool `list_notes`; every sort has a matching index (migration `m0002`), so the first page of a
  large tenant no longer reads and sorts every note (100 000 notes: 18 ms → 2 ms on SQLite). The trash list has a
  matching index too.
- Module `notes`: a note carries `version` (the `ETag` of REST); the tool `update_note` takes it and answers
  `precondition_failed` for a stale one, like `If-Match`. New tool `get_note_stats` (behind the flag `notes.stats`).
  `notes_note.org_id` is NOT NULL (rows without a unit move to the root unit). Declares its personal-data retention.
- Module `notifications`: `PUT /api/v1/notifications/me/preferences` returns how many choices were saved
  (`{"data": {"saved": n}}`) instead of an unpaged list; read the choices with `GET /me/preferences`.
- Module `notifications`: a kind can be server-only (`NotificationKind::server_only()`; every `security` kind and
  every kind of `notifications`, including `notifications.platform_notice`). `POST /messages`,
  `POST /messages/email` and the MCP send tools refuse it (422, `automatic` on `kind`), and
  `POST /messages/{id}/retry` refuses a message of it sent by hand. `GET /kinds` shows `server_only`.
- Module `notifications`: tenants cannot replace the template of `notifications.platform_notice`
  (`notifications.template_locked`).
- `scripts/loadtest.sh` seeds the inbox with `POST /platform-notices`.
- **privacy**: `POST /api/v1/privacy/requests/{id}/export` and the `export_privacy_request_data` tool answer with `Cache-Control: no-store`: the idempotency store no longer keeps a data subject's data (a repeat with the same `Idempotency-Key` gets `409 idempotency_result_not_kept`). The `record_user_consent` and `set_my_consent` tools are no longer marked idempotent: each call appends a consent record.
- Module `webhooks`: after an endpoint changes (owner, events, URL, turned on), a delivery recorded before the change
  is checked again against the endpoint's current events and owner before it is sent; one that no longer qualifies
  ends `failed` without a request.
- Module `webhooks`: filtering deliveries by `from` / `to` reads only that time range of the index instead of every
  delivery in scope.
- Webhook deliveries are retried for about a day and a half (50 attempts, waits doubling from 2 seconds up to one hour, with jitter) instead of about two hours.

### Fixed

- Module `auth`: sending a request again with the same `Idempotency-Key` returns the first answer for endpoints that do
  not return a secret (roles, memberships, users, guardrails, sessions, end users, delegations, support, SCIM
  provisioning) instead of 409 `idempotency_result_not_kept`. Endpoints that return a token, key or code shown once
  keep `Cache-Control: no-store` and the 409.
- The documentation of `POST /api/v1/auth/logout` now says that the session's access tokens stop working at once.
- MCP tools `kernel.export_tenant`, `kernel.get_tenant_export` and `kernel.cancel_tenant_export` take the same
  permissions as their REST endpoints (`kernel.data.export`, or `kernel.tenants.operate` for platform staff), so
  platform staff can use them on the platform tenant as over REST.
- Kernel job queue on PostgreSQL: a worker's claim picks its jobs once, in a `MATERIALIZED` CTE, so one claim never
  takes more jobs than its limit.
- MCP tools `kernel.list_work`, `kernel.get_record_activity`, `kernel.navigation` and `kernel.move_tenant` answer in
  the language of the MCP request's `Accept-Language`, as their REST endpoints do (they always answered in English).
- `GET /api/v1/kernel/work/counts` and the MCP tool `kernel.count_work` share one cache of counts.
- Kernel: the directories created for the SQLite file are readable only by the user running Autoxide (`0700`, on
  Unix); existing directories keep their permissions. A `DATABASE_URL` path with `%xx` escapes now creates the
  directory at the decoded path, where the file is opened.
- The cache of `GET /api/v1/kernel/work/counts` and `kernel.count_work` is kept per set of access rights, so two
  credentials of the same person with different permissions (a session and an API key or agent) each get their own
  counts.
- `POST /api/v1/kernel/approvals/{id}/reject` checks that the caller may decide before checking `reason`.
- Module `notifications`: the personal data export no longer stops at the newest 1000 inbox items and 1000 sent
  messages; it holds every one.
- Module `mail`: `GET /api/v1/mail/bounces?suppressed=` reads through an index of its own instead of every bounce of the
  tenant.

### Security

- Added checks on sign-up, email confirmation, sign-in, API keys, SCIM tokens and OAuth / MCP client approval for accounts whose email is not yet confirmed; some of these actions now need a recent sign-in (`auth.email_verification_required`, `auth.verification_sign_in_required`, `step_up_required`).
- Sign-in attempts are rate limited more consistently (`auth.login_busy`), and the public account forms are limited per network and per email.
- Approval requests mask more secret values in `details` (marked `writeOnly` in the API description).
- Added limits on the HTTP server (idle connections, header size, HTTP/2 buffers and streams).
- Files kept on local disk and the SQLite database file are created readable only by the user running the server; the systemd example sets `UMask=0077`.
- Tenant data exports now follow the tenant's state (`tenant_suspended`, `tenant_maintenance`).
- Module `notifications`: sending to raw email addresses or phone numbers needs the new permission `notifications.send_external`; sending decisions and content read the latest commit; preferences and registered devices are reset when an account is locked out.
- Module `webhooks`: delivery bodies are removed `AUTOXIDE_WEBHOOKS_KEEP_BODIES_DAYS` days (default 7, 1 to 30) after the delivery ended; such a delivery shows `payload: null` and cannot be sent again (`409 webhooks.delivery_body_removed`).
- Web push subscriptions and mobile device tokens are removed when an account is locked out (`auth.access_revoked`).

## [0.0.4] - 2026-12-12

### Added

- An approval request for an AI agent's command now carries `details`: every query parameter and body field of the
  command (and the full path when the summary cuts it), read from exactly the bytes the agent must send again, each
  value as JSON. Secrets are masked: fields the request schema marks `writeOnly` or `format: password`, and declared
  fields named like a password, token, API key or card; keys of a free-form object (such as message parameters) stay
  visible. Nothing is cut: a command too large to show in full (over 50 fields or 32 KiB) is refused with 422.
  `details` is shown only when reading one request (`GET /api/v1/kernel/approvals/{id}`, new MCP tool
  `kernel.get_approval`, the 202, the answer to a decision), to the credential that asked and to people who may
  decide it; lists leave it out. It is cleared 30 days after the request expired (job `kernel.clean_approvals`) and
  when the account of the person who asked is deleted (their waiting commands then expire), and is part of that
  person's data export (`approval_requests`).
- Module `auth`: MCP tools for administrators and AI agents — `get_user`, `delete_user`, `end_user_sessions`,
  `remove_user_passkey`, `remove_user_passkeys`, `list_emergency_accounts`, `list_end_users`,
  `get_end_user`, `update_end_user`, `list_all_api_keys`, `revoke_any_api_key`, `list_service_account_api_keys`,
  `delete_service_account`, `get_oidc_provider`, `applied_guardrails`, `set_guardrail`,
  `remove_guardrail`, `list_delegations`, `revoke_delegation`, `resend_invitation`, `create_scim_group_mapping`, `delete_scim_group_mapping`,
  `approve_scim_group_member`, `revoke_scim_token`. Each runs the same service with the same
  permission as its REST endpoint; risky writes wait for a person's approval when an AI agent calls.
- OpenAPI: `POST /api/v1/privacy/me/requests` and `PUT /api/v1/privacy/me/consents/{purpose_id}` list the `403`
  response `privacy.not_a_person` (a service account has no personal data of its own).
- Module `files`: `PATCH /api/v1/files/{id}` renames a file (cleaned like at upload; `If-Match` / `ETag` guard against
  overwriting; `GET /api/v1/files/{id}` now returns the `ETag`, and files have `updated_at`), with the event
  `files.file_updated` and the MCP tool `files.rename_file`. `GET /api/v1/files` and `files.list_files` filter by name
  (`q`, accent-insensitive), media type (`content_type`, full or prefix such as `image/`), creation time
  (`created_from`, `created_to`) and virus scan state (`scan_status`). Migration `m0003_file_rename_and_filters`.
- Module `idempotency`: its stored responses now appear in the personal data retention register
  (`idempotency.records`, one day), and `idempotency_requests_total{outcome}` and
  `idempotency_records_removed_total` count replays, conflicts and cleanup.
- Mail: `cc`, `bcc` and attachments (files of the `files` module, by id) on `Mail`. Each recipient is sent, counted
  against the sending limits, matched against the suppression list and logged on its own (`copy` in
  `GET /api/v1/mail/messages`); `bcc` addresses never appear in any header. Attachments are read with the rights of
  `Mail::on_behalf_of` when queued and again when sent: a file deleted or no longer viewable fails the mail with
  `failure: mail.attachment_unavailable`. New settings `AUTOXIDE_MAIL_MAX_RECIPIENTS`, `AUTOXIDE_MAIL_MAX_ATTACHMENTS`,
  `AUTOXIDE_MAIL_MAX_ATTACHMENT_BYTES`. In a sandbox, a mail with any recipient outside the allowed staff is held back
  whole.
- Notification kinds can require consent to a `privacy` purpose (`NotificationKind::requires_consent`, shown as
  `consent_purpose` in `GET /api/v1/notifications/kinds`). Without a consent that counts when each message is sent —
  never given, withdrawn after the message was queued, a raw address, or no `privacy` module — every channel is skipped
  with the new reason `no_consent`.
- Module `notifications`: a kind that requires consent is not sent by email with `cc` or `bcc` copies, because a copy
  address has no account whose consent can be checked (`422 validation_failed`, field `cc` or `bcc`, code
  `consent_required`). A digest email asks again for the consent of every kind it summarises before each send and retry.
- Module `notifications`: `POST /api/v1/notifications/messages/email` (MCP tool `send_notification_email`) sends a
  notification by email only, to one user or address, with `cc`, `bcc` and attached files of the `files` module read
  with the caller's rights. Every input problem, including files the caller cannot view and the `mail` module's limits,
  is reported at once. The subject and text are built when the request is accepted, so a later template change does not
  change the email, even when retried. An AI agent's call waits for a person's approval. The event
  `notifications.email_requested` records who asked, the kind, the number of recipients and the file ids. Blind copy
  addresses never appear in notifications' responses, send log, events or exports; once handed to the `mail` module
  they follow its rules (masked in its mail log, never in a header).
- Module `mail`: `autoxide_mail::api::MailCheck` checks a mail against the sending rules (addresses, limits,
  attachments) without queuing it.
- Tenant admins are now notified (in-app and email) when the server turns a webhook endpoint off, when a file is
  quarantined for malware, and when a mail address is suppressed after bounces or a spam complaint. Repeats are folded
  (once per endpoint per day, once per hour for files and mail); notices carry ids and reason codes, never addresses or
  file names.
- Module `organizations`: MCP tools now cover the whole REST surface — `list_unit_ancestors`, `list_unit_types`,
  `create_unit_type`, `update_unit_type`, `delete_unit_type`, `list_available_settings`, `clear_setting`, `get_group`,
  `update_group`, `delete_group` and `list_group_members`. Deleting a unit type or a group and clearing a setting wait
  for a person's approval when an agent calls them, like the REST endpoints. `set_setting` no longer clears a setting
  with `value: null`; use `clear_setting`.
- Module `privacy`: the tenant's legal-entity profile for personal data protection (organisation name, tax code, address,
  representative, contact, data protection unit) under `GET` / `PUT /api/v1/privacy/controller` with `ETag` /
  `If-Match`, and MCP tools `get_controller_profile` / `set_controller_profile`. Dossiers started with `prefill: true`
  copy it into the controller line of `parties` and into `protection_contacts`; completed dossiers keep their copy.
  Uses `privacy.dossiers.read` and `privacy.dossiers.manage`.
- Module `privacy`: the processing register and the impact assessment dossiers Vietnamese law asks for (processing,
  and transfer of personal data abroad) under `/api/v1/privacy/dossiers`, with MCP tools: versions, `draft` →
  `final` → `submitted` (a draft can be discarded), item-by-item JSON export, and a first draft filled from declared
  purposes, the processors register and retention periods. Required items are dated data in the rules
  (`GET /api/v1/privacy/rules`, `dossiers`), now also with the version in force from 15 November 2026 (Decree
  392/2026/ND-CP). New permissions `privacy.dossiers.read` and `privacy.dossiers.manage`.
  Creating and submitting a dossier waits for a person's approval when an AI agent calls it (REST, GraphQL and MCP).
- Releases now include `autoxide-X.Y.Z.intoto.jsonl`, the SLSA provenance of every downloadable file and of
  `SHA256SUMS`; verify a file offline with `gh attestation verify <file> --bundle <that file>`.
- Module `auth`: service accounts — identities that are not people (no email, password or sign-in) and act only
  through their API keys with the roles they were given. `GET/POST /api/v1/auth/service-accounts`,
  `GET/PATCH/DELETE /api/v1/auth/service-accounts/{id}`, `GET/POST /api/v1/auth/service-accounts/{id}/api-keys`;
  permissions `auth.service_accounts.read` and `auth.service_accounts.manage`; events
  `auth.service_account_created`, `auth.service_account_updated`, `auth.service_account_deleted`; MCP tools
  `list_service_accounts`, `get_service_account`, `create_service_account`, `update_service_account`. Creating a key
  needs a recent sign-in and every permission the service account has. At most 50 per tenant, outside plan seats;
  never the `admin` role or a role that requires two-step sign-in. `GET /api/v1/auth/users` lists people only, and
  `GET /api/v1/auth/users/{id}` has a new `kind` field. Migration `m0003_service_accounts`.
- Module `privacy`: a service account cannot make a data request or give consent for itself (`privacy.not_a_person`).
- Module `organizations`: `PATCH /api/v1/organizations/units/{id}` (and MCP tool `update_unit`) takes `unit_type` to
  change a unit's type (needs `organizations.units.write`; not the root, not `tenant`). The unit then counts against
  the new type's limit (`organizations.units.<type>`, `limit_exceeded` when full) and frees a slot of the old one; the
  event `organizations.unit_updated` carries both types.
- Webhooks: a tenant's plan can now cap how many webhook endpoints it keeps, with the new limit `webhooks.endpoints`
  (paused and turned-off endpoints count too). Creating one past the cap answers `403 webhooks.endpoint_limit_exceeded`
  (REST and MCP); deleting an endpoint frees its slot. With no plan, or a plan that does not set the limit, endpoints stay
  unlimited.

### Changed

- Approval requests and approvals created before this version no longer match: the request hash now covers the full
  request path. After upgrading, an agent whose command was waiting for approval (or already approved but not yet
  used) sends the command again to get a new approval request.
- Pagination: a `next_cursor` remembers the `order` of the page that issued it (the list's `sort` was already part of
  it). Sending it with another `order` now answers `422` (`validation_failed`, `errors[].code` `order_mismatch` on
  `cursor`) instead of silently continuing from a different place. A bare UUID is no longer accepted as a `cursor`:
  pass the `next_cursor` unchanged. Rust: `pagination::text_key_cursor` takes the `Order` as a third argument;
  `unstable::pagination::id_cursor` builds the cursor of a list sorted by ID.
- A JSON body with several fields of the wrong shape (missing, wrong type or format, unknown) answers one
  `422 invalid_body` that lists every such field in `errors[]` (`code` `required` or `invalid`; the unknown fields of
  an object in one entry; at most 50 entries, then one `more_errors` entry), instead of only the first one. Value
  rules (`validation_failed`) are still checked once the body has the right shape. Rust: the type read by
  `ValidJson<T>` must also derive `Schema` (it already does when it is an endpoint's `request_body`).
- Module `notifications`: the `dedupe_key` of a notification is now unique per kind (and channel), not across the
  whole tenant, so one kind can no longer make another kind with the same key look already sent. Migration
  `m0003_dedupe_per_kind`; rolling it back needs a tenant without two kinds sharing a key.
- Modules `notes` and `webhooks`: creating a note or a webhook endpoint without `org_id` picks the unit the same way
  as every module (`Principal::default_unit`). A caller who works in several units gets 422 `org_required` (field
  `org_id`) instead of `notes.org_required` / `webhooks.org_required`; a caller without a grant of the permission
  gets 403 `permission_denied` at once instead of a later refusal at the tenant root; an API key for selected records
  only gets 403 `org_out_of_scope`, as when it names a unit; with a branch-bound API key whose owner holds the
  permission across the tenant, a new note goes to the key's unit instead of the tenant root (which the key cannot
  write).
- Kernel: `Principal::default_unit` is now `async` and takes a database handle (`read_latest()`). For an API key
  bound to a unit it counts only the part of each grant inside that unit: a grant covering the unit (`tenant`, or
  `subtree` at or above it) picks the unit itself, grants inside it pick their own unit, grants outside it are
  ignored, and 403 `org_out_of_scope` when none is left (before, a `subtree` grant above the key's unit picked a unit
  the key could not write, and grants outside the key's unit could force 422 `org_required`).
- Module `auth`: `PUT /api/v1/auth/roles/{id}` refuses to turn on `requires_mfa` while a service account holds the role
  (`409 auth.role_held_by_service_account`); assigning roles a service account cannot hold is reported together with
  the other input errors of `PUT /api/v1/auth/users/{id}/memberships`.
- Module `auth`: the API-key kind `service` is now only for keys of service accounts; asking for it on
  `POST /api/v1/auth/api-keys` answers `422 auth.api_key_kind_reserved`. Existing `service` keys of people become
  `human` (migration `m0003_service_accounts`); they keep working as before.

### Removed

- Kernel: `Permission::scoped` and `OrgTarget::new` are removed, and `Principal::grants` / `Principal::home_org` are
  no longer public. Declare a unit-level permission with `ScopedPermission::new`, name a record with
  `OrgTarget::owned` / `OrgTarget::unowned`, pick a new record's unit with `Principal::default_unit`, and check or
  filter with `require_at` / `check` / `scope`.

### Fixed

- Agent commands that wait for approval: two requests at once for the same command from an agent without an API key
  or OAuth grant now record one approval request, not two (on SQLite and PostgreSQL).
- Agent commands that wait for approval: sending the same command again while it waits (same credential, method,
  address and body, also two requests at once) returns the existing approval request instead of recording a new one.
  The request's `summary` carries the full path (`DELETE /api/v1/organizations/unit-types/region`). The OpenAPI
  document now declares the `409` and `503` answers of these commands.
- Documentation: new GraphQL guide with a first query; webhook guide names both local-trial switches
  (`AUTOXIDE_WEBHOOKS_ALLOW_HTTP`, `AUTOXIDE_WEBHOOKS_ALLOW_PRIVATE_NETWORKS`) and sends `Idempotency-Key` in its
  examples; Getting started shows how to create the first unit type and unit; the OpenAPI conventions say that a `4xx`
  answer is replayed for 24 hours under the same `Idempotency-Key`.
  Getting started says every tenant starts with the unit type `tenant` and a root unit named `Default`, created on the
  first request that touches the organization tree. `autoxide doctor` reports OAuth for MCP as the check
  `auth.mcp_oauth`, with the issuer when on and a hint naming the two settings when off.
- Errors for AI agents: a path parameter of the wrong type answers `400 invalid_path_parameter` that keeps the
  parameter name, the value and the reason, in English and in Vietnamese. A JSON body field of the wrong type or format
  is reported in `errors[]` with its `field` (`invalid_body`; the first wrong field only). A missing `current_password`
  now says a `reauth_token` can be used instead. `auth.invalid_token` says the access token or API key is not valid.
  `/llms.txt` says REST errors carry `detail` (MCP: `message`).
- The error `idempotency_result_too_large` no longer says the first request succeeded: it may have failed too.
- Module `privacy`: the legal basis in `GET /api/v1/privacy/rules` was checked against the original texts. The
  100,000-people threshold of the small-business exemption now cites Decree 356/2025/ND-CP, Article 41; the Decree
  392/2026/ND-CP version cites the right clauses and adds that updates go through the National Public Service Portal
  and that dossiers received before 15 November 2026 follow the old procedure; state agencies are listed among the
  transfer assessment exemptions. Deadlines are unchanged.
- Module `organizations`: archiving and reactivating the same unit at the same time could leave it active without
  counting against the unit limit. Each time a unit starts counting it now gets its own limit hold (remembered on the
  unit, migration `m0002_unit_quota_slots`), so concurrent requests never give back each other's hold. A request that
  raced such a change answers `409 organizations.unit_changed`.

### Security

- The hash that binds an approved command to its body is now keyed with the server key (HMAC), so a copy of the
  database does not let anyone guess a body, such as a password, offline. Approval requests waiting when upgrading
  no longer match: the agent sends the command again for a new request.
- Module `auth`: sign-in sessions now have an absolute lifetime counted from the sign-in that started them,
  `AUTOXIDE_AUTH_SESSION_MAX_DAYS` (default 30 days, NIST SP 800-63B-4 AAL1); a tenant can only shorten it with
  the setting `auth.session_max_days`. Refreshing no longer extends a session past it: new refresh and access
  tokens expire at that point, and a later refresh answers `401 auth.session_expired` and ends the session.
  The limit also applies to re-authentication and to live-session checks, and the event `auth.session_expired` records
  a session that reached it.

### Breaking (Rust)

- `autoxide-kernel` — `pagination::text_key_cursor` takes 3 parameters instead of 2.
- `autoxide-kernel` — removed or renamed: `OrgTarget::new`, `Permission::scoped`, `Principal::home_org`, `Principal::grants`.
- `autoxide-kernel` — `Principal::default_unit` takes 2 parameters instead of 1 and one more generic type; `Principal::require_fresh` takes 1 generic type instead of 0.

## [0.0.3] - 2026-12-11

This release also includes every change of [0.0.2], which was never published.

### Changed

- Module `webhooks`: deliveries are isolated per endpoint. At most `AUTOXIDE_WEBHOOKS_ENDPOINT_CONCURRENCY` (default 2)
  deliveries to one endpoint run at once; after 3 failed attempts in a row an endpoint backs off (5 s doubling up to
  5 min) and its other deliveries wait in the queue without using an attempt or a worker. A slow or hanging receiver no
  longer delays deliveries to other endpoints. A delivery still waiting when its retry window is over (about two hours
  plus 15 minutes) fails without being sent.
- Module `auth`: OIDC sign-in and linking bind the browser by default: `POST …/start` returns a `browser_secret` that
  the callback must send back. Send `"bind_browser": false` to opt out.
- The `notes` example module's events now declare a payload schema and carry only the note's `id` and `org_id` (no title or body); the activity line no longer names the note.
- Module `privacy`: a consent counts only while the purpose is on and the consent was given to a notice version not
  replaced by one that requires consent again. A new notice version requires consent again by default
  (`reconsent`, `false` only for wording fixes); `has_consent`, `effective` and `reconsent_required` in consent
  answers (REST and MCP) follow the same rule. Changing a purpose's key ends its consents. On upgrade, consents to a
  notice version older than the one in use stop counting: ask those people again.

### Fixed

- A migration step `Plan::alter_table` that SQLite cannot run (`Alter::modify_column`, or several operations in one `Alter`) now fails with a clear error (`kernel.migration_alter_unsupported`, `kernel.migration_alter_operations`) before the first step of that migration runs, instead of panicking. An `Alter` with no operation fails with `kernel.migration_alter_empty` on both databases.
- Module `files`: `GET /api/v1/files` (and the `list_files` tool) lists every file of the tenant for callers with `files.manage`, optionally narrowed with `owner_id`; other callers still see their own files. A share link with a download limit no longer loses a download when the file cannot be opened.
- Module `organizations`: unarchiving a unit reads the latest committed state before holding quota, and concurrent unarchive requests no longer give back the slot the winner holds; the unit-type "in use" message now states the real rule.
- Module `idempotency`: the cleanup job removes expired keys in bounded batches, one short transaction each.
- The job worker and the event dispatcher keep working for every other placement when one placement's own
  database cannot be opened or fails a query: that placement is skipped and retried after a wait (5 seconds,
  doubling up to 5 minutes), logged once per try and counted in `kernel_placement_failures_total`. Errors of
  the control database still stop the round as before.
- Archived units: asking for a status other than `active` on an archived unit, or doing so without permission, now fails with the usual error (`organizations.invalid_transition`, permission) instead of being masked by `limit_exceeded` when the unit quota is full.

### Security

- Once `AUTOXIDE_SECRET_KEY` is set, `autoxide secrets reseal` and `autoxide keys rotate-kek` remove the root key the
  server generated earlier in the database, after checking that no stored value or key store file still needs it;
  otherwise they name where it is still needed and keep it (`secrets reseal` re-encrypts through each module's
  `reseal_secrets` task). `autoxide doctor` warns while it stays. After the removal, running without
  `AUTOXIDE_SECRET_KEY` fails every use of the key with `kernel.secret_key_required` (and `doctor` reports it) instead
  of generating a new key; provider webhook URLs made with the removed key must be copied again.
- Old root keys (`AUTOXIDE_SECRET_KEY_PREVIOUS`, and the generated key until removed) keep verifying anti-spam form
  tokens and provider webhook URLs made before a rotation; new values are always signed with the current key.
  `SecretKey::verification_keys` and `verification_keys_for` give modules the same fallback.
- Module `auth`: consecutive wrong second-factor codes (TOTP or recovery code) are counted per account in the
  database, across sign-in, re-authentication, turning two-step sign-in off and new recovery codes. After 5 in a row,
  codes are not checked for 5 minutes, doubling with each further wrong code up to a day (429 `auth.mfa_locked`,
  event `auth.mfa_locked`); a right code resets the count, and an administrator resetting two-step sign-in clears it.
- Module `auth`: changing a password applies only if the password checked is still the stored one, and a password
  reset uses its token in the same transaction that writes the new password, so a concurrent change and reset never
  both apply.
- Module `auth`: changing a password (in every mode), resetting it and disabling an account revoke every pending
  password-reset, sign-in link, re-authentication and email-verification token, open MFA sign-in step, unfinished
  passkey ceremony and unused view-as consent code of the account.
- Module `auth`: sessions, API keys, OAuth tokens, SCIM tokens, delegations and support grants are checked against
  the latest committed data, so a revocation takes effect on the next request even with a lagging read replica.

## [0.0.2] - 2026-12-11

Not published: the release workflow failed at signing during an outage of the public Sigstore log; these changes ship in 0.0.3.

### Added

- `Manifest::error_docs(url)`: a module documents its own error codes; the `type` of a Problem with one of its
  codes becomes `<url>#<code>` instead of a link to Autoxide's catalog, which lists only the modules of this
  repository.

### Changed

- A signed-in request that sends a query parameter its endpoint does not declare is refused with `400
  unknown_query_parameter`, naming the unknown parameters and the ones the endpoint accepts (`errors[]` has one
  entry per unknown name), instead of the parameter being silently ignored. Public endpoints (OAuth, SCIM,
  inbound webhooks, provider callbacks) still ignore extra parameters, as their standards require.
- The `title` of a Problem is translated by `Accept-Language`, like `detail`.
- MCP `tools/list` no longer lists write tools to a caller with read-only access; calling one is still
  refused with `read_only_access`.
- API guides in `docs/guides/` are shorter and state each fact once: `pagination.md`, `retries.md` and `graphql.md`
  are removed (the OpenAPI conventions and operation descriptions cover them), `mcp-oauth.md` is merged into `mcp.md`,
  and `docs/error-codes.md` drops its Vietnamese column (the texts stay in each crate's `locales/vi.json`).
- Module `audit`: new task `audit.rotate_chain_key` (`autoxide task audit.rotate_chain_key confirm=true`,
  with no server writing) rotates the audit chain key of every tenant, signs again with the new key the
  proofs kept for deleted accounts and adds an entry `audit.chain_key_changed`. Checking the chain accepts
  only proofs signed with the key in use. A rotation stopped half way blocks new audit entries and the
  retention purge, and `autoxide doctor` reports it until the task is run again with `resume=true`.
- Documentation: the README is a short entry page; `docs/MODULES.md` is now the one list of features and modules
  (`docs/FEATURES.md` was merged into it), and the reference documents were shortened to link to the guides,
  OpenAPI and `docs/DEPLOY.md` instead of repeating them.
- Documentation is English only and written for AI agents to read; the Vietnamese copies (`*.vi.md`) are removed,
  except `README.vi.md`. The documentation website builds only the English book, and `cargo autoxide new` no longer
  generates a `README.vi.md`.
- Module documentation is one path: `docs/GETTING-STARTED.md` (start), `docs/MODULE_GUIDE.md` (the whole guide, in this repository or your own), `docs/guides/module-recipes.md` (one change at a time); `docs/guides/writing-a-module.md` and `docs/guides/first-module.md` were merged into `docs/MODULE_GUIDE.md`, and `docs/guides/README.md` is an index of every guide.
- `cargo autoxide new` no longer generates `.github/copilot-instructions.md`: GitHub Copilot reads `AGENTS.md`.
- `cargo autoxide new`: the generated workspace builds every library, the core included, without
  optimization, and `check.sh` also builds the server. The first `./check.sh` plus the first
  `cargo run` of a new module went from about 18 to about 11 minutes on 4 cores, and `cargo run` no
  longer compiles the core a second time; the example's tests take 3.0 s instead of 1.7 s.
- Docs: `docs/DEPLOY.md` now only covers installing and building from source; settings, upgrades, backups, tenants
  and monitoring moved to the new `docs/OPERATIONS.md`, and every incident procedure (including the per-alert steps)
  is in `docs/RUNBOOK.md`. `docs/BUILD-FROM-SOURCE.md` (now in `DEPLOY.md` and `CONTRIBUTING.md`) and
  `docs/OPENSSF.md` were removed.

### Fixed

- `autoxide initial-password` says that the server may not have finished its first start yet when the password
  file is missing; the quickstart waits for the server with `docker compose up -d --wait`.
- Event stream (`GET /api/v1/kernel/events/stream`): memory no longer grows with a burst of events. Each server
  reads new events in batches (at most 10000 per database per round, the rest right after), a reconnect's backfill
  is sent batch by batch (past 10000 events: what was read, then `event: reset`), and the IDs kept to skip
  duplicates have a fixed cap. A client that reads nothing for `AUTOXIDE_EVENTS_STREAM_SLOW_CLIENT_SECONDS`
  (default 30) while events wait for it is cut off with `event: closed` (code `kernel.stream_slow_client`);
  it reconnects with `Last-Event-ID` and misses nothing.
- Event stream: an event declared `to_recipient` reaches its recipient only when the row's `recipient_user_id`
  and the payload's `recipient` name the same person; a row where they differ or the column is empty (written
  before the event was declared `to_recipient`, or not through `Outbox`) reaches no one, live or on reconnect.
- Tenant provisioning now holds a lease kept by the clock of the control database (migration
  `m0002_tenant_lease` adds `lease_holder` / `lease_until` to `kernel_tenants`), not by the clock of
  the application server: servers whose clocks disagree no longer both believe they hold a tenant.
- Reseeding an `active` tenant (`autoxide tenant provision`) holds the lease too: only one
  provisioning or reseeding of a tenant runs at a time; another is refused with 409
  `tenant_provisioning_busy`.
- Deleting a tenant for good (`POST /api/v1/kernel/tenants/{id}/erase`) waits while a provisioning or
  reseeding holds the tenant, whatever its status — including a tenant suspended in the middle of a
  reseed (409 `tenant_erase_provisioning`). A provisioning that failed gives the tenant up at once,
  so it can be deleted without waiting 10 minutes.
- Module `auth`: when a tenant's plan drops the `auth.api_keys` feature, work set up by an API key (for example a
  webhook owned by the key) is stopped the same way as when the key is revoked; a paused webhook must be turned on
  again after the feature comes back.
- Module `auth`: API key rows in the shape issued before keys carried their tenant (`axk_…`, which no longer
  authenticate) no longer count toward the limit of keys per user and no longer count as an active credential, so
  webhooks owned by such a key are paused. The rows stay listed so they can be revoked.
- Module `auth`: the limit of API keys per user counts the keys that can still be used (expired keys no longer
  count), holds when keys are created at the same time, and holds when keys are rotated one after another: a
  replaced key counts until it expires.
- Module `auth`: a sign-in provider's decision to link to an existing account, or to give its default role, and the
  lookup of an account by email now read the latest committed data rather than a possibly lagging read replica.

## [0.0.1] - 2026-12-11

### Added

- Module `audit`: filter the log by time with `from` / `to` (RFC 3339) on `GET /api/v1/audit` and the tool
  `audit.list_entries`; the tool also takes `actor_kind` and `include_actor`, like REST.
- Module `audit`: `GET /api/v1/audit/export?format=ndjson|csv` exports the entries a filter matches as one
  file (oldest first, at most 20000 entries and 32 MB; more answers `422 audit.export_too_large`).
- Module `audit`: `GET /api/v1/audit/verification` and the tool `audit.verify_chain` (new permission
  `audit.verify`) check the tenant's hash chain and latest outside checkpoint, answering `intact` or
  `broken` with the first broken entry.
- Module `audit`: entries carry `org_id`, the unit of the record that changed. Guide: `docs/AUDIT.md`.
- Module `audit`: entries are kept `AUTOXIDE_AUDIT_RETENTION_MONTHS` months (default and minimum 12,
  as Vietnam's Decree 333/2026/ND-CP requires for system logs; a lower value stops startup). A daily
  job `audit.purge` removes older entries from the start of each tenant's hash chain and records, under
  the chain head's signature, where the removed part ended, so `GET /api/v1/audit/verification`,
  `autoxide doctor` and checkpoints keep checking the rest; the verification answers `removed_before`.
- Module `auth`: `AUTOXIDE_AUTH_ANTISPAM=true` requires a form token from
  `GET /api/v1/antispam/token` (and the ALTCHA solution when `AUTOXIDE_ANTISPAM_CHALLENGE=altcha`) on
  `POST /api/v1/auth/registrations`, `/password-reset`, `/login/link` and, without signing in,
  `/invitations/accept`; each token works once. Off by default; `antispam` in
  `GET /api/v1/kernel/client-config` tells the interface.
- Bulk import of CSV and Excel (`.xlsx`) files, shared by every module: a module declares an importer in
  `Manifest::importers` (`<module>.<kind>`, typed columns, the permission it needs) and registers an `ImportHandler`
  with `StartContext::import_handler` (`autoxide_kernel::unstable::imports`) that checks one row and writes a batch in
  the kernel's transaction. `POST /api/v1/kernel/imports` takes the raw file (CSV in UTF-8 with or without a BOM, `,`
  or `;`; the first sheet of an `.xlsx`), with `dry_run` and an optional column `mapping`; a background job reads it
  row by row, writes batches of 500 and goes on after the last saved batch when restarted. Progress, cancelling, row
  errors as JSON or as CSV (cells defused against formulas), a CSV template per importer, the same operations as MCP
  tools, audited events `kernel.import_*`. Settings `AUTOXIDE_IMPORT_MAX_BYTES`, `AUTOXIDE_IMPORT_MAX_ROWS`,
  `AUTOXIDE_IMPORT_MAX_ERRORS`, `AUTOXIDE_IMPORT_RETENTION_DAYS`; permission `kernel.imports.manage` to see and
  cancel every import of the tenant. Guide: `docs/guides/bulk-import.md`.
- Module `files`: a file uploaded through `/api/v1/files/uploads` can be imported by id
  (`POST /api/v1/kernel/imports?file_id=…`, or `file_id` of the MCP tool `create_import`), read under the module's
  own download rule; the kernel reads it through the trait `UploadedFiles` that `files` publishes.
- Module `notes`: the importer `notes.notes` (title, body, unit), as an example for module authors.
- `autoxide tenant settings prune [--dry-run]` lists, then removes, tenant settings no module declares any
  more (a removed module, a renamed setting), secrets included, in every tenant; settings of a module that is
  only turned off are kept. Each removal is recorded as `kernel.setting_changed` (audit log). `autoxide doctor`
  warns when there are some.
- `scripts/loadtest.sh`: `LOADTEST_ONLY=queries` (PostgreSQL with `pg_stat_statements`) counts the SQL statements
  each hot path runs per request (`scripts/load-queries.py`: sign-in, refresh, token and API key checks, lists at 5
  and 50 rows to show N+1, create with `Idempotency-Key`, write with an event, MCP, GraphQL); the default run also
  measures the organization, webhook and notification inbox lists, GraphQL and a create with `Idempotency-Key`.
- Feature flags per tenant: a module declares a flag in `Manifest::flags` (`<module>.<name>`, a description, a
  default) and asks `FeatureFlags::enabled` (`autoxide_kernel::unstable::flags`). A tenant's override wins, then a
  platform-wide rollout percentage by a stable hash of the user, then the default; answers come from a short cache.
  Managed at `/api/v1/kernel/flags` (`kernel.flags.read` to list, `kernel.flags.manage` for your own tenant, `kernel.flags.rollout` for platform
  staff) and the matching MCP tools; every change is an audited event. A client reads its own flags at
  `GET /api/v1/me/feature-flags`. Guide: `docs/guides/feature-flags.md`.
- Module `notes`: the experimental endpoint `GET /api/v1/notes/{id}/stats`, behind the feature flag `notes.stats`, as
  an example for module authors.
- Module `files`: `GET /api/v1/files/{id}/content` takes `Range` (one range: `206` with `Content-Range`, `416` outside
  the file, `If-Range`) and `?variant=<size>` for a thumbnail.
- Module `files`: `GET /api/v1/files/{id}/download-url` gives a short-lived address to download a file without signing
  in — a presigned `GetObject` on S3 / R2 (the bytes skip the server), `GET /api/v1/files/{id}/download?token=…` on
  disk (`AUTOXIDE_FILES_DOWNLOAD_LINK_SECONDS`, 300 by default). MCP tool `files.get_download_url`.
- Module `files`: public share links. With the new permission `files.share`, a file you may see can be shared with a
  link that needs no sign-in (`POST /api/v1/files/{id}/share-links`): it ends (`expires_at`, at most
  `AUTOXIDE_FILES_SHARE_LINK_MAX_DAYS`, 30 by default), may allow only `max_downloads`, can be listed and revoked, and
  dies when the file is moved to the trash or quarantined. Only a hash of the token is kept. Events
  `files.share_link_created`, `files.share_link_revoked`, `files.share_link_downloaded` (audit). MCP tools
  `files.create_share_link`, `files.list_share_links`, `files.revoke_share_link`.
- Module `files`: thumbnails of uploaded images (JPEG, PNG, WebP, still GIF) in the sizes of
  `AUTOXIDE_FILES_THUMBNAIL_SIZES` (`256,1024` by default, `off` to turn off), made in the background, bounded by
  `AUTOXIDE_FILES_THUMBNAIL_MAX_PIXELS`; listed at `GET /api/v1/files/{id}/variants` (MCP `files.list_file_variants`).
  They count against the storage quota and go away with the file.
- Kernel: `Storage::presign_download` (a direct download link from the storage; `None` by default).
- First release of Autoxide, a Rust backend core that runs on SQLite and PostgreSQL alike: REST with an OpenAPI
  description, GraphQL over the same handlers, and an MCP endpoint for AI agents, all calling the same services;
  configuration, per-module migrations with rollback, a job queue, an event outbox, multi-tenancy, permissions,
  keyset pagination, idempotent writes, errors in the RFC 9457 format with stable codes, and the `autoxide` command (serve, demo,
  migrate, upgrade, backup, restore, doctor).
- Eleven foundation modules: `auth` (accounts, sessions, roles and permissions, API keys, TOTP, OAuth for agents),
  `organizations`, `address`, `audit`, `idempotency`, `webhooks`, `files`, `mail`, `notifications` (security and
  transactional messages only), `privacy` (personal-data requests and retention) and the sample module `notes`.
- `cargo autoxide` for modules kept in their own repository (`new`, `check`), TypeScript and Python SDKs generated
  from the OpenAPI description, and a Docker image at `ghcr.io/thuongtamduy/autoxide`.
- Module `mail`: each tenant sends at most `AUTOXIDE_MAIL_TENANT_PER_MINUTE` (default 60) and
  `AUTOXIDE_MAIL_TENANT_PER_HOUR` (default 1000) mails; more wait in the queue instead of being dropped or counted as
  failed attempts. Plans set their own level with the limits `mail.rate_per_minute` / `mail.rate_per_hour`; a tenant
  lowers its own with the settings `mail.rate.per_minute` / `mail.rate.per_hour`.
- Job queue (experimental, `autoxide_kernel::unstable::job::Deferred`): a runner returns `Err(Deferred::until(at).into())` to put its job off until a given time
  without counting the run, so a job waiting for a rate limit never reaches the dead-letter queue.
- Module `mail`: a log of every outgoing mail (`GET /api/v1/mail/messages`, `GET /api/v1/mail/messages/{id}`, MCP
  tools `mail.list_mail_messages` / `mail.get_mail_message`, permission `mail.messages.read`): masked recipient,
  template, status (`queued`, `waiting`, `sent`, `failed`, `bounced`, `complained`, `skipped`), times and provider
  code — never the subject or body. Filter by status, time and recipient (keyed hash); rows are deleted after
  `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS` (default 90).
- Module `webhooks`: extra headers per endpoint (`headers` on create / `PATCH`, at most 10, e.g. the receiver's
  token); headers the server sets itself cannot be replaced, values are stored encrypted and only `header_names`
  is ever shown.
- Module `webhooks`: the history of every attempt to send a delivery (time, HTTP status, `duration_ms`, short
  error) at `GET /api/v1/webhooks/deliveries/{id}/attempts` and the tool `webhooks.list_attempts`, kept
  `AUTOXIDE_WEBHOOKS_KEEP_ATTEMPTS_DAYS` days (30 by default).
- Module `webhooks`: `GET /api/v1/webhooks/events/{name}/example` and the tool `webhooks.get_event_example` return
  an example body for any event, built from its payload schema.
- Module `webhooks`: tenant setting `webhooks.pause_after_days` (1 to 90, default 5) for when an endpoint whose
  deliveries keep failing is turned off.
- Real-time inbox: module `notifications` sends `notifications.inbox_received`, `notifications.inbox_updated` and
  `notifications.inbox_all_read` through the event stream (`GET /api/v1/kernel/events/stream?names=notifications.*`)
  to the person whose inbox changed, and to nobody else, with no permission needed; reconnecting with
  `Last-Event-ID` sends what was missed in the last 7 days. The payload holds ids and states only, not the text.
- Kernel: `EventInfo::to_recipient()` declares an event meant for one person (the payload's `recipient`): the
  stream sends it to that person alone, and subscribers of every event (the audit log, webhooks) never receive it.
  The module catalog marks such events `stream_recipient`, `docs/events.json` marks them `recipient`.
- Module `mail`: `POST /api/v1/mail/test` (permission `mail.test`, MCP tool `mail.send_test_mail`) queues a fixed
  test mail through the tenant's real delivery path; at most 10 an hour per tenant (`mail.test_throttled`).
- Module `mail`: spam complaints and provider-reported hard bounces are recorded in the bounce list through a
  neutral contract: the trait `autoxide_mail::api::MailFeedback` for provider connectors in the server, or
  `POST /api/v1/mail/feedback` (permission `mail.feedback.write`) from outside. A complaint suppresses the address
  at once.
- Module `mail`: `POST /api/v1/mail/bounces/suppress` suppresses an address by hand; every record shows why it is
  suppressed (`suppressed_reason`: `bounces`, `complaint` or `manual`), and `mail.address_suppressed` carries the
  `reason`.
- Module `mail`: MCP tools for the bounce list (`mail.list_mail_bounces`, `mail.get_mail_bounce`,
  `mail.get_mail_bounce_stats`, `mail.release_mail_bounce`, `mail.suppress_mail_address`,
  `mail.delete_mail_bounce`), and a guide, `docs/guides/mail.md`.
- Module `privacy` (official): personal data compliance under Vietnam's Law 91/2025/QH15 and Decree
  356/2025/ND-CP. Processing purposes with versioned notices and an append-only consent history that people
  manage themselves (`/api/v1/privacy/me/consents`), with `dyn Consents` for other modules; data subject
  requests with legal deadlines kept as dated rules (`GET /api/v1/privacy/rules`), one extension, assignment and
  closing, answered with the existing personal data export and closed by account deletion; a register of personal
  data breaches with the 72-hour notification deadlines; hourly deadline reminders as events; MCP tools.
- Module `notifications`: quiet hours and email digest per person (`GET` / `PUT
  /api/v1/notifications/me/delivery-settings`, MCP `notifications.get_my_delivery_settings`,
  `notifications.set_my_delivery_settings`). During quiet hours transactional SMS and push wait until they
  end; with a digest (`hourly`, `daily`) transactional emails are sent as one summary email of kind
  `notifications.digest`. Security notifications are never held.
- Module `notifications`: `POST /api/v1/notifications/messages/{id}/retry` (MCP `notifications.retry_message`,
  permission `notifications.send`) sends a `failed` message again.
- Module `notifications`: `PATCH /api/v1/notifications/me/inbox/{id}` takes `read` to mark a notification
  read or unread again.
- Module `files`: virus scanning of uploads with ClamAV (`AUTOXIDE_FILES_SCAN_CLAMD_ADDRESS`, clamd over TCP).
  Every new file is scanned in the background; until it is `clean` it cannot be downloaded
  (`409 files.scan_pending`), infected files are quarantined (`409 files.infected`, event
  `files.file_infected`, list at `GET /api/v1/files/quarantine`), failed scans are retried then marked
  `scan_failed`; `POST /api/v1/files/{id}/scan` scans again. Files show `scan_status`, `scan_threat` and
  `scanned_at`. Without the setting nothing changes: files are `unscanned` and downloadable at once.
- Scheduled backups that leave out tables holding rows but owned by no module now say so beyond the log: the
  ledger `kernel_backups` records them (`left_out`), `autoxide doctor` warns and names them,
  `GET /api/v1/kernel/ops/backlog` (and the MCP tool `kernel.ops_backlog`) lists them as `last_backup_left_out`, and
  the metric `backup_left_out_tables` with the alert `AutoxideBackupLeftOutTables` reports them.
- Plans and limits per tenant, built into the core ("plans are data"): platform staff create plans
  (modules, features, a level per declared limit, `null` = unlimited) under `/api/v1/kernel/plans`, put a
  tenant on one with its own levels (`PUT /api/v1/kernel/tenants/{id}/plan`), and can make one plan the
  default; a tenant reads its own plan and usage at `GET /api/v1/kernel/plan` (`kernel.usage.read`). The
  same operations are MCP tools (`kernel.list_plans`, `kernel.set_tenant_plan`, `kernel.my_plan`…). Limits
  are enforced for real (`files.storage_bytes`, `auth.members`, `kernel.api_requests` → `429`…); with no
  plan nothing is limited, and the platform tenant never is. A module that publishes `dyn Entitlements`
  replaces the built-in plans. Guide: `docs/guides/plans.md`.
- Module `notifications`: a password change sends a security email to the account owner; a platform support access
  request and the legal deadlines of data subject requests and personal data breach notifications (`privacy` module,
  due soon and overdue) are sent to every admin of the tenant, in-app and by email. Each event is told once, even when
  delivered again.
- Full-text search in lists: `search` on `GET /api/v1/auth/users` (and the `list_users` MCP tool), `q` on
  `GET /api/v1/auth/end-users`, `GET /api/v1/organizations/units` and `GET /api/v1/organizations/groups`, and the
  `auth.user` source of the kernel's cross-module find now match by words: every word typed must start a word of
  the email, name or code, ignoring case and accents (`da lat` finds `Đà Lạt`). Best matches come first (the words
  as typed, then in any order), pages stay keyset (`cursor`, `count=true`), and the same rows come back on SQLite
  and Postgres. A full-text index (SQLite FTS5 / Postgres `pg_trgm`) serves large tables.
- Modules: `autoxide_kernel::unstable::search::{TextSearch, TextQuery, word_key, create_text_index,
  drop_text_index}` add the same search to a module's own list (see `docs/MODULE_GUIDE.md`).
- Kernel: a shared trash (soft delete) for every module. A record declares `#[record(…, soft_delete)]` (columns from
  `Table::soft_delete()`); every read hides trashed rows unless it asks with `only_deleted()` / `with_deleted()`;
  `Tx::trash`, `Tx::restore` and `Tx::purge` move rows in and out; `Index::live_only()` keeps unique values for live
  rows only, on SQLite and PostgreSQL, and tenant split / merge compare them on live rows. A daily job purges rows
  trashed longer than `AUTOXIDE_TRASH_RETENTION_DAYS` (30 by default) through the module's own purge. Guide:
  `docs/guides/trash.md`.
- Module `notes`: deleting a note moves it to the trash; `GET /api/v1/notes/trash`, `POST /api/v1/notes/{id}/restore`
  and `DELETE /api/v1/notes/trash/{id}`, with the MCP tools `notes.list_trashed_notes`, `notes.restore_note` and
  `notes.purge_note`, and the events `notes.note_restored` and `notes.note_purged`.
- Module `files`: the same trash: `GET /api/v1/files/trash`, `POST /api/v1/files/{id}/restore`,
  `DELETE /api/v1/files/trash/{id}`, the tools `files.list_trashed_files`, `files.restore_file` and
  `files.purge_file`, and the events `files.file_restored` and `files.file_purged`.
- Module `webhooks`: `POST /api/v1/webhooks/{id}/secret` takes `keep_previous_hours` (up to 72): the old secret keeps
  signing next to the new one until then (two signatures in `webhook-signature`, as Standard Webhooks allows), so
  receivers switch secrets without losing a delivery. Without it the old secret stops at once, as before.
- Module `webhooks`: an endpoint where no delivery succeeds for 5 days after one failed for good is turned off by the server
  (`paused_reason: delivery_failing`, event `webhooks.endpoint_paused`); `POST /api/v1/webhooks/{id}/recover` then
  queues again the failed deliveries since a given time (event `webhooks.deliveries_recovered`).
- Module `webhooks`: `GET /api/v1/webhooks/deliveries/{id}` shows a delivery with the exact body sent and the first
  2048 bytes of the endpoint's answer; `POST /api/v1/webhooks/{id}/test` sends a `webhooks.test` event to one
  endpoint.
- Module `webhooks`: MCP tools `webhooks.list_endpoints`, `webhooks.get_delivery`, `webhooks.send_test` and
  `webhooks.recover_deliveries`. Guide: `docs/guides/webhooks.md`.

### Changed

- Event stream (`GET /api/v1/kernel/events/stream`): an API key bound to an organization unit receives
  only events about a unit of its branch (events declared `about_unit`), plus its owner's own
  `stream_recipient` events. Resuming with a `Last-Event-ID` that is not an event you may see now
  sends `event: reset` instead of replaying.
- Event stream limits: end users and staff are counted apart (new
  `AUTOXIDE_EVENTS_STREAM_MAX_END_USERS_PER_TENANT`, default 100, and
  `AUTOXIDE_EVENTS_STREAM_END_USER_PERCENT`, default 60 % of `AUTOXIDE_EVENTS_STREAM_MAX_CONNECTIONS`);
  `AUTOXIDE_EVENTS_STREAM_MAX_PER_TENANT` now counts staff streams only, and a person's API keys together have
  their own `AUTOXIDE_EVENTS_STREAM_MAX_PER_USER` share apart from their sign-in sessions.
- Module event tables (`<module>_events`) have a `recipient_user_id` column, indexed with `tenant_id`,
  filled by the outbox for `to_recipient` events.
- Examples in the API description, the SDK READMEs and the guides no longer name modules that are not part of
  the core (menus, content, orders, payments, AI providers): they use `notes`, `organizations`, `mail` and
  partner services in general. Only examples and descriptions changed; no route, field or behaviour did.
- Requests signed with an API key read the key and its permissions in one statement instead of two
  (`GET /api/v1/auth/me` with an API key: 5 → 4 statements). Creating or moving an organization unit no
  longer locks the tenant's root row a second time to check the target is writable (create: 11 → 10
  statements, `kernel_org_units` read 4 → 3 times).
- `AUTOXIDE_HTTP_CLIENT_IP_HEADER` is now a stable setting, like `AUTOXIDE_HTTP_TRUSTED_PROXY_COUNT` and
  `AUTOXIDE_HTTP_TRUSTED_PROXIES` that depend on it; the three sit together in `.env.example`.
- The TLS crypto provider (`ring`) is selected without the API that rustls 0.23.48 deprecated; rustls is 0.23.48.

### Removed

- Module `auth`: API keys in the shape issued before multi-tenancy (`axk_…`, without a tenant part) are no longer
  accepted. Create a new key (`axk1_…`) to replace any such key still in use.

### Fixed

- A tenant set aside to be deleted (`abandoned`: its provisioning never finished) is now a final
  status like `deleted` and `merged`: `PATCH /api/v1/kernel/tenants/{id}` and provisioning answer
  `409 tenant_status_final` (was `tenant_status_locked`), and it cannot be changed in any way.
- `PUT /api/v1/kernel/tenants/{id}/plan` refuses a tenant that is `abandoned`
  (`409 tenant_status_final`), and checks again inside its transaction that the tenant is not
  deleted or merged (`404 tenant_not_found`), even when the first read came from a lagging replica.
  The plan upkeep takes the plan and usage ledger away from abandoned tenants, so their plan can be
  deleted.
- `PATCH /api/v1/kernel/tenants/{id}` reads the tenant's latest committed row and changes it only if
  its status is still the one read: a tenant merged meanwhile is never reopened.
- Tenants: provisioning a tenant no longer fails with `tenant_status_locked` when the tenant is renamed, or
  provisioned again, while it is seeding; renaming a tenant without `If-Match` while it is provisioning no longer
  fails with `precondition_failed`.
- Event stream: a burst of events no longer makes the shared poll skip the rest of it; a connection that
  falls behind reads back only the short stretch it missed. A permission change or revocation also
  applies to events already waiting for a slow client.
- Tenants: provisioning a tenant (`autoxide tenant provision`) is refused with `tenancy.relocation_in_progress`
  while the tenant is the target of an unfinished split or merge; the split provisions and activates its new
  tenant itself.
- Tenants: `kernel.tenant_created` is recorded at the platform tenant in the same transaction that activates the
  tenant, so it is never lost when the process stops right after activation, and is recorded exactly once.
- `cargo autoxide check`: a `Cargo.lock` that does not match the workspace (for example one copied from the
  core) is reported as `[cargo-lock]`, with the fix (`cargo update --workspace`), instead of a misleading
  `[compile-alone]` failure.
- `cargo autoxide new`: the generated `check.sh` copies the core's `Cargo.lock` only inside a checkout of the
  Autoxide repository, so it never overwrites your own lock file, and the generated `.gitignore` no longer
  ignores `Cargo.lock` (commit it).
- `docs/error-codes.md`: every HTTP status linked from the table has its own entry (405, 406, 408, 411, 414, 431,
  501, 504), and every code has a message.
- The fallback "Release image" workflow tags the highest stable release `latest`, like the `Release` workflow.
- Documentation: the bulk import guide says which module provides an importer and how to try it, and other
  fixes found by a first-time user (MCP key variable, migration count and time, broken links).
- Docs: `docs/ACCESS.md` no longer says an emergency sign-in has no listener; the `notifications` module tells every
  admin.

### Security

- Module `audit`: a payload field named like a secret (words such as `password`, `secret`, `token`,
  `otp`, `pin`, `credentials`, or pairs such as `api key`, `private key`, `recovery codes`, split at `_`,
  `-` and camelCase) is stored as `"[redacted]"`, so a module that puts a secret in an event by mistake
  does not leave it in the audit log.
- Upgraded the `lettre` mail library to 0.11.26 to pick up fixes for RUSTSEC-2026-0665 to RUSTSEC-2026-0669 (SMTP and header injection, MIME boundary and line-ending handling, file transport path traversal).
- Kernel feature flags: turning a flag on or off for the whole tenant (`PUT` / `DELETE
  /api/v1/kernel/flags/{key}/tenant` and the matching MCP tools) now needs `kernel.flags.manage` at the
  tenant's root unit; a grant held only in a branch, or under a branch fence, gets 403 `org_out_of_scope`.
- Module `auth`: a change to one's own roles, memberships, a role one holds or a delegation of a role one holds is
  checked against one's lasting permissions read again inside the write, not only against the permissions loaded
  when the request was authenticated.
- Module `auth`: changing the password (every mode, not only "revoke everything") also revokes the approvals given to
  MCP / OAuth clients; their access and refresh tokens stop working at once.
- Module `auth`: a SCIM token whose creator can no longer manage SCIM (`auth.scim.manage`), or whose creator is
  disabled or deleted, is refused with 403 for every request, reads included.
- Module `auth`: on a read-only tenant, SCIM writes, accepting an invitation and creating an account through an outside
  sign-in provider are refused with `tenant_read_only`, also when the tenant is taken from the token rather than the
  request.
- Module `auth`: revoking another person's MCP / OAuth approval (`DELETE /api/v1/auth/oauth-grants/{id}`) needs every
  permission that person has (`auth.target_has_more_permissions`).
- Module `auth`: `PATCH /me`, `DELETE /me/email`, `POST /me/email/verification` and `DELETE /me/role-activations/{id}`
  need a signed-in session; an API key or an app's token gets 403 `auth.session_required`.
- Module `auth`: `POST /me/email` answers 202 also when the new address already has an account (its owner gets a
  notice instead), and an account may ask for at most 5 email changes an hour (429 `auth.email_change_throttled`).
- Module `auth`: a sign-in link bound to another device no longer holds back, for a minute, the link the account's
  owner asks for; an account gets at most 10 sign-in links an hour.
- Kernel: a request whose body is too large to buffer (`AUTOXIDE_HTTP_BODY_LIMIT_BYTES`) is no longer answered with the
  stored response of an earlier request with the same `Idempotency-Key`; it gets 409
  `idempotency_key_used_streamed`.
- Module `auth`: approving an MCP / OAuth client now asks for a recent sign-in or `POST /api/v1/auth/me/reauth`
  (`step_up_required`), also for clients from dynamic registration, and is refused when the session ended
  (password changed, signed out) after the request was authenticated.
- Module `auth`: on a read-only tenant, a sign-in link no longer claims an account whose email is not verified yet,
  and an outside sign-in no longer links an existing account by email (`tenant_read_only`); signing in to an account
  as it is still works.
- Module `auth`: changing or deleting a role, assigning roles and revoking a delegation take their locks in one
  order, so concurrent changes run one after the other instead of overwriting each other or deadlocking on
  PostgreSQL; a delegation is checked against the role as it is when it is saved.
- Module `audit`: the CSV export also neutralizes cells that start with `=`, `+`, `-`, `@`, tab or CR after leading
  spaces.
- Module `auth`, with `AUTOXIDE_AUTH_ANTISPAM=true`: the public account forms (creating an account, asking for a
  password reset or a sign-in link, accepting an invitation without signing in) are limited per network block
  each hour (`AUTOXIDE_AUTH_ANTISPAM_PER_ADDRESS_PER_HOUR`, 30), and per email when
  `AUTOXIDE_AUTH_ANTISPAM_PER_EMAIL_PER_HOUR` is set (off by default: anyone can send someone else's email).
  Beyond the limit they answer 429 `auth.form_rate_limited` with `Retry-After`. Before, a form token cost a bot
  one more `GET` per request unless the ALTCHA challenge was on.
- Module `notifications`: kinds the server sends by itself (job finished, emergency sign-in, password changed,
  support access request, privacy deadlines, digest, platform security notice) can no longer be sent by hand through
  `POST /api/v1/notifications/messages` or the MCP tool (422, error `automatic`), so a holder of `notifications.send`
  cannot fake a system security email.
- Module `auth`: on a read-only tenant every way of signing in to an existing account (password, passkey,
  sign-in link, outside provider) now behaves the same whether or not the request names the tenant.
- Module `auth`: a sign-in link opens a session only while the account's password is still the one it had when
  the link was used.
- Module `auth`: accepting an invitation, a SCIM role sync and granting a delegation take the module's locks in
  the common order before reading roles, so they queue behind a concurrent role edit; accepting an invitation
  settles the staff-seat count against the roles actually held afterwards.
- Module `auth`: creating an API key, approving a pending one and linking an outside sign-in provider check, inside
  the write, that the caller's session is still live.
- Module `auth`: the plan feature `auth.api_keys` is checked when a key is created, approved and used: when the
  tenant's plan drops it, keys answer `403 feature_not_enabled` until the feature is back.
- Module `auth`: creating a SCIM group mapping and approving a SCIM group member need the plan feature `auth.scim`,
  like SCIM tokens; removing a mapping and listing do not.
- Module `auth`: a two-step sign-in starts only while what the user just proved (password, sign-in link, outside
  provider link) still holds; disabling an account also ends its pending two-step sign-ins.
- Module `files`: `HEAD` on a file's content and on a download address answers with the headers only, without
  reading the content from storage.

[Unreleased]: https://github.com/thuongtamduy/autoxide/compare/v0.0.8...HEAD
[0.0.8]: https://github.com/thuongtamduy/autoxide/compare/v0.0.7...v0.0.8
[0.0.7]: https://github.com/thuongtamduy/autoxide/compare/v0.0.6...v0.0.7
[0.0.6]: https://github.com/thuongtamduy/autoxide/compare/v0.0.5...v0.0.6
[0.0.5]: https://github.com/thuongtamduy/autoxide/compare/v0.0.4...v0.0.5
[0.0.4]: https://github.com/thuongtamduy/autoxide/compare/v0.0.3...v0.0.4
[0.0.3]: https://github.com/thuongtamduy/autoxide/compare/v0.0.2...v0.0.3
[0.0.2]: https://github.com/thuongtamduy/autoxide/compare/v0.0.1...v0.0.2
[0.0.1]: https://github.com/thuongtamduy/autoxide/releases/tag/v0.0.1
