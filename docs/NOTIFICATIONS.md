# Notifications

The `notifications` module sends **security and transactional** notifications over email, SMS, web push, mobile push
and an in-app inbox. Modules declare kinds; people choose which they get; platform staff can notify the admins of
every tenant. Per-endpoint contract (paths under `/api/v1/notifications`, permissions, templates, branding): OpenAPI;
MCP tools: [`guides/mcp.md`](guides/mcp.md).

**No advertising**: no marketing category, advertising label or advertising opt-out process. (Email of a kind people
may turn off carries a one-click unsubscribe for that kind: [below](#turning-email-off-from-the-mail).) A kind can require consent to a
`privacy` purpose ([Kinds that need consent](#kinds-that-need-consent)), but a module of yours that advertises must
still follow the law on advertising messages (in Vietnam, Decree 91/2020/ND-CP).

## Kinds and categories

A **kind** (`notifications.platform_notice`, or in your module `notes.note_shared`) has:

- **category**: `security` (sign-in, password: always sent, cannot be turned off) or `transactional` (caused by
  something the person did: on unless turned off);
- **channels** it may use: `email`, `sms`, `web_push`, `in_app`, `mobile_push`;
- **default texts**: title, body, short text (SMS, push) in English with `{name}` places; Vietnamese in the declaring
  module's `locales/vi.json`;
- optionally a **consent purpose** (`consent_purpose` in `GET /kinds`): see below;
- whether it is **server-only** (`server_only` in `GET /kinds`): see below.

### Server-only kinds

Only the server sends a server-only kind (the declaring module calls `Notifier::notify` when the event happens). The
manual send endpoints (`POST /messages`, `POST /messages/email`) and MCP tools refuse it (422, error `automatic` on
`kind`), and `POST /messages/{id}/retry` refuses a message of it that was sent by hand. Every `security` kind is
server-only; declare any other kind whose text speaks for the system with `.server_only()`, so a holder of
`notifications.send` cannot send that text with their own link. Every kind of this module is server-only.

### Kinds that need consent

A transactional kind declared with `.requires_consent("marketing.email")` reaches only users whose consent to that
purpose of the [`privacy` module](PRIVACY.md) counts (`Consents::has_consent`: given, not withdrawn, purpose on, notice
not replaced). It is checked when the notification is recorded **and again right before each message is sent** (or
summarized in a digest), so a consent withdrawn while a message waits stops it. Otherwise every channel is skipped with
`no_consent` (not an error). Also `no_consent`, the safe default: a raw email address or phone number as recipient (no
account to hold a consent), a purpose the tenant has not declared, and a server without the `privacy` module. Security
kinds cannot require consent; plain transactional kinds never ask.

## How a notification is sent

1. A module calls `Notifier::notify` (from an event handler or job, never inside its own write transaction) with kind,
   recipient (user, email, phone number, every tenant admin, or everyone holding a permission at [a
   unit](#sending-to-a-group) or at [any of several](#one-message-about-several-units)), text values, optional link and a **required**
   `dedupe_key`.
2. Channels = the kind's, minus those the person turned off (security ignores preferences), minus those without an
   address (account email, phone, push subscriptions), minus those with no provider on the server or in the tenant's plan. Each recipient gets
   at most `AUTOXIDE_NOTIFICATIONS_PER_RECIPIENT_PER_HOUR` (20) transactional notifications per hour.
3. One message per channel goes to the send log with a delivery job, in one transaction. The same kind, recipient and `dedupe_key`
   returns the same messages and sends nothing new: retry safely. The same key to another recipient is a new
   notification (`tenant_admins` counts as its own recipient).
4. The job re-reads the message, skips it (`preference_off`) when the person has turned that kind off since (security
   ignores this; a digest leaves such kinds out), renders it (tenant template, else translation, else English) and hands it to the
   provider (for email, handing it to `mail`, which then retries delivery itself for days). Temporary errors retry
   with backoff, up to 10 runs; permanent errors (and a temporary one on the last run)
   mark it `failed` with an `error_code`; `POST /messages/{id}/retry` sends it again.
5. [Quiet hours and digest](#quiet-hours-and-email-digest) may hold a transactional message; security never.

A tenant whose plan is read-only still gets its notifications on every channel, digests and retries included: this module
and `mail` are foundation modules, whose jobs no plan holds back. The jobs and event handlers of **your** module do wait
or are skipped then, unless marked
[`allowed_while_read_only()`](MODULE_GUIDE.md#work-that-must-run-while-a-tenant-is-read-only).

Skipped channels appear in the result (`skipped`) and the send log with a reason: `preference_off`, `no_address`,
`channel_disabled`, `throttled`, `no_consent`.

## Channels and providers

| Channel | Provider (kernel trait) | Address |
|---|---|---|
| `email` | `Mailer` (module `mail`) | the account's email once verified (unverified: `no_address`, security kinds too; checked again right before sending), or the email given. An admin must verify their email to get notifications by email |
| `sms` | `SmsSender` | the phone number given (`Recipient::Phone`), international (`+84912345678`, `0084…`); a national number (`0912…`) only with `AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE` set. For a **user**: their verified phone number from module `auth` (unverified, none, account disabled, or `auth` off: `no_address`; checked again right before sending) |
| `web_push` | `WebPushSender` | browsers registered with `POST /me/push-subscriptions` (key: `GET /public/web-push-key`); the endpoint must be `https` on a push service host in `AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS` (checked again when sending) |
| `mobile_push` | `MobilePushSender` | FCM / APNs tokens registered with `POST /me/device-tokens` (`platform`, `token`, `app_id`) |
| `in_app` | built in | the user's inbox (`GET /me/inbox`) |

- SMS and push providers are your own modules implementing the trait with the provider's keys (FCM / APNs connectors
  are not in the core; tests use fakes). **No provider, or not in the tenant's plan → channel off**: its message is `skipped` with
  `channel_disabled`, not an error, never retried; other channels go as usual.
- Push secrets (browser `auth` key, device tokens) are stored encrypted; tokens are never returned. A subscription or
  token the push service reports gone is removed at once; a device token the provider rejects, or failing 10 times in a
  row, too.
- Each person has at most 10 browser subscriptions and 10 device tokens; registering one more removes the one unused
  longest (event `notifications.push_subscription_removed`, reason `limit`).
- Push goes to each registered browser / device once per message. One that fails does not stop the others; the message
  is retried only while no browser / device got it, so a retry never repeats it on one that did (one that failed while
  others got it misses that message). If the worker dies after the push service accepted a message but before the
  send log is written, the job runs again and those browsers / devices get it a second time. Every push carries the
  message ID (`PushContent::reference`): a connector should send it as the web push `Topic` (RFC 8030) / collapse key,
  and a service worker should show notifications with it as `tag`, so a repeat replaces the first instead of showing
  twice.
- When `auth` locks an account out because someone else may have held it (`auth.access_revoked`, reason
  `locked_out`, e.g. the mailbox owner takes back an account a stranger signed up first) its browser subscriptions and
  device tokens are removed, and its preferences and delivery settings go back to the defaults; with reason
  `recovered` (reset by email) only the push channels are removed.

## For people: inbox and preferences

- **Inbox** (`/me/inbox`): filters `state` (`inbox` = not done, default; `done`, `saved`, `all`), `unread=true`,
  `kind`, `category`, `reason`. `PATCH /me/inbox/{id}`: `{"done": true}` marks done (and read): leaves the inbox and
  unread count, deleted 90 days later; `{"saved": true}` keeps it past every retention until unsaved; `done: false`
  brings it back; `read: true/false`.
- **`reason`** (why you got it): `security`, `activity` (you did or asked for it), `assigned`, `mentioned`,
  `subscribed`, `role` (sent to every admin), `manual`. Set by `Notification::reason`, else derived from category and
  recipient.
- **Real time** without polling: event stream ([`guides/realtime-events.md`](guides/realtime-events.md)) with
  `names=notifications.*`: `notifications.inbox_received` (`id`, `kind`, `category`, `reason`; read the text via
  `GET /me/inbox`), `notifications.inbox_updated` (`id`, `read`, `done`, `saved`, from any device),
  `notifications.inbox_all_read` (`changed`). Only to you, no permission needed, not audited, not sent to webhooks.
- **Preferences**: see [Preferences](#preferences) below.

### Preferences

`GET /me/preferences` lists every kind with each of its channels (`enabled`, `locked`), paged. `PUT /me/preferences`
changes some of them in one transaction and returns how many were saved (`{"data": {"saved": 2}}`); read the result
with `GET /me/preferences`. Body: an object with `items`
(1 to 200), each item exactly `target`, `channel`, `enabled` (other fields → 422):

- `target`: `kind:<key>` (one kind, e.g. `kind:notifications.job_finished`) or `category:<name>` (`transactional` or
  `security`). A kind setting beats its category setting; no setting → on.
- `channel`: `email`, `sms`, `web_push`, `in_app` or `mobile_push`.
- `enabled`: `true` or `false`. Turning off a `security` kind or category → `notifications.preference_locked`.

```bash
curl -X PUT "$BASE/api/v1/notifications/me/preferences" \
  -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{
    "items": [
      {"target": "category:transactional", "channel": "email", "enabled": false},
      {"target": "kind:notifications.job_finished", "channel": "in_app", "enabled": true}
    ]
  }'
```

Not valid: a bare array, a map such as `{"email": false}`, or `kind` /
`category` as separate fields — the target is one string with its prefix.

### Turning email off from the mail

Email of a `transactional` kind sent to an account carries `List-Unsubscribe: <$BASE/api/v1/notifications/public/unsubscribe/{token}>`
and `List-Unsubscribe-Post: List-Unsubscribe=One-Click` (RFC 8058): mailboxes show an unsubscribe button and POST that
address. It saves `kind:<key>` / `email` / `false` for that person, like `PUT /me/preferences`; other channels and kinds
stay. Needs an `https://` `AUTOXIDE_HTTP_PUBLIC_URL` (RFC 8058; no link without it), and mailboxes act on it only
when the relay's DKIM signature covers both headers. For a deleted account it answers the same and saves nothing. The token names its tenant and is signed with that
tenant's key; it has no expiry and does only that one thing. Only `POST` works: a link scanner's `GET` unsubscribes
nobody. Not on `security` kinds, email to a raw address, or the email digest; `cc` / `bcc` copies never carry it.

### Quiet hours and email digest

`PUT /me/delivery-settings` (replaces every field; omitted → default):
`{"quiet_start": "22:00", "quiet_end": "07:00", "time_zone": "Asia/Ho_Chi_Minh", "digest": "daily"}`

- **Quiet hours** (`HH:MM`, end may be before start to span midnight): transactional SMS, web push and mobile push wait
  until they end (`deliver_after` in the send log). Email and inbox are not held.
- **Digest** (`off`, `hourly`, `daily`): transactional emails are held (`batched`) and sent as one email of kind
  `notifications.digest` at the next hour or 08:00 daily; the inbox still gets each at once. Tenants may template it
  (variables `count`, `items`); turning off email for `notifications.digest` drops held emails (`preference_off`).
- `time_zone` (IANA): default the account's, else UTC. Security notifications are never held.

## For admins

`POST /messages` and `POST /messages/email` (`notifications.send`; not for [server-only](#server-only-kinds) kinds).
With `notifications.send` alone a manual notification reaches only users of the tenant (`user_id`, `tenant_admins`);
a raw recipient `email` or `phone`, and any `cc` / `bcc`, also needs `notifications.send_external` (403
`permission_denied` otherwise, nothing recorded) — the same over REST and MCP. A manual send to `tenant_admins`
always answers an empty `message_ids` and `skipped`, so it never tells how many admins there are or who they are; with
`notifications.messages.read`, find its messages in the send log by `kind` (`dedupe_key` `~admins:<key>`). Send log `GET /messages[/{id}]` (`notifications.messages.read`;
each filter `status`, `kind`, `channel`, `user_id` alone follows its own index, while combined filters have no index of
their own and read more rows), `POST /messages/{id}/retry` (`notifications.send` and `notifications.messages.read`, plus
`notifications.send_external` for a manual message to a raw address or with `cc` / `bcc`). `POST /platform-notices` (`notifications.platform_notices.send`,
platform staff): to the inbox and email of every active admin of every tenant, in the background 50 tenants at a time,
never twice; a tenant that cannot be reached for the moment (maintenance, its
database) gets its own job, retried for days, without holding back the others; `category` `transactional` (admins may turn it off) or `security`.

### Sending to a group

`POST /messages/group` (MCP `send_group_notification`, `Recipient::Holders(HolderGroup)` for modules): everyone who
holds `permission` at the unit `unit_id` — by default exactly those the permission check at that unit lets through
(`include_inherited: false`: only grants held at the unit; `include_below: true`: grants anywhere below it too). With
`members: true` and no `permission` (`HolderGroup::members`), the group is every member of the unit instead: each account
given a role at the unit, whatever the role grants (`include_below: true`: at any unit below it too). Needs
`notifications.send` and the unit-scoped `notifications.send_group` at that unit (at the tenant's root with
`include_below`). Service accounts are never included. Needs a module that lists permission holders and members (`auth`), else 422
`notifications.group_unavailable`. The answer is 202 with only `queued` (`false` when this kind and `dedupe_key` were
sent to this same group before): neither the people nor their number, since the group counts grants inherited from
units above, which may be outside the sender's scope. With `notifications.messages.read`, find the messages in the send
log by `kind`. More than
`AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` (1000) people → 422 `notifications.group_too_large`; a group that grows
past it while being sent stops there. A background job sends 50 people at a time, each under their own preferences,
quiet hours and consent, never twice. A `dedupe_key` may not start with `~` (reserved for the keys of each person's
messages). Sending the same kind and `dedupe_key` to the same group again queues nothing new (`queued: false`); the same key
with another group (another permission, unit, option or `members`) is a send of its own.

### One message about several units

For modules only (`Recipient::HoldersAcross(HolderUnits)`; no REST or MCP form). When one thing concerns many units at
once ("orders wait at 12 branches"), do not send once per unit: whoever holds the permission above them gets one message
per unit, and the hourly limit drops the rest. Send once, with each unit's numbers and link:

```rust
let mut units = HolderUnits::new("orders.approve"); // or HolderUnits::members()
for branch in waiting {
    units = units.unit(
        UnitShare::new(branch.id)
            .number("waiting", branch.waiting)
            .number("units", 1) // adds up to how many branches the person reaches
            .link(format!("/orders?unit={}", branch.id)),
    );
}
// Kind text: "{waiting} orders wait in {units} branches".
let notification = Notification::new(WAITING.key(), Recipient::HoldersAcross(units), json!({}), "2026-12-24")
    .link("/orders");
notifier.notify(tenant_id, notification).await?;
```

- Each person gets **one** message: every number is the sum over exactly the units that person reaches. "Reaches" means
  that a send to that unit alone, with the same options (`not_inherited`, `including_below`), would reach them.
- Link: the unit's own when the person reaches one unit, else the notification's (also when that unit has none). So a
  person who reaches one unit gets the message a send to that unit alone would give.
- A message, its link and its send-log row say nothing about units the person does not reach. The notification's own
  `params` and link go to everyone: never put a total over all units or a unit's name or id there.
- Give each unit only its own number. A person who reaches a unit and one below it gets both added.
- Checked at once, every problem in one 422: 1 to 500 units (`length` on `recipient.units`), each once (`duplicate`), the
  same number names in each (`numbers`), no name repeated in `params` (`conflict`), sums that fit 64 bits (`too_large`),
  total size (`size`), valid links. A unit that is not in the tenant is 404 `org_not_found` (one that leaves
  the tenant after that is left out, the others are still sent). The people of the whole send
  count towards `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS`, each once.
- `dedupe_key`: one key is one send to the holders of that permission (or the members) with those options, **whatever the
  units**. A job that runs again and counts differently sends nothing new. Splitting more than 500 units takes a key per part.
- Sent in the background 50 people at a time. Who reaches what is read again for each page: a person who lost the
  permission before their page gets nothing, one who lost a unit no longer gets its number.
- Tests: `FakeNotifier::content_for(&notification, &[unit])` gives the values and link of a person who reaches those units.

Every endpoint has an MCP tool with the same permission, input and paging (full list with permissions:
[`mcp-tools.json`](mcp-tools.json)), except publishing, unpublishing and rolling back a template, which stay REST only
so a person publishes what customers receive. `delete_notification_template_draft` and `send_notification_email`
refuse an AI agent's call; ask for a person's approval over REST. A tool declares at most two permissions, so
`get_notification_branding` needs `notifications.templates.read` or `notifications.branding.manage` (REST also
accepts `notifications.templates.manage`).

## Built-in notifications

Sent on events of the official modules, in the event's tenant only; an event delivered twice never notifies twice.

| Event | Kind | Who gets it | Channels |
|---|---|---|---|
| `kernel.job_finished` | `notifications.job_finished` | the person who asked for the job | in-app |
| `kernel.import_finished` | `notifications.import_finished` / `_failed` | the person who started the import (`requested_by`; none: nobody) | in-app |
| `kernel.export_finished` | `notifications.export_finished` / `_failed` | the person who started the export (`requested_by`; none: nobody) | in-app |
| `auth.role_activation_requested` | `notifications.role_activation_requested` | holders of `auth.roles.manage` through a membership at the unit of the request or above it, except the person asking (once per person asking, role, unit and UTC hour) | in-app, email |
| `auth.api_key_created` (waiting for approval) | `notifications.api_key_pending` | holders of `auth.api_keys.approve`, except the person who created it (once per owner and UTC hour) | in-app, email |
| `auth.api_key_expiring` (a service account's key) | `notifications.api_key_expiring` | holders of `auth.service_accounts.manage` through a membership at the key's unit or above it (once per key) | in-app, email |
| `auth.scim_token_expiring` | `notifications.scim_token_expiring` | holders of `auth.scim.manage` (once per token) | in-app, email |
| `organizations.unit_created` (waiting for approval) | `notifications.unit_pending` | holders of `organizations.units.manage` at that unit, except the person who created it (once per recipient and UTC hour) | in-app, email |
| `auth.emergency_sign_in` | `notifications.emergency_sign_in` | every admin of the tenant | in-app, email |
| `auth.password_changed` | `notifications.password_changed` | the account owner (skipped when the account is deleted) | email |
| `auth.support_access_requested` | `notifications.support_access_requested` | holders of `auth.support_access.approve` through a root membership, else every admin (once per request) | in-app, email |
| `privacy.request_assigned` | `notifications.privacy_request_assigned` | the person now in charge, unless they took it themselves | in-app, email |
| `privacy.request_deadline` | `notifications.privacy_request_due_soon` / `_overdue` | holders of `privacy.requests.manage` through a root membership, else every admin | in-app, email |
| `privacy.request_outcome` | `notifications.privacy_outcome_extended` / `_completed` / `_rejected` | the data subject with an account; a person without an account and a parent or guardian who made the request, at the address left with the request (asked from `privacy`'s `OutcomeRecipients` when sending, once per request and outcome — for an address without an account, once within a day; nothing is kept in the send log). The reason or grounds stay in the request, not in the message | in-app, email |
| `privacy.dossier_deadline` | `notifications.privacy_dossier_due_soon` / `_overdue` | holders of `privacy.dossiers.manage` through a root membership, else every admin | in-app, email |
| `privacy.request_link_requested` | `notifications.privacy_request_link` (the tenant set the page `privacy.link.subject_request`) / `notifications.privacy_request_token`; `notifications.privacy_request_none` when the address matched no data subject (so a matched and an unmatched ask leave the same traces) | the address the person typed, from `privacy`'s `RequestLinks` (once per ask; nothing is kept in the send log) | email |
| `privacy.breach_deadline` | `notifications.privacy_breach_due_soon` / `_overdue` | holders of `privacy.breaches.manage` through a root membership, else every admin | in-app, email |
| `privacy.breach_recorded` | `notifications.privacy_breach_recorded` | holders of `privacy.breaches.manage` through a root membership, except the person who recorded it | in-app, email |
| `webhooks.endpoint_failing` | `notifications.webhook_failing` | holders of `webhooks.manage` at the endpoint's unit (once per endpoint per UTC day) | in-app, email |
| `webhooks.endpoint_paused` | `notifications.webhook_paused` | holders of `webhooks.manage` at the endpoint's unit (once per endpoint per UTC day) | in-app, email |
| `files.file_infected` | `notifications.file_infected` | every admin of the tenant (once per UTC hour) | in-app, email |
| `files.scan_failed` | `notifications.file_scan_failed` | holders of `files.manage` (once per UTC hour) | in-app, email |
| `mail.address_suppressed` | `notifications.mail_suppressed` | every admin of the tenant (once per UTC hour; not for a manual suppression) | in-app, email |
| `mail.smtp_failing` | `notifications.mail_server_failing` | holders of `kernel.settings.manage` through a root membership (once per reason per UTC day) | in-app, push (no email: it would leave through the failing server) |
| `kernel.domain_failed` | `notifications.domain_failed` | holders of `kernel.domains.manage` | in-app, email |
| `audit.chain_broken` | `notifications.audit_chain_broken` | holders of `audit.verify` through a root membership (once per UTC day) | in-app, email |

- `security` (never turned off, limited per hour or held): everything from `auth.*` except `api_key_pending`,
  `api_key_expiring` and `scim_token_expiring`, every
  `privacy.*` kind except `privacy_request_assigned`, `file_infected` and `audit_chain_broken`. The others are
  `transactional`.
- "Holders of X at a unit" = everyone the permission check at that unit lets through (a grant at a parent unit counts).
  The person who caused the event is left out (nobody approves their own request). When no module lists holders, nobody
  holds the permission or every holder was skipped, every admin gets the notice instead, the person who caused it
  included.
- An event whose module does not declare it on this server is not listened to; nothing else changes.
- Incident notices carry ids and reason codes only (the webhook's `scheme://host`, the scanner's threat name), never an
  email address, file name or content. Repeats in the same window are folded into the first notice, which says so. The password mail carries no token or password.
- "Every admin" = active users holding the `admin` role.
- Privacy deadlines go to the holders found by `PermissionHolders` (provided by `auth`), each one directly (no
  background group send). Only grants from a membership at the tenant's root count, as `privacy` checks them there; with
  `auth`, holders of the full-access role are always among them. Every admin gets them instead when no module lists
  holders, nobody holds the permission, every holder is skipped (deleted account), or the lookup is refused (suspended
  tenant), so a legal deadline is never dropped. At most 100 holders get one (fewer when
  `AUTOXIDE_NOTIFICATIONS_GROUP_MAX_RECIPIENTS` is lower).
- These kinds, `notifications.digest`, `notifications.platform_notice` and `notifications.platform_security_notice`
  are [server-only](#server-only-kinds): nobody can fake a "password changed" email or a platform notice with their
  own link.

## Templates written by the tenant

Per kind, channel and language (`/templates/{kind}/{channel}/{locale}`: draft, publish, versions, rollback, preview,
test-send; `/branding`), in the shared template engine's syntax (`{{ code }}`, `{% if %}`, `{% for %}`, filters
`money`, `number`, `date`).

- Not every kind takes a template: `security` kinds and `notifications.platform_notice` (written by platform staff)
  always use the default text (`notifications.template_locked`).
- Templates are untrusted: no files, no network, limits on size, steps and output (`template.limit_exceeded`), every
  value in HTML escaped.
- Fields: `subject` (email subject, push and inbox title), `body_text` (email text part, inbox), `body_html` (email
  only; omitted → built from `body_text`), `short` (SMS, push).
- Every email has an HTML part in a branded MJML layout (rendered with `mrml`; branding footer) and a plain-text part.
  Text used: the published template, else the default in the person's language. A published template failing on real
  data falls back to the default text; the message is still sent, marked `error_code = template_fallback`.

## Declaring a kind in a module

Declare `Manifest::optional::<dyn Notifier>()`: the kernel starts `notifications` first, and your module still runs
without it.

```rust
use autoxide_notifications::api::{Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient};

const SHARED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email, Channel::InApp],
    NotificationTemplate::new("notes.note_shared", "A note was shared with you",
        "{name} shared the note {title} with you.", "Note {title} shared"),
);

// Module::start:
let notifier = context.optional::<dyn Notifier>()?;
if let Some(notifier) = &notifier { notifier.declare(SHARED)?; }

// Event handler or job (optional `.reason(Reason::Assigned)`):
let notification = Notification::new(SHARED.key(), Recipient::User(user_id),
    json!({"name": name, "title": title}), event.id.to_string()).link(format!("/notes/{id}"));
notifier.notify(tenant_id, notification).await?;
```

- Add `notes.note_shared.title`, `.body`, `.short` to `locales/vi.json` (`cargo xtask check` asks for them).
- Template variables: `.variables(&[Variable::required("link", "…")])`, sample data `.sample(r#"{"link": "…"}"#)`;
  without them the default text's `{name}` places and `link` are allowed.

## Settings and retention

| Variable | Default | Meaning |
|---|---|---|
| `AUTOXIDE_NOTIFICATIONS_RETENTION_DAYS` | 90 | days a message's address, values and link stay in the send log, on every channel (then `POST /messages/{id}/retry` answers 409 `notifications.message_expired`) |
| `AUTOXIDE_NOTIFICATIONS_INBOX_RETENTION_DAYS` | 180 | days a notification stays in the inbox |
| `AUTOXIDE_NOTIFICATIONS_PER_RECIPIENT_PER_HOUR` | 20 | transactional notifications per recipient per hour |
| `AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE` | unset | country calling code (`84`) for phone numbers written in national form; unset: international numbers only |
| `AUTOXIDE_NOTIFICATIONS_PUSH_HOSTS` | the browsers' push services | hosts (and their subdomains) a web push endpoint may use; add your own push service if you run one |

Daily job `notifications.purge` applies these and deletes notifications marked done over 90 days ago; saved ones stay.
Inbox, preferences, delivery settings, devices and send log are in the person's data export; on account deletion they
are removed (send-log rows stay without address or values).
