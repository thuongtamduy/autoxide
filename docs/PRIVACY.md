# Personal data compliance (`privacy`)

Helps a tenant (the data controller) meet Vietnam's Law on Personal Data Protection No. 91/2025/QH15 and Decree
356/2025/ND-CP (both in force since 1 January 2026; the decree amended by Decree 392/2026/ND-CP); usable by any
product. Routes under `/api/v1/privacy`; per-endpoint contract in OpenAPI. Not legal advice: the tenant stays responsible for its own compliance.

Deadlines are **data with an effective date**, not code: `GET /api/v1/privacy/rules` lists every version and its legal
texts. A request or breach keeps the version in force on the day it was received or detected (`rule_version`).

## Consent

1. Staff (`privacy.purposes.manage`) declare each **purpose** (`POST /purposes`): stable `key` (`marketing.email`),
   name, and the **notice** the person reads — data processed, purpose, controller, the person's rights (Law 91/2025,
   Article 9). New text = new immutable **version** (`POST /purposes/{id}/notices`). By default a new version
   requires consent again (`reconsent: true`): consents to earlier versions stop counting, since the person did not
   know the new content (Article 9, clause 2). `reconsent: false` is for wording fixes only, refused when the version
   adds data kinds, adds sensitive data, or the notice in use came from a merged tenant.
2. A person answers for themselves: `PUT /me/consents/{purpose_id}` with `granted` and the `notice_version` read.
   Consent must name the version in use (else `409 privacy.notice_outdated`); withdrawing always works. Silence is never
   consent: no answer = `false`. A consent **counts** (`effective: true`) only while it is the latest answer, the
   purpose is on, its notice in use was published by this tenant (not `inherited`), and it was given to version
   `consent_from_version` of the purpose or later; `reconsent_required: true` marks a consent to a replaced notice.
   Changing a purpose's `key` also ends every consent to it: publish a new notice version, then ask again.
3. Every answer is appended to an unchangeable history (`GET /me/consents/history`), the proof the controller must keep
   (Decree 356/2025, Article 6). Staff record paper / phone answers with `privacy.consents.record` (`channel`,
   `evidence`) and read anyone's with `privacy.consents.read`.
