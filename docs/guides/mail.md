# Mail: delivery, bounces, suppression and test mails

Read when: checking that mail arrives, finding out why someone gets no mail, or feeding a provider's bounces and
complaints back.

## Rules

- **Transport:** every module sends through `mail`: queued, sent in the background. SMTP with `AUTOXIDE_MAIL_SMTP_URL`
  (sender `AUTOXIDE_MAIL_FROM`); without it, `.eml` files in `AUTOXIDE_MAIL_FILE_DIR` (development). Every mail carries
  `Auto-Submitted: auto-generated` (RFC 3834), so vacation replies and list servers do not answer it.
- **Mail sent with a module's own write** (`Mailer::send_in`) first waits as a `mail.accept` job, written in the
  module's transaction; that job checks the mail and queues it like any other. A mail refused there (an attachment that
  does not exist or that the sender may not view, attachments over the size limit) is not in the mail log: its `mail.accept` job is in the dead-letter queue.
- **Retries:** a temporary error (SMTP `4xx`, server unreachable, any `5xx` that is not about the recipient) is retried
  for about 2 to 4.5 days (120 attempts: 2, 4, 8… seconds, then about once an hour), then the mail is `failed` and its
  `mail.send` job is in the dead-letter queue. File storage that cannot be read is such an error too: a mail with
  attachments is accepted meanwhile (after 10 seconds without an answer), its size counted by the files as uploaded. A refusal of the recipient (`5.1.x`, `5.2.x`) is not retried.
- **Envelope sender (bounces):** mail through `AUTOXIDE_MAIL_SMTP_URL` uses `AUTOXIDE_MAIL_RETURN_PATH` as the SMTP
  `MAIL FROM` (the `Return-Path` the receiver records), or the address of `AUTOXIDE_MAIL_FROM` when unset. Point it at a
  mailbox your bounce connector reads: delivery reports (RFC 3464) quote the mail's `Message-ID`, which names the
  tenant and the mail (see **Provider feedback**).
- **A tenant's own SMTP server:** settings `mail.connection.smtp.url` and `mail.connection.smtp.from`, set together.
  With the URL and no sender, the tenant's mail fails at once (`failure` `mail.sender_missing` in the mail log; the
  connection test says so): the server's own sender is never used through a tenant's server (it would fail SPF / DMARC
  and impersonate the operator's domain). The tenant's sender is also its envelope sender. When that server keeps
  failing (a mail on its 10th attempt or later with no mail of the tenant sent in the last 15 minutes, or no sender set),
  the event `mail.smtp_failing` (`reason`, `error`) is recorded, at most once a day per reason; `notifications` tells the
  people who hold `kernel.settings.manage`, never by email.
- **Test mail** (`POST /api/v1/mail/test`, `mail.test`): checks queue + SMTP + mailbox (`POST
  /api/v1/kernel/settings/{name}/test` only opens the connection). Fixed subject and text, so it cannot send your own
  content. 10 per hour per tenant (`429 mail.test_throttled`). Not arriving? See the setting's last SMTP error, the
  `mail.send` jobs (`GET /api/v1/kernel/jobs`), and the suppression list.
- **Sending limits per tenant:** `AUTOXIDE_MAIL_TENANT_PER_MINUTE` / `_PER_HOUR` (`0` = off). Over the limit, mail
  waits (status `waiting`), is not dropped and not a failed attempt. Servers share the count (in the tenant's
  database). The tenant's [limits](limits.md) `mail.rate_per_minute` / `mail.rate_per_hour` override the server level (`0` holds all
  mail); tenant settings `mail.rate.per_minute` / `mail.rate.per_hour` can only lower it. Metric:
  `mail_rate_limited_total`.
- **Mail no longer wanted:** a module can have its mail checked again right before it is sent (`Mail::recheck`), e.g. a
  newsletter to someone who unsubscribed while it waited. Not wanted: never sent, status `withdrawn`, no event. While that
  module is not running, the mail is held without using up attempts, for up to 30 days (then `failed`, `failure`
  `mail.sender_module_absent`);
  a module that fails to answer uses up an attempt, like any temporary error. Metric: `mail_withdrawn_total`. Mail sent to
  an account (`Mail::to_user`) that was deleted while it waited is not sent either.
