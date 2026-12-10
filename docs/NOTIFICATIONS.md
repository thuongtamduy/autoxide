# Notifications

[Tiếng Việt](NOTIFICATIONS.vi.md)

The `notifications` module sends **security and transactional** notifications to people over **email,
SMS, web push, mobile push and an in-app inbox**. Modules declare the kinds of notification
they send; people choose which ones they get. Platform staff can send a notice to the admins of every
tenant. It sends no advertising: there is no marketing category, no consent ledger and no unsubscribe
link. A module of yours that sends advertising needs its own consent records and must follow the law on
advertising messages (in Vietnam, Decree 91/2020/ND-CP).

## Kinds and categories

Every notification has a **kind** declared by a module, e.g. `notifications.platform_notice` or, in a module of yours, `notes.note_shared`. A kind has:

| Field | Meaning |
|---|---|
| category | `security` (sign-in, password: always sent, cannot be turned off) or `transactional` (caused by something the person did: on unless they turn it off) |
| channels | where it may go: `email`, `sms`, `web_push`, `in_app`, `mobile_push` |
| default texts | title, body and a short text (SMS, push) in English, with `{name}` places; the Vietnamese translation lives in the declaring module's `locales/vi.json` |

`GET /api/v1/notifications/kinds` lists every kind (any signed-in user), so an interface can build a
preferences page.

## How a notification is sent

1. A module calls `Notifier::notify` (from an event handler or a job, never inside its own write
   transaction) with the kind, the recipient (a user, an email, a phone number, or every admin of the
   tenant), the values for the text, an optional link and a **required** `dedupe_key`.
2. The module picks the channels: the kind's channels, minus those the person turned off (security
   ignores preferences), minus those without an address (email of the account, phone number, push
   subscriptions), minus those turned off on this server (no provider, see below). Each recipient gets at most
   `AUTOXIDE_NOTIFICATIONS_PER_RECIPIENT_PER_HOUR` (20) transactional notifications per hour.
3. One message per channel is written to the send log with a delivery job, in one transaction. The
   same `dedupe_key` again returns the same messages and sends nothing new — retry safely.
4. The delivery job reads the message again, renders the text (tenant text, else translation, else English) and hands it
   to the provider. Temporary errors are retried with backoff, up to 10 runs; permanent ones, and a temporary
   error on the last run, mark the message `failed` with an `error_code`. `POST /messages/{id}/retry` sends a
   failed message again (e.g. after the provider account was fixed).
5. A person's **quiet hours** and **email digest** (below) can hold a transactional message back: a held
   SMS or push message waits until the quiet hours end (`deliver_after` in the send log); a held email is
   `batched` until the next summary email. Security notifications are never held.

Skipped channels are listed in the result (`skipped`) and in the send log with a reason:
`preference_off`, `no_address`, `channel_disabled`, `throttled`.

## Channels and providers

| Channel | Provider (kernel trait) | Address |
|---|---|---|
| `email` | `Mailer` (module `mail`) | the account's email, or the email given |
| `sms` | `SmsSender` | the phone number given |
| `web_push` | `WebPushSender` | the browsers the user registered (`POST /me/push-subscriptions`) |
| `mobile_push` | `MobilePushSender` | the devices the user registered (`POST /me/device-tokens`) |
| `in_app` | built in | the user's inbox (`GET /me/inbox`) |

