# Personal data compliance (`privacy`)

[Tiếng Việt](PRIVACY.vi.md)

The `privacy` module helps a tenant (the data controller) meet the duties of Vietnam's Law on Personal Data
Protection No. 91/2025/QH15 and Decree 356/2025/ND-CP (both in force since 1 January 2026). It is neutral: any
product can use it. Every route is under `/api/v1/privacy`; the full contract is in the OpenAPI document.

The deadlines below are **data with an effective date**, not code: `GET /api/v1/privacy/rules` lists every version
and the legal texts it follows. A request or breach keeps the version in force on the day it was received or
detected (`rule_version`). This is not legal advice; the tenant stays responsible for its own compliance.

## Consent

1. Staff with `privacy.purposes.manage` declare each **purpose** data is processed for
   (`POST /purposes`): a stable `key` (`marketing.email`), a name and the **notice** the person reads — the data
   processed, the purpose, who controls the data, the person's rights (Law 91/2025, Article 9). A new text is a new
   **version** (`POST /purposes/{id}/notices`); versions never change.
2. A person answers for themselves: `PUT /me/consents/{purpose_id}` with `granted` and the `notice_version` they
   read. Consent must name the version in use (otherwise `409 privacy.notice_outdated`); withdrawing always works.
   Silence is never consent: no answer means `false`.
3. Every answer is appended to a history that is never changed (`GET /me/consents/history`): the proof the
   controller must keep (Decree 356/2025, Article 6). Staff record answers given on paper or by phone with
   `privacy.consents.record` (`channel`, `evidence`), and read anyone's with `privacy.consents.read`.
4. Another module asks before processing:

   ```rust
   let consents = context.require::<dyn autoxide_privacy::api::Consents>()?;
   if consents.has_consent(&tenant, user_id, "marketing.email").await? { /* send */ }
   ```

   A module that keeps processing running subscribes to `privacy.consent_recorded` and stops when
   `autoxide_privacy::api::withdrawal(&event)` returns the person and purpose.

## Data subject requests

A person sends a request with `POST /me/requests` (`access`, `provide`, `rectify`, `delete`, `restrict`, `object`,
`withdraw_consent`, `protect`); staff record requests received on another channel with `POST /requests`
(`received_at` may be in the past). Each request gets two deadlines from the rules (Decree 356/2025, Article 5):

| Kind | First answer | Carry out | With processors / third parties | One extension, at most |
| --- | --- | --- | --- | --- |
| `withdraw_consent`, `restrict`, `object` | 2 working days | 15 days | 20 days | 15 days |
| `access`, `rectify`, `provide` | 2 working days | 10 days | 15 days (`rectify`), 10 days (`access`, `provide`) | 10 days |
| `delete` | 2 working days | 20 days | 30 days | 20 days |
| `protect` | 2 working days | 15 days | 15 days | 15 days |

Working days skip Saturday and Sunday (Vietnam time); public holidays are not known, so a computed deadline can
only be earlier than the real one. Staff with `privacy.requests.manage`:

- record the first answer, the assignee, or that third parties must act (`PATCH /requests/{id}`);
- extend once with a reason, before the deadline passes (`POST /requests/{id}/extend`);
- answer `access` / `provide` with the same export the person gets from `GET /api/v1/auth/me/export`
  (`POST /requests/{id}/export`, permission `privacy.requests.export`, recorded in the audit log; an AI agent's
  call waits for a person's approval);
- close as `completed` or `rejected` (`POST /requests/{id}/close`). Closing a completed `withdraw_consent`
  request with a purpose records the withdrawal in the consent history.

A `delete` request is carried out by deleting the account the usual way (`DELETE /api/v1/auth/users/{id}`, or the
person's own `DELETE /api/v1/auth/me`): the `auth.user_deleted` event closes the person's open requests (`delete` as
`completed`, the others as `cancelled`), erases their free text and drops their current consents. The consent history stays, holding only the person's id.

## Breach register

Staff with `privacy.breaches.manage` record a personal data breach (`POST /breaches`) with what the notification
to the authority must say (Decree 356/2025, Article 28): description, data kinds, numbers affected, possible
consequences, measures, contact. The server sets:

- `authority_due_at`: 72 hours after detection, to notify the personal data protection authority
  (Law 91/2025, Article 23);
- `subjects_due_at`: when location or biometric data is concerned (`special_data`), 72 hours to notify the
  people affected (Decree 356/2025, Article 29).

Record each notification with `POST /breaches/{id}/notifications` (`authority` with its reference, or `subjects`
with `individual` / `public`); a notification cannot be dated before detection nor overwritten. A breach closes
only once the required notifications are recorded. Breach records
are kept when a tenant is deleted (Article 29 asks for five years after the incident is resolved).

## Splitting and merging tenants

When a branch is split into its own tenant, every privacy record stays with the source tenant: the new tenant is
another controller, so it declares its own purposes and asks for consent again. When a tenant is merged into
another, its purposes, notices, consent history, requests and breaches move to the receiving tenant (open
deadlines keep their reminders); its current consents do not — consent given to one controller is not consent to
another. An imported purpose shows `inherited: true` and takes no new consent until the receiving tenant publishes
its own notice version. If both tenants declared the same purpose `key`, the merge plan reports it: at the tenant
being merged, turn the purpose off and change its key with `PATCH /purposes/{id}` first.

## Reminders

The hourly job `privacy.remind` records `privacy.request_deadline` and `privacy.breach_deadline` events before a
deadline (48 hours for requests, 24 hours for breaches) and when it passes (`overdue: true`). They reach the audit
log, webhooks and anything else that listens to events.

## Permissions

All staff permissions apply to the whole tenant and must be granted at the root unit; a grant at a branch is
refused with `org_out_of_scope`. Reading purposes, answering for yourself and sending your own requests only need
to be signed in.

| Permission | Allows |
| --- | --- |
| `privacy.purposes.manage` | Declare purposes, publish notices |
| `privacy.consents.read` | Read anyone's consents and history |
| `privacy.consents.record` | Record a consent given on another channel |
| `privacy.requests.read` | Read every request |
| `privacy.requests.manage` | Record, handle, extend, close requests |
| `privacy.requests.export` | Export all the data of an `access` / `provide` request's subject (sensitive: step-up when the tenant asks for it) |
| `privacy.breaches.read` | Read the breach register |
| `privacy.breaches.manage` | Record and update breaches and notifications |