4. Other modules ask before processing:

   ```rust
   let consents = context.require::<dyn autoxide_privacy::api::Consents>()?;
   if consents.has_consent(&tenant, user_id, "marketing.email").await? { /* send */ }
   ```

   `has_consent` answers exactly `effective` above, which is also `false` while a `restrict` / `object` request is in
   force for the purpose (see [Restriction and objection](#restriction-and-objection)). Processing that does not rest
   on consent asks `is_restricted(&tenant, user_id, key)` instead.

   Ongoing processing subscribes to `privacy.consent_recorded` and stops when
   `autoxide_privacy::api::withdrawal(&event)` returns the person and purpose; it also subscribes to
   `privacy.processing_restricted` / `privacy.processing_resumed` (`autoxide_privacy::api::restriction(&event)`).
5. Consent must come freely from the person themselves (Law 91/2025, Article 9, clauses 1–2). When the account is
   locked out because someone else may have held it (`auth.access_revoked` with reason `locked_out`: the mailbox owner
   claimed an account a stranger registered with their address, reported "this was not me", or SCIM changed the
   email), every consent in force that was recorded before that moment is **voided**: the history gains a withdrawal
   with `channel: "voided"` (recorded by the system, `evidence` naming the event), the current answer becomes `false`
   and `privacy.consent_recorded` is emitted. No history entry is removed. Consents recorded after the lock-out stay,
   even when the event arrives late. Runs while the module is on (a turned-off module only handles account deletion).

## Data subject requests

A person sends `POST /me/requests` (`access`, `provide`, `rectify`, `delete`, `restrict`, `object`,
`withdraw_consent`, `protect`); staff record other channels with `POST /requests` (`received_at` may be past). Two
deadlines per request (Decree 356/2025, Article 5):

| Kind | First answer | Carry out | With processors / third parties | One extension, at most |
| --- | --- | --- | --- | --- |
| `withdraw_consent`, `restrict`, `object` | 2 working days | 15 days | 20 days | 15 days |
| `access`, `rectify`, `provide` | 2 working days | 10 days | 15 days (`rectify`), 10 days (`access`, `provide`) | 10 days |
| `delete` | 2 working days | 20 days | 30 days | 20 days |
| `protect` | 2 working days | 15 days | 15 days | 15 days |

Working days skip Saturday and Sunday (Vietnam time); public holidays are unknown, so a computed deadline can only be
earlier than the real one. With `privacy.requests.manage`, staff record the first answer, assignee or third-party
involvement (`PATCH /requests/{id}`), extend once with a reason before the deadline (`POST /requests/{id}/extend`) and
close as `completed` / `rejected` (`POST /requests/{id}/close`; a completed `withdraw_consent` with a purpose records
the withdrawal). `access` / `provide` are answered with the person's own export (`POST /requests/{id}/export`,
`privacy.requests.export`, audited; an AI agent's call waits for a person's approval).

`delete` is carried out by deleting the account (`DELETE /api/v1/auth/users/{id}` or `DELETE /api/v1/auth/me`): the
`auth.user_deleted` event closes the person's open requests (`delete` → `completed`, others → `cancelled`), erases
their free text (every request's `resolution` becomes "The account and its data were deleted." and
`subject_deleted_at` is set) and drops their current consents. The consent history stays, holding only the person's id. Other
modules erase their own part on the same event; `mail`, for instance, deletes the mail log entries and bounce records
linked to the account (a sender links them with `Mail::to_user`), keeping only an address's spam complaint or manual
suppression — the person's own refusal of mail — unlinked from the account. The event carries the id only, so no email
address lingers in event payloads, webhook deliveries or the audit log.

Closing a `delete` request stores **evidence** on it (in the `privacy.request_updated` event and the person's export):
closed by the account deletion → `{"account_deleted": {"event_id": …}}` (the `auth.user_deleted` event, kept in the
audit log); closed by staff as `completed` → `{"confirmed": {"by", "checked_at", "remaining": {module: entries}}}`,
what the person's export still held then outside `privacy` (a partial deletion is allowed; the remainder is on record).

### Restriction and objection

A `restrict` or `object` request is in force **from the moment it is recorded**, not when it is closed — stricter than
the decree's 15-day deadline, so processing the person refused does not continue while staff work on it:

- it covers its purpose, or every purpose when it names none;
- `has_consent` answers `false` and `is_restricted` `true`; `effective` in the consent lists follows;
- `privacy.processing_restricted` is recorded at once;
- rejecting it, or its cancellation when the account is deleted, lifts it and records `privacy.processing_resumed`;
  completing it keeps it in force until staff **lift** it: `POST /requests/{id}/lift` (MCP tool
  `privacy.lift_privacy_restriction`, `privacy.requests.manage`, an AI agent's call waits for a person's approval)
  with a `reason` (the person withdrew it, its legal basis ended). The status becomes `lifted`, with `lifted_at`,
  `lifted_by` and `lift_reason`, and `privacy.processing_resumed` is recorded; calling it again returns the request
  unchanged. Only a completed `restrict` / `object` request can be lifted (`409 privacy.request_not_completed`,
  `409 privacy.request_not_restricting`), and not once the person's account was deleted (`subject_deleted_at` set;
  `409 privacy.request_subject_deleted`: nothing is left to resume, and no new free text is stored about them);
- a later **consent** to a purpose lifts it for that purpose only (the latest wish wins); a withdrawal lifts nothing.
  "Later" compares when the request was recorded (not a past `received_at`) with when the consent was recorded; the
  same millisecond counts as restricted.

After an upgrade, `restrict` / `object` requests completed before it count too: they block the purpose until the
person consents again.

## Breach register

Staff (`privacy.breaches.manage`) record a breach (`POST /breaches`) with what the authority notification must say
(Decree 356/2025, Article 28): description, data kinds, numbers affected, possible consequences, measures, contact.
The server sets:

- `authority_due_at`: 72 hours after detection, to notify the personal data protection authority (Law 91/2025,
  Article 23);
- `subjects_due_at`: when location or biometric data is concerned (`special_data`), 72 hours to notify the people
  affected (Decree 356/2025, Article 29).

Record notifications with `POST /breaches/{id}/notifications` (`authority` with its reference, or `subjects` with
`individual` / `public`); never dated before detection, never overwritten. A breach closes only once the required
notifications are recorded. Breach records survive tenant deletion (Article 29: five years after the incident is
resolved).

## Dossiers

Staff keep the records the law asks a controller for (`/dossiers`):

| `kind` | Record | Filed |
| --- | --- | --- |
| `processing_activities` | Register of processing activities: the items of Form 10, Part A, section II. The law sets no general duty to keep one apart (finance and banking must log every processing, Decree 356/2025, Article 8); it feeds the assessments below. | No |
| `processing_impact` | Processing impact assessment (Law 91/2025, Article 21; Decree 356/2025, Article 19, Form 10). | Within 60 days of starting the processing |
| `transfer_impact` | Impact assessment of transferring personal data abroad (Law 91/2025, Article 20; Decree 356/2025, Article 18, Form 09). | Within 60 days of the first transfer |

The items each kind must contain are dated data: `GET /rules` lists them under `dossiers`, with the legal name, basis
and whether each is required. Each version of a dossier goes `draft` (editable, `PATCH /dossiers/{id}`) → `final`
(`POST /dossiers/{id}/finalize`: every required item of the rules in force is filled in; no change afterwards) →
`submitted` (`POST /dossiers/{id}/submission`: date and receipt number; the server never files anything itself).
Updating a completed dossier drafts the next version (`POST /dossiers/{id}/revisions`); once that one is completed,
the previous version gets `superseded_by`, so the filed version stays as filed. A draft can be discarded
(`DELETE /dossiers/{id}`); a completed version never. An AI agent's call to complete, record the filing or discard
waits for a person's approval (202), over REST and MCP alike. The law asks for an update every six
months after a new purpose or a new party, and within 10 days after a reorganisation or a change of business lines
(Decree 356/2025, Article 20). Filing and updates go to the personal data protection authority of the Ministry of
Public Security; since 15 November 2026 the processing assessment and every update go through the National Public
Service Portal, in person or by post, and the authority answers within 11 working days (Decree 392/2026, Articles
43–45; dossiers received earlier follow the old procedure, Article 49).

`prefill: true` on creation drafts the items that have a `prefill` source: the declared purposes and their data kinds,
the processors register (recipients, those outside Vietnam and their countries), every module's retention period,
and the controller line of `parties` and the `protection_contacts` from the legal-entity profile below. Review them:
the server does not know contracts, diagrams or measures. `GET /dossiers/{id}/export` lays a
version out item by item, with the required items still missing.

Small enterprises and start-ups may skip the processing impact assessment until 1 January 2031, household businesses
and micro enterprises always, unless they sell processing services, process sensitive data or the data of 100,000
people or more, counted cumulatively (Law 91/2025, Article 38; Decree 356/2025, Article 41); the transfer assessment
has no such exemption.

### Legal-entity profile

The controller's own details that Forms 09 and 10 ask for (Decree 356/2025, Article 18 clause 3 point a and b, Article
19 clause 3 point a and b) are kept once per tenant, in `GET` / `PUT /controller`: organisation `name` (the only
required text), `tax_code` (enterprise or tax code), `address` of the head office, `representative`, `contact`, and
the unit or staff in charge of personal data protection (`protection_unit`, `protection_contact`). `PUT` replaces the
whole profile (an omitted text is cleared), sends `ETag` / takes `If-Match` (`412` carries the current profile), and
sending the stored values again changes nothing. Reading needs `privacy.dossiers.read`, writing
`privacy.dossiers.manage`, as for the dossiers it feeds. MCP: `get_controller_profile`, `set_controller_profile`; event
`privacy.controller_updated`.

