# Mail: delivery, bounces, suppression and test mails

Read when: checking that mail arrives, finding out why someone gets no mail, or feeding a provider's bounces and
complaints back.

## Rules

- **Transport:** every module sends through `mail`: queued, sent in the background, retried on temporary errors. SMTP
  with `AUTOXIDE_MAIL_SMTP_URL` (sender `AUTOXIDE_MAIL_FROM`); without it, `.eml` files in `AUTOXIDE_MAIL_FILE_DIR`
  (development). Per tenant: settings `mail.connection.smtp.url`, `mail.connection.smtp.from`.
- **Test mail** (`POST /api/v1/mail/test`, `mail.test`): checks queue + SMTP + mailbox (`POST
  /api/v1/kernel/settings/{name}/test` only opens the connection). Fixed subject and text, so it cannot send your own
  content. 10 per hour per tenant (`429 mail.test_throttled`). Not arriving? See the setting's last SMTP error, the
  `mail.send` jobs (`GET /api/v1/kernel/jobs`), and the suppression list.
- **Sending limits per tenant:** `AUTOXIDE_MAIL_TENANT_PER_MINUTE` / `_PER_HOUR` (`0` = off). Over the limit, mail
  waits (status `waiting`), is not dropped and not a failed attempt. Servers share the count (in the tenant's
  database). Plan limits `mail.rate_per_minute` / `mail.rate_per_hour` override the server level (`0` holds all
  mail); tenant settings `mail.rate.per_minute` / `mail.rate.per_hour` can only lower it. The queue is FIFO: a big
  batch delays later mail, password resets included. Metric: `mail_rate_limited_total`.
- **Mail log** (`GET /api/v1/mail/messages`, `mail.messages.read`): one row per mail, recipient masked, template key,
  status (`queued`, `waiting`, `sent`, `failed`, `bounced`, `complained`, `skipped`), times, server code. Subject and
  body are never kept. Filter `email` matches a keyed hash (HMAC under a tenant key from `AUTOXIDE_SECRET_KEY`), so
  the address itself is not stored. Kept `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS`.
- **Suppression** (per tenant) when:
  - the receiving server refused the address `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` times, ≥ 24 h apart (enhanced status
    5.1.1, 5.1.2, 5.1.3, 5.1.6, 5.1.10 only; full mailbox or sender errors never count) → `"bounces"`;
  - a provider reported a spam complaint → `"complaint"`, at once;
  - an administrator suppressed it → `"manual"`.
- Sending to a suppressed address answers as usual (no leak of which addresses are suppressed); the mail is dropped
  and counted (`skipped`, `last_skipped_source`). Event `mail.address_suppressed` with `reason`.
- `GET /api/v1/mail/bounces?email=…` answers "why no mail?"; `POST …/bounces/{id}/release` resets strikes;
  `DELETE …/bounces/{id}` erases what is kept (data subject request). Records expire
  `AUTOXIDE_MAIL_BOUNCE_RETENTION_DAYS` after their last event, except `complaint` / `manual` suppressions, kept until
  released or deleted.
- **Provider feedback:** the core speaks no provider format. A connector module ([provider-adapters.md](provider-adapters.md))
  verifies the provider's webhook and reports `hard_bounce` or `complaint` through `autoxide_mail::api::MailFeedback`
  (register after `mail`), or from outside via `POST /api/v1/mail/feedback` (`mail.feedback.write`). Don't report soft
  bounces; repeats are safe. Pass the mail's `Message-ID` (`message_id`) when the provider gives it: it names the
  tenant and mail, so the report reaches exactly that mail; a mail of another tenant is refused
  (`404 mail.message_not_found`, nothing recorded), and a mail no longer in the log is recorded by address. A connector of the server's own SMTP provider, shared by every tenant, calls
  `MailFeedback::record_for_message` (finds the tenant from the `Message-ID`; records nothing when it cannot).
- **SMTP sign-in is encrypted:** an SMTP address with a password must be `smtps://…` or `smtp://…?tls=required`;
  plain `smtp://user:password@…` and `?tls=opportunistic` are refused. A local server without sign-in (Mailpit) may use
  `smtp://host:port`.
- **Unsubscribe headers:** non-essential mail should carry `List-Unsubscribe` and `List-Unsubscribe-Post:
  List-Unsubscribe=One-Click` (RFC 8058), set with `Mail::header`; only `List-Unsubscribe`, `List-Unsubscribe-Post`,
  `List-Id` and `Auto-Submitted` are allowed. The core sends only security and transaction mail.
- Permissions: `mail.bounces.read` (list, stats), `mail.bounces.manage` (suppress, release, delete). MCP tools:
  `mail.*` in [`mcp-tools.json`](../mcp-tools.json).

## Example

<!-- example: sign-in -->
```bash
curl -sS "$API/api/v1/auth/login" \
  --json '{"email":"admin@example.com","password":"correct horse battery staple"}'
# expect: 202
# save: MFA_TOKEN=.data.mfa_token
```

<!-- example: sign-in-code -->
```bash
curl -sS "$API/api/v1/auth/login/mfa" \
  --json '{"mfa_token":"'"$MFA_TOKEN"'","code":"'"$(oathtool --totp -b "$TOTP_SECRET")"'"}'
# save: TOKEN=.data.access_token
```

<!-- example: test-mail -->
```bash
curl -sS "$API/api/v1/mail/test" -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: $(uuidgen)" \
  --json '{"to":"ops@example.com"}'
# expect: 202
```

<!-- example: lower-sending-limit -->
```bash
curl -sS -X PUT "$API/api/v1/kernel/settings/mail.rate.per_minute" -H "Authorization: Bearer $TOKEN" \
  --json '{"value":"20"}'
```

<!-- example: mail-log -->
```bash
curl -sS "$API/api/v1/mail/messages?status=waiting" -H "Authorization: Bearer $TOKEN"
```

<!-- example: suppress -->
```bash
curl -sS "$API/api/v1/mail/bounces/suppress" -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: $(uuidgen)" \
  --json '{"email":"no-more-mail@example.com"}'
# save: BOUNCE=.data.id
```

<!-- example: find -->
```bash
curl -sS "$API/api/v1/mail/bounces?email=no-more-mail@example.com" -H "Authorization: Bearer $TOKEN"
```

<!-- example: release -->
```bash
curl -sS -X POST "$API/api/v1/mail/bounces/$BOUNCE/release" -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: $(uuidgen)"
```

<!-- example: feedback -->
```bash
curl -sS "$API/api/v1/mail/feedback" -H "Authorization: Bearer $TOKEN" \
  -H "Idempotency-Key: $(uuidgen)" \
  --json '{"email":"angry@example.com","kind":"complaint"}'
```
