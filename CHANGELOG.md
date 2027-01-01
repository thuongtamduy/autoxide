# Changelog

Notable changes to Autoxide. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html): while the version is `0.x`, any
release may contain breaking changes, which are always listed under **Changed** or **Removed**
(see [`docs/COMPATIBILITY.md`](https://github.com/thuongtamduy/autoxide/blob/main/docs/COMPATIBILITY.md)).

## [Unreleased]

## [0.13.0] - 2027-01-01

### Added

- Naming a module's records for the rest of the program is stable: `StartContext::resource_type` with
  `autoxide_kernel::resource::{ResourceResolver, Resource}`, without the feature `unstable`. A business module that registers its
  kinds is named by `GET /api/v1/files/{id}/usages`, found by `GET /api/v1/files?attached_to=…`, and has activity pages. The
  sample module `notes` and the example module of `cargo autoxide new` register theirs.

### Changed

- **Breaking for module authors:** `ResourceResolver` has one required function, `resolve(tenant, caller, ids, language)`, which
  returns the records the caller may know of. It replaces `resolve` without a caller, `resolve_many` and `resolve_many_for`, whose
  default named every record to everyone. `Resource` and `ResourceResolver` moved from `autoxide_kernel::unstable::resource` to
  `autoxide_kernel::resource`; `ResourceDirectory::resolve` replaces its `resolve` and `resolve_many_for`.
  `RecordHistory::history_page` takes the names of the events to leave out.
- `GET /api/v1/kernel/records/{kind}/{id}/activity` and the tool `kernel.get_record_activity` answer
  `404 kernel.record_not_found` for a record its module does not name to the caller, even when they may read the rest of the
  module, and show who shared the record (`kernel.share_granted`, `kernel.share_revoked`) only to callers who may list its
  shares. Who read the record's sensitive data (`kernel.sensitive_data_read`) is no longer shown there, only in the audit log.

### Removed

- **Breaking:** the tree of a record type, which no module used: the field `has_children` of
  `GET /api/v1/kernel/records/types` and of the tool `kernel.list_record_types`, and in Rust `ResourceResolver::has_children`,
  `children` and `ResourceRef`. Also the fields of `Resource` nobody read: `public`, `summary`, `locale`, `owner_user_ids` and
  `image`.

### Fixed

- A record shared with an organization unit stops reaching the pending jobs (`PrincipalSnapshot::recheck`) and the exported files
  of a person who left that unit: a file made while they were a member is refused with `export_access_narrowed`. Work queued by an
  approved command reaches such a record only when both the agent and the person who approved it are members of the unit; when
  that person has every permission, it goes by the units of the agent's owner.
  Someone with every permission loses nothing: they reach every record without a share. An API key of theirs, or a role that
  denies them one permission, does not count as every permission. Work an approved command queued before the upgrade is checked
  as before (against the agent's owner only) until it has run.
- `Principal::access_on` and `Principal::access_on_many` give the same answer for an approved command: `RecordAccess::Share` only
  when the record is shared with both the agent and the person who approved it.

## [0.12.0] - 2026-12-31

### Breaking (Rust)

- `autoxide-files` — pub trait method added (`trait_method_added`): `Attachments::open_cleaned`; only another implementation of
  the trait has to add it.

### Added

- Module `files`: `Attachments::open_cleaned` gives a file attached to a record as it may leave the system (an image without its
  metadata), with no user behind the call: for a job of the module that owns the record. Only another implementation of the trait
  has to add it.
- Module `files`: `PublicFile::alt_text`, the alternative text of a public file, comes with `Files::public_files` at no extra query
  (`PublicFile::with_alt_text` for fakes). Plain text typed by a user: escape it in HTML.
- Module `files`, for picture libraries. A file now tells its `width` and `height` (JPEG, PNG, GIF, WebP, BMP, TIFF, HEIC, AVIF; as
  shown, after rotation) as soon as its upload completes, whether thumbnails are on or not; an hourly job reads those of images
  stored before. `alt_text`: `PATCH /api/v1/files/{id}`, tool `files.update_file`.
- Module `files`: labels. `PATCH /api/v1/files/{id}/labels` adds and removes some (at most 20 per file), `GET /api/v1/files?label=…`
  finds their files, `GET /api/v1/files/labels` lists the labels in use. Tools `files.change_file_labels`, `files.list_labels`.
- Module `files`: `GET /api/v1/files/{id}/usages` (tool `files.list_file_usages`) lists the records a file is attached to; a record
  the caller may not see is counted without saying which it is.
- Module `files`: `POST /api/v1/files/trash` and `POST /api/v1/files/trash/restore` (tools `files.delete_files`,
  `files.restore_files`) move up to 100 files to the trash or back, with one result per file.
- Kernel: `TenantSettings::get_locked` reads a tenant setting inside a write transaction and holds it until the
  transaction ends, for a module that must not miss a save of that setting made at the same moment.
- Kernel: an error that says when to send the request again (`Error::with_retry_after`) is not kept as the result of
  its `Idempotency-Key`. `JobContext::release_unique_key` and `JobContext::is_first_run` let a runner that did not do
  its work free the unique key of the job.
- Test kit, stable: `TestApp::migrate_up_steps(module, steps)` applies only the next pending migrations of one module, the
  counterpart of `migrate_down`; `TestApp::contents` gives what the app's modules declare as content as a scanner gets
  it, to load a record, ask which part may be sent outside and who may read it.

### Changed

- Module `files`: `409 files.file_kept`, the answer when a record must keep a file, no longer names the kind of that record. The
  uploader may not be allowed to know it exists; `GET /api/v1/files/{id}/usages` names it to those who may see it.

### Fixed

- While a tenant is read-only, a person can approve an AI agent's command (or an MCP call that waits for approval) that is
  marked `allowed_while_read_only`; before, it could be asked but `POST /api/v1/kernel/approvals/{id}/approve` answered 403
  `tenant_read_only`. Any other request still answers that, and now says so in the API document: it keeps waiting and can
  be approved once the tenant is writable again. Rejecting a request always works, over REST and MCP. New column
  `kernel_approval_requests.while_read_only` (migration `kernel/m0016_approval_while_read_only`); requests asked before the
  upgrade wait until the tenant is writable, or can be rejected so that the agent asks again.
- Module `files`: text that people or programs wrote into the structure of a HEIC / AVIF image or image sequence (item and handler
  names, data references, unknown boxes among the references and edit lists) no longer leaves with the copy sent to people who are not
  signed in. A damaged image whose metadata points into the structure of the file itself is refused (`files.location_not_removable`)
  instead of being sent as a file no program opens.
- Module `files`: an SVG image with a `srcset` whose density is fractional (`1.5x`) keeps its pictures readable once their metadata is
  removed.
- Module `auth`: turning the tenant setting `auth.require_mfa` on while no active administrator has two-step sign-in
  is refused (409 `auth.admin_needs_second_factor`), as for `requires_mfa` of the role `admin`.
- Module `auth`: a command on another person's account checks again, when it writes, that the caller covers that
  account's permissions (403 `auth.target_has_more_permissions`); a command on another account or API key, or one that
  gives, changes or deletes a role, whose caller lost access while it ran changes nothing and answers 409
  `auth.access_changed`. Moving a unit out of the branch of an API key and a command of that key now wait for each
  other.
- Module `auth`: `POST /oauth/token` and `POST /oauth/revoke` answer 503 `temporarily_unavailable` (with
  `Retry-After`) when the tenant cannot be looked up, so the client keeps its token and tries again; the cause is
  logged. An OAuth access token gets 503 then too, not 401. A code or refresh token is spent only together with the new
  tokens being saved, so a server error in between leaves it usable.
- Module `auth`: the hourly clean-up finds old invitations and token-exchange approvals through indexes (migration
  `m0023_sweep_indexes`) instead of reading the whole tables.
- A tenant just suspended, or otherwise changed, is no longer served from an older copy for up to
  `AUTOXIDE_TENANCY_CACHE_SECONDS` on the server that changed it.
- SQLite: a read with a time limit (`Sql::within`) that gets no database connection in time answers 503
  `database_busy` instead of 500.
- Module `mail`: a mail that ends without being sent at its first try (`failed`, `bounced`, `skipped`) gives its
  `dedupe_key` back, so it can be sent again once the cause is put right.
- Modules `mail`, `notifications`: errors on `attachments[i]` number the files as the caller listed them, also when a
  file is listed twice, and name every place.
- Module `auth`: two commands that revoke the same API key at once record one `auth.api_key_revoked`; the second answers
  404 `auth.api_key_not_found`.

### Security

- Module `files`: `GET /api/v1/files?attached_to=…` (tool `files.list_files`) no longer tells an uploader whether a record they may
  not see uses their file. It now follows the rule of `GET /api/v1/files/{id}/usages`, for `files.manage` too: `<module>.read` across
  the tenant, and a kind of record its module registers (`StartContext::resource_type`) and names to the caller. For any other record
  it answers as for one without files. A module whose records need another rule lists their files with `Attachments::list`.

## [0.11.0] - 2026-12-31

### Breaking (Rust)

- `autoxide-files` — pub trait method added (`trait_method_added`): `Files::open_cleaned`, `Files::cleaned_size`; only another
  implementation of the trait has to add them.

### Added

- `autoxide_files::api::Files`: `open_cleaned` gives a file as it may leave the system (an image without its metadata) and
  `cleaned_size` its size, for modules that send files out. Other implementations of the trait must add both.
- Modules: `Routes::slow_body` gives the routes that receive large bodies more time while the body keeps arriving, up to a
  limit the module sets.
- MCP: a tool declared with `Tool::requires_approval_over_mcp` makes every MCP call wait for a person's approval, whoever
  is signed in, and asks for it itself: the first call answers `kernel.approval_pending` with the request, and the same
  call runs once after a person approved it outside MCP. Arguments that are not valid are refused before anyone is asked.
  Tools that do not declare it work as before (`docs/guides/mcp.md`).
- Test kit, stable: `TestApp::export_personal_data`, `erase_personal_data` (delivers `auth.user_deleted` to every
  receiver), `export_subject_data`, `erase_subject_data`, `migrate_down` and `migrate_up` on the app's database, and
  `signed_in_long_ago` (a caller who must re-confirm before a sensitive action).

### Changed

- Module `auth`: an API key bound to a unit (`org_id`) now sees and manages only accounts whose roles are all in that
  unit or below it, everywhere: lists, counts, search, the members export and the names in an approval request are
  filtered, reading another account answers 403 `org_out_of_scope`, acting on it or giving it roles answers 403
  `auth.target_has_more_permissions`, the same as for an id that does not exist. End users, new accounts, role
  definitions, emergency accounts, OIDC provider deletion and support access belong to the whole tenant: such a key
  gets 403 `org_out_of_scope`. Sessions and keys for the whole tenant are unchanged.
- Module `auth`: turning a role's `requires_mfa` on needs being able to give that role, as turning it off already did
  (403 `auth.role_beyond_you`); for `admin`, one active administrator whose membership has no
  conditions must have two-step sign-in (409 `auth.admin_needs_second_factor`).
- Module `auth`: marking or unmarking an emergency account no longer declares `x-approval: "agent"`: only a person in
  a session may do it, so an AI agent gets 403 `auth.session_required` at once instead of a request nobody could make
  work.
- The content-scanning contract is part of the stable Rust API: `autoxide_kernel::content` (was
  `unstable::content`) and `Manifest::content(kinds, fields)` (was `Manifest::unstable(…).content`); the test kit's
  `TestApp::undeclared_content` and `unloaded_content` no longer need its feature `unstable`.
  `Manifest::content` now adds up over several calls; `Contents::outside` is now `outside_part`,
  `Contents::only_declared` is now `check_fields`, and `Contents::ids_after` takes its limit as `u64`.
- A request that waits too long for a database connection answers 503 `database_busy` with `Retry-After` instead of
  500 `internal_error`.
- MCP: `kernel.decide_approval` only rejects. Approving through MCP answers `kernel.approval_outside_mcp`, whoever is
  signed in: a person approves in the app (`POST /api/v1/kernel/approvals/{id}/approve`).
- Approvals: an approved command of an AI agent answers `kernel.approval_too_narrow` when what the agent and the approver
  may both do no longer opens the endpoint, before its handler runs.
- Kernel (`unstable`): `DatabaseRegistry::shared_storage` and `EntitlementCatalog::counter` return a `Result`: once the
  program has been dropped they answer `shutting_down` instead of "none".
- Kernel: `TextSearch::matches` in a subquery (`Sub::filter`, then `exists_in` or `in_sub`) goes through the text index on
  SQLite when the text is rare, so searching text kept in a child table (the translations of a product) no longer reads
  every text row of the tenant. Same rows, on both databases; no change to the calling code.
- Module `webhooks`: `GET /api/v1/webhooks` (and the MCP tool `webhooks.list_endpoints`) answers much faster; the
  response is the same. The upgrade rebuilds an index of the table of webhook deliveries (migration
  `m0006_latest_delivery_index`): writes to that table wait while the index is built, which takes longer the more
  deliveries are kept.
- Kernel (Rust contract, `unstable::resource`): `ResourceDirectory::resolve_many` is now
  `resolve_many_for(tenant, kind, caller, ids, locale)`, and `ResourceResolver` has the matching method with a default
  that does not look at the caller. A kind whose titles not everyone may know overrides it.

### Fixed

- Approvals: a database that stops answering in the middle of a step no longer loses an approval or misreports a
  decision. An approved command keeps its approval until it is about to run, a recorded decision is answered as recorded,
  and a new request is recorded together with the job that clears its content.
- Module `auth`: the hourly clean-up of expired sign-in data deletes each row by its primary key and checks its age again
  in the same statement, so a row used again meanwhile is kept.
- Module `auth`: with a read replica, creating or replacing a role and approving an API key answer with the record as just
  written, and revoking an API key or an OAuth approval checks its owner on current data.
- Background jobs: with more than 256 tenants that always have due jobs, every tenant gets its turn; the worker goes on
  after the tenant it served last instead of starting from the same tenants in each round. Finding the tenants whose
  turn it is also costs less.
- The daily trash purge reaches every tenant in each run, however many rows other tenants have in their trash and
  whether or not those rows can be deleted.
- Module `files`, files on disk: the daily cleanup removes temporary files left by a server that stopped in the middle
  of a write, and the empty folders of finished uploads. A file being written is never touched.
- Module `files`, files on disk: sending a file or a part over a slow network is no longer cut off at
  `AUTOXIDE_HTTP_REQUEST_TIMEOUT_SECONDS`. It may take up to `AUTOXIDE_FILES_UPLOAD_LINK_SECONDS` while bytes arrive at
  1 KiB per second or faster; slower is cut off with `503 request_body_too_slow`.
- HTTP server (Linux): one large download over a slow network (2 KiB per second or faster) is no longer taken for a client that stopped reading.
- Module `files`: a file cannot be named `.` or `..`.
- Kernel: dropping the program (a `TestApp`, a stopping server) now drops everything modules registered, setting guards,
  rules and stores, usage counters, tenant seeds and erase hooks, share targets, file storage and the sources of the work
  inbox, search and figures included. A guard may hold its module's service: it no longer keeps the whole program alive.
- Sharing a record with the permissions of an activated role, at the moment that activation ends early, no longer leaves a
  share that lives until the planned end: the access is checked again when the share is stored (409
  `kernel.share_access_ended`).
- Sharing a record: the refusals that ask to send the request again (409 `kernel.share_access_ended`, `kernel.share_busy`)
  are no longer kept for the `Idempotency-Key`. Sending again with the same key shares the record with the access held
  then, over REST and MCP.
- SQLite: opening the database no longer fails with "database is locked" or waits while another process is writing.
  Gathering the query planner statistics is skipped then and done at a later opening or clean-up.
- A tenant suspended, made read-only or deleted while the server was still waiting for the body of a
  request: the request is refused as if the tenant had been in that state from the start, and nothing is
  written for it. This holds for JSON bodies, raw bodies, uploads and MCP calls, and for the layers that read
  the body first (idempotency keys, approval requests), and for file parts sent to an upload link.
- A command refused because its tenant is suspended can be sent again with the same `Idempotency-Key` once the tenant is
  active: the refusal is not kept as its result.
- `kernel_cross_tenant_access_total` counts one access for each inbound webhook call instead of two.
- The daily trash purge: rows that cannot be deleted no longer hold back the other rows of the same tenant for good. A
  batch that fails is tried again in smaller parts, after the other tenants had their turn.
- The daily trash purge: a module whose purge panics or never answers for one tenant no longer stops the purge of the
  tenants after it. A call gets at most 100 rows and is cut after two minutes.
- `autoxide upgrade --dry-run` creates nothing when the SQLite file does not exist yet (it left an empty database, a lock
  file and the directory), and says that it plans a new install.
- Opening a SQLite database whose write lock another process holds says so, instead of "pool timed out" or a report that
  the database cannot be reached.
- `autoxide migrate down` warns when `migrate up` of the same program would refuse the database afterwards, and that refusal
  names `migrate down` as a possible cause. A failed `autoxide upgrade` says how to run again without a second backup.
- Module `webhooks`: the daily clean-up keeps an old delivery that is set back to `pending` (sent again) while it runs.
- Module `files`: images sent without their metadata. A TIFF with many pages, a very large JPEG or PNG (over 512 MiB) and
  any image on S3 that takes long to read can now be made public, shared and attached: reading it takes far fewer requests
  to S3, and it goes on when the request that started it times out (`503`), so repeating the request succeeds. SVG stays
  limited to 20 MiB and TIFF to 1000 pages, smaller copies counted; `files.location_not_removable` names the limit.
- Module `files`: a HEIC / AVIF image with a part of an unknown type, a bare JPEG XL codestream (save it in the JPEG XL
  container instead), a TIFF with an unknown compression and an image whose metadata overlaps its picture are refused
  with `409 files.location_not_removable` instead of being sent incomplete or with data the server cannot check. Metadata
  inside WebP and JPEG 2000 tiles of a TIFF is removed.
- Module `files`: of an animated HEIC / AVIF image only the frames and what is needed to play them are sent, without the
  time it was made; one in fragments (`moof`) or with frames of an unknown type is refused.
- Module `mail`: a mail with attachments asked for while the file storage cannot be read is accepted and sent once it can,
  instead of being refused; if it never can, the mail ends as `failed` in the mail log.
- A command of a signed-in caller sent with an `Idempotency-Key` while the tenant is suspended never runs without the key
  being recorded, even when the tenant is made active again at that very moment: it is refused as before, and sending
  it again with the same key runs it once.
- A command sent with an `Idempotency-Key` that committed its change and then failed with a server error (the database too
  busy to read the answer back, for example) no longer runs a second time when it is sent again with the same key: the
  answer is `409 idempotency_result_unknown`, over REST and MCP. One that failed before it wrote anything still runs.
- Opening a SQLite database that does not answer in time blames another process for holding the write lock only when one
  does. Otherwise the message names what may be wrong: a lock released just then, the disk, or an overloaded machine.
- `autoxide migrate down` warns that `migrate up` would refuse the database only when it would. When the database fails
  during that check, the warning says that it could not be checked, and why.

### Security

- Module `files`: an image opened without signing in (public address, share link, address from `download-url`), or
  through a record that only borrows it, is sent without its metadata (EXIF, XMP, IPTC, comments, appended data), which
  may tell where it was taken. Images made public before are covered too; their `ETag` changes, so caches fetch the new
  copy. Pixels, rotation and colour profile do not change, and the original stays for whoever may download the file.
  An image whose metadata cannot be removed (camera raw, Photoshop, a damaged file) is refused with
  `409 files.location_not_removable`; already public, it answers `404`. With files on S3, `download-url` of an image
  with metadata leads through this API instead of the bucket.
- Module `mail`: an image attached to an e-mail is sent without its metadata (EXIF, XMP, IPTC, comments…), which may tell
  where it was taken; pixels are unchanged and other files are sent as uploaded. An image it cannot be removed from (camera
  raw, Photoshop, damaged) is refused on `attachments[i]` with `mail.attachment_location_not_removable`; mail already
  queued with one fails with that code instead of sending the original.
- Arguments of an MCP tool that cannot be read (wrong type, missing or unknown field) are now answered like the same
  REST body: `invalid_body`, one entry in `errors` per field, instead of `validation_failed` on `arguments`.
- An `invalid_body` or `too_many_items` answer (REST and MCP) no longer repeats anything that was sent: no value in
  `detail` or `errors`, and a key that does not look like a field name appears as `*`. The same holds for the unknown
  argument names of `prompts/get`, and for the path in an `invalid_json` message. A body that is valid JSON but does
  not fit the type (an extra item in a fixed-length array, a negative number for an unsigned 128-bit field, a text key
  in a map keyed by numbers) is now `invalid_body` (422), no longer `invalid_json` (400).
- Module `auth`: while the built-in `admin` role requires two-step sign-in (its `requires_mfa`, or the tenant setting
  `auth.require_mfa`), nothing takes away the last active administrator who has it and whose `admin` membership has no
  conditions: turning off TOTP, removing a passkey, changing the password with `revoke_other_credentials`, disabling
  or deleting the account, changing its roles or memberships, or banning a permission in a role it holds answers 409
  `auth.admin_needs_second_factor`, also when two such commands run at the same time. The server operator still can:
  `autoxide user reset-mfa` and `autoxide user remove-passkeys`. Accepting an invitation whose role bans a permission
  no longer takes the last administrator away either (409 `auth.last_admin`).
- Module `auth`: an API key bound to a unit no longer changes an account that leaves the unit while the command runs:
  the reach of the key is checked again, under lock, when the change is written.
- Module `audit`: an API key bound to a unit no longer learns the names of people outside that unit from the audit log
  (`include=actor`, exports, recent activity, a record's history, MCP tools): the name is `null` or `—`, as for a
  deleted account, and the id stays. Sessions and keys that are not bound to a unit see the same as before.

## [0.10.0] - 2026-12-29

### Upgrade notes

- **In short, in this order.** Details of each step are below and in the
  [runbook](https://github.com/thuongtamduy/autoxide/blob/main/docs/RUNBOOK.md#upgrading-from-09).
  1. On a release older than 0.9, upgrade to 0.9.1 first. On 0.9.0, do so when anything in step 3 applies to you.
  2. Read who gains rights (**becomes a full administrator**, below) and change those roles while the old release runs.
  3. With the 0.9.1 servers running, finish what this release cannot: moves, splits and merges that are not over, copies left on another
     placement, tenants on a placement other than `main` (also those that came from a split), sandboxes, guardrails, and plans that leave
     out a module, a feature or a level. `autoxide upgrade --dry-run` of the new binary names what is left. Turn SCIM provisioning off at the identity
     provider and wait until `events_pending` is 0.
  4. **Stop every server and worker of the old release.** This is not a rolling upgrade.
  5. Run `autoxide upgrade` with the new binary, then start the new servers. When it refuses, the database is unchanged and the 0.9.1
     servers can start again.
  6. Tell the tenants whose webhooks the upgrade paused (it logs a warning for each), and remove the settings that are gone.
- **Stop every server and worker of 0.9 before you upgrade; this is not a rolling upgrade.** 0.9 cannot work on the upgraded
  database: it answers 500 to tenants within seconds, whether you used the removed features or not. On Kubernetes, scale the
  `Deployment` to `0` before you apply the upgrade `Job`. On a release older than 0.9, upgrade to 0.9.1 first: this release stops
  otherwise.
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
  `AUTOXIDE_WORKER_PLACEMENTS`, `AUTOXIDE_UNCHECKED_PLACEMENTS`, `AUTOXIDE_METRICS_MAX_DATABASE_LABELS`,
  `AUTOXIDE_TENANCY_SANDBOX_DAYS`, `AUTOXIDE_TENANCY_SANDBOX_MAX_PRODUCTS`, `AUTOXIDE_RELOCATION_DRAIN_SECONDS`.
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
- **Limits per tenant instead of plans.** After the upgrade every module and feature is on for every tenant. A migration turns
  plans into limit levels: the default plan's levels become the default ones, and a tenant on another plan keeps exactly the
  levels it had. The upgrade stops before it changes anything, and names the plans (in one list with what other removed features left), in two
  cases; fix them on the previous version, then upgrade again.

  **A plan leaves out a module or a feature** and applies to a tenant (a suspended one counts too; a deleted or merged one
  does not):
  1. for each tenant that must not get what its plan left out (a customer who has not paid, say), suspend it
     (`autoxide tenant suspend <tenant>`), or, when only `auth.api_keys` was left out, revoke its API keys: those issued
     earlier would work again (it can create new ones after the upgrade);
  2. set `modules` and `features` of the named plans to `["*"]` (`PATCH /api/v1/kernel/plans/{plan}`).

  **A plan has no level for a limit that the default plan has**, and "no level" does not mean "unlimited" there: the server's
  configuration decided (`kernel.api_rate_per_minute`, `mail.rate_per_minute`, `mail.rate_per_hour`), or the limit belongs to
  a module that is not in this repository. Add that level to the named plan: a number, or `null` for no limit.
  `PATCH` replaces the whole `limits` map, so send the levels the plan already has too. When no installed module declares the
  limit any more, take it out of the default plan instead.

  No data of a module that was off is deleted. Its jobs run and its pages answer again; events it missed are not
  delivered later. A suspended tenant gets every module when it is resumed. A default plan that no tenant is on yet does not
  stop the upgrade: tenants created later get every module, whatever that plan left out.
- Levels of `kernel.sandboxes` are dropped: there are no sandboxes any more.
- An outside billing module (one that publishes `dyn Entitlements`) is not seen by that check: the modules and features it
  withheld, and the tenants it held read-only, are open after the upgrade. Suspend those tenants, or set them read-only
  (`autoxide tenant read-only <tenant>`), before upgrading. Plans left in the
  kernel from before that module still count: start the previous version without it to change them.
- Roles and API keys of your own that hold `kernel.plans.read` or `kernel.plans.manage`: give them `kernel.limits.read` or
  `kernel.limits.manage`. A role that **denies** one of the old names denies the new one after the upgrade; nothing to do. A tenant setting
  `auth.step_up_permissions` that lists `kernel.plans.read`: list `kernel.limits.read` instead (`kernel.limits.manage` always asks for a
  confirmation). Webhooks and handlers of `kernel.plan_changed` / `kernel.tenant_plan_changed`: subscribe to
  `kernel.limits_changed`. Remove `AUTOXIDE_JOBS_BLOCKED_DELAY_SECONDS` from the configuration.
- Rolling back builds one plan with every module and feature that carries the current levels; the plans of before are not
  restored.
- **A tenant that was merged into another** has status `abandoned` instead of `merged`: it still serves nobody, cannot be resumed, and can only be
  erased. Its rows are with the tenant that received them.
- **Addresses that led to the receiving tenant of a merge, or to the new tenant of a split, no longer do.** This concerns links in mails already sent
  (unsubscribe, consent), file and share links, and webhook addresses made for the tenant the data left. Copy the webhook addresses
  of the tenant that has the data (`GET /api/v1/kernel/connections/webhooks`) into the provider's settings before you upgrade.
- **Files after a merge.** A record that shows a private file it only borrowed from another record stops showing it. Someone who may see the
  file attaches it again.
- **SCIM provisioning is gone.** If an identity provider (Entra ID, Okta, a bridge) manages accounts through SCIM,
  turn its provisioning off before the upgrade: its calls answer 404 afterwards. Then let the old release run until
  `events_pending` is 0 (`/metrics`) before you stop it: a change SCIM made that is delivered only after the upgrade
  enters the audit log as made by `system`. From then on create accounts with invitations, the users API
  (`POST /api/v1/auth/users`) or sign-in through an OpenID Connect provider
  ([how](https://github.com/thuongtamduy/autoxide/blob/main/docs/guides/oidc.md)).
  - **Kept:** every account SCIM created or changed, enabled or disabled as it was, and every role it gave. They are
    ordinary accounts and roles now.
  - **Deleted by the migration `m0021_drop_scim`:** SCIM tokens, groups and their members, the rules that give a
    role to a group, the provider's own ids of people (`userName`, `externalId`), and which roles came from a group.
    Note the rules first if you want to give the same roles by hand (`GET /api/v1/auth/scim/group-mappings`). A
    rollback brings the tables back empty and does not put `auth.scim.*` back into roles and API keys,
    neither what they gave nor what they denied: someone with a wide role who was denied `auth.scim.*` can use SCIM
    in the old release until you deny it again.
  - **Someone who leaves the company is no longer disabled for you.** Disable the account
    (`PATCH /api/v1/auth/users/{id}` with `{"disabled": true}`), also when they can no longer sign in at the
    identity provider: sessions and API keys do not ask it.
  - The permissions `auth.scim.*` are taken out of roles and API keys. An API key that held nothing else
    can do nothing now: revoke it.
  - **Someone who had every permission except `auth.scim.*` becomes a full administrator:** no permission is added,
    but nothing is held back any more, so they can give the role `admin`, act on other administrators and mark
    emergency accounts. Look for them before the upgrade and change what follows if they must not be one:
    - a role whose `denies` name `auth.scim.*` (`GET /api/v1/auth/roles`), held together with a role that has every
      permission: deny something else, or take the wide role away;
    - the same denial at home, for someone who enters another tenant with every permission through a support
      grant: revoke that grant.
  - Webhook endpoints that name an `auth.scim_*` event get
    no new ones: take the name out too. An OAuth client that asks for a scope `auth.scim.*` is refused: take it out
    of the client's request.
  - **Audit log:** entries SCIM made keep the actor kind `scim`, and the filter `actor_kind=scim` still finds them;
    the request log (`GET /api/v1/kernel/devtools/requests`) refuses that value now. Entries of the events
    `auth.scim_*` no longer show `before`, `after` and `details` to anyone, as for any event the server does not
    know: export them, in each tenant that used SCIM, once `events_pending` is 0 and before you stop the old
    release, if you need to look up who got a role through which group: `GET /api/v1/audit/export` with
    `actor_kind=scim` for what SCIM did, and one request for each `action` (`auth.scim_group_mapped`,
    `auth.scim_group_unmapped`, `auth.scim_group_updated`) for what administrators did. The content stays stored.
- **GraphQL is gone.** Clients of `/api/v1/graphql` call the REST operation a field was made from (`auth_list_users`
  is `GET /api/v1/auth/users`, listed in `/api/v1/openapi.json`), or the MCP tool. Filters, pagination, permissions
  and error codes are the same there; a read of several things is several requests. Remove the settings
  `AUTOXIDE_GRAPHQL*`: they do nothing now, and the server names them in a warning when it starts.
- Modules in their own repository: remove `Manifest::graphql(…)` and every `autoxide_kernel::graphql::Relation`.
  Nothing replaces them.
- **If you ran 0.9.0 or 0.9.1 and split or erased tenants**: those releases sweep the data of everyone who has no account in any tenant,
  this one only of people whose account deletion counts in the tenant. Upgrade before you erase a tenant that others were split off from.
  In each tenant split off from another, `GET /api/v1/audit?action=auth.user_deleted&actor_kind=system` lists whom the sweep
  handled there; what should have stayed comes back only from a backup.
- **Accounts deleted before this release** have no proof of the deletion on record, so `privacy.forget_gone` leaves what modules still
  hold about these people alone. Run the upgrade after the nightly run (from 02:00 to 05:00 Vietnam time) of the release you have, so
  that it handles the deletions of the last day. To erase someone it leaves, use `POST /api/v1/privacy/subjects/{id}/erase`.
- **Tenants that were split or merged.** Someone who deletes their account at one of them is not erased at the other, and a person with an account
  in both counts as gone only once the last one is deleted. When they ask the other tenant
  too, or your transfer agreement makes you pass requests on, staff of that tenant erase them there
  ([how](https://github.com/thuongtamduy/autoxide/blob/main/docs/PRIVACY.md#people-whose-account-is-gone)).
- **`PersonalData::people` of modules in your own repository** keeps its signature; listing an id no longer leads to its
  data being erased only because no account is found. A test that deletes a row of `auth_user` by hand and expects the sweep to erase
  that person deletes the account through the API instead (`DELETE /api/v1/auth/users/{id}`).
- AI agents: people whose permission comes only from a branch no longer decide the commands of an agent that holds it at
  the tenant's root (the approvals inbox stops showing them those requests), and an approved command answers 403
  `kernel.approval_too_narrow` when it needs something the approver does not hold. Give an approver a
  role at the root, or give the agent only what it needs, at the branch that decides (or bind its API key there). A
  request already waiting keeps the reach it was asked with: someone who holds it rejects the request, or it lapses after
  24 hours, and then the agent asks again. A command approved before the upgrade and not yet run
  answers 409 `kernel.approval_approver_revoked`; a request made
  before the upgrade kept only the command's own permissions, so a command that checks more may answer 403: the agent asks
  again.
- Modules in their own repository: the permissions of an approved command are narrowed to the approver's by the kernel.
  Ask a rule that is not a permission ("only the caller's own record", "someone of this tenant", "not for yourself")
  with `principal.each_behind(|who| …)`, which asks the approver too; shares (`require_on`, `scope_on`) already do.
- **Modules in your own repository**: this release changes the module contract in many places. Move `autoxide`, `autoxide-kernel`
  and `autoxide-testkit` to the new tag together
  ([step by step](https://github.com/thuongtamduy/autoxide/blob/main/docs/guides/upgrading-modules.md)), then:
  - **Delete** what the module declared for features that are gone: `Manifest::relocation` and its types (splits, merges, moves),
    `Manifest::graphql` and `Relation`, `Manifest::{always_enabled, features}`, sandboxes, placements. Before you delete a `Relocation`, move what it
    said about sealed columns and unit access to `Manifest::{sealed, sealed_when, access_scoped}`: without `sealed`,
    `autoxide secrets reseal` leaves those values under the old root key.
  - **Replace** `Later::for_tenant(&tenant).await?` with `Later::get()?` and `LaterContributions::for_tenant(&tenant)` with
    `LaterContributions::all()?`; `TenantDirectory::link_tenants` with `resolve_link_token`; a file storage of a tenant with
    `context.require::<dyn Storage>()`. Work that must still go to some tenants only now needs a check of your own: no
    module is off for a tenant.
  - **Check** jobs and event handlers: a read-only tenant no longer holds them back. List every table that an export leaves out in
    `Manifest::unexported_tables`, also those that follow a listed one.
  - A key provider of your own implements `tenant_key_version`; `destroy_tenant_key` takes the version.
  - Tests: use `tenant` instead of `child_tenant`, `tenant_dedicated` and `placement` of the `TestApp` builder, and
    `TestApp::set_read_only` instead of `FakePlans`.

### Breaking (Rust)

What `cargo semver-checks` finds in the paths that were public before. What replaces them, and the changes of the unstable tier, are
under **Upgrade notes** ("Modules in your own repository"), **Changed** and **Removed**.

- `autoxide-kernel` — pub enum removed or renamed (`enum_missing`): `enum autoxide_kernel::tenancy::OnSplit` (was in `crates/kernel/src/data/tenancy/relocate/declaration.rs:14`).
- `autoxide-kernel` — pub enum variant removed or renamed (`enum_variant_missing`): `variant AccessPath::Delegation` (was in `crates/kernel/src/security/access/types.rs:189`), `variant ActorKind::Scim` (was in `crates/kernel/src/security/access/types.rs:147`).
- `autoxide-kernel` — pub method removed or renamed (`inherent_method_missing`): `JobRegistration::allowed_while_read_only` (was in `crates/kernel/src/job/mod.rs:303`), `Later::for_tenant` (was in `crates/kernel/src/module/later.rs:111`), `TenantContext::schema_ready` (was in `crates/kernel/src/data/tenancy.rs:302`), `TenantContext::is_sandbox` (was in `crates/kernel/src/data/tenancy.rs:331`), `TenantContext::sandbox_of` (was in `crates/kernel/src/data/tenancy.rs:336`), `TenantContext::sandbox_expires_at` (was in `crates/kernel/src/data/tenancy.rs:341`), `Schedule::on_control_only` (was in `crates/kernel/src/job/schedule.rs:104`), `InboundRequest::at_address_of` (was in `crates/kernel/src/contracts/inbound.rs:219`), `InboundRequest::issued_by` (was in `crates/kernel/src/contracts/inbound.rs:237`), `Subscription::allowed_while_read_only` (was in `crates/kernel/src/event/subscription.rs:53`), `TenantDirectory::module_enabled` (was in `crates/kernel/src/data/tenancy/directory.rs:247`), `TenantDirectory::link_tenants` (was in `crates/kernel/src/data/tenancy/moved_links.rs:191`), `Principal::outside_guardrail` (was in `crates/kernel/src/security/access/mod.rs:380`), `LaterContributions::for_tenant` (was in `crates/kernel/src/module/later.rs:185`), `Manifest::always_enabled` (was in `crates/kernel/src/module/manifest.rs:221`), `Manifest::graphql` (was in `crates/kernel/src/module/manifest.rs:530`), `Manifest::relocation` (was in `crates/kernel/src/module/manifest.rs:587`).
- `autoxide-kernel` — pub module removed or renamed (`module_missing`): `mod autoxide_kernel::graphql` (was in `crates/kernel/src/graphql.rs:1`).
- `autoxide-kernel` — pub struct removed or renamed (`struct_missing`): `struct autoxide_kernel::graphql::Relation` (was in `crates/kernel/src/graphql/relation.rs:21`), `struct autoxide_kernel::tenancy::Relocation` (was in `crates/kernel/src/data/tenancy/relocate/declaration.rs:230`), `struct autoxide_kernel::tenancy::LinkTenants` (was in `crates/kernel/src/data/tenancy/moved_links.rs:19`).
- `autoxide-kernel` — pub struct's pub field removed or renamed (`struct_pub_field_missing`): `field control_only of struct Schedule` (was in `crates/kernel/src/job/schedule.rs:44`).
- `autoxide-kernel` — pub trait removed or renamed (`trait_missing`): `trait autoxide_kernel::tenancy::CombineRow` (was in `crates/kernel/src/data/tenancy/relocate/declaration.rs:174`).
- `autoxide-testkit` — pub fn removed or renamed (`function_missing`): `function autoxide_testkit::relocation_violations` (was in `crates/testkit/src/app/relocation.rs:135`).
- `autoxide-testkit` — pub method removed or renamed (`inherent_method_missing`): `TestAppBuilder::tenant_dedicated` (was in `crates/testkit/src/app/builder.rs:142`), `TestAppBuilder::child_tenant` (was in `crates/testkit/src/app/builder.rs:151`), `TestAppBuilder::placement` (was in `crates/testkit/src/app/builder.rs:159`), `TestAppBuilder::plans` (was in `crates/testkit/src/app/builder.rs:201`), `TestApp::split_tenant` (was in `crates/testkit/src/app/relocation.rs:41`), `TestApp::merge_tenant` (was in `crates/testkit/src/app/relocation.rs:60`), `TestApp::skip_move_wait` (was in `crates/testkit/src/app.rs:242`), `TestApp::skip_relocation_wait` (was in `crates/testkit/src/app.rs:266`).
- `autoxide-testkit` — pub struct removed or renamed (`struct_missing`): `struct autoxide_testkit::FakePlans` (was in `crates/testkit/src/plans.rs:35`).
- `autoxide-testkit` — method takes a narrower type (not reported by the tool): the iterator given to `TestRequest::chunks` must be
  `Send + 'static`, because the chunks are taken from it as the server reads. Collect borrowed chunks into a `Vec` first.

### Added

- `POST /api/v1/privacy/subjects/{id}/erase` (MCP `privacy.erase_subject`) takes a user who has no account and no access in the tenant, such as
  someone of the platform who once worked there with a support grant: every module of that tenant erases its part, and no other tenant is touched.
- `autoxide_kernel::unstable::accounts::AccountPresence::forget_on_request` (has a default) and
  `autoxide_kernel::unstable::tenancy::TenantDirectory::{erased_tenants, data_shared_until}`: which of some tenants were erased, and
  until when a 0.9 release split or merged a tenant.
- `autoxide_kernel::unstable::privacy::PeopleFound::holds`: whether any module holds data about a person, an error when one could not answer.
- `Routes::reads_only()`: a module declares that a `POST` changes nothing, so callers with read-only access may call it
  and it runs while the tenant is read-only.
- OpenAPI extension `x-session-only: true` on an endpoint only a signed-in person may call: the document then does not
  list `apiKey` for it.
- Migrations: `Plan::rebuild_table` with `Rebuild` gives a table a new shape (type or nullability of a column, primary
  key, constraints) on SQLite and PostgreSQL. It keeps the rows, the rows of other tables that reference them, and the
  indexes and triggers. Use it instead of creating, copying, dropping and renaming a table by hand.
- Migrations: `Migration::refuse` gives a check that can stop an upgrade while something is left that only the older release can finish.
  The checks of every module run before anything is changed. Only the first migration a release adds to a module may carry one.

### Changed

- A tenant can have at most 50 domains waiting for their DNS record; adding one more answers
  `409 tenant_domain_pending_limit`.
- `privacy`: the nightly job `privacy.forget_gone` acts on the record of an account deletion, kept by `auth` (table
  `auth_deleted_account`, the user id alone), and no longer on accounts it cannot find. A deletion counts for the tenant that
  carried it out and, for platform staff, for every tenant; between tenants that a 0.9 release split or merged it
  counts only when it was the person's last account and that account is newer than the split or merge. Whoever has an account again
  after a restore is no longer taken for deleted.
- `privacy_deletions_held_total` has no label `reason` any more.
- `autoxide_kernel::unstable::accounts::AccountPresence::gone` and `forget_gone` name people whose account was deleted, not every id
  without an account.
- `privacy`: staff can record a request, a consent or a birth date for a person without an account in the tenant as soon as any module of
  it holds data about them, not only `privacy`. When a module cannot answer whether it does, the call fails with
  `503 kernel.subject_data_failed`: send it again.
- A command waiting for a person's approval (`202`), or refused by the approval check, does not count against the
  `kernel.api_requests` quota of the tenant. The rate limits still count it.
- Building a module: only MCP tools are required (`cargo autoxide check` keeps the rule `mcp-parity`). Content scanning,
  notifications, file import and export, global search and overview figures are optional, and a module no longer has to
  write down why it leaves one out. Every extension point stays.
- Erasing a tenant keeps it from being provisioned or erased by another party until it is over; the second one
  answers `tenant_erase_provisioning`, and a suspended tenant cannot be resumed meanwhile (`tenant_provisioning_busy`). A
  server that stalls while it erases commits nothing once another one has taken over, whatever
  `AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS` is.
- `JobHandler::gave_up` runs again when the process stopped before it was over; it must be safe to repeat.
- `autoxide jobs retry` also takes jobs that belong to no tenant.
- A failed job that is queued again while it is being ended keeps the outcome of its new run.
- The key store: a command that waits more than 10 seconds for its lock fails and says so, and erasing a tenant destroys its
  key only while no one was given that key again. A key provider of your own implements `tenant_key_version`, and
  `destroy_tenant_key` takes the version. A key destroyed on one server is noticed by the others.
- `keys init` stops with `tenant_provisioning_busy` at a tenant that is being provisioned or erased; run it again once that is
  over.
- A webhook from a provider that the tenant of its address does not accept always answers `401 inbound.refused`;
  `503 inbound.not_accepted`, used after a split or a merge, is gone.
- Limits per tenant are set directly: default levels with `PUT /api/v1/kernel/limits`, a tenant's own with
  `PUT /api/v1/kernel/tenants/{id}/limits` (both take `If-Match`; an AI agent's call waits for a person's approval), a
  tenant's own usage with `GET /api/v1/kernel/usage`; MCP tools `kernel.get_default_limits`, `kernel.set_default_limits`,
  `kernel.get_tenant_limits`, `kernel.set_tenant_limits`, `kernel.get_my_usage`; permissions `kernel.limits.read`,
  `kernel.limits.manage`; event `kernel.limits_changed`. Limits are kept and enforced as before. Guide: `docs/guides/limits.md`.
- The metrics of the usage ledger are named `kernel_usage_drift_total` and `kernel_usage_reconciled_total`;
  `entitlement_denials_total` counts limits only.
- **Breaking (Rust):** a module no longer asks whether it, or another module, is on for a tenant. Replace
  `Later::for_tenant(&tenant).await?` with `Later::get()?`, and `LaterContributions::for_tenant(&tenant)` with
  `LaterContributions::all()?`; drop `TenantDirectory::module_enabled`; `Contents::kinds_for(tenant)` is `Contents::kinds()`;
  `TenantDirectory::ensure_writable` is no longer `async`.
- **Breaking (Rust):** gone from the module contract: `Manifest::always_enabled`, `Manifest::features`, `NavItem::feature`,
  `Subscription::allowed_while_read_only`, `JobRegistration::{allowed_while_read_only, allowed_outside_plan}` (jobs and events
  are not held back by a read-only tenant), `Worker::blocked_delay`, and `Feature`, `TenantAccess`,
  `EntitlementsHandle::require_feature` of `unstable::entitlement`. `TenantEntitlements` holds limit levels only
  (`TenantEntitlements::default().set_limit(key, level)`), so a billing module that publishes `dyn Entitlements` answers limits
  and turns its own features off itself.
- **Breaking (Rust):** test kit: `FakePlans` and `TestAppBuilder::plans` are gone; `TestApp::set_read_only(slug, true)` makes a
  tenant read-only.

### Removed

- GraphQL: `POST /api/v1/graphql`, the settings `AUTOXIDE_GRAPHQL*`, the error codes `graphql_*`, the command
  `autoxide graphql-schema` and `docs/schema.graphql`. It only ran the REST handlers again; REST with OpenAPI and
  MCP do everything it did.
- **Breaking (Rust):** `Manifest::graphql`, `autoxide_kernel::graphql::Relation` and `unstable::graphql`.
- SCIM provisioning in module `auth`: the endpoints under `/api/v1/auth/scim`, their MCP tools, the permissions
  `auth.scim.read` and `auth.scim.manage`, the plan feature `auth.scim`, the events `auth.scim_*`, the SCIM shape of
  `auth.user_created` (its `after` always has `email`, `name` and `admin` now), the error codes
  `auth.scim_*`, the work inbox source `auth.scim_unmapped_groups` and the notice
  `notifications.scim_token_expiring`. Invitations, the users API, sign-in through an OpenID Connect provider and
  API keys stay.
- **Breaking (Rust):** `ActorKind::Scim`, and `Reply::content_type` (feature `unstable`), which only SCIM used.
- Plans of a tenant, built in and from an outside billing module alike: every registered module is on for every tenant, and
  only limits differ per tenant. Gone: `/api/v1/kernel/plans`, `/api/v1/kernel/plan`, `/api/v1/kernel/tenants/{id}/plan` and
  their MCP tools; the permissions `kernel.plans.read` / `kernel.plans.manage`; the plan features `auth.api_keys` and
  `auth.scim`; the errors `module_not_enabled`, `feature_not_enabled`, `plan_code_taken`, `plan_in_use`, `plan_not_found`,
  `plan_platform_tenant`; the events `kernel.plan_changed` and `kernel.tenant_plan_changed`; the setting
  `AUTOXIDE_JOBS_BLOCKED_DELAY_SECONDS`; the tables `kernel_plans` and `kernel_tenant_plans`.
- Fields that spoke of plans: `subscription_status` and `expand=subscription` of `GET /api/v1/kernel/tenants`, `feature`,
  `required_feature` and `required_module` of `POST /api/v1/me/can`, `state` and `required_feature` of navigation items, `features` and
  `always_enabled` of `GET /api/v1/kernel/modules`.
- Placements: a database, and file storage, for some tenants only. Every tenant is in the one database (`DATABASE_URL`) and the one file
  storage, told apart by `tenant_id`; `AUTOXIDE_TENANCY_MODE=single|multi` stays. A customer who must have a database of their own
  gets an installation of their own.
  - Commands `placement add`, `placement list`, `placement check` and `placement storage`; `--all` of `migrate up`, `migrate status` and
    `backup`; `--placement` of `restore` and `tenant create`; `--parallel` of `upgrade`, its exit code `3` and its outcome `partial`.
    `migrate`, `backup`, `restore`, `upgrade`, `rollback` and `doctor` work on the one database.
  - REST `/api/v1/kernel/placements`, `/api/v1/kernel/placements/migrations` and `/api/v1/kernel/placements/migrations/{id}`; `placement` when
    creating a tenant and in what is returned about one; `placement_kind`, `schema_state` and `expand=placement` of
    `GET /api/v1/kernel/tenants`; `copies` of `POST /api/v1/kernel/tenants/{id}/erase`.
  - MCP tools `kernel.list_placements`, `kernel.list_placement_migrations`, `kernel.migrate_placements` and `kernel.get_migration_run`.
  - The permission `kernel.placements.read`; the settings `AUTOXIDE_TENANCY_MAX_OPEN_DATABASES`, `AUTOXIDE_TENANCY_WRITE_CONNECTIONS`,
    `AUTOXIDE_TENANCY_READ_CONNECTIONS`, `AUTOXIDE_TENANCY_SQLITE_DIR`, `AUTOXIDE_WORKER_PLACEMENTS`, `AUTOXIDE_UNCHECKED_PLACEMENTS` and
    `AUTOXIDE_METRICS_MAX_DATABASE_LABELS`; the metric
    `kernel_placement_failures_total`; the error codes `tenant_placement_*` and `kernel.migration_run_*`.
  - The tables `kernel_placements` and `kernel_migration_runs`; in module `files`, the columns `copied_from` and `lent_elsewhere`.
  - `upgrade --json` reports the one database: `pending`, `applied` and `recent_backup` at the top level; `databases`, `recent_backups`,
    `earlier_backup`, `continues_earlier` and `parallel` are gone. `backup.json` no longer has `placement` and `placements`; `restore` refuses the backup of a
    single tenant's database. The `secrets` commands and `doctor` name a place `table.column`, without `main: `.
- **Breaking (Rust), for modules in their own repository.** `TenantDirectory::{every_database, tenant_homes, every_file_store,
  shared_file_store}`, `JobContext::sweep_database_of`, `Schedule::on_control_only`, `TenantContext::{own_storage, with_storage, schema_ready}` and
  `unstable::tenancy::{DatabaseSweep, FileStore, TenantHomes, Placement, PlacementId, PlacementKind, WorkerPlacements, MAIN_PLACEMENT,
  PLACEMENT_URL}` are gone, and so are `StorageOpener`, `StorageLocation`, `S3Location` and `MemoryStorageOpener`: there is one file storage, `context.require::<dyn Storage>()`.
  Work on every tenant with `for_each_tenant` of a schedule, `TenantDirectory::every_tenant` (`living`, once `TenantHomes::living`), or `sweep_all_tenants` of `TenantDirectory` and `JobContext`.
  `TenantContext::new` and `DormantContext::share_storage` take one argument less. `autoxide_testkit`: `tenant_dedicated` and `placement` of the
  `TestApp` builder and `TestApp::set_placement_storage`; use `tenant`.
- Moving a tenant to another placement, splitting a branch into its own tenant and merging tenants. Tenant exports and erasing
  a tenant stay as they are; to carry data into another tenant by hand, use the exports and imports of the modules
  ([how](https://github.com/thuongtamduy/autoxide/blob/main/docs/OPERATIONS.md#moving-data-between-tenants)).
  - Commands `tenant move`, `tenant purge-copy`, `tenant split`, `tenant merge` and `tenant relocation-status`.
  - REST `/api/v1/kernel/tenants/{id}/move`, `/api/v1/kernel/tenants/{id}/moves/{move_id}`, `/api/v1/kernel/relocations…` and
    `/api/v1/kernel/tenant/relocation…`, with their MCP tools.
  - Permissions `kernel.tenants.move`, `kernel.tenants.relocate` and `kernel.relocations.request`, the setting
    `AUTOXIDE_RELOCATION_DRAIN_SECONDS`, the events `kernel.relocation_started`, `…_finished`, `…_failed` and `kernel.tenant_moved`, the tenant statuses `moving`, `maintenance` and `merged`, and the
    error codes `tenancy.relocation_*`, `tenant_move_*`, `tenant_moving` and `tenant_purge_current`.
  - The tables `kernel_tenant_moves`, `kernel_relocations` and `kernel_relocation_merges`.
- **Breaking (Rust), for modules in their own repository.** Delete what the module declares for splits, merges and moves:
  - `Manifest::relocation` with `Relocation`, `OnSplit` and `CombineRow`; `RelocationCheck`, `RelocateTable`, `MergeRemap`,
    `SwitchHook`, `Narrowed` and the types they take; `DormantContext::relocation_check`. Three things a `Relocation` also said move to
    `Manifest`: `.sealed(…)` / `.sealed_when(…)` (columns `autoxide secrets reseal` encrypts again: without it a value stays under
    the old root key) and `.access_scoped(…)` (tables that decide what someone may do in a unit).
  - `Manifest::unexported_tables` no longer covers the tables that follow a listed one: list each of them.
  - `TenantDirectory::link_tenants` and `LinkTenants`: use `resolve_link_token`. `InboundRequest::issued_by`: the tenant is always the
    one the address was made for. `EntitlementsHandle::recount`. `unstable::tenancy::{TenantMoves, TenantRelocations, TENANTS_MOVE}`;
    `SealedColumn` is now `autoxide_kernel::secret::SealedColumn`.
  - `autoxide_testkit`: `relocation_violations`, `TestApp::split_tenant`, `merge_tenant`, `skip_relocation_wait` and `skip_move_wait`.
- Sandboxes: test copies of a tenant. To try something out, use a second installation, or a tenant made for it with your providers' test
  accounts (the setting that chooses `production` or `sandbox` at a provider stays).
  - REST `/api/v1/kernel/tenants/{id}/sandboxes`, `/api/v1/kernel/sandboxes/{id}`, `/api/v1/kernel/sandboxes/{id}/extend` and
    `/api/v1/kernel/sandbox/messages`.
  - MCP tools `kernel.create_sandbox`, `kernel.list_sandboxes`, `kernel.extend_sandbox`, `kernel.delete_sandbox` and
    `kernel.list_sandbox_messages`.
  - Permissions `kernel.sandboxes.read` and `kernel.sandboxes.manage`, the plan limit `kernel.sandboxes`, the settings
    `AUTOXIDE_TENANCY_SANDBOX_DAYS` and `AUTOXIDE_TENANCY_SANDBOX_MAX_PRODUCTS`, the tenant setting `kernel.sandbox.webhook_urls`.
  - The fields `kind`, `sandbox_of` and `sandbox_expires_at` of `GET /api/v1/kernel/tenant`.
  - The response header `Autoxide-Sandbox`, the field `sandbox` in the body of a webhook, the delivery status `sandboxed`.
  - Events `kernel.sandbox_created`, `kernel.sandbox_extended` and `kernel.sandbox_deleted`, and the error codes `tenancy.sandbox_*`.
  - The tables `kernel_sandbox_links` and `kernel_sandbox_messages`, and the columns of `kernel_tenants` about sandboxes.
- **Breaking (Rust), for modules in their own repository.** Delete what the module does for sandboxes:
  `unstable::tenancy::sandbox` (`SandboxCopy`, `SandboxRecipients` and the rest), `unstable::tenancy::{TenantSandboxes, Sandbox, NewSandbox,
  TenantKind, SANDBOXES_LIMIT, SANDBOXES_MANAGE, SANDBOXES_READ}`, `TenantContext::{is_sandbox, sandbox_of, sandbox_expires_at,
  with_sandbox_of}`.
- Parent and child tenants, and with them delegations and guardrails between tenants. Every tenant stands on its own. The tree of units
  **inside** a tenant (module `organizations`) stays, and platform staff enter a tenant with a support grant as before.
  - REST `/api/v1/auth/delegations`, `/api/v1/auth/delegations/{id}`, `/api/v1/auth/delegations/tenants`, `/api/v1/auth/guardrails`,
    `/api/v1/auth/guardrails/applied` and `/api/v1/auth/guardrails/{tenant_id}`; `parent_id` when creating a tenant, in what is
    returned about one, and as a filter of `GET /api/v1/kernel/tenants`; `tenant create --parent`.
  - MCP tools `auth.list_child_tenants`, `auth.list_delegations`, `auth.revoke_delegation`, `auth.list_guardrails`, `auth.applied_guardrails`,
    `auth.set_guardrail` and `auth.remove_guardrail`.
  - Permissions `auth.delegations.read`, `auth.delegations.manage`, `auth.guardrails.read` and `auth.guardrails.manage`.
  - Events `auth.delegation_granted`, `auth.delegation_revoked`, `auth.guardrail_set` and `auth.guardrail_removed`; the error codes
    `auth.delegation_*`, `auth.guardrail_*`, `tenant_has_children`, `tenant_too_deep` and `tenant_parent_unavailable`; the reason
    `outside_guardrail` of a 403.
  - The tables `auth_delegation` and `auth_tenant_guardrails`, and the columns `parent_id` and `path` of `kernel_tenants`.
- **Breaking (Rust), for modules in their own repository.** `TenantDirectory::tenant_ancestors` and `tenant_descendants_page`,
  `unstable::tenancy::ChildTenant`, `NewTenant::parent_id` and `Principal::outside_guardrail` are gone. A module that passes data from one
  tenant to others names the tenants itself. `autoxide_testkit`: `child_tenant` of the `TestApp` builder; use `tenant`.

### Fixed

- Deciding an approval request right after an AI agent asked works with a lagging read replica
  (`DATABASE_READ_URL`): the request is read from the primary. Deciding one a second time names its real status in
  `kernel.approval_decided`.
- An AI agent's approved command that was not sent again before `expires_at` now reads as `expired`, no longer
  `approved`, in `GET /api/v1/kernel/approvals` (its `status` filter included), `GET /api/v1/kernel/approvals/{id}` and the
  MCP tools.
- MCP tool `kernel.revoke_share` runs at once when an AI agent calls it, like `DELETE /api/v1/kernel/shares/{id}`:
  revoking only narrows access.
- MCP tools `kernel.decide_approval` and `kernel.export_tenant` are no longer listed for API keys and OAuth clients, which
  they always refused.
- OpenAPI: the `409` of every command that waits for a person names the codes of the approval step
  (`kernel.approval_invalid`, `kernel.approval_approver_revoked`), also where the command documents a `409` of its own.
- An approved command of an OAuth client runs without asking the client to confirm who it is, like one of an API key: the
  person who approved it confirmed when they did.
- Deleting an infected file through an approved command answers 403 `kernel.approval_too_narrow` when the AI agent holds
  `files.manage` now and did not when it asked, instead of 409 `files.quarantined`.
- `autoxide doctor` and the check at the end of `autoxide upgrade` cover every tenant when `AUTOXIDE_TENANCY_MODE=multi`, and `audit.chain` no
  longer fails for a tenant that has been erased.
- Custom domains: a domain just added is looked up on the next run however many others wait (on PostgreSQL it came
  last), lookups run in parallel, and an error on one domain no longer stops the rest. The daily check of verified
  domains is a job of its own, `kernel.recheck_domains`, so waiting domains never delay it.
- `POST /api/v1/kernel/domains/{id}/verify` on a verified domain whose TXT record is not found no longer counts as a
  failed daily check: calling it a few times could take a working domain down.
- `files`: evidence kept of a deleted file remembers which virus scan it waits for (`m0013_evidence_scan`): a clean result opens it
  only when it comes from that scan, a virus found in evidence whose original file is gone closes every copy, and each request to scan
  again queues a scan of its own.
- `files`: evidence that still waits for a scan while its original file is not at the same tenant (after a split or merge by a 0.9 release) is scanned within
  about an hour.
- `files`: on a server without a virus scanner, a file or evidence that waits for a scan nobody has queued becomes `scan_failed`:
  scan it again once there is a scanner.
- `files`: the hourly cleanup no longer skips a row of evidence when two tenants on one database hold the copies of one piece of
  evidence and a page of the cleanup ends between them.
- A command an AI agent sends is checked against the tenant's state and limits before its approval: a command they refuse
  (`tenant_read_only`, `quota_exhausted`) no longer uses an approval up nor asks a person. MCP tools check in the same
  order.
- A byte that is not ASCII in `X-Forwarded-For`, `Forwarded` or `X-Forwarded-Host` no longer hides the part the trusted
  proxy added to the same line: rate limits and the request log keep the client's own address.
- A `,` or `;` inside a quoted value of `Forwarded` no longer starts a new element, and an empty `for=` written by the
  proxy no longer makes the server read the address the client wrote before it.
- Every write of `POST /api/v1/kernel/sync/batch` has its own row in the tenant's request log, with the support access it
  came through, also when a rate limit refused it or it could not be sent.
- Errors of the idempotency layer, the `429` of the limit per address, and writes of a sync batch that could not be sent
  are translated by `Accept-Language` and carry `Content-Language`. Sending again a request whose result was not kept
  answers in the language of that request.
- The preview of a notification template (`POST …/templates/{kind}/{channel}/{locale}/preview`) works with read-only
  access, like its MCP tool.
- Webhooks received from providers (`StartContext::inbound_webhook`): a burst from one address is no longer answered `429` by the limit
  per calling address right after the server started, while the tenant is being opened or while bodies are still arriving. The limit of
  the webhook itself stays.
- `autoxide_kernel::db`: `order_asc` / `order_desc` on a nullable column give the same order on SQLite and PostgreSQL:
  `NULL` counts as the largest value (last ascending, first descending). `order_asc_nulls_first` and
  `order_desc_nulls_last` ask for the other end.
- SQLite: the migration lock file sits next to the database file when `DATABASE_URL` holds `%XX` sequences (`my%20app`),
  so every spelling of the same file shares one lock, and no directory named after the undecoded path is created.
- SQLite: `DATABASE_URL` is refused when it means an in-memory database written with `%XX` sequences or `vfs=memdb`, and
  when it holds a SQLite `file:` URI: write the file path (`sqlite://data/autoxide.sqlite`).
- Changing a tenant (for example suspending it) or its custom domains writes the event in the same transaction as the
  change, so its audit log always gets who did it and why.

### Security

- An approval request is always checked against the reach of the AI agent that asked, also when several read replicas
  lag differently: the request and the reach are read together. The organization tree is read from the primary when someone
  decides and when the agent uses the approval (also to bound what the command reaches), so a unit just moved to another
  branch is judged by its new branch.
- The `details` of an approval request write every invisible or direction-changing character (Unicode
  `Default_Ignorable_Code_Point` and `Bidi_Control`) as `\uXXXX`, so a value cannot look like another one to the person
  who decides.
- An AI agent's approved command runs only while the person who approved it could still approve it: once their account is
  locked or deleted, or they lost a permission the command needs, it answers 409 `kernel.approval_approver_revoked`, the
  approval expires, and the agent asks again.
- A permission an AI agent holds at the tenant's root is decided by someone who holds it at the root too, also when the
  permission is not scoped to units; otherwise 403 `kernel.approval_out_of_scope`. An approved command keeps the root out
  of reach when the agent did not hold the permission there as it asked.
- `Principal::bounded_by` (feature `unstable`), and with it `PrincipalSnapshot::recheck`: the result holds a permission
  at the root (`require_at_root`) only when both sides do, and an `own` grant only when it is the caller's own; reach over
  the whole tree keeps the other side's `own`. An export or import set up by someone who has since moved
  from the root to a branch reports the narrower access.
- An AI agent's approved command runs with no more than the person who approved it may do, both as they decided and now:
  every check it makes as it runs (what a role it gives holds, a second permission, a record shared with one of them, "someone
  of this tenant") is asked of them too. It also runs with no permission, role or shared record the agent did not have when it
  asked, and stays inside the unit its API key was bound to then. When the agent holds now what falls outside, the answer is
  403 `kernel.approval_too_narrow` and nothing is done; what the agent itself lacks keeps its own error, whoever approved. A
  403 or 404 of an approved command is not kept for its `Idempotency-Key`: the agent asks again with the same one.
- A command that needs no permission of its own (`POST /api/v1/kernel/shares`, `DELETE /api/v1/kernel/exports/{id}`,
  `PUT /api/v1/privacy/me/consents/{purpose_id}`), approved by the agent's owner, runs with no more than the owner could do when
  they approved it, like every other command.
- `POST /api/v1/auth/support-grants` sent by an AI agent answers 403 `kernel.approval_too_narrow` when only the approver lacks what
  the role holds; 422 (`exceeds_own`) stays the answer when the agent lacks it.
- Inviting people is approved by someone of that tenant. A file is handled by an agent when its owner approved, or someone
  who may handle it with
  `files.manage`.
- `invited_by` of an invitation an AI agent sent is the person who approved it: their permissions count again when it is
  accepted.
- `Principal::behind`, `each_behind` and `refusal_about` (feature `unstable`): ask a rule that is not a permission of the
  agent and of the person who approved its command. `Principal::ask`, `Principal::alone` and `who_lacks`: a rule about how
  much the caller holds answers for whoever lacks it.
- The rules of module `auth` about one's own account (lasting roles from a temporary one, its activation rule, memberships with
  conditions, support access for oneself) also count the person who approved the agent's command.
- A request of platform staff to enter a tenant (`auth.support_access`): someone who holds
  `auth.support_access.approve` only at a branch gets 403 `kernel.approval_out_of_scope` and the request stays pending;
  it is no longer closed as rejected (`approver_out_of_scope`).
- An API key bound to an organization unit (`org_id`) manages only staff and service accounts that hold a role and hold every
  role in that unit or the units below it, in REST and MCP: changing, disabling or deleting the account, its first password,
  sessions, verification mail, phone, MFA, passkeys, API keys and identity verification. For any other account it gets 403
  `auth.target_has_more_permissions`.

## [0.9.1] - 2026-12-27

### Upgrade notes

- **Tenants on a plan that lists its modules** (`modules` is not `["*"]`): **before** upgrading, add the module that sends SMS,
  web push or mobile push to the plan (`PATCH /api/v1/kernel/plans/{plan}`; `modules` replaces the whole list). Until now these
  channels worked without it. After the upgrade, a tenant whose plan leaves the module out gets `503 auth.sms_unavailable` when it
  verifies a phone number, and its SMS and push notifications are skipped with `channel_disabled`: no error, and no retry once the
  plan is fixed. A tenant with no plan is not affected, unless a default plan (`is_default`) lists its modules.
- **Modules that call `NewFile::uploaded_by`**: pass a user who has an account in that tenant, in tests too (create one with
  `autoxide_auth::api::Accounts`), or leave it out for a file nobody uploaded. Anything else is refused with
  `422 files.uploader_unknown`.
- **If your modules hold evidence (`hold_evidence`) and a virus scanner is on**: in each tenant, scan again once after the upgrade:
  `POST /api/v1/files/scan` with `"scan_status": ["clean", "scan_failed", "infected"]`. Files cannot be downloaded until their new
  result is in, so choose a quiet hour.

### Added

- `autoxide_kernel::inbound::InboundRequest::issued_by` (stable): the tenant whose webhook address was called. After a merge, a
  module tells by it which of two accounts at the same provider sent a notification. `at_address_of` sets it in tests.

### Changed

- `autoxide_files::api::NewFile::uploaded_by` takes a user with an account that belongs to the tenant; `RecordFiles::store`
  answers `422 files.uploader_unknown` otherwise. `files` lists the owners of files among the people it holds data about, and
  what every module holds under an id without an account is erased.

### Fixed

- `files`: a file without an owner that only a record about a person still holds (`hr.employee:<user id>`) is deleted for good
  with that person's account, content included, instead of waiting in the trash. A file another record holds stays.
- `files`: while a file is being erased with an account (the storage failed half way), nobody can restore it and no event names
  it any more, whatever deletes or scans it meanwhile.
- `files`: evidence whose original is deleted for good is still scanned for viruses, and `POST /api/v1/files/scan` scans it again
  too. What a scan finds in one copy of a file counts for the file and every copy of it, also when tenants are merged. When
  one of the two tenants has no result for it yet (`pending_scan`, `scan_failed`) and the other shows it as clean, the merge closes the
  file and every copy at once: they answer `409 files.scan_pending` until the file has been scanned again, within about an hour.
- `files`: the hourly cleanup leaves a tenant alone while it is split, merged or moved. Before, it could change the number of rows
  between the copy and the check, and the run had to copy again.
- `auth`, `notifications`: a tenant whose plan does not include the module that sends SMS or push no longer sends through it:
  verifying a phone number answers `503 auth.sms_unavailable`, and notifications skip the channel (`channel_disabled`).
- Merging tenants waits for the queued events and due jobs of the receiving tenant too, not only of the merged one. Before,
  an account deleted in the receiving tenant whose data was still being erased took with it the files of the same person's
  account in the other tenant. Not done in time: the run fails before anything is copied and both tenants serve again.

## [0.9.0] - 2026-12-27

### Upgrade notes

- **The first night after the upgrade**: `privacy.forget_gone` now looks in every module, not only in `privacy`, for people whose
  account no longer exists in any tenant, and erases what those modules still hold about them. If you restored the main database
  from an old backup, or accounts are missing for another reason, bring them back before the job runs, or turn `privacy` off
  until you have.
- **Prometheus rules**: copy `deploy/prometheus/autoxide-alerts.yml` again; it has the new alert
  `AutoxidePersonalDataSweepIncomplete`.
- **Modules in your own repository**: check these when you move to the new tag.
  - `autoxide_kernel::unstable::module::LaterContributions` is now `autoxide_kernel::module::LaterContributions`.
  - Remove `features = ["testing"]` from `autoxide-notifications`: its `api::testing` is always there.
  - Receiving webhooks: replace `WebhookEndpoint`, `register_webhook`, `resolve_webhook` and your own receiving route with
    `context.inbound_webhook(…)` ([how](https://github.com/thuongtamduy/autoxide/blob/main/docs/guides/provider-adapters.md#4-receive-webhooks)).
    Keep the same path, and the addresses tenants pasted at their provider keep working. The kernel now remembers the ids it
    received; it does not know those your module received before the upgrade, so keep checking your own table for another month.
  - `hmac_sha256`, `hex` and `constant_time_eq` are now in `autoxide_kernel::secret`.
  - A fake of `autoxide_files::api::Files` implements `public_now`.
  - A trait taken with `context.later::<dyn …>()`: call `for_tenant(&tenant)` instead of `get()` when a tenant whose plan lacks
    the other module must not get it. `get()` still ignores plans.
  - Implement `PersonalData::people` when your module holds data about users: the nightly sweep of `privacy` asks it whose data
    is still there, and erases what belongs to accounts that no longer exist anywhere.
  - In a test with `auth` and `privacy`, create a real account (`autoxide_auth::api::Accounts`) for every person whose data must
    still be there after the jobs run: a principal without an account now counts as deleted for **every** module that implements
    `PersonalData::people`, not only for `privacy`.
  - A client that looks for the error codes `provider.webhook_unknown` or `files.evidence_unavailable`: they are now
    `inbound.webhook_unknown` and `files.not_running`.

### Breaking (Rust)

What `cargo semver-checks` finds in the paths that were public before. The moves out of the unstable tier are under
**Upgrade notes**, **Changed** and **Removed**.

- `autoxide-kernel` — auto trait no longer implemented (`auto_trait_impl_removed`): `module::Later` is no longer `UnwindSafe` and
  `RefUnwindSafe`. Wrap it in `AssertUnwindSafe` if you use `catch_unwind` around code that holds one.
- `autoxide-files` — trait method added (`trait_method_added`): `api::Files::public_now`. A type of yours that implements `Files`
  (a fake in a test) needs it.
- `autoxide-notifications` — package feature removed or renamed (`feature_missing`): the feature `testing` is gone, and
  `api::testing` is always there. Remove `features = ["testing"]`.

### Added

- Bulk import: `Importer::grouped_by(column)` keeps the rows of one document together. They are written in one transaction
  or not at all, one bad row refuses its whole group, and `ImportHandler::check_group` checks a group as a whole, in a
  dry run too. `GET /api/v1/kernel/imports/importers` and `kernel.list_importers` return `grouped_by`.
- `autoxide_kernel::inbound` (stable): a module receives webhooks of its tenants' providers without writing a route. It
  declares an `InboundWebhook` with `StartContext::inbound_webhook` and an `InboundReceiver` that checks the signature and
  stores the notification. The kernel gives every tenant its address, limits body size and rate, stores each notification
  once even when it is sent again (remembered 30 days, with the answer the module chose), and keeps the address working
  through splits and merges: a notification never reaches another tenant than its own, and while nobody can accept it yet the
  provider is told to send again (`503 inbound.not_accepted`). Metric `kernel_inbound_webhooks_total`.
- The plan of a split names the partner accounts the new tenant has to set (warning `relocation_connections_left_out`).
- `autoxide_kernel::secret::{hmac_sha256, hex, constant_time_eq}` (stable): what a module needs to check a signature.
- `OrgTree::frozen_among`: which of many organization units cannot be written now, in one call.
- `Manifest::cors_request_headers` and `cors_response_headers`: a module lists headers of its own that a web page may send
  or read.
- `StartContext::later_contributions` and `module::LaterContributions` are stable, with `all()` (every contribution) and
  `ready()` (for tests).
- Test kit: `TestDatabase::run_at` with `edge_instants()` runs a test at the instants rules about time get wrong.
  `scripts/test-at.sh "2027-12-31 23:59:30" --workspace` runs a whole suite as if the machine were at that instant.
- `autoxide_files::api::RecordFiles::store` (stable): a module stores a file made of bytes it already has (`NewFile`) on its
  own record, under the same limits, quota, virus scan and events as an upload. Calling again with the same key gives the
  same file; `NewFile::delete_after` deletes it for good at a date. File answers have `expires_at`.
- `autoxide_files::api::Files::public_now` (stable): which files are public at this moment, from what was committed last, for
  a decision to write or to send data out.
- `PersonalData::people` (optional): a module lists the users it holds data about, one page at a time. The nightly job
  `privacy.forget_gone` now asks every module, so the data of a person whose account was deleted in another tenant is
  erased even when they left nothing in `privacy`. `notes`, `files`, `mail`, `notifications`, `privacy` and the kernel
  implement it. Test kit: `TestApp::people_with_data`.
- `autoxide_kernel::unstable::event::unfinished_about`: which subjects have an event some module still has to handle.
- `Later::for_tenant` and `LaterContributions::for_tenant` (stable): what another module publishes, or `None` for a tenant
  whose plan does not include that module. The kernel looks the plan up; the publishing module checks nothing.
- `TenantDirectory::module_enabled` (stable): whether a tenant's plan includes this module, for a public endpoint that finds
  the tenant from a link's token.
- Test kit: `FakePlans::set_modules` gives a tenant only the modules you name.

### Changed

- **Breaking (Rust):** `unstable::module::LaterContributions` moved to `autoxide_kernel::module::LaterContributions`.
- **Breaking (Rust):** the feature `testing` of `autoxide-notifications` is gone; `api::testing::FakeNotifier` is always
  available. Remove `features = ["testing"]`.
- **Breaking (Rust):** `autoxide_files::api::Files` has a new required method, `public_now`: a fake of your own must implement
  it.
- The error code `files.evidence_unavailable` is now `files.not_running`: `RecordFiles::store` answers it too when the module
  is turned off.

### Removed

- **Breaking (Rust):** from `autoxide_kernel::unstable::provider`: `WebhookEndpoint`, `WebhookAck`, `WebhookReply`, and
  `ProviderAccounts::register_webhook`, `webhook_url`, `webhook_token`, `resolve_webhook`. Use `autoxide_kernel::inbound`:
  addresses already pasted at a provider keep working when the path stays the same. `hmac_sha256`, `hex` and
  `constant_time_eq` moved to `autoxide_kernel::secret`. The error code `provider.webhook_unknown` is now
  `inbound.webhook_unknown`.

### Fixed

- `privacy`: extending a request at the moment its reminder was due no longer sends one reminder too many.
- `privacy`: a module that fails or panics while listing the people it holds data about no longer stops the nightly sweep for
  the other modules. Metric `kernel_people_failures_total`, alert `AutoxidePersonalDataSweepIncomplete`.
- `files`: deleting the account of someone who trashed files or revoked links on thousands of files works in batches.
- `auth`: after a split, the new tenant no longer keeps the id of a staff member of the other tenant who recorded an identity
  verification.
- Test kit: the check against `docs/openapi.json` accepts a status range (`2XX`) and the media type `*/*`.
- `privacy`: a request recorded from Sunday to Wednesday is no longer announced as due soon the moment it arrives. A
  reminder never comes before half of the time allowed has passed.
- `privacy`: every deadline of a request gets its own reminder. A deadline moved closer is named correctly, and one that
  passed while the hourly job was not running, or before the request was recorded, is no longer skipped.

## [0.8.0] - 2026-12-26

### Upgrade notes

- **Accounts locked out just before the upgrade**: this release voids consents inside the lock-out, no longer when the event is
  delivered. An `auth.access_revoked` event with reason `locked_out` still waiting when the old servers stop voids nothing. Let
  the old release deliver its events before stopping it (they normally wait a few seconds), or void the consents of those
  accounts by hand: `privacy.consents.record` with `granted: false`.
- **Audit reports and event subscribers that look for AI agents** (missing from the notes of 0.7.0): `actor_kind` tells the
  credential, not the channel. A command sent through MCP with a person's own session keeps `actor_kind: "user"` and, since
  0.7.0, carries `details.access.via: "mcp"` in the audit log (`Actor::via_mcp` on events). A filter on `actor_kind = agent`
  alone misses these commands: also take the entries with `via: "mcp"`. Entries recorded before 0.7.0 have no mark.
- **Modules in your own repository**: check these when you move to the new tag.
  - `autoxide_kernel::unstable::version::{text, expected, require}` are now `autoxide_kernel::version::…`.
  - Remove `features = ["testing"]` from `autoxide-address`: its `api::testing` is always there.
  - `cargo autoxide check` now also compares your REST operations with your MCP tools (rule `mcp-parity`): add the missing tools,
    or write the reason in `mcp-parity-allow.txt` next to the module's `Cargo.toml`.
  - A subscriber of `privacy.consent_recorded` that reads the payload itself also reads `after.consent_remains`: while it is
    `true`, the withdrawal of one party leaves the consent in force. `autoxide_privacy::api::withdrawal(&event)` does it for you.
  - A subscriber of `auth.user_deleted` also gets the event in a tenant where the person had no account but left data (staff of
    a parent tenant). Delete by the id in the event, as before; do not look the account up first.
  - A module that keeps failing on `auth.user_deleted` now holds back the person's request to delete, and
    `privacy_deletions_held_total` counts it.
  - A module that provides accounts instead of `auth`, or a test with a stand-in for it, provides
    `autoxide_kernel::unstable::accounts::AccountPresence`; without it `privacy` asks nobody whether an account is still there. A
    `resource_type("auth.user")` is no longer enough.
  - In a test with both `auth` and `privacy`, a principal without an account (`TestApp::builder(…).user(…)`) counts as deleted:
    what it consented to and asked for is removed when the jobs run. Create the account with `autoxide_auth::api::Accounts`.
  - The CSV of an export puts `'` before a part of a cell after `;`, a tab or a line break that a spreadsheet would run.
- **PostgreSQL older than 19**: upgrade it to 19 first, with
  [`pg_upgrade`](https://www.postgresql.org/docs/19/pgupgrade.html) or dump and restore.
- **Docker image**: this release has none to pull. Build it from the tag (`docker build -t autoxide:<version>
  https://github.com/thuongtamduy/autoxide.git#v<version>`), push it to your own registry if several machines use it, and
  set `AUTOXIDE_IMAGE` to its name.
- **Installed with `compose.quickstart.yml`**: the file now builds from a checkout of the tag; move your `.env` to
  `deploy/.env` there. When your old directory was not named `autoxide`, pass
  `-p <that directory's name>` to `docker compose`, or the server starts on new, empty volumes.

### Breaking (Rust)

What `cargo semver-checks` finds in the paths that were public before. The moves and new signatures of the unstable tier
are under **Upgrade notes** and **Changed**.

- `autoxide-address` — package feature removed or renamed (`feature_missing`): the feature `testing` is gone, and
  `api::testing` is always there. Remove `features = ["testing"]`.

### Added

- The Rust `api` of module `address` (`AdministrativeUnits`, `Address`, `AddressInput`…) is part of the stable module contract.
  `autoxide_address::api::testing::FakeAdministrativeUnits` is always available: remove `features = ["testing"]` from
  `autoxide-address` (the feature is gone).
- Module `privacy`: an entry of the consent history, and the event `privacy.consent_recorded`, name the AI agent that
  recorded it, the approval request and the person who approved it (`agent`). A consent the person refused after the agent asked is
  not recorded (`privacy.refused_since_asked`).
- Kernel: `approval_unless(field = value)` on `#[endpoint]` (`x-approval-unless` in OpenAPI) and
  `Tool::requires_approval_for_agent_unless` let the harmless inputs of a command run without approval;
  `Principal::approval` names the approval a command runs with (feature `unstable`).
- Event `privacy.consent_recorded`: `after.consent_remains` is `true` when only one party's answer was withdrawn and the consent
  still counts; `autoxide_privacy::api::withdrawal` and `subject_withdrawal` then return `None`.
- Content scanning (experimental): a verdict says how much was looked at (`Verdict::coverage`: `Partial` until the scanner
  calls `Verdict::complete`), and `Verdict::is_clean` is true only when everything was looked at and nothing was found.
- Content scanning (experimental, `autoxide_kernel::unstable::content`): a module declares which input fields a content
  scanner may read, on this server only or also by an outside AI service, and which never; an undeclared field is never read.
  A scanner module reads current content by id, walks through everything already saved, learns what changed from the existing
  events, and returns its verdict to the module that owns the record. The server itself still calls no AI service. Guide:
  `docs/guides/content-scanning.md`.
- `GET /api/v1/kernel/modules` and the MCP tools `kernel.list_modules` / `kernel.get_module` show the declaration of each module
  in `content`, with the reason for the inputs that are never read.
- Test kit (feature `unstable`): `TestApp::undeclared_content` and `TestApp::unloaded_content` check the declaration of a module
  against its OpenAPI document and its data; `TestApp::left_of_person` lists the columns where a module still keeps the id
  of a person.
- Bulk export takes filters: an exporter declares them (`Exporter::filters`, `ExportFilter`: text, id, choice, date, yes / no,
  one value or a list), `GET /api/v1/kernel/exports/exporters` lists them, and `POST /api/v1/kernel/exports` and the MCP tool
  `kernel.create_export` accept `filters`. An unknown filter or a wrong value answers 422 with every problem at once; a
  handler reads the checked values with `ExportContext::filters`. The export shows the filters it was started with to
  the person who started it.
- `auth.members` can be exported by unit and role, `organizations.units` by branch, type and status, `notes.notes` by title.
- `cargo autoxide check` compares the REST operations of your module with its MCP tools (`mcp-parity`, the rule of the core): a
  tool for every operation, the same permissions, `version` where REST takes `If-Match`. It builds the server of your
  workspace for that (`--no-build` skips it). Declare other names in `mcp-parity-pairs.txt` and deliberate gaps in
  `mcp-parity-allow.txt`, next to the module's `Cargo.toml`.
- Module `privacy`: a daily job (`privacy.forget_gone`) finds users a tenant holds consents, requests or a birth date for who no
  longer have an account in any tenant (people who worked in it from a parent tenant, accounts deleted before this release) and has
  every module of the tenant delete their data, as when an account of the tenant itself is deleted. Staff can
  record requests and answers for a person whose account is in another tenant.
- Experimental kernel contract `autoxide_kernel::unstable::accounts::AccountPresence`, provided by `auth`: whether a user still has
  an account anywhere, whether they may enter a tenant, have every module delete the data of those who have none, and whether a
  caller's session, API key or OAuth grant is still open. `unstable::event::finished_everywhere`: whether every subscriber is done with
  an event.
- Metric `privacy_deletions_held_total`: deletions that have waited for over a day.
- Kernel (experimental): `JobRegistration::allowed_outside_plan`: jobs that finish the deletion of a person's data run also for a tenant whose
  plan does not include the module, like the event itself; `PersonalDataExport::export_latest` reads the last commit.
- `Principal::from_actor(&event.actor, tenant)`: the caller for work that follows an event, with the person, the credential and
  the MCP mark (`via_mcp`) of the event's actor, so what the work records keeps `details.access.via: "mcp"`. It holds no
  permission and no role; work that needs them keeps using `Principal::snapshot` and `recheck`.

### Changed

- Modules `auth`, `privacy`: consents of an account locked out because someone else may have held it are voided in the same
  transaction as the lock-out, not when the event is delivered. Experimental kernel contract
  `autoxide_kernel::unstable::accounts::AccountLockOut`.
- Module `privacy`: a consent an AI agent records (`granted: true`, for someone else or for its owner) waits for a person's
  approval in REST and GraphQL; the MCP tools `set_my_consent`, `record_user_consent` and `record_subject_consent` record
  only refusals and withdrawals (`privacy.consent_approval_required`, `approval_required`). A withdrawal never waits. People
  using REST themselves see no change.
- Module `privacy`: a withdrawal link opened by a person who never answered records their refusal once; before, nothing was kept.
- Module `privacy`: when an account is deleted, the person's open requests to delete, restrict or object close only after every
  module has handled the deletion, and `evidence.account_deleted` lists what the modules still keep (`checked_at`, `remaining`). A
  restriction stays in force (`completed`) for what is kept. Staff cannot close such a request by hand
  (`409 privacy.request_closing_itself`).
- Module `privacy`: a consent sent with a session, API key or OAuth grant that a lock-out of the account just cut is refused
  (`401`), even when the server had already let the request in.
- Module `auth`: the personal data export of someone whose account is not in the tenant (staff of a parent tenant) answers
  `auth: null` with the parts of the other modules, no longer `404`.
- Module `idempotency`: the data export of a tenant no longer holds the stored answers of requests sent with an
  `Idempotency-Key` (kept one day). They repeat data that is exported from the tables it belongs to.
- PostgreSQL 19 is the only PostgreSQL major supported and tested; 16, 17 and 18 are no longer. `autoxide doctor` warns on
  any other major; the server still starts.
- Modules in their own repository build faster: `cargo clippy -p <module> --all-targets`, `cargo test -p <module>` and
  `cargo autoxide check` now build the third-party libraries with the same features as a build of the whole workspace,
  so they reuse them. `cargo autoxide check` still compiles the kernel once more, without the features of the test kit.
- A release is now a git tag `vX.Y.Z` with its notes on the GitHub release page, and nothing else. Install and try
  Autoxide by building a tag from source (`README.md`, `docs/DEPLOY.md`); the `Dockerfile`, `compose.yml`, the
  quickstart and the Kubernetes example stay.
- `deploy/compose.quickstart.yml` runs from a checkout of a tag and builds the image there. Its Compose project is always
  `autoxide`, and its `.env` is `deploy/.env`.
- `cargo xtask upgrade-test` builds the old release from its tag instead of pulling an image: `--binary <path>` replaces
  `--image`, and `--print-tag` and `--build-only` are new.
- `autoxide_kernel::version::{text, expected, require}` (the `version` field of an answer, the `version` parameter of a tool, the
  check of a locked row) are part of the stable contract. They moved from `autoxide_kernel::unstable::version`, which keeps
  only `Precondition`: change the path.
- Module `privacy`: closing a request to withdraw consent as `completed` withdraws the consents recorded before the request and
  keeps the ones given after it, also when the request names its purpose; the person's answer and their guardian's are looked at
  apart.

### Removed

- Releases no longer publish a Docker image on `ghcr.io`, Linux, macOS and Windows binaries, SDK packages, SBOM files,
  checksums, signatures or attestations, and `docs/VERIFYING.md` is gone. Images and files of releases up to 0.7.0 get no
  updates.
- `cargo xtask publish-check` and the rule `publish-ready` of `cargo xtask check`: no crate goes to crates.io, and the
  crates are marked `publish = false`.

### Fixed

- Module `privacy`: a refusal recorded by another server whose clock runs up to 5 minutes behind still counts as made after an AI
  agent asked. An agent that asks within 5 minutes after a withdrawal has to ask again later.
- Module `privacy`: a consent an AI agent records is refused while a request of the person to restrict or object to the
  processing holds, also one made before the agent asked (`privacy.restriction_in_force`). The person consents again
  themselves, or staff record the consent or lift the request.
- Module `privacy`: a consent and a request to restrict, object or withdraw of the same person take effect in the order the
  database recorded them, whatever the clocks of the servers that recorded them say.
- Test kit (feature `unstable`): `TestApp::undeclared_content` also reports a field declared to be read inside a nested type or
  field named like a secret, a card, an identity paper or, for `outside`, the data of a person.
- Module `privacy`: an answer to a consent recorded while the account of the person is being deleted is cleaned up with the
  account, and staff get `404 privacy.subject_not_found`. Locking an account and changing its legal representative, or erasing a data
  subject and closing their request to withdraw, at the same time no longer block each other on PostgreSQL.
- `openapi`, `mcp-manifest`, `events-manifest` and `graphql-schema` (and `cargo autoxide check`, which runs them) no longer need a
  value for the settings a module requires: a required setting that is not set reads as its `Setting::with_example`, a secret
  without one as a random text. The server still refuses to start without them.
- Bulk export: an API key limited to one unit no longer sees the filter values of the exports of its owner.
- Bulk export: when the module fails an export that has filters, only its error code and its sentence with the values masked are
  kept (`export_handler_failed` when they were built at run time), so no failure, job or log repeats a filter value.
- Module `privacy`: staff cannot record a request, a birth date or a legal representative for a deleted account
  (`404 privacy.subject_not_found`). What a person, staff or a withdrawal link records while the account is being deleted is
  cleaned up by a job of the same transaction, so the caller never gets an error for something that was recorded.
- Module `privacy`: the first use of a withdrawal link by a person whose account was just created is recorded also when the
  database read replica is behind; staff can record the answer of such a person at once. `ResourceResolver::resolve` reads the
  last commit (modules `auth` and `organizations` do).

### Security

- Bulk export, import error files and the audit log's CSV: a part of a cell after a `;`, a tab or a line break that a spreadsheet
  would run as a formula also gets a leading `'`. Bulk import takes those marks off again. The audit log's CSV also covers
  full-width formula characters.
- Module `webhooks`: the payload of a delivery whose event carries personal data, and the receiver's answer, are shown only to
  people who hold the event's `personal_permission` at its unit, as in the audit log (REST, MCP, GraphQL). Others get `null` and
  `withheld` with the reason; status, times, HTTP status and event name stay. A delivery kept back in a sandbox's message
  box holds only its id when its event carries personal data.
- Module `webhooks`: a delivery resent by hand, or after its endpoint changed, is not sent when no running module declares its
  event any more.

## [0.7.0] - 2026-12-25

### Upgrade notes

- **Before upgrading, tenants with `auth.sso_only` on**: have an emergency account ready, and check that it can sign in
  without a sign-in provider. An administrator marks it with `PUT /api/v1/auth/users/{id}/emergency`; it must hold `admin`
  at the root unit ([ACCESS](https://github.com/thuongtamduy/autoxide/blob/main/docs/ACCESS.md)). Until the providers are
  checked (next item), staff with permissions may get `409 auth.oidc_link_required` at sign-in, and with `auth.sso_only` on
  they have no other way in.
- **Sign-in providers (OIDC)**: right after upgrading, an administrator of each tenant checks every provider. Account links
  made before this release count as automatic: they open an account with permissions only while the person who answers for
  the provider (`configured_by`) is active, holds `auth.oidc.manage` and could give that account every one of its roles.
  Until now `configured_by` was whoever last edited the provider.
  1. Read `GET /api/v1/auth/oidc-providers`. Check that `issuer` and `client_id` are those of your own identity provider;
     the audit log (`auth.oidc_provider_created`, `auth.oidc_provider_updated`) tells who set them.
  2. If `configured_by` is empty, or is not the person who set both, someone who holds the permissions of the staff
     signing in with it (an administrator covers everybody) sends `PATCH /api/v1/auth/oidc-providers/{id}` with
     `{"confirm_source": true}` and the `ETag` of `GET /api/v1/auth/oidc-providers/{id}` in `If-Match`.
  3. Staff who hold more than that person sign in another way once and link the provider again from their account
     ([guide](https://github.com/thuongtamduy/autoxide/blob/main/docs/guides/oidc.md)).
- **AI agents (MCP tools and REST)**: many more commands that wait for a person's approval now need the version of the
  record the agent read: `version` in the MCP tool, `If-Match` over REST. Without it the answer is
  `428 kernel.approval_version_required`. **Changed** lists these commands. Update prompts and scripts that call them, and
  have clients read the tool list (`tools/list`) again. A request for approval of one of these commands still open at the
  upgrade can no longer be used: the agent asks again with the version. Calls that need no approval work without a version
  as before.
- **Module `privacy`**: the proof of a consent is now kept 3 years after a person is erased, then removed. Say so in what you
  answer to people who ask to be erased
  ([PRIVACY](https://github.com/thuongtamduy/autoxide/blob/main/docs/PRIVACY.md#consent-history-after-an-erasure)).
  Programs that read a person's own requests and consents (`/api/v1/privacy/me/…`) get `null` in `assignee_id` and
  `lifted_by`, and in `recorded_by` unless the person recorded the answer themselves.
- **Notifications**: sixteen new built-in notifications are on after the upgrade, most of them also by email. Look
  through them in [NOTIFICATIONS](https://github.com/thuongtamduy/autoxide/blob/main/docs/NOTIFICATIONS.md) and turn off
  the `transactional` ones you do not want.
- **Rollback**: the migrations delete what was left of accounts and people already erased (emergency marks, role
  activations and revoked OAuth grants of deleted accounts; the proof kept with consents that erased people had withdrawn).
  `rollback --to 0.6.0` does not bring these back; only the backup taken by `upgrade` holds them.

### Added

- Module `auth`: exporter `auth.members` (CSV of people, their roles and units). It needs `auth.read_personal` and
  `auth.users.read`.
- Module `auth`: events `auth.api_key_expiring` (keys of service accounts) and `auth.scim_token_expiring`, recorded once
  before the credential expires.
- Module `auth`: `GET /api/v1/auth/me/identities` returns `by_owner`: whether the person made the link themselves.
- Module `organizations`: a unit waiting for approval can be rejected (`POST /units/{id}/status` with `archived`); units are
  found by name or code in the shared search (`GET /api/v1/kernel/find`, kind `organizations.unit`) and exported as CSV
  (exporter `organizations.units`), each limited to the caller's units; `GET /unit-types/{code}` and
  `GET /units/{id}/settings/{key}` return one record with its `ETag`.
- Modules `organizations` and `privacy`: `If-Match` (MCP: `version`) on the changes and deletions that lacked it: groups,
  unit types and unit settings; dossiers, requests, purposes and their notices. The MCP tools `update_unit`, `update_group` and
  `set_controller_profile` take `version`.
- Module `privacy`: `PUT /privacy/controller` takes `If-None-Match: *` ("I saw no profile yet").
- Module `privacy`: CSV exports of the request register (`privacy.requests`) and of the breach register
  (`privacy.breaches`); event `privacy.request_assigned` when a request is given to a staff member.
- Module `audit`: the hash chain of every tenant is checked once a week on its own (job `audit.scheduled_check`), and the event
  `audit.chain_broken` tells when a check finds it broken.
- Module `files`: files are found by name in global search (kind `files.file`), and the overview figure
  `files.blocked_by_scan` counts files quarantined or whose virus scan failed.
- Module `files`: event `files.scan_failed` (only `file_id`) when a virus scan fails for good.
- Module `files`: files carry `version`; the MCP tool `files.rename_file` takes it to refuse overwriting a newer change, and
  `files.read_file` takes `variant` to read a thumbnail.
- A command that creates a record the first time and replaces it afterwards can take `If-None-Match: *` ("I saw no record
  yet"; `autoxide_kernel::unstable::version::Precondition`): an AI agent asking for approval is bound to it as to
  `If-Match`, and a record created meanwhile answers 412 `kernel.approval_outdated`.
- `DELETE` of `kernel/plans/{plan}`, `kernel/settings/{name}`, `kernel/tenants/{id}/settings/{name}` and
  `kernel/tenants/{id}/plan` take `If-Match`. A tenant setting and a tenant's plan carry `version` to send there.
- MCP tools `kernel.update_plan`, `kernel.delete_plan`, `kernel.remove_tenant_plan`, `kernel.delete_setting` and
  `kernel.delete_setting_of_tenant` take `version`; every tool's `version` also accepts the record's `updated_at`.
- `kernel.list_tenants` (MCP) takes every filter of `GET /api/v1/kernel/tenants`, and `expand`.
- Events `kernel.import_finished` and `kernel.export_finished` carry `requested_by`, the person who started the run.
- Events say whether the call came through MCP (`Actor::via_mcp`), whatever the credential, and the audit log shows it as
  `details.access.via: "mcp"`: a change an agent made with a person's own session no longer looks like their own hand.
- `autoxide_kernel::unstable::version::{text, expected, require}`: the `version` field of an answer, the `version` parameter
  of a tool, and the check of a locked row against it.
- A person's data export lists the bulk imports they started (`imports`).
- Module `notes`: notes are found by global search (`GET /api/v1/kernel/find`, kind `notes.note`), the sample for records
  with units, shares and personal titles.
- Sixteen built-in notifications, each to the people who can act on it (at the unit concerned) or to the person who
  started the work: import and export finished or failed, a role, an API key or an organization unit waiting for approval, a data subject
  request put in your charge, a personal data breach recorded, webhook deliveries failing, a file the virus scanner
  could not check, the tenant's own mail server failing, a domain that stopped working, an audit log that no longer
  verifies, an API key of a service account or a SCIM token that expires soon. See `docs/NOTIFICATIONS.md`.
- Event `webhooks.endpoint_failing`: deliveries to an endpoint started to fail, long before the server turns it off.
- Event `mail.smtp_failing`: the tenant's own SMTP server keeps failing.
- `If-Match` on `DELETE /webhooks/{id}` and on `DELETE /notifications/templates/{kind}/{channel}/{locale}/draft` and
  `/published` (`version` in the MCP tools `update_endpoint`, `delete_endpoint` and
  `delete_notification_template_draft`); the matching reads and writes carry an `ETag`.

### Changed

- Module `auth`: `If-Match` / `ETag` on `DELETE` of `users/{id}`, `end-users/{id}`, `roles/{id}`,
  `service-accounts/{id}` and `oidc-providers/{id}`, on `PATCH` of `end-users/{id}` and `oidc-providers/{id}`, and on
  `PUT` of `users/{id}/roles` and `users/{id}/memberships` (the version of the user), and on `PUT` / `DELETE`
  of `guardrails/{tenant_id}`, `roles/{id}/activation` and `users/{id}/phone`, whose `PUT` also takes
  `If-None-Match: *`. Without the header they work as before, except for an AI agent's command that waits for
  approval.
- Module `auth`: the MCP tools of these commands, `auth.replace_role`, `auth.update_service_account`, `auth.update_user`
  and `auth.update_end_user` take `version`.
- Module `auth`: `GET /api/v1/auth/users/{id}/phone` (MCP `auth.get_user_phone`) no longer requires `auth.read_personal`:
  without it the numbers are masked. The answer carries the `version` that changing or removing the number needs.
- Module `auth`: `created_at` of a membership no longer changes when the person's roles are replaced and the role stays.
- Module `auth`: merging a tenant brings its sign-in providers turned off with nobody answering for them; turning one on
  needs `confirm_source`.
- Module `privacy`: once a person is erased, the name of the parent or guardian and the evidence kept with each consent
  given stay 3 years as proof, then are removed (retention `privacy.consent_proof`); those of a withdrawal are removed at once.
  Before, they stayed until the tenant was deleted. People erased before the upgrade get 3 years from the upgrade.
- Module `privacy`: a person's data export now holds the contact address they left, the parent or guardian's name, the
  reasons a request was extended, refused or lifted, and the evidence of their consents; what describes someone else is
  named in `left_out`. `GET /me/consents/history` no longer shows the evidence of an answer a guardian gave,
  and nothing a person reads about themselves names a member of staff any more (`assignee_id`, `lifted_by`, `recorded_by` are
  `null`).
- Module `audit`: an entry whose event no running module declares (a module turned off) no longer shows its before, after and
  details.
- An AI agent must say which version it read (`If-Match`; MCP: `version`) with every command that waits for a person's
  approval and whose endpoint takes `If-Match`, else 428 `kernel.approval_version_required`: the person approves the
  version the agent saw. New for: deleting a plan, a tenant setting or a tenant's plan; completing, filing or discarding a
  `privacy` dossier, closing or lifting a request, confirming its contact address, publishing a notice; deleting a webhook
  endpoint, a template draft or a published template; deleting a group, a unit type or a unit setting of
  `organizations`; the `auth` commands listed under module `auth`, except the two `PATCH`.
- `cargo xtask check` (`mcp-parity`): a tool whose REST operation takes `If-Match` must take `version`.
- The notice that the server turned a webhook endpoint off goes to the holders of `webhooks.manage` at the endpoint's
  unit instead of every admin (every admin when nobody holds it).
- `POST /notifications/messages/{id}/retry` answers `409 notifications.message_expired` once the values of the message were
  removed by the retention period.

### Fixed

- Module `address`: importing a list or mapping table that a later import replaced imports it again instead of reporting
  that nothing changed; only the one in use counts as already imported.
- Module `address`: when the first automatic import stops before the old-to-new mapping table, the next hourly run
  imports it.
- Module `address`: the `ETag` of `GET /api/v1/address/unit-mappings` is read before the data, so an import in between can
  no longer leave a client with old data and the new `ETag`.
- Module `auth`: deleting an account also deletes its emergency-account mark, role activations and revoked OAuth
  grants. A migration removes the rows left by accounts deleted earlier.
- Module `auth`: the export of a person's data includes their language, time zone and last sign-in, and says for each
  sign-in provider link whether they made it themselves.
- Module `auth`: the job that sends an invitation reads the newest data and is retried after a temporary database error;
  such an error no longer looks like an invalid invitation.
- Module `auth`: accepting one invitation twice at the same time keeps the plan's member count right.
- Module `auth`: guardrails cached in memory are dropped as soon as they change on the same server.
- Module `auth`: a sign-in provider's default role and SCIM group mappings no longer give roles at a deactivated unit
  (`403 org_frozen` when saving), as when a role is given by hand.
- Module `organizations`: moving a unit is checked by the kernel's own access rules, the same way for a session, an API key and
  an app (`403 organizations.move_needs_session` when the person behind the credential cannot be looked up).
- Module `organizations`: a group name that grows past the limit when accents and case are folded answers `422` instead of `500`
  on PostgreSQL; adding a member to a group deleted at the same time leaves no stray row; groups and settings return what was
  just written, also with a read replica; creating a unit checks the permission before it takes a place in the plan's limit.
- Module `privacy`: the `412` of `PUT /privacy/controller` carries the current profile only for people who may read it
  (`privacy.dossiers.read`).
- Module `files`: where a tenant marks `files.manage` as sensitive, listing everyone's trash, other people's uploads and
  deleting a quarantined file ask to confirm the sign-in like the rest of the module.
- Module `files`: deleting an account frees the storage quota of its files at once.
- Deleting an account deletes the bulk imports that person started, with their row errors and any file still kept, also
  while a batch or the upload is running.
- Work inbox: a request a module raised is no longer shown to, or counted for, people who came in from another tenant and
  cannot decide it. The count of split / merge requests is exact above 1000.
- The `ETag` of a plan changes when another plan becomes the default in its place.
- Module `notes`: the trash (list, restore, delete for good) follows the caller's scope only; a share no longer reaches a
  deleted note until it is restored.
- Module `notes`: deleting an account clears its id from `deleted_by` of other people's trashed notes.
- The values and link of in-app and push messages are removed from the send log after
  `AUTOXIDE_NOTIFICATIONS_RETENTION_DAYS`, as for email and SMS.
- A platform notice reaches a tenant whose database failed for the moment, or that was under maintenance or being moved,
  once it serves again: that tenant is retried on its own for a few days.
- A message that waited in the send log past the retention period fails with `message_expired` instead of going out
  without its values.
- A provider reference longer than 200 characters no longer makes a delivery fail on PostgreSQL and be sent again.
- Turning a kind of notification off also stops the messages of that kind that still wait to be sent, digests included
  (security notices are always sent).
- An address suppressed for bounces that is then reported as spam or suppressed by an administrator keeps the
  stronger reason, and stays suppressed when the retention period ends or the account is deleted.
- Mail that waits for an account deleted in the meantime is not sent.
- Two changes to the same webhook endpoint at the same time can no longer combine the new address with the custom
  headers of the old one.

### Security

- Module `auth`: `configured_by` of a sign-in provider, now part of the API answers, means the person who set both its `issuer` and `client_id`, or
  who confirmed them (`confirm_source`). Editing another field no longer changes it, and a change that lets more people in,
  made by someone else, needs that confirmation.
- Module `auth`: a link to a sign-in provider that was made automatically (by email or at sign-up) signs in to an
  account with permissions only while the person who vouches for the provider can give every one of them; otherwise
  `409 auth.oidc_link_required`. Links people make themselves, and accounts without permissions, are not affected.

## [0.6.0] - 2026-12-24

### Upgrade notes

- **Webhooks**: event `kernel.setting_changed` now carries values. An endpoint that listens to it, or to `*`, no
  longer receives this event unless the person responsible for the endpoint holds `kernel.settings.manage`; its other
  events still arrive. Creating or editing such an endpoint needs that permission too.
- **AI agents**: a request for approval of `PUT /api/v1/auth/roles/{id}` or `PATCH /api/v1/auth/service-accounts/{id}`
  (or of a module's endpoint that takes `If-Match`) still open at the upgrade can no longer be used. The agent asks
  again, with the record's `ETag` in `If-Match`.
- **Sign-in providers (OIDC)**: a change of `issuer` must send the new `client_secret` in the same request when a secret
  is stored, and a change of `issuer` or `client_id` now removes the account links to the provider. If either was
  changed on a provider before this release, delete the provider and add it again, so that people link their accounts
  anew; read first how they sign in meanwhile
  ([guide](https://github.com/thuongtamduy/autoxide/blob/main/docs/guides/oidc.md)).
- **Clients of global search**: replace `scope=node` with `scope=unit`; for `scope=accessible`, leave out `scope` and
  `org_id`.
- **Modules in their own repository**: change the paths and signatures listed under **Changed** and **Removed**. Check
  every `WorkSource` first: it is now also asked for people who hold its permission at some units only, so one that
  does not filter its rows by the caller's reach shows them the work of other units.

### Breaking (Rust)

What `cargo semver-checks` finds in the paths that were public before. The moves and new signatures of the unstable tier
are under **Changed** and **Removed**.

- `autoxide-files` — auto trait no longer implemented (`auto_trait_impl_removed`): `api::RecordFiles` is no longer
  `UnwindSafe` and `RefUnwindSafe`. It stays `Send` and `Sync`; only code that carries one across
  `std::panic::catch_unwind` has to wrap it in `AssertUnwindSafe`.
- `autoxide-notifications` — inherent method #[must_use] added (`inherent_method_must_use_added`): the builder
  functions of `api::NotificationKind` and `api::Notification`. Code that drops their result gets a warning.

### Added

- Bulk export: a module declares an exporter (`Manifest::exporters`, `StartContext::export_handler`,
  `autoxide_kernel::exports`) and the core builds its CSV file in the background, checks the person again before each
  page, serves the file only to them and deletes it after `AUTOXIDE_EXPORT_RETENTION_DAYS` (7), with their account, or
  when the tenant is split or merged. REST under `/api/v1/kernel/exports`, MCP tools `kernel.create_export`,
  `kernel.download_export`…, permission `kernel.exports.manage`, events `kernel.export_*`, setting
  `AUTOXIDE_EXPORT_MAX_ROWS` ([guide](https://github.com/thuongtamduy/autoxide/blob/main/docs/guides/bulk-export.md)).
- Overview figures: `GET /api/v1/kernel/figures` and the MCP tool `kernel.list_figures` list the key numbers modules
  declare, limited to the caller's permissions and units. A module contributes an
  `autoxide_kernel::figures::FigureSource` (stable) per number. First figures: open personal data requests and
  breaches (`privacy`), units waiting for approval (`organizations`), API keys waiting for approval (`auth`).
- Approval requests of AI agents: what a command contains is exported and erased for the people it names - by email
  address, phone number or record id through the `privacy` module, and by account id for a user
  (`approval_requests_about` in their export, cleared when their account is deleted). A command that has not run then
  expires; the record of the decision stays. An email address or phone number in the path no longer appears in
  `summary`, and the reason of a rejection is cleared 30 days after the request expired.
- Module `files`: a module can make a file on its record impossible to delete (`RecordFiles::keep`, `unkeep`).
  Meanwhile `DELETE /files/{id}`, `DELETE /files/trash/{id}` and their MCP tools answer `409 files.file_kept`, which
  names the kind of the record, to the uploader and `files.manage` too. Events `files.file_kept` and
  `files.file_unkept`.
- Module `files`: a module can hold a copy of a file as evidence until a date or until it releases it
  (`RecordFiles::hold_evidence`, `evidence`, `open_evidence`, `release_evidence`). The file itself can be deleted as
  usual; only the module reads the copy. Events `files.evidence_held` and `files.evidence_released`.
- Module `files`: `Attachments::attach` takes a file that is public now even from a caller who may not view it. The
  record borrows it: the uploader still controls the file, the picture stays public while a record shows it, and it
  survives the deletion of the uploader's account.
- Module `notifications`: one notification about several units (`Recipient::HoldersAcross`, `HolderUnits`,
  `UnitShare`). Each person gets one message whose numbers add up exactly the units they reach, with the unit's own
  link when they reach only one. `FakeNotifier::content_for` shows what a person would get.
- Module `notifications` declares `Manifest::provides::<dyn Notifier>()`: a module can take it with
  `Manifest::optional::<dyn Notifier>()` and `context.optional::<dyn Notifier>()`.
- Mail: a module can have a queued mail checked again right before it is sent (`Mail::recheck`, `mail::MailRecheck`),
  so a refusal it has committed holds for mail still waiting for the sending limit or a retry. Such a mail is not
  sent; the mail log shows the new status `withdrawn`. While the module is not running the mail waits, for up to 30
  days, then fails with `mail.sender_module_absent`.
- Mail: `Mailer::rate` tells a module the sending limits in force for a tenant (`MailRate`).
- `Schedule::daily` runs a job once a day at a local time of an IANA time zone, exactly once per local date across
  daylight saving time; a turn missed while no server ran is made up for once.
- `Schedule::for_each_tenant` queues one job per active tenant each turn (`JobContext::tenant` is that tenant), in
  batches, once however many servers run; `spread_over` spreads the runs. `GET /api/v1/kernel/modules` shows
  `daily_at`, `time_zone` and `each_tenant` of a schedule.
- `Manifest::after_missed_events` names a job the kernel runs for a tenant after the module missed events while it was
  turned off, not in the tenant's plan or held read-only by it, so the module can compare its state with the current
  one.
- `Principal::via_mcp()`: a module sees whether a call came through the MCP endpoint, the kernel's own tools included,
  also in a job started by such a call (bulk import). The kernel sets it; a client cannot claim or drop it.
- Rust API for modules: `autoxide_notifications::api` (and its `testing::FakeNotifier`) is now stable, like
  `autoxide_files::api`.
- Rust API for modules: bulk import is stable. `autoxide_kernel::imports` (`Importer`, `ImportColumn`, `ColumnKind`,
  `ImportHandler`, `ImportContext`, `ImportBatch`, `ImportRow`), `Manifest::importers` and
  `StartContext::import_handler` need no `unstable` feature.
- Rust API for modules: `TextSearch::matches` gives a text search as a condition, for a list sorted by another column
  and for counts; a rare word still goes through the text index on SQLite and PostgreSQL.
- Rust API for modules: `autoxide_kernel::http::RangeRequest` reads the `Range` and `If-Range` of a request;
  `StreamedDownload::resumable` answers them, so an interrupted download can resume.
- Rust API for modules: `MigrationDb::insert_many` adds rows from a migration's data step.
- Test kit, without the `unstable` feature: `TestAppBuilder::domain_on` (a domain attached to an organization unit),
  `FakePlans` with `TestAppBuilder::plans` (a tenant in read-only), `TestApp::deliver_events`,
  `TestApp::personal_data_modules`, `TestApp::subject_data_modules`, `FakeMailer::wanted` and `FakeMailer::set_rate`.

### Changed

REST, MCP and events:

- An AI agent's command that waits for approval must send `If-Match` where the endpoint takes it (428
  `kernel.approval_version_required`), and the approval is for that version only: if the record changed, nothing is
  done and the answer is 412 `kernel.approval_outdated`.
- `GET /api/v1/kernel/find` and `kernel.find_records`: `scope` is `subtree` (the default with `org_id`) or `unit`;
  `accessible` and `node` are gone — omit `org_id` to search every unit you may see. While `q` filters by a field,
  types without that field are left out instead of returned unfiltered. A value may hold spaces: `status:"in review"`.
  `screen` of a record may be `null`.
- Event `kernel.setting_changed` carries the old and new value (`before`, `after`), never those of a secret setting
  (`secret: true`); a webhook receives it only when its creator holds `kernel.settings.manage`. Modules read it as
  `tenancy::SettingChanged`.
- The audit log keeps the `reason` of event `kernel.approval_decided` as a hash only; read it on the request (30
  days).
- The row errors of a bulk import (`GET /kernel/imports/{id}/errors`, its CSV download, the MCP tool) and the reason a
  whole import failed are told in the language of whoever reads them (`Accept-Language`), not in English only.
- Bulk import takes off the `'` that bulk export puts before a cell a spreadsheet would run as a formula, so an
  exported file imports with its old values.

Rust API for modules, moved to the stable tier. Change the `use` lines; the old paths are gone:

| Before | Now |
| ------ | --- |
| `autoxide_kernel::unstable::search` | `autoxide_kernel::search` |
| `autoxide_kernel::unstable::find` | `autoxide_kernel::find` (new signatures, below) |
| `autoxide_kernel::unstable::imports` | `autoxide_kernel::imports`; only `UploadedFiles` and `UploadedFile` stay |
| `autoxide_kernel::unstable::http::{StreamedDownload, IsHead}` | `autoxide_kernel::http::{StreamedDownload, IsHead}` |
| `autoxide_kernel::unstable::template::Variable` | `autoxide_kernel::template::Variable` |
| `autoxide_kernel::unstable::tenancy::SettingGuard` | `autoxide_kernel::tenancy::SettingGuard` (new signature, below) |

Rust API for modules, new signatures and rules:

- `SettingGuard` checks settings per tenant and per unit, for at most 2 seconds. Replace
  `SettingSystem::guard("news.section", guard)` with `context.contribute::<dyn SettingGuard>(guard)`, name the
  settings in the new function `settings()`, and take `proposed: &ProposedSetting<'_>` in `check` instead of `value:
  Option<&str>` (`proposed.text()` is the old `value`).
- `FinderSource` (global search) implements one function, `find(&self, scope: &CallerScope<'_>, query: &SearchQuery)`,
  instead of `find` and `find_query`. Filter with `scope.filter(org, owner)`; the limit is `query.limit`. Remove
  `scoped()` (the permission tells). `Found::new(id, title, screen)` is `Found::new(id, title).screen(screen)`.
- `WorkSource` (unstable) must filter its rows by the caller's reach, as its contract says, in `count` and `items`
  alike: `principal.scope(…)` for what they may see and `OrgTree::subtree(…)` for the unit asked about. It is now
  asked for callers who hold the permission at some units only.
- `PermissionHolders` (unstable) has a new required function `reach`: the people who hold a permission at (or are
  members of) any of several units, with the units each one reaches. A provider of your own must implement it.
- `TablePolicy::HeldBy` (unstable) has a new field `lent`, a column that marks rows which only borrow what they use,
  so that a split copies it instead of moving it; `None` keeps the old behavior.
- `approvals::raise` (unstable) refuses a `reference` that holds an email address: use an id or a code.
- `autoxide_notifications::api`: `Reason::ALL` and `Channel::ALL` are slices (`&'static [Reason]`), so a new value
  does not change their type. `FakeNotifier` refuses a notification with an invalid `dedupe_key` or `params`, as the
  real module does; its new `sent_to` lists what one tenant was sent.
- `Date` holds years 0001 to 9999 and `Timestamp` runs from 0001-01-01T00:00:00Z (`MIN`) to
  9999-12-30T22:00:00.999999Z (`MAX`): constructors and arithmetic return `None` or an error outside that range, the
  conversions from `jiff` types and the `+` / `-` operators clamp to it.
- `search::normalize` writes a letter with its accents one way (Unicode NFC), so two names that look the same give the
  same key. `normalize(text)` is what `exact_key(text)` was. A module that stores such keys recomputes them once in a
  migration's data step; no module of the core stores any.

### Removed

- Rust API for modules (unstable): `search::exact_key` (use `search::normalize`) and `search::text_index_name`, which
  nothing used.
- Rust API for modules (unstable), with the new global search: `find::SearchScope` (now `tenancy::UnitScope`, from
  `scope.units()`), `FinderSource::{find_query, scoped}`, `SearchQuery::{keywords, wants}` and the fields `kinds`,
  `excluded_kinds`, `ignored` and `scope` of `SearchQuery`, which the kernel now applies itself.
- Rust API for modules (unstable): `SettingSystem::guard` (contribute a `SettingGuard` instead).

### Fixed

- Work inbox: someone who holds a permission in one unit only sees that unit's work without naming `org_id`.
- Work inbox: approval requests the caller cannot decide (an agent reaching another branch) are no longer shown or
  counted.
- `GET /api/v1/kernel/find` without `org_id` finds records for people who hold a permission only at some units; it
  used to leave those types out unless they held it at the root unit.
- Global search: a source that does not answer no longer makes the ones after it miss the time limit.
- Resending an approved command before anyone approved it no longer locks its `Idempotency-Key` to the refusal.
- Dates up to 9999-12-31 are read back from PostgreSQL; a row holding one no longer makes every query of its table
  fail. `Timestamp::MAX` is now stored and read back on PostgreSQL too.
- `TenantDirectory::link_tenants` no longer leads to a tenant split off before the data of the link reached the tenant
  it left: it follows splits and merges in the order they ran.
- Module `auth`: two changes to a sign-in provider at the same time no longer undo each other: a change starts from the
  latest saved version.
- Module `files`: merging a tenant into one that was split off from it gives a file both have back to its uploader. The
  receiving tenant's records keep using it, and a copy that went to the trash there no longer takes the uploader's file
  with it.

### Security

- Module `auth`: an account link to a sign-in provider is valid only with the `issuer` and `client_id` that created it.
  Changing either (`PATCH /api/v1/auth/oidc-providers/{id}`) removes every account link to the provider, in the same
  transaction, and ends sign-ins in progress. The answer and the event `auth.oidc_provider_updated` say how many links
  went (`removed_links`). Links are not checked in retrospect: if the `issuer` or `client_id` of a provider was changed
  before this release, delete the provider and add it again. Changing `issuer` while a client secret is stored needs the
  new `client_secret` in the same request.

## [0.5.0] - 2026-12-23

### Upgrade notes

- Before upgrading, finish every split or merge of tenants in progress (`autoxide tenant relocation-status <id>` says
  `done` or `failed`): a run started by an older version would go on under the new rules.
- Modules in their own repository must say what a split or merge does with these, or the data is not carried over in full
  (declare both in `Manifest::relocation`):
  - Every job kind the module queues for a tenant: `follow_jobs`, `copy_jobs`, `stay_jobs` or `ephemeral_jobs`.
    Otherwise waiting jobs stay with the source tenant on a split and never run after a merge; the plan warns, and the
    test kit's `relocation_violations` lists the kinds your modules leave undeclared, with one tenant or many.
  - Rows kept at a unit above a branch and used in it: `shared_from_above`, `shared_tree_from_above` or, for rules that
    bind the units below, `binding_below`. Otherwise a split does not copy them to the new tenant.
- Module `files`: the width and height of images uploaded before this release are not filled in; `Files::public_files`
  answers `None` for them.

### Breaking (Rust)

- `autoxide_files::api::Files::public_urls` is replaced by `public_files`. Replace
  `files.public_urls(&tenant, &ids).await?[&id]` with `files.public_files(&tenant, &ids).await?[&id].url`. A fake `Files`
  in tests implements `public_files` and answers `PublicFile::new(url)`.
- `autoxide_files::api::Attachments::detach_record` is removed. Keep `RecordFiles::new(context)` (in `start`) in the
  service and replace `attachments.detach_record(&tenant, &principal, &record)` with
  `files.withdraw(&tenant, Actor::from(&principal), &record, Which::All)`. It works on the module's own records only, also
  stops files no other record holds from being public, and answers `Stopped` instead of the number of links.

### Added

- Rust contract: `autoxide_files::api::Files::public_files` (stable) answers, for up to 200 files in at most two queries,
  the address of each public file and, for an image, its width, height and thumbnails: enough to write a `srcset`.
- Rust contract: `autoxide_files::api::RecordFiles` (stable). The module that owns a record stops the files attached to
  it from being public without holding any permission on them: `withdraw` for good (a deleted record, a person's
  request), `hide` and `show` until further notice (a complaint, an authority's order). It works from a job, while the
  tenant is read-only, and while the module, or `files` itself, is turned off.
- Module `files`: a file hidden with its record shows `withheld_at`; its public address and share links answer `404`, and
  making it public or sharing it by link answers `409 files.file_withheld`. Events `files.file_hidden` and
  `files.file_shown`.
- Rust contract: `StartContext::module` (the name of the module being started).
- Kernel (stable): new `Relocation` functions say what goes with the data of a split or merge: `follow_jobs`,
  `copy_jobs`, `stay_jobs` and `ephemeral_jobs` for jobs waiting for a later time; `shared_from_above`,
  `shared_tree_from_above` and `binding_below` for rows above the branch; `by_record` for rows about a record of any
  module; `held_by` for things several records use.
- Kernel (stable): `TenantDirectory::link_tenants` keeps the link in an old mail working after its data went to another
  tenant. A module opts in link by link (`LinkTenants::ensure_complete` tells when a tenant could not be reached).
  `resolve_link_token` stays strict, so links that sign someone in or reset a password do not follow.
- The plan of a split or merge has `kept` (rows the source keeps too) and `scheduled` (waiting jobs that go) for each
  table, and warns about waiting jobs nobody declares (`relocation_jobs_undeclared`, `relocation_jobs_unnamed`), records
  it cannot tell the fate of (`relocation_records_unknown`) and references to another branch
  (`relocation_shared_elsewhere`).

### Changed

- Module `files`: when a record is deleted for good (its module's `Removed` event), or the account a record is about is
  deleted, the files no other record holds stop being public and their share links are revoked, including files their
  uploader made public before attaching them. Before, they stayed public. Someone who still may can make them public
  again at the same address.
- Event `files.file_unpublished` says why the file stopped being public: `reason` (`by_hand`, `record`,
  `account_deleted`) and `record`.
- Module `files`: on a split, files go with the records they are attached to. A file that only leaving records use moves
  with its content, thumbnails and share links; a file both sides use is copied, each tenant with its own content; other
  files stay. Addresses and share links given out before keep working, and a split or merge never makes a file public.
  A file whose uploader's account does not go has no owner at the new tenant; the audit trail of a copied file stays with
  the source.
- Jobs of a tenant being provisioned wait until it serves, and jobs of a merged tenant are never run.
- Module `notifications`: what a person turned off comes with their account on a split, and the unsubscribe link of a
  mail sent before a split or merge still works, at every tenant that has the account. On a merge, a kind of mail turned
  off at the merged tenant stays off unless the person chose again later at the receiving tenant.
- Module `auth`: syncing the roles of a large SCIM group runs less than half the database statements per person, so a
  write that adds hundreds of members finishes sooner.

### Fixed

- Splitting a tenant no longer deletes at the source the stored files of rows that were only copied (an account with a
  role on both sides, for example). Nothing is deleted at the source before every file is at the target, a clean-up run
  again after a crash removes the files that left, and the daily removal of orphaned content skips a tenant being split,
  merged or moved.
- Module `auth`: two SCIM writes that add the same person to two groups at the same time no longer remove the role the
  other one just gave.
- Test kit: `TestApp::split_tenant` and `merge_tenant` deliver events and run due jobs once more right before the run.
  Before, work falling due while the run was planned (a delayed job on a slow machine) made it fail with
  `tenancy.relocation_drain_timeout`.

## [0.4.0] - 2026-12-23

### Upgrade notes

- Before upgrading, finish every split or merge of tenants in progress (`autoxide tenant relocation-status <id>` says
  `done` or `failed`): a run started by an older version goes on under the older rules for undeclared tables and tables
  with one row per tenant.
- **Split and merge are refused while a module has an undeclared table.** A table that its module (turned off included)
  does not declare and the kernel cannot classify for certain blocks the run (`tenancy.relocation_table_undeclared`).
  Declare it with `Manifest::relocation`; check with `--dry-run`.
- **A merge no longer carries everything over.** The merged tenant's settings, tenant-wide permissions, notification
  templates and branding do not apply to the receiving tenant. Read the dry run's warnings and set up again what is
  needed: [Before a merge](https://github.com/thuongtamduy/autoxide/blob/main/docs/OPERATIONS.md#before-a-merge).
- **Confirming an email address without being signed in resets how the account signs in**, now for every account whose
  address was never confirmed, not only self-registered ones (see **Changed**). Ask users to open the verification link
  while signed in.
- Modules in their own repository that use `unstable::tenancy`: `Relocation` is now `tenancy::Relocation`, `Split` is
  `tenancy::OnSplit`, `Merge` is `unstable::tenancy::OnMerge`; replace `Relocation::inferred()` with `Relocation::new()`.

### Added

- Kernel (stable): a module declares how its tables travel when a tenant is split or merged with `Manifest::relocation`
  and `autoxide_kernel::tenancy::{Relocation, OnSplit, CombineRow}`.
- Tables with one row per tenant: `Relocation::one_per_tenant` keeps the receiving tenant's row on a merge;
  `one_per_tenant_combined` lets the module fold both rows into one, exactly once per run.
- Test kit: `relocation_violations` lists what is wrong with a module's declarations; `TestApp::split_tenant` and
  `TestApp::merge_tenant` run a real split and merge on the rows of a test.
- `RelocationCheck::{narrow, complete_split, keep_on_split, split_warnings}` (unstable tier): a module limits or leaves
  out its rows on a merge; on a split it adds the rows the new tenant needs, keeps at the old tenant what must not leave
  with it, and adds warnings to the plan.

### Changed

- A merge never widens access, recipients or ways to sign in at the receiving tenant, and the plan lists what stays
  behind:
  - The receiving tenant keeps its settings (`relocation_settings_left_out` names those that do not travel).
  - Roles and tenant-wide webhooks of the merged tenant apply to its branch only or do not come; its webhook endpoints
    pause until turned on again. Its sign-in providers come turned off or do not come.
  - Accounts both tenants have keep the receiving tenant's ways to sign in. The others come with their email
    unverified, so they get no notifications by email until it is confirmed again.
  - Notification templates and branding do not come.
  - A merge that cannot keep a ban as it was is blocked (`auth.merge_ban_lost`, `auth.merge_ban_spreads`).
- Splitting a tenant keeps every ban that binds a person with a role on both sides, at the new tenant and at the old one,
  and the plan names each sign-in provider the new tenant gets turned on:
  [After a split](https://github.com/thuongtamduy/autoxide/blob/main/docs/OPERATIONS.md#after-a-split).
- Split and merge plans can report the table policy `one_per_tenant`, the action `drop` or `combine` and the conflict
  `one_per_tenant`.
- The first confirmation of an account's email, opened without being signed in to that account, hands the account to the
  mailbox owner, for every account and no longer only for self-registered ones: the password, sessions, passkeys, API
  keys, linked providers, approved apps, SCIM tokens, phone number and identity check set up before are removed, active
  temporary roles end, and a mail to choose a password is sent. TOTP stays, except on a self-registered account. The call
  is refused where it would leave no way in (a passkey that a role requires, or a linked provider under `auth.sso_only`).
  Signed in, nothing is removed. The verification mail says so.

### Fixed

- Splitting or merging a tenant no longer leaves rows behind silently: an undeclared table now blocks the run instead of
  raising a warning. Before, child rows without an `org_id` stayed with the old tenant while their parents left.
- Merging two tenants that both have their row of a table with one row per tenant no longer drops the merged tenant's row
  silently, nor fails after both tenants stopped serving: the plan reports a conflict or follows the declaration.
- Module `auth`: merging two tenants that both chose how platform staff may enter them no longer fails; the receiving
  tenant keeps its own choice (or the strict default).

## [0.3.0] - 2026-12-22

### Upgrade notes

- Permission `auth.end_users.manage` now also allows deleting an end user's account when it is held for the whole
  tenant: review which roles hold it.
- API and MCP clients of module `privacy`: exporting and erasing a subject are now `POST /subjects/{id}/export` and
  `POST /subjects/{id}/erase` with a body (see **Changed**); the old methods are gone.
- Modules in their own repository: change the tag of `autoxide`, `autoxide-kernel` and `autoxide-testkit` together, then
  - replace `autoxide_kernel::unstable::{mail, public_url, antispam, throttle}` and the mail-link items of
    `unstable::tenancy` with the same names in `autoxide_kernel::{mail, public_url, antispam, throttle, tenancy}`, and drop
    the `unstable` feature if nothing else needs it;
  - in migrations, replace `throttle::create_table` and `antispam::create_table` (and `drop_table`) with
    `helper_tables` / `drop_helper_tables` and `HelperTable::Throttle` / `HelperTable::AntispamNonces`; the tables are the
    same, databases already migrated need nothing;
  - replace `Manifest::body_limits` with `Routes::body_limit`, and add `send_in` to every type that implements `Mailer`;
  - replace a subscription to `privacy.subject_erased` made to erase data with a `privacy::SubjectData` contribution.

  Steps and compiler errors: [Moving your module to a newer Autoxide](https://github.com/thuongtamduy/autoxide/blob/main/docs/guides/upgrading-modules.md).

### Added

- Kernel (stable): `access::AccountVerification` tells a module whether an account has a verified phone number, whether
  its owner proved it (typed the SMS code) or an administrator set it, and whether it is a Vietnamese mobile number,
  without giving the number. The `auth` module provides it; the test kit has `FakeAccountVerification`.
- `JobRegistration::allowed_while_read_only`, `Subscription::allowed_while_read_only` and
  `mcp::Tool::allowed_while_read_only`: work the law requires at any time runs while the tenant is read-only.
- Staff delete an end user's account when the person asks: `DELETE /api/v1/auth/end-users/{id}` and MCP tool
  `auth.delete_end_user`. Permission `auth.end_users.manage` now includes deletion, when held for the
  whole tenant; a recent sign-in is required.
- Kernel (stable): `access::AccountVerification::identities` tells a module whether and how the identity of an account
  was verified (`IdentityVerification`: method, provider, time, by the owner or not), never who the person is. Methods
  (`IdentityMethod`): electronic identification account (VNeID level 1 or 2), identity card chip, digital signature,
  staff check, or one the module names. `access::IdentityRecorder` lets a module that connects an identity provider
  record and remove verifications. Modules that implement `AccountVerification` need no change: `identities` has a
  default body answering "not verified".
- Module `auth` provides both. `GET /api/v1/auth/me/identity-verification`, `GET` and `DELETE
  /api/v1/auth/users/{id}/identity-verification` (permissions `auth.identity_verifications.read` and
  `auth.identity_verifications.manage`), the same as MCP tools, and the events `auth.identity_verified` and
  `auth.identity_verification_removed`. The personal data export includes it.
- Module `auth`: staff with `auth.identity_verifications.verify` record that they compared a user's identity documents
  with the person (`PUT /api/v1/auth/users/{id}/identity-verification/in-person`, MCP `verify_user_identity_in_person`).
  Only the kind of document, the time and the staff member are kept. Every other method needs a module that connects a
  provider: see `docs/guides/identity-verification.md`.
- Test kit: `FakeAccountVerification` also implements `IdentityRecorder`, with `set_identity` and `remove_identities`.
- Sending mail is part of the stable Rust surface: `autoxide_kernel::mail` (`Mailer`, `Mail`, `MailPriority`,
  `MailTemplate`, `Rendered`, `DELIVERY_FAILED`), `autoxide_kernel::public_url::PublicUrl` and
  `autoxide_testkit::FakeMailer`; no `unstable` feature needed.
- `Mailer::send_in` queues a mail in the module's own write transaction: queued once by the commit, never after a
  rollback.
- Links in mail are part of the stable Rust surface: `autoxide_kernel::tenancy::{link_token, split_link_token,
  OptionalTenant, SiteLinks, TenantDirectory}`. `TenantDirectory::ensure_writable` tells whether the tenant found from
  a token accepts writes.
- People without an account (form senders, newsletter readers, guest buyers): a module that keeps their data by email
  address, phone number or person record contributes the new stable contract `autoxide_kernel::privacy::SubjectData`
  (`DormantContext::subject_data` while turned off). Exporting or erasing such a person now reaches every module.
- Stable contract `autoxide_kernel::privacy::SubjectConsents`, provided by `privacy`: read the notice in use, record and
  ask the consent of a person without an account, and get the withdrawal token for the mails sent to them.
- Event `privacy.subject_data_exported`: everything held about a person without an account was exported.
- Public forms of a module on the stable Rust contract, no `unstable` feature needed: `autoxide_kernel::antispam`
  (`SpamGuard`, `Submission`, `Limits`, `Checked`, `Verdict`, `Claim`: signed form token, ALTCHA challenge, one record per
  token) and `autoxide_kernel::throttle` (`Throttle`, `Outcome`, `address_key`). Example: "Public forms" in the module
  guide.
- `HelperTable::Throttle` and `HelperTable::AntispamNonces`: `helper_tables` creates `<module>_throttle` and
  `<module>_antispam_nonces`.
- `Routes::body_limit(bytes)`: a request body limit for the routes added so far, smaller (a public form) or larger (an
  upload) than `AUTOXIDE_HTTP_BODY_LIMIT_BYTES`.
- The job worker deletes expired form tokens of every module once an hour.
- Kernel (stable): a handler that takes `tenancy::RequestDomain` learns which of the tenant's own domains the request came
  through and the organization unit that domain is attached to, so a module can serve one site per branch.
- `autoxide-testkit`: `TestAppBuilder::publish_users`, `TestApp::users` and `FakeUsers` (`set`, `remove`, `revoke`) are
  part of the stable Rust surface; no `unstable` feature needed.
- `FakeUsers::sign_in` and `FakeUsers::end_session` give a fake user a sign-in session and end it, to test that work
  queued in that session is refused by `PrincipalSnapshot::recheck` with `Rights::Acting`.

### Changed

- `Routes::allowed_while_read_only` also lets a route write while the tenant's plan is read-only (a suspended
  subscription), not only when an operator made the tenant read-only; a repeated `Idempotency-Key` on such a route is
  replayed, not run again.
- While a tenant is read-only, what the law requires keeps working: deleting one's own account or, for staff, an account of
  someone else (`auth`), the one-click unsubscribe link and turning notifications off (`notifications`), suppressing an address and
  recording complaints or bounces (`mail`), withdrawing consent, requests about personal data, handling them, exporting
  and erasing a subject and the breach register (`privacy`). Giving consent or turning notifications on is still refused (`403 tenant_read_only`).
- The fingerprint an `Idempotency-Key` is stored with is now keyed with the server's root key. A request first sent
  before this upgrade, or before a root key rotation, and sent again after it with the same key gets
  `422 idempotency_key_reused` instead of its stored answer; it is never run twice.
- Rust modules: `unstable::mail`, `unstable::public_url` and `unstable::tenancy::{link_token, split_link_token,
  OptionalTenant, SiteLinks, TenantDirectory}` moved to `autoxide_kernel::{mail, public_url, tenancy}`; the old paths are
  gone. A type that implements `Mailer` must implement `send_in`. `Mail::{html, reply_to, dedupe_key}` take
  `impl Into<String>`.
- Module `auth`: a user can verify by SMS the number an administrator set for them (it was refused with
  `auth.phone_already_verified`), and an administrator setting the number its owner already verified no longer turns
  `verified_by` from `sms` into `administrator`.
- `privacy`: `GET /subjects/{id}/export` is now `POST /subjects/{id}/export`, and `DELETE /subjects/{id}` is now
  `POST /subjects/{id}/erase`. Both take the person's email address or phone number (`value`), checked against the hash
  kept and passed to every module, or `skip_modules: true`; the export has `requests` and `modules`, is audited, and an
  AI agent's call waits for approval. A module that fails is named in `503 kernel.subject_data_failed`. MCP tools `privacy.export_subject` and `privacy.erase_subject` take the same fields.
- `privacy`: exporting the data of a request answers `409 privacy.subject_without_account` when its subject has no
  account, instead of an export that missed the data held about them; closing their `delete` request as `completed`
  records `remaining: null` (not checked).
- Event `privacy.subject_erased` carries `modules` (the modules that erased their part; `null`: left out) and no longer
  `birth_date_recorded` and `representative_recorded`.
- `autoxide_privacy::api`: `SubjectConsents`, `Subject`, `SubjectConsent`, `Guardian` and `CurrentNotice` moved to
  `autoxide_kernel::privacy`; `SubjectConsent::new` is now `grant` / `withdraw`, `by_guardian` is `guardian`, channels
  and relations are enums, `legal_basis` is `needs_consent`. `subject_id`, `request_token` and `record_birth_date` are on
  the trait `Subjects`. The constant `SUBJECT_ERASED` is gone: contribute `SubjectData`.
- `Checked::claim` takes only the write transaction of the tenant (`&TenantTx`) and the result:
  `checked.claim(&transaction, Some(&id))`. The form scope must be `<module>:<form>`; its first part names the
  `<module>_antispam_nonces` table. Claiming a discarded submission, or in the transaction of another tenant, is an error.
- `SpamGuard::check`: the token and the challenge are checked before the honeypot and before a used token is recognized,
  so the answer no longer tells a bot which field is the trap or whether its first submission was kept. A resend must
  carry the challenge solution again.
- `SpamGuard::check` with a `principal` needs `Limits::user` (an error without it), counted per form.
- `Throttle::new` and `Throttle::with_lock` refuse a duration of zero, which never limited anything.

### Removed

- Rust modules: `unstable::tenancy::ensure_writable_from_token` (use `TenantDirectory::ensure_writable`) and the free
  function `unstable::tenancy::resolve_link_token` (use `TenantDirectory::resolve_link_token`).
- `unstable::antispam::{SpamGuard, Submission, Limits, Checked, Verdict, Claim}` and `unstable::throttle::{Throttle,
  Outcome, address_key}`: use `autoxide_kernel::antispam` and `autoxide_kernel::throttle`.
- `unstable::throttle::{create_table, drop_table}` and `unstable::antispam::{create_table, drop_table}`: use
  `helper_tables` / `drop_helper_tables`. The tables are the same, so a released migration may be rewritten this way.
- `SpamGuard::purge_nonces`: the kernel does it.
- `Manifest::body_limits` and `unstable::http::BodyLimit`: use `Routes::body_limit`.

### Fixed

- Module `auth`: deleting an account also deletes the invitations that person accepted or that were sent to their verified
  email, and their view-as consent codes, and ends open view-as sessions on or by them. They used to stay until cleanup
  (an invitation, with email and name, up to 90 days after it expired).
- Module `files`: a share link that does not exist answers `404 files.share_link_not_found` in a read-only tenant too;
  only a real link answers `403 tenant_read_only`.
- The documentation of `DELIVERY_FAILED` (`mail.delivery_failed`) lists the fields the event really has: it carries the
  mail log's `message_id` and the sender's `dedupe_key`, not the address.
- A query string that cannot be read (missing or wrongly typed parameter, `422 validation_failed`) keeps the headers of
  the route: `Routes::no_store` and `Routes::no_index` now mark these errors too, as documented.
- Attaching a domain to another organization unit takes effect at once on the server that did it (the cached list of
  verified domains is dropped).
- Merging a tenant into another keeps its domains on its own part of the tree: a domain of the whole merged tenant is now
  attached to the unit that tenant became, instead of to the receiving tenant as a whole.
- A change to a tenant's domain is no longer undone for a while on the server that made it when `DATABASE_READ_URL` points
  to a lagging replica; attaching, verifying and removing a domain decide from the primary.
- Over HTTP/2 without a `Host` header the tenant's own domain is read from `:authority`.
- `Routes::no_store` / `Routes::no_index` now also mark the responses that never reach the route: refused sign-in or
  permission, unknown query parameter, rate and size limits, and idempotent replays.
- `POST /api/v1/kernel/sync/batch`: the answer of the batch carries `Cache-Control: no-store` and is not kept for its
  `Idempotency-Key` header. Send a batch again with a new header and the same `idempotency_key` on each write: done
  work is not repeated.
- A redirect with `Cache-Control: no-store` is not kept for its `Idempotency-Key`, like a success.
- `Routes::no_store` / `Routes::no_index` on the root routes (outside `/api/v1`) also mark the responses that never
  reach the route, as for the routes of a module.
- A deleted account (`auth.user_deleted`) reaches every module that subscribes to it by name, also when the tenant's plan
  does not include the module or is read-only: the event used to be skipped, so the person's data stayed in that module.
  A person without an account is erased through `privacy::SubjectData`, which asks every module whatever the plan.

## [0.2.0] - 2026-12-22

### Upgrade notes

- Module repositories generated earlier by `cargo autoxide new` (or copied from the example): add
  `RUST_MIN_STACK = "8388608"` under `[env]` in `.cargo/config.toml`, otherwise a longer test can abort with "has
  overflowed its stack". Only tests need it: the server sets the stack of its own threads.

### Added

- Module `files`: a file can be made public (`PUT /api/v1/files/{id}/public`, MCP tool `publish_file`; needs
  `files.share` and `files.share_permanent`) and stop being public (`DELETE /api/v1/files/{id}/public`, tool
  `unpublish_file`). Anyone downloads a public file without signing in at a stable address derived from the tenant and
  the file id (`GET /api/v1/files/public/{token}`, with `?variant=` for thumbnails), cacheable (`Cache-Control: public`,
  `ETag`); raster images are sent `inline`, every other type as `attachment`. A file that is not public, in the trash
  or not cleared by the virus scan answers `404`. Other modules get the addresses of a batch of files with
  `Files::public_urls`, which needs no permission on them; files show `published_at`. Events `files.file_published` and
  `files.file_unpublished`.
- `autoxide_kernel::http::PublicCache::revalidate_for(body, seconds)`: a public read whose content is known to change in `seconds` (banner or promotion with a start / end time). The CDN keeps it for `min(AUTOXIDE_HTTP_PUBLIC_CACHE_SECONDS, seconds)`, with `stale-while-revalidate` never going past `seconds`; `Vary`, `ETag` and `304` as for `revalidate`, and a cache turned off (`0`) stays off.
- `autoxide_kernel::http::PublicCache` (`public, no-cache` or `public, max-age`, with an `ETag`) and
  `autoxide_kernel::http::NoStore` are stable: a module can mark a public read for the kernel's cache / CDN layer, or
  keep a one-time secret out of caches, without the `unstable` feature. The `unstable::http` paths are gone.
- Kernel: `MigrationDb::update_by_key(rows, [R::COLUMN.updated()])` lets a migration data step write rows back by
  primary key (and `tenant_id` for a tenant record) through a private record declared in the migration file, one
  `UPDATE` per batch of up to 500 rows, the same on SQLite and PostgreSQL. Together with `find`, a step that fills a
  computed column no longer needs hand-written SQL; `cargo autoxide check` does not ask for private records in
  `src/migration/` to be listed in `Manifest::records()`. Module `auth` fills `name_folded` this way (same result).
- `Routes::no_index()` marks every response of the routes added so far — errors raised before the handler included — with `X-Robots-Tag: noindex`; combines with `no_store()`.
- Kernel: `Timestamp::now()` is the single source of the current time; in tests it reads the test's clock. Test kit:
  `TestDatabase::clock()` / `TestApp::clock()` (`TestClock`: `set`, `advance`, `now`) move time for services,
  handlers and jobs (`run_at`) of one test without waiting; tests running in parallel keep their own clock.
- Kernel: stable API to check again, when work queued for a person runs, that they may still do it:
  `StartContext::recheck()` gives an `access::Recheck`; `PrincipalSnapshot::recheck(&tenant, &recheck, Rights, needs)`
  returns the person as they may act now, or 403 `permission_revoked` / `credential_revoked` / `actor_revoked`
  (`access::{Recheck, Rights, ACTOR_REVOKED, CREDENTIAL_REVOKED, PERMISSION_REVOKED}`).
- Test kit: `TestDatabase::run_upgrade(module, released, seed, check)` tests a module's newer migrations on data
  written in the shape of a released version, on SQLite and PostgreSQL: migrate to `released`, seed, upgrade, check,
  revert like `autoxide rollback --to` (the schema must match the released one), upgrade again, check again.
- Test kit: `TestDatabase::statements(work)` returns the SQL statements `work` ran through any `Database` opened from
  the test database (`connect()` or a `TestApp` built on it), to pin statement counts and catch N+1 in service tests
  as well as in requests.

### Changed

- Rust contract: `autoxide_files::api` (`Files`, `Attachments`, `RecordKey`, `FileInfo`, `OpenedFile`, `Scanner`,
  `ScanVerdict`, `ScanError`) and `autoxide_files::module` are now stable under SemVer, the one module crate whose
  Rust `api` is a contract. `ByteStream` moved from `autoxide_kernel::unstable::storage` to the stable
  `autoxide_kernel::stream`; update imports.
- Kernel (experimental tier): `PrincipalSnapshot::recheck` takes a `Recheck` instead of an authenticator and a
  permission catalog; `Rights` and the `*_REVOKED` codes moved from `unstable::access` to `access`.

### Fixed

- `cargo autoxide new`: the generated repository sets `RUST_MIN_STACK` (8 MiB) in `.cargo/config.toml`, like Autoxide's
  own; without it a test that sends several requests could abort with "has overflowed its stack".

### Breaking (Rust)

- `autoxide-files` — pub trait method added (`trait_method_added`): `Files::public_urls`. Code that implements `Files`
  itself (a test double) must add it; callers are not affected.

## [0.1.0] - 2026-12-21

### Changed

- `--help` of `demo` and `user create` now shows the program's own name in its example commands.
- Messages that tell the operator which command to run (errors and their Vietnamese translations, `doctor` hints,
  CLI output, logs) now use the program's own name: a server built with `autoxide::Autoxide::new().name("acme")`
  says `acme migrate up`, not `autoxide migrate up`. Error messages and translations write the command as
  `{program} …`; other text builds it with `autoxide_kernel::program::command("…")`. `cargo autoxide check` adds the
  rule `program-name`, which refuses a command written as `` `autoxide …` `` in module code or `locales/`.

## [0.0.9] - 2026-12-20

### Upgrade notes

- Module `audit`: migration `m0006_entry_tenant_key` changes the primary key of `audit_entry` to `(tenant_id, id)`. On
  PostgreSQL it builds one unique index and swaps the key in place, locking the table: it first waits for running
  transactions on audit entries (e.g. a long export) to end, and new reads and writes of audit entries queue behind it
  until it is done (the work itself measured 0.55 s for 1 million entries, 0.7 s back down). On SQLite it rebuilds the
  table, holding the only write connection throughout (measured 16–17 s for 1 million entries; time grows with the log).
  Servers of the previous version cannot write audit entries once it has run (their events are retried): stop them
  before `autoxide migrate up --all`, or replace them right after it.
- Audit: the data upgrade `u0003_unkeyed_hashes` removes the data of entries an older version wrote with SHA-256 hashes
  (who did what and when stays, the chain still checks). It checks the whole audit chain of each tenant that has such
  entries, so the upgrade takes longer on a large audit log, and it cannot be rolled back once it removed data. A tenant whose
  audit chain does not verify is left as it is: the doctor check `audit.unkeyed_hashes` reports what remains, and
  `autoxide task audit.clear_unkeyed_hashes confirm=true` (servers stopped) removes it once the chain is repaired.
  Both read the entries in batches; running the task while `audit.rotate_chain_key` runs loses no proof (on SQLite,
  run them one after the other).
- Administrators without two-step sign-in lose their permissions after the upgrade (403 `mfa_enrollment_required`)
  until they turn it on (`POST /api/v1/auth/me/mfa/totp`, or add a passkey); automations using an administrator's API
  key stop with the same error. Turn on two-step sign-in for every administrator before upgrading, or afterwards.
- Module `auth`: `AUTOXIDE_AUTH_REFRESH_TOKEN_DAYS` is replaced by `AUTOXIDE_AUTH_SESSION_IDLE_MINUTES` (the same idle
  lifetime of a session, in minutes, 5 to 525600; default 43200 = 30 days), so it can be set below a day. The server
  refuses to start while the old variable is set and says the value to use (days × 1440).
- Module `auth`: the tenant setting `auth.session_days` is renamed `auth.session_idle_minutes` (5 to 525600 minutes),
  so a tenant can end idle sessions after an hour. Values already set are converted (days × 1440) when the server
  upgrades; nothing to do.
- Tenants that set `mail.connection.smtp.url` without `mail.connection.smtp.from` must set the sender: their mail now
  fails (`mail.sender_missing`) instead of going out as `AUTOXIDE_MAIL_FROM`.
- Phone recipients of `notifications` in national form (`0912…`) need `AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE`
  (e.g. `84`); without it only international numbers are accepted. Consumers of `mail.delivery_failed` read
  `message_id` / `user_id` instead of `to`.
- Module `mail`: if `AUTOXIDE_MAIL_SMTP_URL` (or a tenant's `mail.connection.smtp.url`) is `smtp://user:password@…`
  without `?tls=required`, change it to `smtps://…` or add `?tls=required` before upgrading, or the server does not
  start (tenants' mail fails until they change theirs).

### Added

- Module `address`: the hourly job `address.import_bundled` imports the lists shipped with the server on a new
  installation (and after an update that ships a newer list), so addresses can be checked without running
  `autoxide task address.import` by hand. Migration `m0004_jobs` adds the module's job table.
- Module `audit`: MCP tool `audit.export_entries` exports the audit log as NDJSON or CSV content, with the same filters,
  masking, permission (`audit.read`) and `audit.log_exported` record as `GET /api/v1/audit/export`. The content comes
  back in the answer, so the tool allows at most 2000 entries and 1 MB of content (`audit.export_too_large_for_tool`
  above that); download larger exports with the REST endpoint.
- Module `audit`: each entry recorded during an API request keeps its request id, client IP address and source port
  (`origin` on `GET /api/v1/audit…`, export and MCP; filter `request_id`), as the log of sign-ins and changes required by
  Decree 333/2026/ND-CP Article 16(6). It is kept for the whole retention period, also after the account or tenant is
  deleted, signed so a change shows in the chain check, and IP / port are shown only with the new permission
  `audit.read_origin`. Migration `m0005_request_origin`.
- Module `audit`: fields an event declares with `EventInfo::hashed` are stored only as a SHA-256 hash.
- Module `auth`: the personal data export (`GET /api/v1/auth/me/export`) also holds the person's roles per organization
  unit, approved MCP / OAuth clients, the country and sign-in method of each session, invitations received, role
  activations, view-as consent codes (times only) and the emergency-account mark.
- Module `auth`: `AccountRecovery::create_with_totp` lets the server operator create an account with two-step sign-in
  already on, with a secret they hand to its owner; the account and its authenticator are written in one transaction.
- Module `auth`: tenant setting `auth.require_mfa` (default `false`; changing it needs a recent sign-in). `true` makes
  every staff account need two-step sign-in before any of its roles gives a permission, as if every role had
  `requires_mfa`; end users and service accounts are not affected.
- Module `auth`: new security mails to the account owner when an MCP / OAuth client is approved, when two-step sign-in
  codes are paused after wrong codes, when password sign-in is paused after wrong passwords, when they create a SCIM
  token, and when the account signs in from a country none of its sessions came from (event
  `auth.new_country_sign_in`, recorded when the trusted proxy sends a country). Alerts that others can trigger again
  are limited to one mail per hour.
- Module `auth`: failed password sign-ins leave a trace tied to the account: event `auth.sign_in_failed` for each wrong
  password of an existing account, `auth.login_throttled` when the failures lock sign-in, a log line with the user id,
  and the metric `auth_login_failures_total{reason}` (`wrong_password`, `throttled`, `busy`). Responses are unchanged.
- Module `auth`: tenant setting `auth.sso_only` signs staff in only through the tenant's sign-in providers (OpenID
  Connect): password, email sign-in links and passkeys answer 403 `auth.sso_required`, and no password-reset or
  sign-in-link mail is sent. Emergency (break-glass) accounts keep every way in; end users are not affected.
- Module `auth`: an account can have a verified phone number. Its owner adds or changes it with
  `PUT /api/v1/auth/me/phone` (a 6-digit code goes by SMS through the installed SMS provider, valid 10 minutes),
  confirms it with `POST /api/v1/auth/me/phone/confirm`, and removes it with `DELETE /api/v1/auth/me/phone`; MCP
  tools of the same names. Codes are rate-limited per account, per number (in the tenant, and across the server with
  `AUTOXIDE_AUTH_PHONE_CODES_PER_NUMBER`) and per try, and stored only as an HMAC; a failed SMS keeps nothing and
  does not count for the account.
  Administrators read (`auth.users.read` + `auth.read_personal`), set or remove a user's number
  (`/api/v1/auth/users/{id}/phone`). National numbers need `AUTOXIDE_AUTH_PHONE_COUNTRY_CODE`. New events
  `auth.phone_verified` and `auth.phone_removed` (the number hashed in the audit log); the number is part of
  `GET /api/v1/auth/me/export`, removed when the account is locked out or deleted. Other modules read it through
  `autoxide_auth::api::VerifiedPhones`.
- Module `auth`: every request of a view-as session is in the request log under `view_session_id`
  (`GET /api/v1/kernel/devtools/requests?view_session_id=…`) and answers with the header `Autoxide-View-As: <session>`;
  the security mail to the viewed person names the session.
- Module `auth`: the person viewed through a view-as session gets a security mail when it starts (who views, until
  when; "platform support" for support staff).
- Module `files`: `POST /api/v1/files/scan` (MCP tool `files.rescan_files`, permission `files.manage`) scans again,
  in the background, every file in the given virus scan states — `unscanned` files uploaded before a scanner was set
  up, `scan_failed`, or `clean` files after new virus signatures.
- Module `files`: tenant settings `files.allowed_types` and `files.max_bytes` narrow, for one tenant, the media types
  and the largest file accepted in uploads, within `AUTOXIDE_FILES_ALLOWED_TYPES` and `AUTOXIDE_FILES_MAX_BYTES`.
- Module `files` declares its retention periods in the retention register: uploaded files (until deleted, trash
  period `AUTOXIDE_TRASH_RETENTION_DAYS`), upload sessions (`AUTOXIDE_FILES_UPLOAD_HOURS` plus one week for finished
  rows) and public share links.
- Module `files`: S3 credentials from the standard AWS sources besides static keys and EC2 instance roles:
  `AWS_SESSION_TOKEN` with temporary keys, web identity (`AWS_WEB_IDENTITY_TOKEN_FILE` + `AWS_ROLE_ARN`, as set by EKS
  IAM roles for service accounts) and container credentials (`AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` on ECS,
  `AWS_CONTAINER_CREDENTIALS_FULL_URI` + `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE` with EKS Pod Identity).
- Backups record the SHA-256 of `database.sqlite` and of every stored file in `backup.json` (manual, `--all` and
  scheduled backups alike). `autoxide backup verify <dir>` checks a backup without a database or configuration and
  names the first missing, extra or damaged file; `autoxide restore` runs the same check before it touches the target,
  so a copy damaged in storage or in transit is refused instead of restored. Backups made before this release are
  checked for their file count and size only.
- Kernel events: `Delivered::origin` carries the request that recorded an event (`RequestOrigin`: request id, client
  IP address and source port, resolved with the trusted proxy settings); events recorded outside a request (jobs,
  CLI commands, event handlers) have none. Every `<module>_events` table gets three nullable columns (`request_id`,
  `client_ip`, `client_port`) through the kernel helper upgrade `h0002_events_request_origin`, applied by
  `autoxide migrate` to modules of other repositories too.
- Kernel events: `EventInfo::hashed(&["after.email"])` names payload fields a long-term store (the audit log) keeps only
  as a hash; listed as `hashed` in `docs/events.json`.
- HTTP: `AUTOXIDE_HTTP_CLIENT_IP_HEADER=Forwarded` (RFC 7239) now works: the client address and source port come from the
  chosen element's `for=` value. A client-sent `x-request-id` longer than 64 characters (before: 128) is replaced by a
  new id, so logs and events carry the same id.
- Kernel `db`: `Col::exists_in(sub, inner)` filters by a correlated `EXISTS` subquery, with the same tenant rule as
  `in_sub`; use it for one page of a keyset list filtered by a subquery that matches many rows.
- Kernel: `EnqueueOptions::unique_aliases` — other spellings of a job's dedupe key that also count as taken, e.g. the
  key made with a root key since rotated, so work queued before a rotation is not queued again after it.
- MCP tools for the kernel endpoints that had none: tenants (`kernel.create_tenant`, `kernel.update_tenant`,
  `kernel.erase_tenant`), a tenant's settings (`kernel.list_settings_of_tenant`, `kernel.set_setting_of_tenant`,
  `kernel.delete_setting_of_tenant`), `kernel.list_placements`, `kernel.list_placement_migrations`, tenant exports
  (`kernel.list_tenant_exports`, `kernel.create_tenant_export_link` to get the file), splits and merges
  (`kernel.relocate_tenant`, `kernel.get_relocation`, `kernel.request_relocation`, `kernel.get_relocation_request`),
  `kernel.remove_tenant_domain`, `kernel.delete_sandbox` and `kernel.download_import_template`. They call the same
  services with the same permissions as REST; the destructive ones wait for a person's approval when an AI agent calls
  them. The record-sharing tools (`kernel.list_share_kinds`, `kernel.list_shares`, `kernel.share_record`,
  `kernel.revoke_share`) are now always listed with the sharing routes.
- Creating a download link for a tenant's data export (`POST /api/v1/kernel/tenants/{id}/exports/{export_id}/link`,
  `kernel.create_tenant_export_link`) now waits for a person's approval when an AI agent calls it, and the link is never
  cached.
- Kernel: `OrgSetting::renamed_from(old, convert)` declares that a per-node setting was renamed and how a value stored
  under the old key converts; `OrgSettingCatalog::renamed` lists them for the store of setting values.
- `OTEL_RESOURCE_ATTRIBUTES` (standard OpenTelemetry variable) adds attributes such as
  `deployment.environment.name=prod` to the resource of every exported trace, metric and log. It is read with the rest
  of the configuration: a bad value is reported at start, and a value in the configuration file works too.
- Kernel: `AUTOXIDE_DATABASE_STATEMENT_TIMEOUT_SECONDS` (default 60, `0` turns it off) makes PostgreSQL stop a
  statement that runs longer, and end a session left idle inside a transaction that long: a request cancelled by its
  timeout no longer leaves its statement running and holding locks. Migrations, snapshots, backups and tenant copies,
  moves and exports lift it for their own transaction. SQLite ignores it.
- Kernel (experimental tier): `Principal::access_on` tells how the caller reads one shareable record —
  `RecordAccess::Scope` (their own permissions reach its unit), `RecordAccess::Share` (only because it is shared with
  them or with their API key) or `None` — from the same decision as `check_on`, so a module can treat readers the
  owner shared a record with differently, e.g. not hide fields from them.
  `Principal::access_on_many` answers the same for a page of records with one query for their shares.
- Kernel (unstable): `SettingSystem::guard` lets a module check a tenant-level setting change against the tenant's
  data (REST, platform staff and MCP), inside the write transaction, and refuse it with its own error.
- Kernel (unstable): `ShareTarget::targets` returns the unit and owner of many records at once. The offline sync feed
  uses it for callers with a unit fence; override it with one query (the default asks `target` per record).
- Kernel: `Manifest::unexported_tables` lets a module leave its own tables out of the tenant data export entirely, for
  data the tenant's own administrators must not read.
- Module `mail`: `AUTOXIDE_MAIL_RETURN_PATH` sets the envelope sender (`Return-Path`) of mail sent through
  `AUTOXIDE_MAIL_SMTP_URL`, so delivery reports go to a mailbox your bounce connector reads.
- Module `mail`: MCP tool `mail.record_mail_feedback` records a provider's hard bounce or spam complaint about a
  recipient, like `POST /api/v1/mail/feedback` (same permission `mail.feedback.write`).
- Module `mail`: the `Message-ID` of a sent mail names its tenant and mail, and provider feedback can name it
  (`message_id` in `POST /api/v1/mail/feedback` and `Feedback::message_id`): the bounce or complaint then reaches
  exactly that mail of that tenant; one naming another tenant is refused (`404 mail.message_not_found`) and records
  nothing. A connector of the server's own SMTP provider, shared by every tenant, calls the new
  `MailFeedback::record_for_message`, which finds the tenant from the `Message-ID` and records nothing when it cannot.
- Kernel: an MCP tool can need several permissions at once with `Tool::also_requires(permission)`, on top of the
  permission that opens it (`requires` / `or_requires`). Without every one the tool is not listed in `tools/list` and
  a call is refused (`permission_denied`, or `step_up_required` like REST). `docs/mcp-tools.json` and the module
  catalog show them as `also_requires`. Calling `Tool::requires` twice with different permissions is now a
  declaration error when the modules start (the second used to replace the first silently).
- Module `notifications`: a notification to a user now reaches them by SMS on the `sms` channel, at the verified phone
  number module `auth` keeps for the account (an unverified number, none, a disabled account or `auth` turned off:
  `no_address`). The number is checked again right before sending, so a number removed or changed while the message
  waited is not used.
- Module `notifications`: a data subject, or the parent or guardian who made the request, is told when a request about their data is extended, carried
  out or refused (`privacy.request_outcome`), and holders of `privacy.dossiers.manage` are reminded of impact assessment
  dossier update deadlines (`privacy.dossier_deadline`).
- Module `notifications`: email of a kind people may turn off carries a one-click unsubscribe (RFC 8058
  `List-Unsubscribe` + `List-Unsubscribe-Post`); the mailbox POSTs `/api/v1/notifications/public/unsubscribe/{token}`,
  which turns that kind's email off for that person. Needs an `https://` `AUTOXIDE_HTTP_PUBLIC_URL`.
- Module `notifications`: `AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE` reads phone numbers in national form.
- Alert rules `AutoxideDown` (a server does not answer the metrics scrape) and `AutoxideNoWorker` (no process exports the
  job backlog gauges, so no worker runs jobs and events), with a "Server down or no worker" section in the runbook.
- JSON logs written inside an exported OpenTelemetry span start with `trace_id` and `span_id`, so a log line joins its trace without `AUTOXIDE_OTEL_LOGS`.
- OTLP traces, metrics and logs carry `service.instance.id` (a new UUIDv7 per process), so several pods no longer overwrite each other's metric series.
- `/metrics` has `autoxide_build_info{version}`, `process_start_time_seconds` and, on Linux, `process_resident_memory_bytes`,
  `process_virtual_memory_bytes`, `process_cpu_seconds_total`, `process_open_fds` and `process_max_fds`.
- `autoxide upgrade --keep N` deletes all but the newest `N` `upgrade-…` backups in `backups/` after a successful upgrade; `compose.yml` uses `--keep 3`.
- `autoxide upgrade` warns when the database is empty (a new install) but `backups/` already holds backups of earlier upgrades, for example after a PostgreSQL major version change.
- `compose.yml` and `deploy/kubernetes/autoxide.yaml` turn the metrics port on; the Kubernetes sample adds a `PodDisruptionBudget`, a read-only root filesystem and a NetworkPolicy rule for Prometheus; `deploy/prometheus/scrape-config.example.yml` is a sample scrape configuration.
- `cargo autoxide new` downloads the `Cargo.lock` of its release tag (with `curl`) and runs `cargo update --workspace`, so a new repository starts from the library versions the release was tested with.
- Module `organizations`: `GET /api/v1/organizations/units?under=<id>` (and `under` on tool `organizations.list_units`)
  lists every unit anywhere below a unit, at every depth, within the caller's read scope.
- Module `organizations`: per-unit setting values saved under a setting's old name (`OrgSetting::renamed_from`) are read
  under the new name at once and moved by the hourly job `organizations.move_renamed_settings`; a value already set
  under the new name is kept, and a value that does not convert stays under the old name with a warning in the log.
  Migration `m0004_jobs` adds the module's job table.
- Module `organizations`: a unit can have a postal address (`address` on `POST /api/v1/organizations/units` and
  `PATCH …/units/{id}`, `remove_address: true` to remove it, same on the MCP tools), checked against the official
  administrative units of the `address` module; without that module the server answers
  `422 organizations.address_unsupported`. Migration `m0003_unit_address`.
- `OTEL_EXPORTER_OTLP_ENDPOINT` accepts an `https://` collector address; its certificate is checked against the
  operating system's trust store.
- Module `privacy`: staff can confirm the email address left with a data subject request for its owner, with a
  reason (`POST /api/v1/privacy/requests/{id}/contact/confirm`, MCP tool `confirm_privacy_request_contact`,
  `privacy.requests.manage`; an AI agent's call waits for approval). News of the request, including an extension or
  closing told before, is then mailed there. Requests now show `contact_status` (`pending`, `confirmed`, `on_record`)
  with when and by whom it was confirmed; the address itself is never returned.
- Module `privacy`: confirming a request's email address, by its owner through the mailed link or by staff, now
  emits `privacy.request_updated` (with `contact_status`, never the address or the reason). Your own requests
  (`/api/v1/privacy/me/requests`) show `contact_status` but never who confirmed it for you or why.
- Module `privacy`: each purpose's notice states its legal basis (`legal_basis`: `consent`, or a case where Law
  91/2025/QH15 Article 19 needs no consent, with `basis_detail`); a purpose not resting on consent takes no consent and
  `has_consent` answers whether processing may go on. The list is `legal_bases` in `GET /api/v1/privacy/rules`, and
  impact dossiers are prefilled with each purpose's basis.
- Module `privacy`: refusing a `delete`, `withdraw_consent`, `restrict` or `object` request needs a `refusal_basis`.
- Module `privacy`: a filed impact assessment gets `update_due_at` when a purpose is declared (next six-month mark)
  or the data protection contact changes (10 days), with reminder event `privacy.dossier_deadline`.
- Module `privacy`: a breach records the report confirming it (`confirmation_reference`, `confirmed_at`), required
  before closing; closed breach records are deleted five years after closing (retention `privacy.breaches`).
- Module `privacy`: `Consents::has_consent_many` answers `has_consent` for many users with a few queries per thousand.
- Module `privacy`: a request can carry `contact_email` (REST and MCP) so a person without an account, or a parent or
  guardian, is told when it is extended or closed; the address is kept for 24 hours after the request closes, never
  returned or put in an event. New `autoxide_privacy::api::OutcomeRecipients` and `api::request_outcome` for modules that
  send the notice.
- Module `privacy`: staff can record that an adult has a legal representative (`PUT /api/v1/privacy/subjects/{id}/representative`,
  MCP `set_subject_representative`); while recorded, only the representative's consent counts and requests are made by them.
- Module `privacy`: anyone can read the notice in use of a purpose without signing in (`GET /api/v1/privacy/notices/{key}`:
  text, version, sensitive flag only); other modules read it with `SubjectConsents::current_notice`.
- Module `privacy`: the staff list of data subject requests (`GET /api/v1/privacy/requests`, MCP `list_requests`)
  filters by `kind`, `assignee_id` and `due_before` (open requests overdue or soon due) and sorts by deadline
  (`sort=due`).
- Module `privacy`: event `privacy.request_outcome` tells a sending module that a data subject must be told their
  request was extended or closed; the status page of a request link (`POST /api/v1/privacy/subject-requests/status`)
  shows the extension reason and the outcome written for the person.
- Module `privacy`: a user gives their own birth date once at `PUT /api/v1/privacy/me/birth-date`; another module
  records one with `SubjectConsents::record_birth_date`.
- Module `privacy`: `GET /api/v1/privacy/purposes/{id}/notices/{version}` reads one notice version.
- Module `privacy`: a person without an account sees where their requests stand with the token of their request link
  (`POST /api/v1/privacy/subject-requests/status`: kind, status and dates only), and asks for a new link by email
  (`POST /api/v1/privacy/subject-requests/links`, always `202`; the address is looked up by a background job and the
  mail sent by `notifications`, kinds `notifications.privacy_request_link` / `notifications.privacy_request_token`).
  New tenant setting `privacy.link.subject_request`, event `privacy.request_link_requested`, trait
  `api::RequestLinks`, migration `m0009_request_links`.
- Tenant merge: a module can map rows of the merged tenant onto rows the receiving tenant already has
  (`Relocation::merge_remap` with a `MergeRemap` hook, unstable), so two independent tenants that both hold a built-in row
  under the same unique name can merge. The map is one-to-one. A mapped row and the rows that follow it are not copied,
  references to it are pointed to the receiving tenant's row, and the plan warns `relocation_merge_remap` instead of
  listing a `unique` conflict; a rewritten reference that collides at the receiving tenant is a `unique` conflict. A
  mapping onto a row the receiving tenant does not have (`tenancy.relocation_remap_missing`) or one that breaks the
  contract (a `tenancy.relocation_remap_*` code naming the broken rule) refuses the run.
- Request log: each row records how the caller entered the tenant (`access`: `direct`, `delegation`, `support`;
  `access_id`: the delegation or support grant) and the "view as" session (`view_session_id`). Filter
  `GET /api/v1/kernel/devtools/requests` and the MCP tool `kernel.request_log` by `access_id` or `view_session_id`
  to see every call made under one support grant or one session; calls under a delegation, a support grant or a
  "view as" session are logged even when `AUTOXIDE_REQUEST_LOG_READS` skips successful reads.
- Authenticated responses in a "view as" session carry `Autoxide-View-As: <session id>` (exposed to browsers by
  CORS) once the authenticating module names the session (`Principal::in_view_session`).
- `ShareKind::guarded_by(permission)` (experimental tier): sharing a record the caller does not own, or choosing it for an
  API key "for selected records only", needs that extra permission (403 `kernel.share_guard_missing`); the owner always may.
  Sample module `notes` uses it with `notes.read_personal`.
- Metric `kernel_event_stream_frames_queued_total`: counts frames placed in an event-stream connection's send buffer
  (events, `reset`, `closed`), useful next to `kernel_event_streams_too_slow_total` to see slow clients.
- Module `webhooks`: a receiver answering `429` or `503` with `Retry-After` (seconds or an HTTP date, at most one hour)
  holds every delivery to that endpoint until then; a `410 Gone` turns the endpoint off at once (`paused_reason`
  `endpoint_gone`, event `webhooks.endpoint_paused`) instead of retrying for a day and a half.
- Module `webhooks`: an endpoint can subscribe to `<module>.*` (for example `auth.*`): every event of that module,
  including events added later, with the same permission checks as naming each event.
- Module `webhooks`: the MCP tool `webhooks.list_deliveries` is now paired with `GET /api/v1/webhooks/deliveries` (and
  `GET /api/v1/webhooks/{id}/deliveries` through `endpoint_id`).

### Changed

- Module `audit`: audit entries are keyed by (`tenant_id`, `id`) (migration `m0006_entry_tenant_key`; see the
  upgrade note for how long it takes). A branch split off with its audit history can now be merged into another
  tenant on the same database as the original tenant without losing entries. A checkpoint file that is not valid JSON,
  or a different checkpoint for the same sequence, answers `409 audit.chain_broken` instead of `503`.
- Module `audit`: deleting a tenant for good no longer deletes its audit log. The entries are kept
  (`Manifest::retained_tables`) with their before / after values and payload details erased right away (how the actor
  entered the tenant is kept), and
  the daily `audit.purge` job removes them once they are older than `AUTOXIDE_AUDIT_RETENTION_MONTHS`
  (Vietnam's Decree 333/2026/ND-CP requires keeping system logs for 12 months). The `audit.chain`
  doctor check skips the chains of deleted tenants, whose erased details no longer verify in full.
- Audit: checking a tenant's chain looks up the proofs of removed data batch by batch (only the subjects of the entries
  in the batch) instead of loading every proof of the tenant; a new index on `audit_forgotten` (`tenant_id`, `key_id`,
  `subject`, migration `m0007_forgotten_key_index`) lets a chain key rotation hand its proofs over without reading them
  all. `audit.clear_unkeyed_hashes` keeps going while the chain keys change under it (rotations in a row), up to five
  rounds, then reports the tenant as not finished instead of as a broken chain.
- Module `audit`: the `from` / `to` filters of `GET /api/v1/audit` (and the export and MCP tool) find the range on the
  `(tenant_id, id)` index, so a wide range with `limit=50` reads one page instead of sorting the whole range; migration
  `m0003_drop_occurred_index` drops the unused `audit_entry_occurred_idx`.
- Module `audit`: checking the hash chain runs as job `audit.verify_chain` instead of inside the request.
  `POST /api/v1/audit/verification` (tool `audit.verify_chain`) queues a check and answers `202` with the previous
  result and `pending: true`; `GET /api/v1/audit/verification` (new tool `audit.get_verification`) returns the latest
  result (`intact`, `broken` or `unchecked`, `checked_at`, `pending`). Results are kept signed in the new table
  `audit_verification` (migration `m0004_verification`).
- Module `auth`: OAuth dynamic client registration (`POST /api/v1/auth/oauth/register`, deprecated by MCP
  2026-07-28) is now off by default; MCP clients use client metadata documents. Set
  `AUTOXIDE_AUTH_OAUTH_DYNAMIC_REGISTRATION=true` for clients that still need it.
- `autoxide demo`: the administrator it creates has two-step sign-in on (the built-in `admin` role requires it); the
  banner prints the TOTP secret, an `otpauth://` URI for an authenticator app and an `oathtool` command for the code.
- `PUT /api/v1/auth/users/{id}/memberships` (and the MCP tool) keeps the conditions a membership already has when `conditions` is left out; send `null` to remove them.
- Security alert mails to people who never chose a language now use the tenant's `organizations.language` (root unit), falling back to English.
- Module `auth`: `AUTOXIDE_AUTH_TOKEN_SECRET` is now optional. When unset, access tokens are signed with a key
  derived from `AUTOXIDE_SECRET_KEY` (or the key the server keeps in its database) instead of a random key made
  at startup, so every server of a deployment accepts the others' tokens and restarts sign nobody out.
- `cargo autoxide new`: when the release's `Cargo.lock` cannot be downloaded (for example `curl` is not installed),
  the warning now says what that means (libraries resolve to their newest versions, not the tested ones) and the
  exact URL to download by hand, where to save it and the command to run after.
- `cargo autoxide check` now also runs `permission-prefix`, `migration-legacy`, `unstable-feature`, `raw-database`, `raw-sql` (a reason as `// raw-sql: …`), `wrapped-paths`, `record-registered`, `metric-labels`, `address-key`, `permission-first`, `scoped-check` and `file-length`, with the same code as `cargo xtask check`; `docs/MODULE_GUIDE.md` lists which rules apply to a module in its own repository and why the others do not. The generated repository gains a release profile with `overflow-checks`, a `Dockerfile`, and CI that installs and runs `cargo autoxide check`; the guide has a section on deploying a server with your module.
- Kernel: the error code of background work whose person can no longer act (account deleted or locked, entered
  from another tenant) is now `actor_revoked` (constant `ACTOR_REVOKED`), no longer `access_revoked`, which read like
  the event `auth.access_revoked`. Work that writes as a person, started from a sign-in session, also fails with it
  once that session ended, when the authenticator answers the new `Authenticator::session_active`.
- Kernel: every retention clean-up (finished jobs, tracked job runs, the request log, change rows, one-time tokens,
  limiter keys) deletes in batches of 1 000 rows through one kernel function; the kernel's own clean-ups commit each
  batch on its own, so a first clean-up after a long pause no longer holds SQLite's single writer for one huge
  statement.
- Kernel events: the retention clean-up of `<module>_events` and of the per-subscriber retry table deletes at most 1,000
  rows per statement, so the first clean-up after a long pause does not hold SQLite's single writer.
- Kernel events: the contract of `Subscription` and `StartContext::subscribe` now states that delivery is unordered as
  well as at-least-once: a later event can reach a handler before an earlier one (a failed delivery is retried alone).
- Kernel: the job worker finds the tenants with due jobs by jumping along the tenant index instead of reading every
  due job, so a large backlog of one tenant no longer slows each claim round (Postgres, 100 000 due jobs: 19 ms →
  0.3 ms per round).
- Kernel: `Principal::access_on_many` checks a whole page with a fixed number of queries (at most four), whatever the
  units and owners of its records (a 100-row page over 60 units: up to 215 queries before).
- Bulk import writes batches of 200 rows (was 50) and checks the person who started it again before each batch:
  about 40% faster on 100 000 rows; someone whose access is revoked mid-run gets at most 200 more rows written.
- `Principal::access_on` / `access_on_many` answer `Share` when a record is shared with the caller even if their own
  scope also reaches it; module `notes` therefore shows a shared note in full to a reader who also reaches it by scope.
- SQLite: the job worker runs `PRAGMA optimize` once an hour, so tables that grew while the server runs get planner
  statistics (the shared-records list subquery on 165 000 shares: 27.8 ms → 4.9 ms).
- Kernel: `Idempotency-Key` also accepts the quoted Structured Field string form of the IETF draft
  (`Idempotency-Key: "abc"`), the same key as `abc`; a malformed quoted value is `400 idempotency_key_invalid`.
- `AUTOXIDE_LOG_LEVEL` takes comma-separated directives, a default level plus `target=level` for chosen crates or
  modules (`info,autoxide_notes=debug,hyper=warn`), so one module can be logged in detail without the debug output of
  the HTTP and TLS libraries; `off` is accepted as a level. A value that does not parse stops the server at start with
  an error naming the bad directive. See `docs/OPERATIONS.md#logs`.
- Kernel: `Sealer::open` returns `secret::Plaintext` (wiped from memory when dropped, read through `Deref` as `&[u8]`
  or `as_bytes()`) instead of `zeroize::Zeroizing<Vec<u8>>`, so the `zeroize` library is no longer part of the
  stable API.
- Kernel: every page of an offline-sync change feed carries `pagination.resume_cursor`, also an empty page; keep it for
  the next sync. A first call without `cursor` now also returns deletion marks for records whose share to you ended
  within the retention period (except its oldest hour, which the list you just loaded already reflects), so a share
  that ends between loading the list and the first sync still reaches the device. The feed reads ended shares through
  an index per recipient.
- Missing, retired or unreadable keys answer `500` instead of `503`, with the same codes
  (`kernel.key_store_not_configured`, `kernel.tenant_key_not_initialized`, `db.tenant_key_missing`,
  `kernel.data_key_unreadable`, `kernel.secret_key_required`, `kernel.secret_key_retired`): they are server
  configuration or data faults an operator must fix, not temporary outages that a retry clears. MCP answers a server
  error that has a stable code of its own with that code, as REST does.
- Module `mail`: a mail that hits a temporary error is retried for about 2 to 4.5 days (120 attempts) instead of
  about 17 minutes, so an SMTP relay that is down for hours no longer loses mail.
- Module `mail`: every mail carries `Auto-Submitted: auto-generated` (RFC 3834).
- Module `mail`: event `mail.delivery_failed` carries `message_id` (the mail log row) and `user_id` instead of the
  recipient address `to`.
- Module `mail`: `autoxide doctor` warns when `AUTOXIDE_MAIL_FROM` is on a `localhost` domain or the SMTP server is
  reached without encryption.
- Truncating a timestamp before 1970 (`Timestamp::truncate_to`) now goes to the earlier instant, like Postgres
  `date_trunc`: `1969-12-31T23:59:59.999999999Z` to microseconds is `1969-12-31T23:59:59.999999Z`, no longer
  `1970-01-01T00:00:00Z`. This comes with `jiff` 1.1.1.
- Sample module `notes` (the template of `cargo xtask new-module`): one migration creates every table and index in
  their final shape, so a generated module starts without a repair migration or hand-written SQL. New setting
  `AUTOXIDE_NOTES_BODY_MAX_CHARS` (1 to 10000, default 10000) lowers the longest text of a note.
  A development database that already ran the old three `notes` migrations must be recreated.
- Sample module `notes`: the title and text of a note are personal data (`x-data-class`). New permission `notes.read_personal`:
  without it, other people's notes reached through a scope wider than `own` are masked (`•••`); your own notes and notes
  shared with you are never masked. Without it, searching or sorting by title covers only your own notes when your `notes.read`
  reaches beyond `own`, and `GET /notes/{id}/stats` of someone else's note is refused.
- Module `notifications`: `POST /api/v1/notifications/messages/group` and the MCP tool `send_group_notification` no
  longer return `recipients`; the answer is only `queued`. The group counts grants inherited from units above, so the
  number told a sender holding `notifications.send_group` only at a lower unit how many people hold a permission
  outside their scope (e.g. the tenant's admins). `notifications.group_too_large` no longer gives the group's size, only
  the limit. With `notifications.messages.read`, find the messages in the send log by `kind`.
- Module `notifications`: each person has at most 10 web push subscriptions and 10 mobile device tokens; registering
  one more removes the one unused longest (event `notifications.push_subscription_removed`, reason `limit`). Push now
  reaches every registered device instead of 20 arbitrary ones.
- Module `notifications`: phone numbers without `+` or `00` are no longer read as Vietnamese numbers unless
  `AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE` is set.
- Module `organizations`: archiving a unit that still has child units not archived answers
  `409 organizations.unit_has_children`, and reactivating a unit under an archived parent answers
  `409 organizations.parent_archived`, so no active unit sits (and counts against the unit limit) under an archived one.
- OTLP export: each send times out after 10 seconds and redirects are not followed; `OTEL_EXPORTER_OTLP_TIMEOUT`
  and the per-signal timeout variables no longer have an effect. `OTEL_EXPORTER_OTLP_ENDPOINT` is checked more
  strictly at start: an address with a user, query, fragment or a `/v1/<signal>` path is refused with a message that
  says what to fix.
- Module `privacy`: email addresses of data subjects, request contacts and request-link asks follow the server's one
  email rule (as accounts, mail and notifications do): an address it refuses is a validation error with code `email`,
  `email_mixed_scripts` or `email_confusable` (it was `format` for subjects). A subject registered earlier with an
  address the rule now refuses keeps its id but can no longer be found or registered by that address.
- `RelocateTable::copy_into` (experimental) no longer receives the kernel's target transaction: it runs after the
  kernel's own tables are committed, writes in batches through `RelocationContext::begin_target` (one short
  transaction each) and must be re-runnable; `before_copy` is removed. A new read-only `RelocateTable::check` runs before the kernel
  writes anything at the target, so a run refused there (for example a tampered audit chain) leaves the receiving
  tenant untouched. The `audit` module copies a tenant's audit log
  this way on a split / merge, so a large log no longer holds one long transaction, and a run that fails midway
  continues without copying an entry twice.
- Tenant merge: a merge that would leave the receiving tenant above `AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS` webhook endpoints
  (`webhooks.merge_endpoint_cap`) or above its plan's `webhooks.endpoints` (`webhooks.merge_endpoint_limit`) is refused,
  with how many to delete in the message: the dry run lists it as a
  blocking reason, the start refuses, and an endpoint created after the plan stops the run at the end of the freeze
  step, before anything is copied (the tenants are served again). Before, every endpoint of the merged tenant moved
  over whatever the cap. The check holds while the `webhooks` module is turned off too.
- Tenant split / merge: the plan usage of the receiving tenant is counted again from its records right after the
  switch, and a split's source tenant once its moved rows are cleaned (before, it stayed at the old count until the
  plan upkeep job ran).
- Tenant split / merge: work of turned-off modules marked failed by a run that then fails at the freeze step waits again
  for its module.
- Tenant split: the dry run counts the audit entries that go by subject in the database (one row per distinct
  subject) instead of reading every entry's subject: measured on 1 million entries, 4.0 s → 1.05 s on SQLite and
  1.35 s → 0.47 s on PostgreSQL.
- Kernel (unstable): a module can refuse a whole split / merge run with a `RelocationCheck` contributed in `start`, or
  registered in `Module::dormant` with `DormantContext::relocation_check` while it is turned off;
  `Entitlements::recount` lets a usage provider count again after a run.
- Tenant merge: `tenancy.relocation_remap_invalid` is replaced by one code per broken rule of a module's merge remap
  (`tenancy.relocation_remap_not_one_to_one`, `…_too_many`, `…_unknown_rows`, `…_onto_kept`, `…_not_copied`,
  `…_retained`, `…_referenced_by`, `…_column_not_copied`, `…_column_not_uuid`, `…_column_sealed`, `…_column_twice`),
  so every message is translated whole.
- `tenant_move_busy` names the work still held by a worker for a tenant being moved, split or merged (it said "the old
  placement", wrong for a split or merge).
- `autoxide secrets reseal` now encrypts again, in batches and in every database, every column a module declares
  sealed (`Relocation::sealed`, also on tables that stay on split / merge) and the placement connection URLs; modules
  no longer declare a `reseal_secrets` task. It then reports, for each key of `AUTOXIDE_SECRET_KEY_PREVIOUS`, whether
  a stored value still needs it. A value no configured key opens stops it with `kernel.reseal_unknown_key` or
  `kernel.reseal_unreadable`, naming the table, column and row.
- `autoxide secrets reseal` and `autoxide keys rotate-kek` no longer remove the root key generated earlier in the
  database: run `autoxide secrets remove-generated-key` once keyed hashes, unsubscribe links, provider webhook URLs and
  signed links made with it may stop matching (the command lists them). `reseal` is refused while a tenant move, split
  or merge runs.
- After `autoxide secrets reseal` succeeds, every old root key is marked retired: a server started with a retired key
  as `AUTOXIDE_SECRET_KEY` refuses to start, and other commands refuse to use it (`kernel.secret_key_retired`); old
  keys in `AUTOXIDE_SECRET_KEY_PREVIOUS` still open what they encrypted. To return to a retired key on purpose, run
  `autoxide secrets reinstate-key` with it, then `autoxide secrets reseal`.
- Rust API for modules: every public item of `autoxide-kernel` and `autoxide-testkit` is now either stable (listed in
  `docs/COMPATIBILITY.md`) or behind a feature. Newly stable: retention (`privacy::RetentionPolicy`, `DataCategory`,
  `Keep`), masking (`privacy::mask_*`, `MASK`, `SensitiveReads`, `version::Masked`), `pagination::{PageRequest,
  Pagination, Order, MAX_LIMIT, page_of, text_key_cursor}`, `response::{Accepted, AcceptedAt}`, `secret::{Sealer,
  is_sealed}`, `time::{TimeOfDay, Precision, TimeUnit, ParseError}`, `graphql::Relation`, `database::Database`, and in
  the test kit the MCP client (`mcp::McpClient` and its types), `FakeTenantSettings`, the leak and schema checks and
  the OpenAPI snapshot.
- Moved paths: `autoxide_kernel::tls` → `unstable::tls`; `telemetry::propagate` → `unstable::telemetry::propagate`;
  `privacy::{PersonalDataExport, RetentionCatalog}` → `unstable::privacy`; `response::WithStatus` and
  `response::problem_type` → `unstable::response`; `graphql::GraphqlSetup` → `unstable::graphql`;
  `database::is_transient` → `unstable::db::is_transient`. `Database` methods other than `backend()`, and
  `DatabaseError`, are internal (feature `host`).
- Test kit: `FakeMailer`, `FakeProviderServer` (`ProviderRequest`, `Reply`), `FakeDns`, `MemoryStorage`,
  `MemoryIdempotencyStore`, the S3 settings, `thread_subscriber`, `check_text_snapshot`, `http::Client`,
  `McpClient::new` / `legacy` and the template-database helpers now need the test kit feature `unstable`.
- Also no longer public in the default build: `pagination::text_key_cursor` → `unstable::pagination::text_key_cursor`
  (and `PageRequest::text_key_after` needs the kernel feature `unstable`); `pagination::SortValue`;
  `database::{sqlite_file_has_no_tables, statement_scope, in_statement_scope}` and `telemetry::trust_caller_trace` →
  internal (`host`); test kit `TEST_API_COVERAGE`, `record_response` (feature `unstable`), `mcp::MODERN_VERSION`;
  `mcp::LEGACY_VERSION` removed. `privacy::Keep` is now `#[non_exhaustive]`.
- Kernel: the runtime tenant guard accepts more valid hand-written SQL: `INSERT … WITH … SELECT`,
  `tenant_id = ($1)`, Postgres `tenant_id = CAST($1 AS uuid)`, SQLite `==` and `COLLATE BINARY | NOCASE | RTRIM`,
  Postgres `TABLESAMPLE`, SQLite `INDEXED BY` / `NOT INDEXED`, `ONLY (t) n`, a tenant table inside the brackets of a
  `FROM` item with no alias after them (`FROM (a n JOIN b g ON …)`), quoted names equal to keywords
  (`FROM t "order"`), and Postgres `FOR UPDATE | SHARE OF <table>`. A column named like a keyword must be quoted where
  the guard cannot tell keyword from name (Postgres `set` outside `UPDATE … SET`).
- Kernel: the runtime tenant guard accepts more valid hand-written SQL: `RIGHT JOIN` whose left side is one table (its
  `ON` filters that table), `FULL JOIN` filtered in `WHERE`, `HAVING x.tenant_id = ?` with `GROUP BY x.tenant_id`, and
  `t.tenant_id = excluded.tenant_id` in an upsert's `DO UPDATE … WHERE`.
- Module `webhooks`: every tenant keeps at most `AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS` endpoints (default 1000, at most
  10000), with or without a plan; past it, creating one answers `403 webhooks.endpoint_cap_reached`. An event now writes
  the deliveries of all its endpoints in one transaction per 100 endpoints instead of one per endpoint.

### Removed

- Kernel: sweeping every tenant has one way, `sweep_all_tenants(&REASON)?` with a `CrossTenant` the module declares in
  `Manifest::cross_tenant`. Removed `ControlPlane::all_tenants(&str)`, `ControlPlane::all_tenants_in` and
  `JobContext::all_tenants(&str)` (free-text reason); `unstable::throttle::Throttle::purge` no longer accepts a raw
  `Database` (pass the write transaction of a sweep); `unstable::tenancy::DatabaseRegistry::all_tenants` is gone
  (modules use `TenantDirectory::every_tenant` with a declared reason). `cargo xtask check` (rule `cross-tenant`)
  refuses the old calls.
- Kernel `db`: `Col::contains` and `Col::starts_with`, which lowercased in SQL and so gave different results on
  SQLite and Postgres for non-ASCII letters. Store the column folded (`search::fold`) when writing and filter it
  with `contains_verbatim(&fold(text))` / `starts_with_verbatim(&fold(text))`.

### Fixed

- Module `address`: the `ETag` of the public list endpoints now changes when a list takes effect, not only when one is
  imported (it combines the list in force on the `as_of` day with the latest imported list), so a cached copy gets 200
  instead of 304 on the effective date. With the default `as_of`, `Cache-Control: max-age` is cut at midnight in Vietnam.
- Module `address`: when the list of administrative units cannot be read, `POST /api/v1/address/validate` (and tool
  `address.validate_address`) answers `503 address.unavailable` with `Retry-After` instead of a `422` field error.
  `AdministrativeUnits::validate` now returns `Result<Result<Address, Vec<FieldError>>, Error>`: field errors inside,
  server problems outside.
- Module `audit`: a tenant split or merge reads the source audit log in batches of 1000 rows and plans a merge with
  one count query, instead of loading every row of the tenant into memory.
- Audit: when an audit chain key or checkpoint key row was edited by hand in the database (so it no longer opens), the
  chain check (`autoxide doctor`, the verification job, `GET /api/v1/audit/verification`) reports the chain as `broken`
  with that reason instead of failing with an internal error; the verification job stores that result even when it
  cannot sign it. The kernel reports a data key that does not open with the stable code `kernel.data_key_unreadable`.
- Module `audit`: deleting a tenant whose audit log does not verify (a changed entry, a cut-back chain, a changed
  outside checkpoint) now answers `409 audit.chain_broken` with what the operator must check, instead of
  `500 internal_error`; an audit checkpoint store that cannot be read or written answers `503 audit.anchor_unavailable`.
  Nothing is deleted in either case.
- A person entering a child tenant through a delegation whose role requires two-step sign-in they have not set up now gets 403 `mfa_enrollment_required` (as in their home tenant) instead of `permission_denied`.
- Module `auth`: the member count the plan usage reconciliation reads now reads the latest commit, so a lagging read
  replica no longer under-counts seats right after a tenant merge or a role change.
- Module `auth`: listing the members of a unit (`PermissionHolders::members`, used to notify every member of a unit)
  no longer slows down page after page on a unit with many members: walking 100 000 members at the root took 83 s on
  SQLite and now takes about 3.4 s (Postgres: up to 8.7 s, now about 2 s); small units stay fast.
- Merging a tenant into another is refused (409 `auth.merge_service_account_cap`) when the receiving tenant would end up with more than 50 service accounts; the plan says how many to delete.
- Module `auth`: `GET /me` computes `mfa_required` for the tenant being entered (through a delegation: the delegated
  roles and `auth.require_mfa` of either tenant), and each row of `GET /me/tenants` has `mfa_required`, so a client
  sees which tenants wait for two-step sign-in.
- Module `auth`: a database error (or an account deleted meanwhile) between counting a phone verification code against
  the rate limits and sending the SMS no longer uses up the account, number, tenant, and server-wide limits: no SMS
  left, so every counted send is given back.
- `auth.revoked_refresh_token_used` is recorded at most once an hour per session: sending an ended session's refresh token again and again no longer adds an event each time.
- Module `auth`: security alert mails an attacker can trigger repeatedly (refresh token reused, ended session
  continued, OAuth refresh token reused) are limited to one per kind per person per hour counted from the last mail
  sent, instead of per clock hour: two events seconds apart around the top of the hour no longer send two mails.
- Support access events (`auth.support_access_granted`, `_started`, `_revoked`, `_expired`) now reach the tenant through the platform tenant's outbox, recorded in the same transaction as the change, so a failed write to the tenant's database no longer loses them — including the revocations made when a tenant turns support access off. The tenant may, rarely, receive one twice. The platform tenant now also records `auth.support_access_started`, `auth.support_access_expired` and the new `auth.support_access_disclosed`; the grant snapshot in these events gains `withhold_notice`.
- Module `files`: upload and download links to the server signed before a root key rotation stay valid until they
  expire, while the old key is kept in `AUTOXIDE_SECRET_KEY_PREVIOUS`.
- Kernel: when the request log queue is full, a row for support access or "view as" waits up to 5 seconds in the
  background (at most 1,000 rows at once) instead of being dropped; if it still cannot be queued it counts in
  `kernel_request_log_traced_dropped_total` and logs a warning.
- Kernel: sharing a record again at the same moment it is revoked can no longer bring the revoked share back; ending
  shares by record and by sharer at once no longer deadlocks on PostgreSQL.
- Kernel: in an offline-sync page, the records whose share to the caller ended come first and keep the cursor sent, so
  a device that saves the cursor after each item and stops mid-page still drops them. The `notes_changes` table gets
  an index by record (migration `m0002_changes_record_index`; modules with offline sync add it with
  `sync::create_record_index`).
- Kernel: offline sync pages through the records whose share ended with a keyset cursor (end time, share id), so a
  page never holds more than `limit` entries, even when one command ended thousands of shares at once (indexes on
  `kernel_shares` in migration `m0008_share_lifecycle`). A share that simply expired now reaches devices fenced to a
  unit even after the record's old change rows were cleaned up. Revoking a share no longer writes a change row.
- Kernel: offline sync tells a device to drop a record when the share that let its user read it ends — revoked,
  expired, withdrawn with temporary access, or the record deleted. A revoked share is kept as ended
  (`kernel_shares.ended_at`, migration `m0008_share_lifecycle`) until the sync retention period passes.
- Kernel: offline sync (`SyncResource::shared_as`) includes records shared with the caller, and sharing a record
  adds a change so the new viewer's devices receive it.
- Module `mail`: a tenant with its own SMTP server (`mail.connection.smtp.url`) but no sender
  (`mail.connection.smtp.from`) no longer sends as the server's sender: its mail fails at once with
  `mail.sender_missing`, and the connection test says what to set.
- Module `mail`: connections to tenants' own SMTP servers are kept per tenant and dropped once stale, instead of being
  kept by URL (credentials included) for the life of the process.
- Module `mail`: addresses in an SMTP server's error reply are masked before the error reaches logs and the job's
  `last_error`.
- Modules `mail` and `privacy`: lookups by keyed hash keep working after the root key is rotated, while the old key is
  in `AUTOXIDE_SECRET_KEY_PREVIOUS`. In `mail` that covers the message log filter by address, bounce reports, the
  personal data export and the blocks of mail with a private recipient (the next hard bounce writes a block under the
  current key that keeps the old block's count; keep the old key for the bounce retention). In `privacy`, a data subject found with an old key gets its hash written again with the
  current key when it is resolved again or asks for a request link by email, so it is still found after the old key
  is removed.
- Module `notifications`: the HTML of a mail now carries the language it is written in (`<html lang="vi">` for a
  Vietnamese mail) instead of always `lang="en"`, so screen readers and translators read it right.
- `auth.support_access_requested` now notifies the people who can approve the request (holders of `auth.support_access.approve` at the tenant's root), not only the tenant's admins; admins still receive it when no one holds that permission or no holder lookup is installed.
- Module `notifications`: web push to a user with several browsers no longer stops at the first browser that fails;
  the others still get the notification, a retry never sends it again to a browser that already got it, and a
  browser the push service reports gone (404 / 410) is unsubscribed.
- `scripts/release-time-to-first-request.sh` reads the first administrator's password with `autoxide initial-password`
  (the image has no `cat`), as the README does; CI now runs the README quickstart against the image it builds, and the
  release metrics job no longer hides a failure of that script.
- Organizations: moving a unit runs the rules between per-unit settings on the values the moved branch would inherit,
  as saving them does (422 when the move would break one).
- Module `organizations`: moving a unit asks for a recent sign-in only when the move changes the inherited value of a
  setting that needs one; other moves work with an API key again.
- Module `organizations`: `PATCH /api/v1/organizations/units/{id}` and `POST …/units/{id}/move` answer
  `403 org_out_of_scope` to a caller who can read the unit but not write it (was `404`); `404` stays for a unit the
  caller cannot read.
- Module `privacy`: after notifying the subjects of a breach publicly, the individual notice to each person can be
  recorded (`subjects_individually_notified_at`), and the breach cannot be closed before it (Decree 356/2025, Article 29,
  clause 3).
- Module `privacy`: closing a `withdraw_consent` request without a purpose as `completed` now withdraws every consent
  the person still holds, instead of withdrawing nothing.
- Module `privacy`: the `Location` of `POST /api/v1/privacy/subject-requests` names the status page the sender can
  read, and that of `POST /api/v1/privacy/purposes/{id}/notices` the notice version just published.
- Tenant merge: the freeze step checks unique and reference conflicts again once both tenants stopped taking writes. A
  row the receiving tenant wrote after the plan that collides with a row going now stops the run (both tenants are served
  again) instead of leaving it retrying the verify step with both tenants unavailable.
- Tenant split / merge: a row whose primary key another tenant of the target database holds (a copy kept by an earlier
  split) is listed by the dry run as a `taken` conflict; a value unique across tenants is reported as such. One that
  appears after the freeze step fails the run with `tenancy.relocation_rows_refused` before anything is written (a
  merge also checks again inside the copy transaction and rolls back), and the tenants serve again, instead of the copy
  skipping the row and the verify step looping.
- Kernel: the report of `POST /tenants/{id}/erase` (`tables`, `rows`) counts the rows each deletion removed; data keys
  kept for retained tables are no longer counted as deleted. A data key created while the tenant is being erased can
  no longer slip in between the check and the commit on Postgres.
- Erasing a tenant no longer makes encrypted values in retained tables unreadable: a module lists the key
  purposes of its retained tables with `Manifest::retained_keys`; those data keys are wrapped again with the
  installation key and kept before the tenant key is destroyed (migration `m0007_retained_data_keys`), every other
  data key of the tenant is deleted. `DataKeysOn::discard` removes them once the kept rows are gone.
- Module `audit`: right before a tenant is erased, a final checkpoint of its audit chain is signed and sent to the
  checkpoint store (when one is configured); the chain and checkpoint keys are kept with the retained audit log, and
  dropped by `audit.purge` once its last entry is removed. An erasure stops, with nothing deleted, if that checkpoint
  cannot be made.
- Kernel: a split / merge resumed after a stop reports the same row counts per table as one that never stopped; the
  merged tenant's audit log is cleaned at the source in batches (each in its own transaction, resumable); the split
  plan reads only two columns of the audit log (about 2× faster on large logs). `RelocateTable::clean_from` opens its
  own transactions (`RelocationContext::begin_source`).
- Text search gives the same result on SQLite and Postgres for accented letters: the notes list `q` and the
  cross-module find over user names (callers without `auth.read_personal`) now ignore case and diacritics
  (`ưu`, `ƯU` and `uu` all find `Ưu đãi`). Before, SQLite lowercased only ASCII letters and Postgres followed its
  locale. Upgrading adds a folded column to `notes_note` and `auth_user` and fills it for existing rows.
- Module `webhooks`: concurrent `POST /api/v1/webhooks` requests on PostgreSQL could together create more endpoints
  than `AUTOXIDE_WEBHOOKS_MAX_ENDPOINTS`; the count and the insert now run under a per-tenant lock.
- Module `webhooks`: deciding whether an event reaches an endpoint of one unit now reads the latest data, not the read
  replica, so an event at a unit created a moment ago is no longer skipped when `DATABASE_READ_URL` lags.

### Security

- Module `audit`: the sentences of `GET /api/v1/audit/activity` no longer show personal data (emails,
  phone numbers) to a caller who lacks the module's personal-data permission; they are masked by the
  same rule as the audit log itself.
- Audit: fields an event declares `hashed` (an invited person's email, a verified phone number) are stored as a
  per-tenant keyed hash (`hmac:<hex>`, HMAC-SHA256) instead of SHA-256. The data upgrade `u0003_unkeyed_hashes` removes
  the data of entries an older version wrote with SHA-256; the hash chain stays checkable.
- Auth: ending an activated eligible role early (by its holder, by removing the eligible membership or the activation
  rule, or by deleting the account) now withdraws the record shares made with it at once, instead of leaving them
  until the activation would have expired.
- Module `auth`: the built-in `admin` role now requires two-step sign-in (`requires_mfa: true`) in new tenants and,
  through migration `m0011_admin_requires_mfa`, in existing ones. An administrator without an authenticator app or
  passkey can still sign in, read `GET /api/v1/auth/me` (`mfa_required: true`), turn on two-step sign-in and sign
  out, but gets 403 `mfa_enrollment_required` for every permission (API keys included) until it is on. A tenant can
  turn it off again with `PATCH /api/v1/auth/roles/{id}` after its administrator has two-step sign-in.
- Module `auth`: access tokens of the default tenant are signed with a key derived for that tenant, like every other
  tenant, never with the signing key itself. Access tokens issued before the upgrade stop working once (at most
  `AUTOXIDE_AUTH_ACCESS_TOKEN_SECONDS`); clients refresh as usual. While 0.0.8 or older still serves beside this
  release (a rolling update), or after a rollback to it, each side rejects the access tokens the other issued; refresh
  tokens work on both, so clients that refresh on a 401 stay signed in.
- Turning on a first second factor now also requires a mailbox token (`auth.mfa_enrollment_mailbox_required`) when the account's verified email is set and a role it uses through a delegation is held back in a child tenant for lack of two-step sign-in; someone who only knows the password can no longer enrol their own TOTP and then use the delegation.
- Auth / kernel: deleting an account revokes its API keys one by one (each with an event, ending the records shared
  with them) and removes the person's id from the shares they made.
- Auth: disabling an account, locking every way into it (including when someone claims the account through a
  sign-in link, email verification, registration or SCIM approval, or when SCIM changes its email), or deactivating it
  through SCIM now ends its activated eligible roles and withdraws the record shares made with them, as deleting the
  account does. Activating an eligible role on a disabled account fails with `auth.user_disabled`.
- Module `auth`: when a role needs two-step sign-in and the account's email is verified, its first second factor (TOTP
  or passkey) needs a `reauth_token` sent by mail (`POST /api/v1/auth/me/reauth`, method `email_link`); the current
  password alone answers 403 `auth.mfa_enrollment_mailbox_required`. Someone who only knows an administrator's password
  can no longer turn on their own authenticator and keep full access.
- While two-step sign-in checks are paused after too many wrong codes (`auth.mfa_locked`), a valid recovery code is still accepted wherever recovery codes are, and resets the counter; someone who only knows the password can no longer lock the owner out for up to 24 hours. TOTP codes stay locked. A wrong recovery code is refused from a read of the latest data, without opening a write transaction, so repeated guesses do not hold the database's write lock.
- Auth: losing the last second factor (turning off TOTP yourself, an administrator turning off two-step sign-in,
  removing the last passkey, or a password change or reset that removes the passkeys) now ends the account's activated
  eligible roles and withdraws the record shares made with them. Activating a role that requires two-step sign-in fails
  with `auth.role_requires_mfa` while the account has no second factor.
- Module `auth`: an already used (rotated) refresh token of an MCP / OAuth client sent again after the approval was
  revoked (by the person, an administrator, a sign-out everywhere) now alerts the person who approved the client, once
  per approval; the client's newest refresh token sent after a revocation does not. `auth.oauth_refresh_token_reused`
  gains `after.already_revoked`. Only a hash of each refresh token of a revoked approval is kept, until the token would
  have expired (migration `m0010_oauth_revoked_tokens`).
- Module `auth`: passwords are normalized to Unicode NFKC before hashing, so a password typed with
  decomposed accents (macOS) signs in where it was set with composed ones (Windows, phones). Hashes
  stored earlier still verify and are rehashed at the next sign-in.
- Module `auth`: a new password may not contain the account's email (or the part before `@`), its
  name, the tenant's name or slug, or the service name; the error is the same field code
  `common_password` as for breached passwords.
- Module `auth`: a tenant sends at most `AUTOXIDE_AUTH_PHONE_CODES_PER_TENANT` (default 200) phone verification codes
  per hour in all, so many accounts asking codes for many numbers cannot run up the SMS bill; past it,
  `PUT /api/v1/auth/me/phone` answers 429 `auth.phone_code_throttled`.
- Module `auth`: SCIM tokens expire (`expires_in_days`, 1 to 365, default 365) and may be limited to the identity
  provider's addresses (`allowed_ips`); an expired token or a call from elsewhere gets 401. Tokens created before
  expire 365 days after their creation, but not sooner than 30 days after the upgrade; expired tokens no longer count
  toward the limit of 5.
- Security alert mails mask the middle digits of any run of 7 or more digits in names users choose (passkeys, API keys, service accounts), so mail readers no longer turn a planted phone number into a tap-to-call link.
- Module `auth`: work that writes as a person and was started from a sign-in session (bulk imports, mail sent on
  their behalf) stops at its next check once that session is signed out, revoked or reaches its absolute lifetime
  (`Authenticator::session_active`). A session that only expired from inactivity keeps such work running for up to
  7 days, after which its tokens are cleaned up.
- Shortening `auth.session_idle_minutes` or `auth.session_max_days` now ends sessions past the new limit at their next request (access tokens and "view as" / support sessions included), instead of when their stored expiry came.
- A data key row marked retired by hand (`retired_at` set directly in the database) no longer opens: a key opens
  only with the associated data of the state its row claims.
- Email addresses with a part written only in letters of another script that look Latin (`аре` in Cyrillic reads as
  `ape`) are refused with the field code `email_confusable`, unless the top-level domain belongs to that script: a
  domain name under a delegated top-level domain written in it (`.рф`, `.бг`, `.ελ`, `.онлайн`…) or under `.ru`, `.gr`,
  `.am`…; the part before `@` only under a delegated top-level domain written in it. User, invitation, email change and
  SCIM requests now report `email_mixed_scripts` and `email_confusable` instead of the generic `email`.
- Email addresses whose label mixes writing systems (a Cyrillic `а` inside a Latin word, in the local part or the
  domain, `xn--` form included) are refused with the field code `email_mixed_scripts` (Unicode UTS #39, "Highly
  Restrictive": Latin with Japanese, Korean or Chinese stays allowed), so an address cannot pass for another one. A
  local part outside ASCII must also be unchanged by NFKC, so mathematical, fullwidth or letterlike look-alikes (`𝐚`,
  `ｐ`, `ℓ`) are refused.
- Notification recipients and `cc` / `bcc`, `AUTOXIDE_MAIL_RETURN_PATH` and a tenant's `mail.connection.smtp.from`
  follow the same address rule as user accounts and mail recipients: the address as written must pass too, so
  `КОТ@example.com` (Cyrillic, reads as Latin only in capitals) is refused. The list of non-Latin top-level domains
  that exempt such names follows the IANA root zone.
- Work that runs later as a person goes through one check (`PrincipalSnapshot::recheck`): bulk imports before each
  batch, mails sent on someone's behalf when sent, and a unit's webhook owner on each event. A revoked API key or
  OAuth grant (`credential_revoked`), an account deleted or locked (`access_revoked`), or a lost importer permission
  (`permission_revoked`) stops the import before the next batch and fails the mail (its `failure` was
  `mail.attachment_unavailable`). A webhook owner snapshot taken by someone who entered from another tenant now pauses
  the endpoint (`owner_unavailable`). A server where no module publishes `Authenticator` refuses this work, and
  callers who entered from another tenant (delegation, support, platform staff) can no longer start a bulk import
  (`403 access_revoked`).
- Kernel: requesting, downloading and linking a tenant data export (REST and MCP) needs a recent sign-in
  (`step_up_required`); listing, reading and cancelling exports do not.
- Bulk import writes in batches of 50 rows (was 500), checking again before each batch that the person who started it
  may still import: someone whose API key, permission or account is revoked mid-run gets at most 50 more rows written.
- Kernel: `Authenticator::credential_active` and `Authenticator::session_active` default to `false`, so an
  authenticator that does not implement them refuses background work started with a key or a session; a bulk import
  by someone viewing as another user is refused up front (`actor_revoked`).
- Kernel record sharing: granting a share now checks the caller's scope and the receiving organization unit on the
  latest committed data, never on a lagging read replica (`DATABASE_READ_URL`). Before, someone whose unit had just been
  moved out of their branch could still share its records until the replica caught up.
- Kernel: a share made while holding temporary access never outlives it (`expires_at` is capped) and is marked
  (`kernel_shares.temporary_until`, migration `m0008_share_lifecycle`); `Shares::withdraw_temporary` removes
  them when the temporary access ends early.
- Kernel: sharing a record again with temporary access no longer replaces a lasting share of the same record,
  subject and relation, so ending the temporary access does not remove a share someone else made.
- Kernel: an action that needs a recent sign-in (`Principal::require_fresh`, e.g. turning off a tenant's step-up,
  `kernel.data.export`) is refused with 403 `step_up_not_delegable` for an API key or OAuth client, also when the
  tenant turned step-up off and in jobs they started; an agent command a person approved (`x-approval`) still works.
- Kernel: a job a person started (such as an import) can do an action that needs a recent sign-in only if their
  sign-in was recent when they started it (403 `step_up_not_at_start` otherwise). Revoking a share of a record that
  offline apps sync now writes a change row, so devices fenced to a unit still drop the record.
- Kernel: jobs queued before this version carry no record of a recent sign-in and are refused an action that needs one
  (`step_up_not_at_start`); start them again. API keys and OAuth clients can no longer do any action a service guards
  with a recent sign-in (`step_up_not_delegable`), even when the tenant turned re-confirmation off.
- Kernel: an action that needs a recent sign-in (such as downloading a tenant data export) is refused while viewing as
  someone else (403 `step_up_viewing`): the viewer carries no confirmation of their own.
- Kernel: change-feed cursors of a caller with a unit fence only ever point at entries returned to them or at the
  settle mark, never at a share the fence hides.
- Kernel: the runtime tenant guard reads hand-written SQL more strictly. A statement on a tenant handle may only
  write the handle's own tenant into `tenant_id` (`UPDATE … SET`, row-value `SET (…)`, `ON CONFLICT … DO UPDATE`,
  `INSERT … SELECT`, `INSERT … VALUES … UNION`). A tenant filter counts only for the table it really filters: in the
  `WHERE` / `ON` of the same query block (each subquery, CTE body and `UNION` part is its own block), standing alone
  (not beside an unbracketed `OR`, not under `NOT`, not part of a larger expression), and in a `LEFT JOIN`'s `ON` only
  for the joined table. Statements it cannot read surely are refused: `RIGHT` / `FULL` joins, joins nested without
  brackets, a schema-qualified tenant table, a string as a table or column name, SQLite named parameters and `?NNN`
  mixed with `?`, several statements in one, Postgres `U&"…"` names, `REPLACE INTO`.
- Module `mail`: an address is also checked as written, not only lowercased, so a character that lowercasing turns
  into a valid one (the Kelvin sign `K` becomes `k`) is refused instead of reaching the `To` header.
- Module `mail`: the dedupe key of a `cc` / `bcc` copy in the job queue holds a keyed hash (HMAC with the tenant's
  derived key) of the address instead of a plain SHA-256 that anyone could test a guessed address against. Dedupe keys
  made before a root key rotation (copies, mail with a private recipient) still stop the same mail queued again while
  the old key is configured. A copy queued by an earlier version whose job is still pending, or completed within the 7
  days before the upgrade, is not recognized, so sending the same mail again across the upgrade can send that copy
  twice.
- Module `mail`: a sender can mark a mail's recipient private (`Mail::private_recipient()`). Such a mail has no row in
  the mail log (REST, MCP, GraphQL, tenant data export, personal data export): its status lives in a separate log no
  API reads and the tenant data export leaves out. It records no use of the SMTP connection, emits no
  `mail.delivery_failed`, and is never held in a sandbox's fake mailbox, so module `mail` does not tell a tenant
  administrator whether one was sent — except a spam complaint about it (below), and a server with no shared SMTP
  server, where it goes through the tenant's own SMTP server and counts toward the tenant's limit. A hard bounce report naming a mail of the tenant with no log row for the reported address (cleared, or sent
  elsewhere) is ignored. It goes through the server's shared SMTP server when one is configured, even if the tenant set its
  own. The mail itself (raw address, subject, body) is kept out of the job queue and cleared once it is sent or given
  up on. A hard bounce of such a mail does not enter the bounce list: it is counted against a keyed hash no API lists,
  with the same rule as the bounce list (`AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT`), and once at the limit blocks later private
  mail to that address (released with the address's bounce record). A spam complaint about it enters the bounce
  list like any complaint, which stops all mail to that address. Such a mail sent to a suppressed address is dropped.
  Such a mail takes no `cc` / `bcc`.
- CI checks the Prometheus scrape configuration (`promtool check config`) and the Kubernetes manifests
  (kubeconform, strict, Kubernetes 1.35 to 1.37).
- Module `mail`: an SMTP address with a password must use an encrypted connection: `smtps://` or
  `smtp://…?tls=required`. Plain `smtp://user:password@…` and `?tls=opportunistic` (which could send the password
  unencrypted) now stop the server at start-up for `AUTOXIDE_MAIL_SMTP_URL`, are refused when a tenant saves
  `mail.connection.smtp.url`, and a stored one fails to send with `mail.smtp_unreachable`.
- Notes: deleting an account clears the deleted person's id from the change feed of offline sync (`notes_changes`).
- Module `notifications`: a manual send to `tenant_admins` (`POST /api/v1/notifications/messages`, MCP tool
  `send_notification`) now always answers an empty `message_ids` and `skipped`. Before, their number told a caller
  with only `notifications.send` how many admins the tenant has. With `notifications.messages.read`, find the
  messages in the send log by `kind` (their `dedupe_key` is `~admins:<key>`).
- Module `notifications`: notifications of module `privacy` to a raw address — a person without an account or a
  guardian (a data request's outcome, a request link or token, a contact address confirmation) — no longer leave a row
  in the send log: they go straight to module `mail` as private-recipient mail (its log `GET /mail/messages` shows no
  recipient, and filtering it by `email` does not find them). Readers of the send log or of a tenant data export cannot
  tell whether an address is on file. An upgrade migration deletes such rows written earlier. A failed outcome or
  contact notice still makes the event retry; with no mail sender installed the notice is dropped with a log warning.
- Module `notifications`: a web push subscription is accepted only on a push service named in
  `AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS` (default: the push services of Chrome, Edge, Firefox, Opera, Samsung Internet and
  Safari), or a subdomain of one; any other endpoint is refused with 422 `notifications.push_subscription_invalid`. One
  rule checks the endpoint at registration and again at send time (`https`, no user info, a host name — no IP — on an
  allowed push service, default port), and the normalized URL is stored. The setting refuses IP addresses and
  single-label names. A subscription saved earlier on another host is skipped when sending (allowing its host again
  resumes delivery) and is removed first when the user reaches the device limit.
- Module `notifications`: the recipient key kept in the send log for a raw email address or phone number
  (`recipient_key`, also in the tenant data export) is now an HMAC under a per-tenant key instead of a plain SHA-256,
  so a reader can no longer hash a guessed address to learn whether that person was sent a notification. The upgrade
  replaces the plain hashes of rows written earlier with `purged:<id>`, so an old event redelivered after the upgrade
  to a raw address may send once more.
- Module `notifications`: the MCP tool `send_group_notification` now declares both `notifications.send_group` and
  `notifications.send`, like the REST endpoint; before, it declared only `notifications.send_group`, so it was listed
  for a caller without `notifications.send` (the call itself was still refused). `retry_message` is no longer listed
  for a caller without `notifications.messages.read`.
- Module `notifications`: a user whose email address is not verified no longer receives notifications by email,
  security ones included (skip reason `no_address`); in-app and other channels still reach them. Mail that must reach
  an unverified address (email verification, password reset, sign-in link) is sent by `auth` directly and is unaffected.
- Organizations: moving a unit decides whether it needs a fresh sign-in (or the guarding permission) from the
  per-node settings as committed, read under the settings lock in the move's own transaction, instead of a
  cached or replica copy that could still miss a value just set on another server. Kernel:
  `SettingSystem::effective_in` resolves a per-node setting inside a write transaction.
- Module `privacy`: an email address left with a data subject request that is not the subject's own address on
  record (a parent or guardian, staff recording the request, a user making it for a child) must now be confirmed by
  its owner before any news about the request is mailed there. A mail with a link (tenant setting
  `privacy.link.contact_confirmation`) or a code, valid 7 days, goes to the address once (at most 3 per address per
  day for requests not recorded by staff); `POST /api/v1/privacy/request-contacts/confirm` confirms it, and news the request already had is mailed right
  after. An address not confirmed in time is deleted. New event `privacy.request_contact_added` and trait
  `ContactConfirmations` for the module that sends mails; `notifications` sends the confirmation mail.
- Module `privacy`: the event `privacy.request_link_requested` is now recorded for every ask to
  `POST /api/v1/privacy/subject-requests/links`, whether or not the address matched a data subject, and carries only
  `link_id` (no `subject_id`, no event subject). Before, the audit log and webhooks saw an event only when the address
  was in the records, right after a public call. The table of asks (`privacy_request_link`) is left out of the tenant
  data export.
- Modules `privacy` and `notifications`: an ask for a request link by email (`POST /api/v1/privacy/subject-requests/links`)
  whose address matches no data subject now gets a mail too, saying the address cannot be used to get a link
  (`notifications.privacy_request_none`), so a matched and an unmatched ask leave the same traces in every table, the
  mail queue and the logs (on a server with no shared SMTP server, the tenant's own SMTP server still sees which mail
  it is). At most 60 asks per hour are taken for a whole tenant; beyond that the answer is
  `429 privacy.request_link_busy` with `Retry-After`, the same for every address. `privacy::api::RequestLinks::request_link_mail` returns `RequestLinkReply` (`Link` or
  `NoRecords`) instead of a bare `RequestLinkMail`; unmatched asks are kept for the same day as matched ones
  (`privacy_request_link.resolved_at`).
- Tenant split / merge: a tenant's own view of its request (`GET /api/v1/kernel/tenant/relocation-requests/{id}`, tool
  `kernel.get_relocation_request`) leaves out the tables a module keeps out of the tenant's data export
  (`Manifest::unexported_tables`): no row count in the plan or the run, no conflict or warning about them, and a plan
  total without them. Conflicts and blocking reasons about them become one blocker `tenancy.relocation_withheld`, and
  an internal error or a count of conflicts found after the plan shows as a generic sentence. Platform staff still see
  every table.
- Kernel: the runtime tenant guard reads more SQL the way the databases do. It no longer counts a `tenant_id`
  comparison cast to a type other than `uuid` (`tenant_id::char = $1::char` matched other tenants), the `ON` of
  `DISTINCT ON`, the `WHERE` of a conflict target (also nested: `ON CONFLICT ((id)) WHERE …`), a filter of the
  `SELECT` part of an `INSERT … SELECT … ON CONFLICT DO UPDATE` for the rows the update changes, or a keyword used as
  a name (`AS where`). It keeps the case of quoted names on PostgreSQL (SQLite lowercases ASCII only), splits names,
  dollar-quote tags and whitespace as the databases do, reads `IS DISTINCT FROM` before a `RIGHT JOIN`, and takes an
  alias only when what follows it is readable. It refuses what it cannot read surely: aliases spelled like keywords
  (`"fetch"`, `*`, `AS n(…)`), a tenant table right after `(`, `(TABLE …)` without a filter, `UPDATE OR REPLACE`, a
  PostgreSQL `DO` block, SQL naming a tenant table inside a string or dollar quote, SQLite `#name` parameters and a
  NUL character. It no longer refuses a filtered subquery inside a `LEFT JOIN`'s `ON` or a comment after the last `;`.
- Kernel: the runtime tenant guard ties a filter in an outer join's `ON` to that join's own `FROM` item, not to its
  name (SQLite lets two `FROM` items share a name); refuses the Postgres dump functions and views written with a schema
  (`pg_catalog.pg_stats`), the Postgres functions that run SQL given as a string (`query_to_xml`, `cursor_to_xml`,
  `ts_stat`, `ts_rewrite`, `dblink`) or read data files, pages, WAL and logical decoding (`pg_read_file`,
  `get_raw_page`, `bt_page_items`, `lo_import`, `pg_logical_slot_get_changes`, `pg_get_wal_block_info`), a Postgres
  function named like a join word (`natural(…)`) read as a join, the SQLite "contains" index of a tenant table read in
  any form other than the exact one the kernel's search builds (or named in a string, as `fts5vocab` takes it) and its
  shadow tables (the table of an index is read from the live schema, not guessed from its name), a CTE named like a
  tenant table, an FTS5 table whose table cannot be read from the schema, the Postgres catalog views and functions
  that count or size every tenant's rows (`pg_class`, `pg_stat_user_tables`, `pg_stat_get_*`, `pg_relation_size`) or show
  other sessions' statements (`pg_stat_activity`), the
  SQLite tables that hold samples or raw pages of every table (`sqlite_stat4`, `sqlite_dbpage`,
  `dbstat`), and two Postgres strings in a row; decodes escapes in `E'…'` strings before looking
  for a tenant table's name; and refuses, instead of failing, a statement that starts with `)`.
- Kernel: the runtime tenant guard accepts an `INSERT … VALUES` in a CTE without `RETURNING`, a set operation of
  bracketed queries used as a `FROM` item (`((SELECT …) UNION ALL (SELECT …)) u`), and an `AS` alias on the tenant
  value in the select list of `INSERT … SELECT`, an alias equal to the table's own name (`FROM t t`), and
  `excluded.tenant_id = t.tenant_id`, and a join after `NATURAL LEFT JOIN`. Its error now says whether the statement uses a form the guard cannot read or
  which table lacks a filter it can read.
- Kernel: the runtime tenant guard now refuses hand-written SQL that could read or write another tenant's rows while
  looking filtered: an unquoted column named like a clause keyword (Postgres `set`, `values`; SQLite `do`, `left`,
  `natural`, `window`, `end`) followed by `OR`, a filter inside a `CASE … END` or a `BETWEEN … AND`, a column
  named `conflict` in a `LEFT JOIN`'s `ON`, a number glued to `or` (`0or`), a Postgres table name longer than
  63 bytes (Postgres cuts it to an existing table), and a Postgres `'…'` string holding a backslash (read differently
  when `standard_conforming_strings` is `off`).
- Kernel: the runtime tenant guard also refuses: a filter inside Postgres `ARRAY[…]` or next to `WITHIN GROUP`,
  `UNION` inside brackets that do not open a query block, Postgres `MERGE`, two `DO UPDATE` in one block, a tenant
  table after `IN`, the Postgres alias `values (…)`, SQLite join words in a non-standard order (`LEFT OUTER OUTER`,
  `FULL LEFT`), the SQLite aliases `fetch` / `for` / `offset` before `NOT INDEXED` / `INDEXED BY`, and a NUL character
  inside a comment or string, a keyword used as a column after `.` (`v.end`, `v.and`, `g.where`), a column named
  `within` before `GROUP BY`, `tenant_id` listed twice in an `INSERT`, and SQLite parameters such as `$$` or `:$`.
  Postgres tenant tables whose names hold capital letters are now guarded.
- Kernel: a tenant filter in a join's `ON`, or inside the brackets of a `FROM` item, now counts only for the tables of
  that join: the databases resolve its names there, so it never filtered a table listed before a comma, outside the
  brackets, or in an outer query.
- Kernel: the runtime tenant guard refuses `*`, `v.*` and Postgres `(v).*` in the select list of `INSERT … SELECT` or
  in a `VALUES` row (they expand to several columns, so the value written to `tenant_id` is not the one checked), and
  guards views (and Postgres materialized views) that have a `tenant_id` column.
- Kernel: on a tenant handle the runtime tenant guard refuses the Postgres functions and views that read every table
  without naming one (`table_to_xml`, `schema_to_xml`, `database_to_xml`, `pg_stats`, `pg_statistic`), reads the
  middle part of a three-part name (`s.end.flag`) as a name, and checks an `INSERT` of many `VALUES` rows in time
  linear in the number of rows.
- A tenant's own view of a split / merge it asked for no longer shows job and event queues (their waiting work counted
  mail whose sender hid the recipient), nor the tables that follow an unexported table at any depth (`follow` it, are
  `referenced` by it or `handled_by` it). Tables that `follow` or are `handled_by` an unexported table are also left out
  of the tenant's data export; `referenced` tables stay in it.
- Jobs can be queued hidden from the tenant's staff (`EnqueueOptions::hidden`); `mail` hides the jobs of mail with a
  private recipient. A hidden job that failed for good is left out of the dead-letter list and cannot be retried there
  (404); operators still see and retry it with `autoxide jobs failed` / `retry`, which records no event in the tenant.
  A hidden job cannot be tracked (`GET /api/v1/kernel/jobs`).
- TLS now uses rustls with the `aws-lc-rs` crypto provider everywhere (HTTP client, SMTP, database driver), the only
  provider in the build. Outgoing connections offer the post-quantum hybrid key exchange X25519MLKEM768 first, then
  the classical groups P-384, X25519 and P-256.
- Module `webhooks`: an `http://` endpoint saved while `AUTOXIDE_WEBHOOKS_ALLOW_HTTP` was on is no longer sent to
  once the setting is off. The delivery fails at once (not retried) and the server turns the endpoint off with
  `paused_reason: "insecure_url"` (event `webhooks.endpoint_paused`); turning it on again needs an `https://` URL.
- Module `webhooks`: the reconciliation of the `webhooks.endpoints` plan limit counts endpoints on the latest
  data, not on a lagging read replica, so a tenant can no longer end up with more endpoints than its plan allows.

### Breaking (Rust)

- `autoxide-kernel` — enum marked #[non_exhaustive] (`enum_marked_non_exhaustive`).
- `autoxide-kernel` — pub enum removed or renamed (`enum_missing`).
- `autoxide-kernel` — pub fn removed or renamed (`function_missing`).
- `autoxide-kernel` — pub method removed or renamed (`inherent_method_missing`).
- `autoxide-kernel` — pub module removed or renamed (`module_missing`).
- `autoxide-kernel` — pub struct removed or renamed (`struct_missing`).
- `autoxide-testkit` — pub fn removed or renamed (`function_missing`).
- `autoxide-testkit` — pub method removed or renamed (`inherent_method_missing`).
- `autoxide-testkit` — pub module-level const is missing (`pub_module_level_const_missing`).
- `autoxide-testkit` — pub struct removed or renamed (`struct_missing`).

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

[Unreleased]: https://github.com/thuongtamduy/autoxide/compare/v0.13.0...HEAD
[0.13.0]: https://github.com/thuongtamduy/autoxide/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/thuongtamduy/autoxide/compare/v0.11.0...v0.12.0
[0.11.0]: https://github.com/thuongtamduy/autoxide/compare/v0.10.0...v0.11.0
[0.10.0]: https://github.com/thuongtamduy/autoxide/compare/v0.9.1...v0.10.0
[0.9.1]: https://github.com/thuongtamduy/autoxide/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/thuongtamduy/autoxide/compare/v0.8.0...v0.9.0
[0.8.0]: https://github.com/thuongtamduy/autoxide/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/thuongtamduy/autoxide/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/thuongtamduy/autoxide/compare/v0.5.0...v0.6.0
[0.5.0]: https://github.com/thuongtamduy/autoxide/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/thuongtamduy/autoxide/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/thuongtamduy/autoxide/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/thuongtamduy/autoxide/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/thuongtamduy/autoxide/compare/v0.0.9...v0.1.0
[0.0.9]: https://github.com/thuongtamduy/autoxide/compare/v0.0.8...v0.0.9
[0.0.8]: https://github.com/thuongtamduy/autoxide/compare/v0.0.7...v0.0.8
[0.0.7]: https://github.com/thuongtamduy/autoxide/compare/v0.0.6...v0.0.7
[0.0.6]: https://github.com/thuongtamduy/autoxide/compare/v0.0.5...v0.0.6
[0.0.5]: https://github.com/thuongtamduy/autoxide/compare/v0.0.4...v0.0.5
[0.0.4]: https://github.com/thuongtamduy/autoxide/compare/v0.0.3...v0.0.4
[0.0.3]: https://github.com/thuongtamduy/autoxide/compare/v0.0.2...v0.0.3
[0.0.2]: https://github.com/thuongtamduy/autoxide/compare/v0.0.1...v0.0.2
[0.0.1]: https://github.com/thuongtamduy/autoxide/releases/tag/v0.0.1
