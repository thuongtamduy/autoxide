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
2. Anyone can read the notice in use without signing in: `GET /notices/{key}` (the tenant of the request) returns only
   `purpose`, `version`, `text`, `sensitive` and `legal_basis`; a purpose that is off, unknown, or whose notice cannot take consent
   (published by a merged tenant, or its key changed since) is `404 privacy.purpose_not_found`.
   Other modules read it with `SubjectConsents::current_notice` ([below](#people-without-an-account)) before recording a consent with its version.
3. A person answers for themselves: `PUT /me/consents/{purpose_id}` with `granted` and the `notice_version` read.
   Consent must name the version in use (else `409 privacy.notice_outdated`); withdrawing always works. Silence is never
   consent: no answer = `false`. A consent **counts** (`effective: true`) only while it is the latest answer, the
   purpose is on, its notice in use was published by this tenant (not `inherited`), and it was given to version
   `consent_from_version` of the purpose or later; `reconsent_required: true` marks a consent to a replaced notice.
   Changing a purpose's `key` also ends every consent to it: publish a new notice version, then ask again.
4. Every answer is appended to an unchangeable history (`GET /me/consents/history`), the proof the controller must keep
   (Decree 356/2025, Article 6). Staff record paper / phone answers with `privacy.consents.record` (`channel`,
   `evidence`) and read anyone's with `privacy.consents.read`. The person reads the evidence of their own answers, not
   that of answers a parent or guardian gave for them (it describes the guardian's papers), nor which member of staff
   recorded an answer.
   **An AI agent never gives consent alone.** `granted: true` sent by an agent (an API key of kind `agent`, an OAuth
   client) waits for a person ([flow](guides/mcp.md#commands-that-wait-for-a-person)), for staff records and for
   `/me/consents` alike: a holder of `privacy.consents.record` approves the first, the agent's owner the second. The MCP
   tools record no consent for anyone, also with a person's own credential: send it to REST. The entry's `agent` (also in
   the event) names the agent's credential, the approval and who approved it; the person sees that an agent recorded it,
   not which. If the person withdrew (also through a mail link), or asked to restrict, object or withdraw, after the
   agent asked, or a request of theirs to withdraw was open when the agent asked, the approved consent is refused
   (`409 privacy.refused_since_asked`); so is one asked for within 5 minutes after the refusal, as the clocks of two servers may
   differ. A request to restrict or object that still holds, however old, refuses it too
   (`409 privacy.restriction_in_force`): the person consents again themselves, or staff record it or lift the request.
   **A withdrawal never waits**, whoever records it. A module that records a
   consent through `SubjectConsents` because an agent called it puts `approval = "agent"` on its own endpoint.
5. Other modules ask before processing:

   ```rust
   let consents = context.require::<dyn autoxide_privacy::api::Consents>()?;
   if consents.has_consent(&tenant, user_id, "marketing.email").await? { /* send */ }
   ```

   Before a run over many people (a mailing, an export), `has_consent_many(&tenant, &user_ids, key)` answers the same
   rule for all of them with a few queries per thousand ids, returning the ids whose consent counts.

   `has_consent` answers exactly `effective` above, which is also `false` while a `restrict` / `object` request is in
   force for the purpose (see [Restriction and objection](#restriction-and-objection)). Processing that does not rest
   on consent asks `is_restricted(&tenant, user_id, key)` instead.

   Ongoing processing subscribes to `privacy.consent_recorded` and stops when
   `autoxide_privacy::api::withdrawal(&event)` returns the person and purpose (not when only one party's answer was withdrawn
   and the consent still counts, `after.consent_remains`); it also subscribes to
   `privacy.processing_restricted` / `privacy.processing_resumed` (`autoxide_privacy::api::restriction(&event)`).
   Mark the subscriptions that stop processing with
   [`allowed_while_read_only()`](MODULE_GUIDE.md#work-that-must-run-while-a-tenant-is-read-only), or they are skipped
   while the tenant's plan is read-only.
6. **Legal basis.** Each notice version states what the processing rests on (`legal_basis`): `consent` (the
   default), or a case where the law needs no consent — `vital_interest`, `emergency`, `state_function`, `contract`,
   `legal_obligation` (Law 91/2025, Article 19, clause 1, points a–đ; the list, with citations, is `legal_bases` in
   `GET /rules`; `GET /notices/{key}` and `current_notice` show it, so a form asks for consent only under `consent`) — with a required `basis_detail` naming the agreement, the law or the reason (the controller must be
   able to show it). A purpose not resting on consent takes no consent (`409 privacy.consent_not_basis`), and
   `has_consent` answers whether processing may go on: the purpose is in force and no `restrict` / `object` request is
   in force for it. A new version changing the basis must require consent again. An AI agent declaring a purpose or
   publishing a notice waits for a person's approval (202), since a basis other than `consent` lets processing go on
   for everyone. The monitoring the law asks for
   processing without consent (Article 19, clause 2: procedures, risk review, periodic checks, a channel for
   complaints) is the tenant's own organisation; the processing impact dossier is prefilled with each purpose's basis.
7. Consent must come freely from the person themselves (Law 91/2025, Article 9, clauses 1–2). When the account is
   locked out because someone else may have held it (reason `locked_out` of `auth.access_revoked`: the mailbox owner
   claimed an account a stranger registered with their address, reported "this was not me", or SCIM changed the
   email), every consent of the person in force at that moment is **voided** in the same transaction: the history gains a withdrawal
   with `channel: "voided"` (recorded by the system, `evidence` naming the event), the current answer becomes `false`
   and `privacy.consent_recorded` is emitted. No history entry is removed. Consents recorded after the lock-out stay, and so
   does what a guardian answered, which never went through the account. A consent sent with a session, API key or OAuth grant
   that the lock-out cut is refused (`401`), even when the server had already let the request in; a withdrawal is always
   recorded. Locking out an account of another tenant (staff of a parent tenant) voids nothing here. Runs while the module is on (a turned-off module only
   handles account deletion).

## People without an account

The law protects everyone whose data is processed, not only users: a guest buyer, a newsletter reader, a customer
entered by staff.

- A **subject** is a kind and a value: `email`, `phone` (international format, `+84…`), `contact` (id of a person
  record kept by another module) or `user` (a user id). `POST /subjects/resolve` returns its id, registering it the
  first time. Emails are trimmed and lowercased and must pass the server's one email rule (the same as accounts and
  mail: `email`, `email_mixed_scripts`, `email_confusable` say what to fix, also on the public request-link form, where
  the answer depends only on what was typed); phone numbers lose spaces, dots, dashes and parentheses, and `00` becomes
  `+`. A subject registered earlier with an address that rule now refuses keeps its id, but can no longer be found or
  registered by that address.
- **No email or phone number is stored or returned**: only an HMAC-SHA256 hash keyed per tenant from the server's key
  (`AUTOXIDE_SECRET_KEY`), enough to find the subject again. The same address in two tenants gives two unrelated
  subjects. The hash protects a copied database only when `AUTOXIDE_SECRET_KEY` is set
  (the server warns at start when it is not): without it the server's key is kept in that same database. Lookups also try keys kept in `AUTOXIDE_SECRET_KEY_PREVIOUS`, and a subject resolved again with an old key gets
  its hash written again with the current key (the raw value is not stored, so only a lookup can do that). A subject not
  looked up before its old key is removed can no longer be found by email or phone: keep old keys for as long as that
  matters ([OPERATIONS](OPERATIONS.md#rotating-the-root-key)).
- Staff record answers with `PUT /subjects/{id}/consents/{purpose_id}` (`privacy.consents.record`) and read them with
  `GET /subjects/{id}/consents` and `…/consents/history` (`privacy.consents.read`). The rules of [Consent](#consent)
  apply unchanged.
- Any module, also one in another repository, uses the stable kernel contract `dyn autoxide_kernel::privacy::SubjectConsents`,
  provided by this module:

  ```rust
  use autoxide_kernel::privacy::{ConsentChannel, Subject, SubjectConsent, SubjectConsents};

  let consents = context.require::<dyn SubjectConsents>()?;
  let guest = Subject::Email(address.to_owned());
  let notice = consents.current_notice(&tenant, "newsletter").await?; // show `notice.text` with the form
  let answer = SubjectConsent::grant("newsletter", notice.version, ConsentChannel::Web).evidence("signup form 7");
  consents.record_subject_consent(&tenant, &guest, answer).await?;
  if consents.has_subject_consent(&tenant, &guest, "newsletter").await? { /* send */ }
  ```

  Record the version the person actually saw (send it with the form), not the one in use when the form arrives: a notice
  published in between is refused with `privacy.notice_outdated`, and the person reads the new one.

  `privacy.consent_recorded` carries `subject_id` and `subject_kind`; `api::subject_withdrawal(&event)` reads a
  withdrawal of any subject (`api::withdrawal` keeps returning users only).
- **Exported files**: a [bulk export](guides/bulk-export.md) made by a member of staff may name people. Deleting an account
  deletes the files that person made; erasing someone does not reach into files others made, which is why the server
  keeps them only `AUTOXIDE_EXPORT_RETENTION_DAYS` days (7).
- **Withdrawing without an account**: put a withdrawal link in every mail. Its token comes from
  `SubjectConsents::withdrawal_token` or `GET /subjects/{id}/withdrawal-token?purpose_id=…`; the page behind the link
  sends it to the public `POST /withdrawals`. The token is signed per tenant, never expires and can only withdraw, so a
  forwarded mail gives a stranger no more power than the person has. When nothing is left to withdraw, nothing is
  recorded, so repeated clicks add no history entry and no event.
- **Export and erase** cover every module. `POST /subjects/{id}/export` (`privacy.requests.export`, audited) returns the
  kind, birth date, consent history, their requests and `modules`: what each other module holds. `POST /subjects/{id}/erase`
  (`privacy.requests.manage`) has every other module erase its part, then removes the hash, the birth date and the
  current consents; the history stays under the bare id as [proof](#consent-history-after-an-erasure). An AI agent's call to
  either waits for a person's approval.
  - Send `{"value": "<the email address or phone number>"}` for kinds `email` and `phone`: only a hash of it is kept, so
    it is checked against the hash and passed to the modules, never kept. `value` may also be omitted while a request of the
    person keeps that same address (`contact_email`): someone who asked for the link themselves is only an id to staff.
  - Kind `contact` takes no `value`: its id is known, so the modules are always asked, also with `skip_modules`.
  - If a module fails, the answer is `503 kernel.subject_data_failed` naming it, and the subject and their requests stay
    as they were: send the same call again to finish (an AI agent needs a new approval, the first one is used).
  - When nobody knows the value any more, or it can no longer be checked (a subject of a merged tenant, a root key
    removed), `{"skip_modules": true}` acts on this module only. For a merged tenant, resolve the value again in this
    tenant and erase that subject too: this reaches the modules.
  - A person can be registered twice, when a root key was rotated without keeping the old one and it was put back later.
    With `value` (and always for kind `contact`) both registrations are covered; with `skip_modules` an `email` or
    `phone` one is covered alone, so erase the other id too. The export's `subject` (birth date, representative) and
    the export event are those of the id you name: export the other id for its own.
  - The events `privacy.subject_data_exported` and `privacy.subject_erased` carry `modules`, `null` when they were left
    out.
  - An erased id takes no answer any more (`404 privacy.subject_not_found`); the same email registers a new subject.
    Erasing closes the subject's open requests like an account deletion (evidence
    `{"subject_erased": {"by": …, "modules": ["forms"]}}`, `modules: null` when they were left out).
  - Users are exported and erased through their account instead (`409 privacy.subject_is_user`), except one without an account or
    access in this tenant, whom `erase` takes ([when](#people-whose-account-is-gone)): send no `value`; export them with a
    request (`POST /requests/{id}/export`).
- **Commands of AI agents waiting for a person** (kernel): erasing clears the content of every approval request that
  names the email address, phone number or record, masks the address or number in its summary and reason, and expires it
  if it has not run; who decided what, and when, stays. The export of a command that also names somebody else holds only
  the parts that name the person (`left_out` lists what was left out, by path: `contact.name`, `to[]`); a name with no address, number or id next to it is not
  recognized as somebody else, so read the export before handing it over. A name alone, without one of those, is not found. A user is
  found by account id: an email address of theirs typed into a command is cleared 30 days after the request expired.
- **A module takes part** by contributing the stable kernel contract `dyn autoxide_kernel::privacy::SubjectData`
  ([module guide](MODULE_GUIDE.md#personal-data)). The core modules `mail`, `notifications` and `auth` do not
  take part yet: their delivery logs and invitations are not in the export and expire with their own retention periods.
  An address `mail` suppressed after a spam complaint or by hand is kept until staff delete it
  (`DELETE /api/v1/mail/bounces/{id}`).
- Requests without an account: see [Data subject requests](#data-subject-requests).

## Children

A child's data needs the consent of a parent or guardian (the legal representative). From a set age the child must
consent as well. Both thresholds are rules with an effective date: see `children` in `GET /rules`. Since 1 January
2026 a child is under 16, and from 7 both consents are needed. Sources: Law on Children 102/2016/QH13, Article 1; Law
91/2025, Article 24; Decree 330/2026/ND-CP, Article 60, clause 1.

- Record the birth date when a person may be a child: `PUT /subjects/{id}/birth-date` (`privacy.consents.record`;
  for a user, resolve `{"kind": "user", "value": "<user id>"}` first), `autoxide_privacy::api::Subjects::record_birth_date` from
  another module (a sign-up form that checked the age), or `PUT /me/birth-date` by the user themselves — once: the
  same date again changes nothing, another one is `409 privacy.birth_date_recorded` (staff correct it, so a child
  cannot make themselves an adult). **Without a birth date a person counts as an
  adult**: checking a person's age before processing their data is the tenant's duty (Decree 330/2026, Article 60,
  clause 1, point a, fines skipping it); the module only applies the birth date it is given.
- A parent or guardian answers with `guardian: {"relation": "parent" | "guardian" | "court_appointed", "name": "…"}`
  and a required `evidence` (how they were identified) on `PUT /subjects/{id}/consents/{purpose_id}`, or with
  `SubjectConsent::grant(…).guardian(…).evidence(…)`. Only for a child by the birth date recorded, or an adult with a legal
  representative recorded (below; `409 privacy.not_a_child` otherwise). The history records the `party`, relation and name.
- Every consent response shows `requires`: `subject` (an adult), `guardian` (a child under the age of own consent) or
  `guardian_and_subject`. A consent counts (`has_consent`, `has_subject_consent`, `effective`) only when every consent
  required is given to a notice version still in force.
- A withdrawal by anyone (the child, the guardian, a withdrawal link) ends both consents (Law 91/2025, Article 24,
  clause 3). Ask again for every consent required. A `restrict` / `object` request is lifted for a purpose only once
  every consent required was given again after it.
- A request for a child is made by the parent or guardian (Law 91/2025, Article 24, clause 2: the legal
  representative exercises the child's rights): `guardian` on every way to make a request, else
  `409 privacy.guardian_required` — except `withdraw_consent`, `restrict` and `object`, which only stop processing
  and are accepted from the child too. `guardian` for an adult: `409 privacy.not_a_child`.

### Adults with a legal representative

An adult who lacks, or has limited, legal capacity, or has difficulty understanding or controlling their acts, acts
through their legal representative (Law 91/2025, Article 24, clauses 2–3; Civil Code 2015, Articles 22–24, 136). A
court decides that status, so no age rule captures it: staff record it.

- `PUT /subjects/{id}/representative` `{"basis": "<court decision number and date>"}` (`privacy.consents.record`, MCP
  `set_subject_representative`); `{"basis": null}` clears it. The subject shows `representative_basis`.
- While recorded the person is treated as a child under the age of own consent (for a child by birth date too):
  `requires` is `guardian`, only the representative's consent (`guardian` with any relation — `parent`, `guardian`,
  `court_appointed` — and `evidence`) counts, and requests need `guardian` (same exceptions as above). Cleared, it is
  the reverse: the person's own consent counts and `guardian` is refused (`409 privacy.not_a_child`).
- Each change (set, cleared, or a new basis) withdraws the answers held (a history row and a
  `privacy.consent_recorded` withdrawal, channel `voided`): they were given under the former status, so ask the party
  now required again. Record only the decision's reference in `basis`, never a diagnosis. The basis is in the person's data export.

## Data subject requests

Every data subject has these rights, with or without an account (Law 91/2025, Article 4). Three ways in, same
deadlines and reminders:

- A signed-in user sends `POST /me/requests` (`access`, `provide`, `rectify`, `delete`, `restrict`, `object`,
  `withdraw_consent`, `protect`).
- A person **without an account** uses a link mailed to their own address: its token comes from
  `GET /subjects/{id}/request-token` (`privacy.requests.manage`, MCP `privacy.get_subject_request_token`) or
  `autoxide_privacy::api::Subjects::request_token`; the page behind the link sends it with the request to the public
  `POST /subject-requests` (channel `link`). The token is signed per tenant and valid 30 days. The endpoint takes no
  email or phone number, and a forged token, another tenant's, or one of an erased subject all answer the same
  `400 privacy.invalid_request_token` (`privacy.request_token_expired` once expired), so nobody can probe which
  subjects exist. At most 5 open link requests per subject (`429 privacy.too_many_open_requests`).
  - **Status:** the same token, sent to the public `POST /subject-requests/status` (in the body, paged like any list),
    lists every request about that person with only `kind`, `status`, `received_at`, `respond_by`, `due_at`,
    `closed_at`, and what staff wrote for the person: `extension_days` / `extension_reason`, `resolution` and
    `refusal_basis` — never the details or who made it. Same errors as above. The `Location` of
    `POST /subject-requests` names this endpoint.
  - **New link by email:** the public `POST /subject-requests/links` `{"email"}` always answers `202` with no body.
    The address is looked up later by the job `privacy.send_request_link` (its payload holds only the id of the ask),
    so neither the answer nor its timing tells whether it is known. Every ask records the event
    `privacy.request_link_requested` (only `link_id`), matching or not, so the audit log and webhooks cannot tell. The
    mailing module (`notifications`) then calls `api::RequestLinks::request_link_mail` and sends exactly one mail to the
    typed address either way: when it matches a subject of kind `email` (users sign in instead), the page the tenant set
    in `privacy.link.subject_request` (`{token}` filled, a fresh token) or the token itself; otherwise a mail saying the
    address cannot be used to get a link (`notifications.privacy_request_none`). On a server with no shared SMTP server
    the mail goes through the tenant's own SMTP server, whose operator sees which of the two it is. Limits: 10 asks per
    hour per network (`429 privacy.request_link_rate_limited` with `Retry-After`), 3 asks per day per address (the 4th
    locks the address for 24 hours: still `202`, nothing sent), and 60 asks per hour for the whole tenant
    (`429 privacy.request_link_busy` with `Retry-After`, the same for every address; going over locks the tenant's asks
    for one hour from that ask). These limits are per tenant: a server with many tenants takes that many times more. Asks dropped there can still be served by signing in, or by staff issuing a token
    (`GET /subjects/{id}/request-token`). The typed address is kept one day at most (`privacy_request_link`, retention
    `privacy.request_links`).
- Staff record a request received in person, on paper, by phone or mail with `POST /requests` (`received_at` may be
  past), for a user id or the id of a subject without an account (`POST /subjects/resolve`).

Two deadlines per request (Decree 356/2025, Article 5):

| Kind | First answer | Carry out | With processors / third parties | One extension, at most |
| --- | --- | --- | --- | --- |
| `withdraw_consent`, `restrict`, `object` | 2 working days | 15 days | 20 days | 15 days |
| `access`, `rectify`, `provide` | 2 working days | 10 days | 15 days (`rectify`), 10 days (`access`, `provide`) | 10 days |
| `delete` | 2 working days | 20 days | 30 days | 20 days |
| `protect` | 2 working days | 15 days | 15 days | 15 days |

Working days skip Saturday and Sunday (Vietnam time); public holidays are unknown, so a computed deadline can only be
earlier than the real one. With `privacy.requests.manage`, staff record the first answer, assignee or third-party
involvement (`PATCH /requests/{id}`; a new assignee also records `privacy.request_assigned`), extend once with a reason before the deadline (`POST /requests/{id}/extend`) and
close as `completed` / `rejected` (`POST /requests/{id}/close`; a completed `withdraw_consent` withdraws
the consents recorded before the request, for its purpose or for every purpose when it names none; a consent given after the
request is the newer answer and stays, looked at apart for the person and for their guardian). Refusing a `delete`,
`withdraw_consent`, `restrict` or `object` request needs a `refusal_basis`: one of `legal_bases` whose `refuses` lists
the kind (the cases of Article 19; for `delete` also `others_rights`: carrying it out would harm others' rights,
Article 4, clause 3) — the law allows refusing those only then (Law 91/2025, Article 10, clause 1; Article 14, clause
2). Other kinds take no `refusal_basis`.

The person must be told when a request is extended (with the reason, Decree 356/2025, Article 5) or cannot be carried
out (Law 91/2025, Article 13, clause 3; Article 14, clause 5): extending and closing record
`privacy.request_outcome` (`outcome`: `extended`, `completed` or `rejected`; ids and dates only) for the module that
sends notifications; the person reads the reason with the request (`GET /me/requests/{id}`, or the status page of
their link).

Staff find their work with filters on `GET /requests` (and MCP `list_requests`): `status`, `user_id`, `kind`,
`assignee_id`, `due_before` (open requests due before a moment: now for overdue ones), and `sort=due` (soonest
deadline first). `access` / `provide` are answered with the person's own export (`POST /requests/{id}/export`,
`privacy.requests.export`, audited; an AI agent's call waits for a person's approval), or, for a subject without an
account, `POST /subjects/{id}/export` (the request endpoint answers `409 privacy.subject_without_account`).

`delete` is carried out by deleting the account (`DELETE /api/v1/auth/end-users/{id}` for an end user,
`DELETE /api/v1/auth/users/{id}` for staff, or the person's own `DELETE /api/v1/auth/me`): the
`auth.user_deleted` event erases the free text of the person's requests (every `resolution` becomes "The account was
deleted." and `subject_deleted_at` is set), drops their current consents and cancels their open requests — except `delete`,
`restrict` and `object`, which stay open until every module has handled the event (job `privacy.finish_deletion`; staff cannot
close them: `409 privacy.request_closing_itself`). Then what the person's export still holds outside `privacy` is counted and
they close: `delete` → `completed`, with the count in its evidence; `restrict` / `object` → `cancelled` when nothing is left,
otherwise `completed`, so the restriction stays in force for what a module must keep (the audit log, for instance). The consent
history stays as [proof](#consent-history-after-an-erasure). Other
modules erase their own part on the same event; `mail`, for instance, deletes the mail log entries and bounce records
linked to the account (a sender links them with `Mail::to_user`), keeping only an address's spam complaint or manual
suppression — the person's own refusal of mail — unlinked from the account. The event carries the id only, so no email
address lingers in event payloads, webhook deliveries or the audit log.

### People whose account is gone

The `auth.user_deleted` event cleans up at once, in the tenant that had the account. The daily job `privacy.forget_gone` (each
tenant, at night Vietnam time) finishes what the event could not reach: a person who worked here from another tenant (their
account was deleted there), or a row a module recorded after it had handled the event. It asks **every** module, also a
turned-off one, whose data it holds (`PersonalData::people`), so a person who left only a note or a file is found too. For each it
has the accounts module record the same event in this tenant, and every module here erases its part.

A user id is in one of three states, and the job acts only on the second:

| State | What happens |
| --- | --- |
| Has an account, in any tenant | Nothing |
| Its last account **was deleted**, and that deletion counts here | Erased |
| Unknown: nobody deleted it as far as the server knows | Nothing |

*Unknown* is an id that never was an account (typed by staff, imported), the account of a tenant that was erased, and an account
lost when a database was restored from an older backup. An account that is merely not found is never taken for a deletion.
Whoever has an account again after such a restore did not leave: once the job sees the account, the earlier deletion no longer counts.
Restoring the same tenant once more, from a backup taken after the deletion, brings back the deletion as well: what the person recorded in other
tenants between the two restores is then erased.

Since a split a person may have an account in both tenants. Deleting one is not leaving: they may go on working in either tenant with the
other, and that one may go with its tenant, which nobody asked for. So only the deletion of the **last** account counts, never an earlier one,
also not once the last one is deleted too. What a tenant that saw an earlier one recorded after it stays until someone asks. Whether the deleted account was the last one is asked of every tenant right after the deletion.
When that is not possible (a tenant is being moved, a database does not answer) it stays unknown, since an account missing later may have
gone with its tenant: what is left of the person stays, and staff erase on request. A tenant that never took part in a split or a merge
has nobody to ask.

A deletion is a request to **one** tenant, the controller that received it. It counts:

- in the tenant that carried it out, for what it held then; not for what a merge brings it later;
- in a tenant split off **after** the deletion, which holds a part of that data;
- for staff, in the tenants they may work in with that account: child tenants, sandboxes, and every tenant for platform staff. Only
  while neither such a tenant nor one above it was split or merged since: a split or a merge changes who works where and whose data is
  where. What an earlier deletion had not reached by then stays until someone asks.

Someone who dropped a spare account here and went on working here with the one of the parent tenant did not ask to have that later work
erased: when they leave the parent, it stays. The record of a deletion goes with the tenant that keeps it: once that tenant is erased, the
other tenants the person worked in no longer act on it.

It does not count in a tenant split off **before** it, even one that is a child of the tenant it left, nor when the tenant it left has
since been merged into another and the account is deleted there. Since the split the two are
separate controllers of what each holds: the split transfers data for the new tenant to go on processing it (Law 91/2025,
Article 17, clause 1, point c), and each carries out the requests it receives (Article 4, clause 5; Article 14). The law does not
make the first tenant pass a later request on: who answers data subjects is settled in the transfer agreement (Decree 356/2025,
Article 7, clause 1, point e). So the server erases nothing in the other tenant, and does not tell it who left. The one exception
is a member of staff whose account is newer, by more than a day, than the last split or merge of either tenant or of a tenant above it: they can
only have worked there.

**When such a person asks this tenant** (or the other tenant passes their request on, as agreed), staff record it with their user id
and carry it out: `POST /subjects/resolve` `{"kind": "user", "value": "<user id>"}`, `POST /requests` (`kind: delete`), then
`POST /subjects/{id}/erase`. Every module here erases its part as after an account deletion, within moments, and the request
closes by itself with its evidence. No other tenant is touched, then or later. Find the id in the module that shows the person. This works for
someone this tenant holds data about, in any module, who has no account and no access here (`409 privacy.subject_is_user`
otherwise: delete the account). It covers what this tenant holds now. While the person still has an account in another tenant,
the request is not kept as the proof of a deletion: if they come back and later delete that account, what is recorded
here in between stays until they ask here again.

**Before a split or a merge** the same sweep runs for the tenants involved, while they are still served, and the run waits until every
module erased its part: afterwards the deletion no longer counts for the rows that left or arrived. If the sweep cannot be sure (as
below), nothing changes: a run started through the API waits and tries again every few minutes, one started with the command stops with
the reason and is resumed by hand. While the module `privacy` is turned off there is no such sweep.

The job:

- asks about each person once a night, however many modules hold their data, in pages by user id;
- never touches a person without an account (`email`, `phone`, `contact`);
- does not record the event again for a person while a module still has to handle the previous one;
- goes on without a module that cannot answer, then fails, so it is retried and shows up among the failed jobs;
- changes nothing while it cannot be sure: the database of a tenant does not answer, or a tenant is being moved, split or
  merged (a move whose job gave up holds nothing back).

The proof of a deletion or of such a request is a row with the user id alone (`auth_deleted_account`): no name, no address. It is kept as long as the
tenant. Deletions carried out before release 0.9.2 have no such row, so what is left about those people counts as unknown.

| Module | Lists a user who |
| --- | --- |
| `notes` | owns a note (also in the trash), or put someone's note in the trash |
| `files` | uploaded a file or started an upload, made or revoked a share link, or put a file in the trash; nobody while the module is turned off without a storage it can open (it could not erase them) |
| `notifications` | has an inbox message, a preference, a device or browser, a delivery setting, or a delivery log entry with an address or values |
| `mail` | is linked to a mail log entry, a bounce record or a waiting private mail |
| `privacy` | has a current consent, a request, a birth date, or consent evidence without an end date |
| the kernel | has interface flags, made a share, started an import or an export, or whose agent's command waits for approval |

Only ids known to be accounts are listed, because everything kept under a listed id is deleted once that account is. So these
alone do not lead to a person, though they are erased or cleared once something else does: being the receiver of a share, a
file attached to a record that carries their id (`hr.employee:<id>`), a mention in somebody else's agent command, and the
audit log, which keeps who did what for its legal retention. `auth` does not take part: when a member of staff from another
tenant recorded an identity verification here, their id stays in that record.

**After restoring a database from an older backup** ([OPERATIONS](OPERATIONS.md#backups-and-recovery)), accounts made since that
backup are gone; nobody deleted them, so nothing about their owners is erased. Accounts deleted since are back, with their data:
delete them again.

A deletion
held for over a day, by a move or by a module that cannot finish its part, logs a warning and counts in the metric
`privacy_deletions_held_total` (`reason`: `tenants_moving`, `modules`). Meanwhile a withdrawal through a link and what staff record for a person this tenant already holds data under are
accepted, and checked again once the answer is known.

Closing a `delete` request stores **evidence** on it (in the `privacy.request_updated` event and the person's export):
closed by the account deletion → `{"account_deleted": {"event_id", "checked_at", "remaining": {module: entries}}}` (the
`auth.user_deleted` event, kept in the audit log; while the request waits, only `event_id`); closed by staff as `completed` → `{"confirmed": {"by", "checked_at", "remaining": {module: entries}}}`,
what the person's export still held then outside `privacy` (a partial deletion is allowed; the remainder is on record).
A `delete` request of a subject without an account is carried out with `POST /subjects/{id}/erase`, which closes it.
Closing it by hand as `completed`, for a deletion done in part, records `remaining: null`: what is left was not checked.

### Consent history after an erasure

The controller must keep the consents and prove them in a dispute (Decree 356/2025, Article 6, clause 2); the right to
erasure does not remove that duty (Law 91/2025, Article 4, clause 3, point b; Article 14, clause 2), but nothing is kept
longer than its purpose needs (Article 3, clause 3). So, once a person (with or without an account) is erased:

| Of each history entry | Kept |
| --- | --- |
| Id of the person, purpose, notice version, channel, party, answer, time | Until the tenant is deleted |
| Name of the parent or guardian and `evidence`, of a **consent given** | 3 years from the erasure (`consents` in `GET /rules`; retention `privacy.consent_proof`), then removed by the job `privacy.remind` |
| The same, of a **withdrawal** | Removed at once |

No law names the period: 3 years is the general time limit for civil claims (Civil Code 2015, Articles 429 and 588).
**Tell the person**: whoever asks to be erased must be told what could not be erased and why (Law 91/2025, Article 14,
clause 5). For example, in the `resolution` of the request or your account deletion page: "We keep the record of the
consents given, with the proof of who gave them, for 3 years in case of a dispute." For people erased before
the period existed the 3 years count from the upgrade that brought it, or from the night the daily job finds their
[deletion](#people-whose-account-is-gone). Staff cannot record an answer, a request, a birth date or a representative for a
user id whose account was deleted, nor for one nobody here knows (`404 privacy.subject_not_found`). Someone whose account is not
in this tenant (staff of the parent tenant working here through a delegation, platform staff with a support grant, a customer who
came with a split) can be recorded while they may enter this tenant, and otherwise as long as a module of this tenant holds data
about them. What another module records for
a deleted account is found by the daily job.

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
`individual` / `public`); never dated before detection, never overwritten. A public notice is for when not everyone
can be reached in time, and each person must still be notified as soon as possible (Decree 356/2025, Article 29,
clause 3): record that with a later `individual` notification (`subjects_individually_notified_at`); the first notice
(`subjects_notified_at`, `subjects_notice_method`) stays. A breach closes only once the required notifications are
recorded, including that follow-up after a public notice — also when the subjects were notified publicly without
being required to — and the report confirming the breach that the controller must draw up (Law 91/2025, Article 23,
clause 2): `confirmation_reference` and `confirmed_at` on `PATCH /breaches/{id}`, else
`409 privacy.breach_confirmation_missing`.

Breach records survive tenant deletion and are deleted by the hourly job five years after the breach was closed
(retention `privacy.breaches`; `keep_years_after_closed` in the rules). The law sets that period for breaches of
location or biometric data (Decree 356/2025, Article 29, clause 1, point c, counted from when the breach was remedied);
the module keeps every breach the same way.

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
waits for a person's approval (202), over REST and MCP alike. A filed impact assessment must be updated every six
months from its first filing when a new purpose or a new party appears, and within 10 days after a reorganisation, an
end of activity, dissolution or bankruptcy, a change of the party providing data protection services, or of the
business lines (Law 91/2025, Article 22; Decree 356/2025, Article 20; `update_months` / `update_days` in the rules).
The server sets `update_due_at` (with `update_reason`) on the filed version in force when it sees such a change itself:
a purpose declared (the next six-month mark) or the protection unit or contact of the legal-entity profile changed
(10 days); the other changes are for staff to follow. Completing the next version ends it. Filing and updates go to the personal data protection authority of the Ministry of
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
whole profile (an omitted text is cleared), sends `ETag` / takes `If-Match`, or `If-None-Match: *` when you saw no profile yet (`412` carries the current profile), and
sending the stored values again changes nothing. Reading needs `privacy.dossiers.read`, writing
`privacy.dossiers.manage`, as for the dossiers it feeds. MCP: `get_controller_profile`, `set_controller_profile`; event
`privacy.controller_updated`.

A dossier started with `prefill: true` copies the profile into `parties` (first line, before the recipients or the
parties abroad) and `protection_contacts`; nothing is copied while the profile is not set. The copy is the dossier's
own text: editing the profile later changes no dossier, and a completed or filed version stays exactly as filed. A new
version of a dossier copies the previous version, not the profile.

## Concurrent edits

One request, dossier, purpose and the legal-entity profile carry a version, returned as `ETag`. Send it back in `If-Match`
and a change made in between answers `412 precondition_failed` instead of being overwritten. It is accepted on:
`PATCH /requests/{id}`, its `/extend`, `/close`, `/lift` and `/contact/confirm`; `PATCH` and `DELETE /dossiers/{id}`, its
`/finalize` and `/submission`; `PATCH /purposes/{id}` and `POST /purposes/{id}/notices`; `PUT /controller`. MCP tools take
the same value as `version`. It is in the body too: `version` of a request and of the profile, `etag` of a dossier and of a
purpose (whose `version` is something else).

An AI agent's call that waits for a person's approval must send it (`428 kernel.approval_version_required`): the person
approves one version of the record.

## CSV files

Two [bulk exports](guides/bulk-export.md), with what the lists show and no more: `privacy.requests`
(`privacy.requests.read`) and `privacy.breaches` (`privacy.breaches.read`), both at the root unit. The contact address of
a request is never in the file. The consent history has no such file: it is given person by person.

## Personal data export

The part of this module in a person's data export (account or subject): their consents and history, and every request with
its deadlines, the reason it was extended, refused or lifted, the proof of an erasure, and the contact address they left.
What describes someone else is left out and named in `left_out` (for consents, in the account's export only): `evidence` of
an answer a guardian gave,
`contact_email` when someone else made the request or nobody confirmed the address, `contact_confirm_reason`. Ids of staff
are not given, here or under `/me`.

## Splitting and merging tenants

- **Split**: every privacy record (dossiers included) stays with the source tenant; so does the legal-entity profile; the new
  tenant is another controller and declares its own purposes and asks for consent again. From then on a request, or an account
  deletion, at one of the two tenants does not reach [the other](#people-whose-account-is-gone).
- **Merge**: purposes, notices, consent history, requests, breaches and dossiers move to the receiving tenant (open
  deadlines keep their reminders); current consents do not (consent to one controller is not consent to another). An imported
  purpose shows `inherited: true` and takes no new consent until the receiver publishes its own notice version. A
  `key` declared in both is reported by the merge plan: first turn the purpose off and change its key at the tenant
  being merged (`PATCH /purposes/{id}`). The legal-entity profile does not move: the receiving tenant keeps its own.
  Subjects move too, so a user's birth date follows them on a merge. On a **split** subjects stay with the source
  tenant: record the birth date of a child again in the new tenant, or they count as an adult there; an email or phone subject is hashed with the merged tenant's
  key and is not found again by its value (a new lookup registers a new subject, with no consent).

## Reminders

Hourly job `privacy.remind` records `privacy.request_deadline` / `privacy.breach_deadline` / `privacy.dossier_deadline`
events before a deadline (48 hours for requests, 24 for breaches, 72 for dossier updates; never before half of the time
allowed has passed, so a request due in two days is reminded of after one, not on arrival) and when it passes
(`overdue: true`). Each deadline is reminded of on its own: a request recorded late, or a job that did not run for a
while, gives one event per deadline whose moment has passed; a deadline moved closer is reminded of again only if its
moment has already come. The events reach the audit log, webhooks and
other listeners, and `notifications` sends the request and breach ones to the holders of `privacy.requests.manage` /
`privacy.breaches.manage`, or to tenant admins when nobody holds them
([built-in notifications](NOTIFICATIONS.md#built-in-notifications)). `privacy.dossier_deadline` goes to the holders of `privacy.dossiers.manage`, or to tenant admins when nobody holds it.
`privacy.request_outcome` (a request extended or closed) goes
to the data subject (account), and to the address left with the request (`contact_email`) for a person without an
account or a parent or guardian: see [Contact address](#contact-address).

### Contact address

A request may carry `contact_email` (REST `POST /me/requests`, `POST /subject-requests`, `POST /requests`, and the MCP
tools `submit_my_request`, `record_privacy_request`) so the person, or the parent or guardian who made it, is told of an
extension and the outcome. Through a request link without `guardian`, it must be the email address of the person the
link was sent to (otherwise `422` on `contact_email`). It is kept only for someone who needs it (a request with `guardian`, or for a subject without
an account; a signed-in person is told through the account and the address is dropped), never returned by the API or put
in an event, and deleted 24 hours after the request closes, or when the subject is erased. A module that sends mail
asks `OutcomeRecipients` (`autoxide_privacy::api`) for it when it sends, and reads the event with
`api::request_outcome`.

## Permissions

Staff permissions apply to the whole tenant and must be granted at the root unit (a branch grant → `org_out_of_scope`).
Reading purposes, answering for yourself and sending your own requests need only sign-in; withdrawing through a mail
link (`POST /withdrawals`) needs nothing but the link.

| Permission | Allows |
| --- | --- |
| `privacy.purposes.manage` | Declare purposes, publish notices |
| `privacy.consents.read` | Read anyone's consents and history; read subjects without an account |
| `privacy.consents.record` | Record a consent given on another channel (also a parent's or guardian's); find or register subjects, record birth dates, get withdrawal-link tokens |
| `privacy.requests.read` | Read every request |
| `privacy.requests.manage` | Record, handle, extend, close requests; lift a completed restriction or objection; erase a subject without an account |
| `privacy.requests.export` | Export all the data of an `access` / `provide` request's subject (sensitive: step-up when the tenant asks for it); export a subject without an account |
| `privacy.breaches.read` | Read the breach register |
| `privacy.breaches.manage` | Record and update breaches and notifications |
| `privacy.dossiers.read` | Read and export the register and impact assessment dossiers |
| `privacy.dossiers.manage` | Draft, complete, revise dossiers and record their filing |