SMS, web push and mobile push providers are modules of your own that implement the kernel trait
and need the provider's keys; the core ships none (tests use fakes). Email needs a `Mailer`, which the
`mail` module provides. **A channel with no provider on the server is turned off:** no module provides
its trait (`Mailer`, `SmsSender`, `WebPushSender`, `MobilePushSender`), so its message is recorded as
`skipped` with the reason `channel_disabled` and listed in the `skipped` of the result. This is not an
error and is never retried; the other channels of the notification are sent as usual.
Push secrets (the browser's `auth` key, device tokens) are stored encrypted. When a push service says a
subscription or token is gone, it is removed.

Mobile push: the app registers its FCM / APNs token with `POST /me/device-tokens`
(`{"platform": "android", "token": "…", "app_id": "com.example.shop"}`; registering the same token again
updates it), lists the person's devices with `GET /me/device-tokens` (the token is never returned) and
removes one with `DELETE /me/device-tokens/{id}`. Mobile push follows the same rules as web push:
preferences per kind. A token the provider reports as gone or
rejects is removed at once; a token that fails 10 times in a row is removed too. A provider module
implements the kernel trait `MobilePushSender`; Firebase Cloud Messaging and Apple Push Notification
service connectors need the provider's keys and are not part of the core.

## For people: inbox and preferences

- `GET /me/inbox` (page, newest first), `GET /me/inbox/unread-count`, `POST /me/inbox/{id}/read`,
  `POST /me/inbox/read-all`. Filters: `state` (`inbox` by default: not done; `done`, `saved`, `all`),
  `unread=true`, `kind`, `category`, `reason`.
- Every notification says **why** you received it (`reason`): `security`, `activity` (something you did or
  asked for), `assigned`, `mentioned`, `subscribed` (something you subscribed to), `role` (sent to every
  administrator) or `manual` (sent by hand). A module sets it with `Notification::reason`; otherwise it
  follows from the category and the recipient.
- `PATCH /me/inbox/{id}` with `{"done": true}` marks a notification done (also read): it leaves the main
  inbox and the unread count, and is deleted 90 days later. `{"saved": true}` keeps it until you unsave it,
  past every retention time. `{"done": false}` brings it back. `{"read": false}` marks it unread again,
  `{"read": true}` read.
- **Real time**: an app keeps its inbox and unread count current without polling by opening the event stream
  ([`guides/realtime-events.md`](guides/realtime-events.md)) with `names=notifications.*`.
  `notifications.inbox_received` comes when a notification arrives in your inbox (`id`, `kind`, `category`,
  `reason`: read the title and text with `GET /me/inbox`); `notifications.inbox_updated` when you mark one read,
  unread, done or saved (`id`, `read`, `done`, `saved`), from any device; `notifications.inbox_all_read` after
  `POST /me/inbox/read-all` (`changed`). They reach only you, need no permission, and are neither audited nor sent to
  webhooks. After a dropped connection, reconnecting with `Last-Event-ID` sends what you missed in the last 7 days;
  past that you get `event: reset` and reload the inbox. Calling again with the same state sends nothing.
- Which channels each kind of notification uses is the preferences below.
- `GET /me/preferences` lists every kind with each channel on or off; `PUT /me/preferences` takes
  `{"items": [{"target": "category:transactional", "channel": "email", "enabled": false}]}`. A target is
  `kind:<key>` or `category:<name>`; a kind setting wins over its category. Turning a security
  notification off answers `notifications.preference_locked`.
- `GET /public/web-push-key` gives the key for `PushManager.subscribe`.

### Quiet hours and email digest

`GET /me/delivery-settings` and `PUT /me/delivery-settings` (any signed-in user, for themselves):

```json
{"quiet_start": "22:00", "quiet_end": "07:00", "time_zone": "Asia/Ho_Chi_Minh", "digest": "daily"}
```

- **Quiet hours** (`quiet_start`, `quiet_end`, `HH:MM`; the end may be earlier than the start to span
  midnight): transactional SMS, web push and mobile push sent during them wait until they end. Email and the
  inbox do not interrupt, so they are not held.
- **Digest** (`off`, `hourly`, `daily`): transactional emails are held and sent as one summary email of kind
  `notifications.digest`: at the start of the next hour, or at 08:00 every day. The inbox still gets each
  notification at once. Tenants can write their own template for the summary (variables `count`, `items`);
  turning off the email of `notifications.digest` in the preferences drops held emails (`preference_off`).
- `time_zone` (IANA) is the zone of these hours; without it, the time zone of the account, else UTC.
- `PUT` replaces every field (a field left out goes back to its default). Security notifications are never
  held.

## For admins

| Endpoint | Permission |
|---|---|
| `POST /messages` — send a notification | `notifications.send` |
| `GET /messages`, `GET /messages/{id}` — the send log | `notifications.messages.read` |
| `POST /messages/{id}/retry` — send a `failed` message again | `notifications.send` |
| `POST /platform-notices` — a notice to the admins of every tenant (platform staff) | `notifications.platform_notices.send` |

A platform notice goes in the background, 50 tenants at a time, to the inbox and email of every active
admin; running it again never sends twice. `category` is `transactional` (admins may turn it off) or
`security`.

MCP tools: `notifications.list_kinds`, `notifications.send_notification`, `notifications.list_messages`,
`notifications.retry_message`, `notifications.list_my_inbox`, `notifications.mark_inbox_read`,
`notifications.update_inbox_item`, `notifications.get_my_delivery_settings`,
`notifications.set_my_delivery_settings`, `notifications.list_my_devices`,
`notifications.get_template_schema`,
`notifications.preview_template`, `notifications.update_template_draft`.

## Built-in notifications

The module listens to events of the other official modules and sends these by itself, in the tenant of the event
only. An event delivered twice never sends a second notification.

| Event | Kind | Who gets it | Channels |
|---|---|---|---|
| `kernel.job_finished` | `notifications.job_finished` | the person who asked for the job | in-app |
| `auth.emergency_sign_in` | `notifications.emergency_sign_in` | every admin of the tenant | in-app, email |
| `auth.password_changed` | `notifications.password_changed` | the account owner (skipped when the account is deleted) | email |
| `auth.support_access_requested` | `notifications.support_access_requested` | every admin of the tenant (once per request) | in-app, email |
| `privacy.request_deadline` | `notifications.privacy_request_due_soon` / `_overdue` | every admin of the tenant | in-app, email |
| `privacy.breach_deadline` | `notifications.privacy_breach_due_soon` / `_overdue` | every admin of the tenant | in-app, email |

All but `job_finished` are in the `security` category: they cannot be turned off, are not limited per hour and
are never held by quiet hours, so a legal deadline or an access request is not missed. The password mail carries no
token or password. "Every admin" means the active users holding the `admin` role (every permission), so they hold
the `privacy.*` and `auth.support_access.approve` permissions; a person who holds only those permissions, without
being an admin, does not get them yet.

These kinds, `notifications.digest` and `notifications.platform_security_notice` are sent by the server only:
`POST /messages` and the MCP tool refuse them (422, error `automatic` on `kind`), so a person allowed to send
notifications cannot fake a "your password was changed" email with a link of their own.

## Templates written by the tenant

A tenant can write its own template for each kind, channel and language, in the syntax of the shared
template engine: `{{ code }}`, `{% if link %}…{% endif %}`, `{% for line in lines %}…{% endfor %}`, filters
`money`, `number`, `date`. Templates are untrusted data: no files, no network, limits on size, steps and
output (`template.limit_exceeded`), and every value put into HTML is escaped.

| Endpoint (under `/templates/{kind}/{channel}/{locale}`) | Permission |
|---|---|
| `GET /kinds/{kind}/schema` — the variables a template may use (required ones marked) and sample data | signed in |
| `GET` / `PUT` / `DELETE …/draft` — the draft; saving checks syntax, unknown variables and required variables, every problem at once with line and column | read: `notifications.templates.read`; write: `notifications.templates.manage` |
| `POST …/publish` — the draft becomes a new version (never changed afterwards) and is used from the next notification on | `notifications.templates.manage` |
| `GET …/versions` — the last 20 versions, `live` marks the one in use; `POST …/rollback {"version": 1}` uses an older one again; `DELETE …/published` stops using the template | read / `notifications.templates.manage` |
| `POST …/preview {"source": "draft", "data": {…}}` — render with the sample data or your values (only variables of the kind); nothing is sent | `notifications.templates.read` |
| `POST …/test-send` — send to yourself only: your verified email (`email`) or your inbox (`in_app`); 10 per hour | `notifications.templates.manage` |
| `GET` / `PUT /branding` — name, logo (https), colors, footer of HTML emails | read / `notifications.branding.manage` |

Fields: `subject` (email subject, push and inbox title), `body_text` (plain text: email text part, inbox),
`body_html` (email only; omitted → made from `body_text`), `short` (SMS, push).

Every email has an HTML part in a branded MJML layout (rendered with `mrml`, made for Outlook, Gmail and
phones) and a plain-text part. The footer shows the branding footer. Text used when sending: the published template in use, else the default text in the person's
language. A published
template that fails with real data falls back to the default text; the message is still sent and marked
`error_code = template_fallback`.

A module declares the variables of a kind with `.variables(&[Variable::required("link", "…")])` and sample
data with `.sample(r#"{"link": "https://…"}"#)`; without them, the `{name}` places of the default text and
`link` are allowed.

## Declaring a kind in a module

A module of yours starts after `notifications` (the official modules start first), so it can take `dyn Notifier`:

```rust
use autoxide_notifications::api::{Category, Channel, Notification, NotificationKind, NotificationTemplate, Notifier, Recipient};

const SHARED: NotificationKind = NotificationKind::new(
    Category::Transactional,
    &[Channel::Email, Channel::InApp],
    NotificationTemplate::new(
        "notes.note_shared",
        "A note was shared with you",
        "{name} shared the note {title} with you.",
        "Note {title} shared",
    ),
);

// In Module::start:
let notifier = context.require::<dyn Notifier>().ok();
if let Some(notifier) = &notifier {
    notifier.declare(SHARED)?;
}

// In an event handler or a job:
let notification = Notification::new(SHARED.key(), Recipient::User(user_id), json!({"name": name, "title": title}), event.id.to_string())
    .link(format!("/notes/{id}"));
// Optional: why the person gets it (default: from the category and the recipient).
// let notification = notification.reason(Reason::Assigned);
notifier.notify(tenant_id, notification).await?;
```

Add `notes.note_shared.title`, `.body` and `.short` to the module's `locales/vi.json`
(`cargo xtask check` asks for them).

## Settings

| Variable | Default | Meaning |
|---|---|---|
| `AUTOXIDE_NOTIFICATIONS_RETENTION_DAYS` | 90 | days the address and values of a message are kept in the send log |
| `AUTOXIDE_NOTIFICATIONS_INBOX_RETENTION_DAYS` | 180 | days a notification stays in the inbox |
| `AUTOXIDE_NOTIFICATIONS_PER_RECIPIENT_PER_HOUR` | 20 | transactional notifications per recipient per hour |

A daily job (`notifications.purge`) applies the retention times and deletes notifications marked done more
than 90 days ago; saved notifications are kept. A person's inbox, preferences, delivery settings, devices and
send log are part of their personal data export; when their account is deleted they are removed (the send log
keeps the rows without address or values).