- **Account mail has its own budget:** mail a module marks `MailPriority::Account` (email verification, password reset,
  sign-in link) counts against `AUTOXIDE_MAIL_ACCOUNT_PER_MINUTE` / `_PER_HOUR` instead, so a big batch of other mail
  does not hold it back past the expiry of its link. Within each budget the queue is FIFO.
- **Copies and attachments:** `Mail` takes `cc` and `bcc`; each recipient is a job of its own (sent, retried, counted,
  logged and suppressed on its own), and a `bcc` address is only ever in its own job's envelope. At most
  `AUTOXIDE_MAIL_MAX_RECIPIENTS` addresses together. Attachments are file IDs of the `files` module, read with the
  rights of `Mail::on_behalf_of` when queued and again when sent; at most `AUTOXIDE_MAIL_MAX_ATTACHMENTS` files and
  `AUTOXIDE_MAIL_MAX_ATTACHMENT_BYTES` together. A file that cannot be read any more fails the mail
  (`mail.attachment_unavailable`, `access_revoked`, `credential_revoked`) without retries.
- **Attached images do not tell where they were taken:** an image is sent without its metadata, pixels unchanged; any other
  file is sent as uploaded ([which images](files.md#photos-do-not-tell-where-they-were-taken)). The size limit counts what
  is sent. An image its metadata cannot be removed from (camera raw, Photoshop, damaged) is never sent: the request is
  refused on field `attachments[i]` (code `mail.attachment_location_not_removable`), and mail already accepted fails with
  that `failure`, without retries. Save the image as JPEG, PNG, WebP or AVIF and attach that.
- **Mail log** (`GET /api/v1/mail/messages`, `mail.messages.read`): one row per mail, recipient masked, template key,
  status (`queued`, `waiting`, `sent`, `failed`, `bounced`, `complained`, `skipped`, `withdrawn`), times, server code. Subject and
  body are never kept. Filter `email` matches a keyed hash (HMAC under a tenant key from `AUTOXIDE_SECRET_KEY`), so
  the address itself is not stored. Kept `AUTOXIDE_MAIL_MESSAGE_RETENTION_DAYS`.
- **Suppression** (per tenant) when:
  - the receiving server refused the address `AUTOXIDE_MAIL_HARD_BOUNCE_LIMIT` times, ≥ 24 h apart (enhanced status
    5.1.1, 5.1.2, 5.1.3, 5.1.6, 5.1.10 only; full mailbox or sender errors never count) → `"bounces"`;
  - a provider reported a spam complaint → `"complaint"`, at once;
  - an administrator suppressed it → `"manual"`.
  A complaint or a manual suppression of an address suppressed for `"bounces"` replaces the reason (and records the event
  again): it is a refusal to receive mail, kept until released or deleted, also when the account is deleted.
- Sending to a suppressed address answers as usual (no leak of which addresses are suppressed); the mail is dropped
  and counted (`skipped`, `last_skipped_source`). Event `mail.address_suppressed` with `reason`.
- **Event `mail.delivery_failed`** (a recipient refused for good) carries `message_id` (the mail log row), `user_id`
  (when the mail went to an account), the sender's `dedupe_key` and the SMTP codes, never the address. A module finds
  which of its recipients bounced from the key it gave.
- **`dedupe_key`:** a second mail with the key of one that waits or was sent is dropped. A mail that ends without being
  sent at its first try (`failed`, `bounced`, `skipped`) gives its key back: put the cause right and send it again. One that
  was tried before keeps the key, because an earlier try may have reached the recipient although the answer was lost.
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
  `List-Id` and `Auto-Submitted` are allowed. The core sends only security and transaction mail; `notifications` adds
  these headers to email of kinds people may turn off ([NOTIFICATIONS.md](../NOTIFICATIONS.md#turning-email-off-from-the-mail)).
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