A dossier started with `prefill: true` copies the profile into `parties` (first line, before the recipients or the
parties abroad) and `protection_contacts`; nothing is copied while the profile is not set. The copy is the dossier's
own text: editing the profile later changes no dossier, and a completed or filed version stays exactly as filed. A new
version of a dossier copies the previous version, not the profile.

## Splitting and merging tenants

- **Split**: every privacy record (dossiers included) stays with the source tenant; so does the legal-entity profile; the new tenant is another
  controller and declares its own purposes and asks for consent again.
- **Merge**: purposes, notices, consent history, requests, breaches and dossiers move to the receiving tenant (open
  deadlines keep their reminders); current consents do not (consent to one controller is not consent to another). An imported
  purpose shows `inherited: true` and takes no new consent until the receiver publishes its own notice version. A
  `key` declared in both is reported by the merge plan: first turn the purpose off and change its key at the tenant
  being merged (`PATCH /purposes/{id}`). The legal-entity profile does not move: the receiving tenant keeps its own.

## Reminders

Hourly job `privacy.remind` records `privacy.request_deadline` / `privacy.breach_deadline` events before a deadline
(48 hours for requests, 24 for breaches) and when it passes (`overdue: true`); they reach the audit log, webhooks and
other listeners, and `notifications` sends them to tenant admins ([built-in notifications](NOTIFICATIONS.md#built-in-notifications)).

## Permissions

Staff permissions apply to the whole tenant and must be granted at the root unit (a branch grant → `org_out_of_scope`).
Reading purposes, answering for yourself and sending your own requests need only sign-in.

| Permission | Allows |
| --- | --- |
| `privacy.purposes.manage` | Declare purposes, publish notices |
| `privacy.consents.read` | Read anyone's consents and history |
| `privacy.consents.record` | Record a consent given on another channel |
| `privacy.requests.read` | Read every request |
| `privacy.requests.manage` | Record, handle, extend, close requests; lift a completed restriction or objection |
| `privacy.requests.export` | Export all the data of an `access` / `provide` request's subject (sensitive: step-up when the tenant asks for it) |
| `privacy.breaches.read` | Read the breach register |
| `privacy.breaches.manage` | Record and update breaches and notifications |
| `privacy.dossiers.read` | Read and export the register and impact assessment dossiers |
| `privacy.dossiers.manage` | Draft, complete, revise dossiers and record their filing |
