# Mail: delivery, bounces, suppression and test mails

Vietnamese: [`mail.vi.md`](mail.vi.md). Examples use `curl` with `API` set to your server (`export API=https://api.example.com`). They run as tests against every build, so they match the server of this version.

Every module sends mail through the module `mail`: the mail is queued, sent in the background and retried on temporary errors. With `AUTOXIDE_MAIL_SMTP_URL` it goes to that SMTP server (`AUTOXIDE_MAIL_FROM` is the sender); without it, mail is written as `.eml` files to `AUTOXIDE_MAIL_FILE_DIR` (development). A tenant can use its own SMTP server and sender: the tenant settings `mail.connection.smtp.url` and `mail.connection.smtp.from`.

What this guide covers:

| Task | Endpoint | Permission |
|---|---|---|
| Send a test mail | `POST /api/v1/mail/test` | `mail.test` |
| See bounced and suppressed addresses | `GET /api/v1/mail/bounces`, `GET /api/v1/mail/bounces/stats` | `mail.bounces.read` |
| Suppress an address by hand | `POST /api/v1/mail/bounces/suppress` | `mail.bounces.manage` |
| Take an address off the list | `POST /api/v1/mail/bounces/{id}/release` | `mail.bounces.manage` |
| Erase what is kept about an address | `DELETE /api/v1/mail/bounces/{id}` | `mail.bounces.manage` |
| Report a provider's bounce or complaint | `POST /api/v1/mail/feedback` | `mail.feedback.write` |

The same actions are MCP tools for AI agents (`mail.send_test_mail`, `mail.list_mail_bounces`, `mail.suppress_mail_address`…, see [mcp.md](mcp.md)).

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# save: TOKEN=.data.access_token
```

## Checking that mail arrives

`POST /api/v1/kernel/settings/{name}/test` only opens the SMTP connection. A test mail checks the whole way: the queue, the tenant's SMTP server (or the server's), and the recipient's mailbox. Its subject and text are fixed (in the language of `Accept-Language`), so the endpoint cannot be used to send mail of your own. At most 10 test mails an hour per tenant (`429`, code `mail.test_throttled`, with `Retry-After`).

<!-- example: test-mail -->
```bash
curl -sS "$API/api/v1/mail/test" -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: $(uuidgen)" \
  --json '{"to":"ops@example.com"}'
# expect: 202
```

If it does not arrive: the connection status in the tenant settings shows the last SMTP error, the `mail.send` jobs (`GET /api/v1/kernel/jobs`) show retries, and a suppressed address is skipped (below).

## Sending limits per tenant

Each tenant sends at most `AUTOXIDE_MAIL_TENANT_PER_MINUTE` mails a minute (60 by default) and `AUTOXIDE_MAIL_TENANT_PER_HOUR` mails an hour (1000 by default); `0` turns that limit off. Mail over the limit is not dropped and does not count as a failed attempt: it waits in the queue and goes out when the minute or the hour that was used up is over. Several servers sending at once share the same count, kept in the tenant's database, so together they never send more than the limit.

- A tenant's plan can set its own level with the limits `mail.rate_per_minute` and `mail.rate_per_hour` (unlimited lifts the limit; `0` holds every mail); a plan that does not set them keeps the server's level.
- A tenant can lower its own level, never raise it, with the tenant settings `mail.rate.per_minute` and `mail.rate.per_hour` (1 to 1000000), for example to stay under the limit of its own SMTP server:

<!-- example: lower-sending-limit -->
```bash
curl -sS -X PUT "$API/api/v1/kernel/settings/mail.rate.per_minute" -H "Authorization: Bearer $TOKEN" \
  --json '{"value":"20"}'
```

Mail waits in the order it was queued: a large batch (a newsletter to every customer) delays the mail queued after it, password resets included, until the batch is out. Set the limits to what your SMTP provider allows, or `0` where it has no limit.

The metric `mail_rate_limited_total` counts mails put back because their tenant was at its limit.

## The mail log

Every mail has one row in the log of its tenant: the recipient, masked (`a***@example.com`), the template (the first part of the sender's key, like `auth.password_reset`), the status, the times and the code the receiving server or the mail provider gave. The subject and body are never kept. Statuses: `queued`, `waiting` (held by the sending limit above), `sent`, `failed` (every attempt failed), `bounced` (refused for good, or reported as bounced by the provider), `complained` (the recipient reported it as spam) and `skipped` (the address is suppressed, below). Reading it needs `mail.messages.read`; the MCP tools are `mail.list_mail_messages` and `mail.get_mail_message`.

Filter by `status`, by the time the mail was queued (`since`, `until`, RFC 3339) and by recipient (`email`): the log keeps a keyed hash of each address (HMAC-SHA256 under a key of the tenant derived from `AUTOXIDE_SECRET_KEY`), so it answers "did the mail to this person go out" without storing the address. Rows are deleted `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS` days (90 by default) after the mail was queued.

<!-- example: mail-log -->
```bash
curl -sS "$API/api/v1/mail/messages?status=waiting" -H "Authorization: Bearer $TOKEN"
```

## Bounces and the suppression list

An address is **suppressed** for one tenant (other tenants are not affected), and mail to it is no longer sent, when:

- the receiving server refused the address itself `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` times (3 by default), at least 24 hours apart (SMTP enhanced status 5.1.1, 5.1.2, 5.1.3, 5.1.6, 5.1.10; a full mailbox or a sender-side error never counts) — `suppressed_reason: "bounces"`;
- a mail provider reported that the recipient marked a mail as spam — `"complaint"`, at once;
- an administrator suppressed it — `"manual"`, for example when the owner asks for no more mail.

Sending to a suppressed address answers as usual (so a password-reset form does not reveal which addresses are suppressed), but the mail is dropped and counted on the record (`skipped`, `last_skipped_source`). Each new suppression emits the event `mail.address_suppressed` with its `reason`.

<!-- example: suppress -->
```bash
curl -sS "$API/api/v1/mail/bounces/suppress" -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: $(uuidgen)" \
  --json '{"email":"no-more-mail@example.com"}'
# save: BOUNCE=.data.id
```

Answer "why does this person get no mail?" by filtering on the address:

<!-- example: find -->
```bash
curl -sS "$API/api/v1/mail/bounces?email=no-more-mail@example.com" -H "Authorization: Bearer $TOKEN"
```

Once the address works again (the mailbox was created, the typo fixed, the owner asks for mail again), release it; its strikes go back to 0:

<!-- example: release -->
```bash
curl -sS -X POST "$API/api/v1/mail/bounces/$BOUNCE/release" -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: $(uuidgen)"
```

A data subject's request to erase what is kept about an address: `DELETE /api/v1/mail/bounces/{id}`. Every record is also deleted `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS` (365) days after its last event or skipped mail, except an address suppressed after a complaint or by hand: that refusal of mail is kept until the address is released or the record deleted.

## Bounces and complaints reported by a mail provider

Bounces that the SMTP server reports while sending are recorded by the core. Many providers report bounces later, and spam complaints only ever, through their own webhooks. The core does not speak any provider's format: a **provider connector** (a module of your own, see [provider-adapters.md](provider-adapters.md)) receives the provider's webhook, checks its signature, and reports each event in one neutral shape:

- inside the server, through the trait `autoxide_mail::api::MailFeedback` (`context.require::<dyn MailFeedback>()`, your module registered after `mail`);
- from outside (a small relay function), with an API key that has `mail.feedback.write`:

<!-- example: feedback -->
```bash
curl -sS "$API/api/v1/mail/feedback" -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: $(uuidgen)" \
  --json '{"email":"angry@example.com","kind":"complaint"}'
```

`kind` is `hard_bounce` (counted like a bounce seen while sending) or `complaint` (suppressed at once); `code` is the provider's status, kept for people to read. Do not report soft bounces. Sending the same report twice is safe.

## Mail that people can unsubscribe from

Mail the recipient did not strictly need (anything but security and transaction mail) should carry `List-Unsubscribe` and `List-Unsubscribe-Post: List-Unsubscribe=One-Click` (RFC 8058), which large mailbox providers require from bulk senders. A module sets them on the `Mail` it sends (`Mail::header`); only `List-Unsubscribe`, `List-Unsubscribe-Post`, `List-Id` and `Auto-Submitted` may be set. The core itself sends only security and transaction mail.
