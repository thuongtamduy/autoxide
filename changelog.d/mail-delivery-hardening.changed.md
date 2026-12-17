- Module `mail`: a mail that hits a temporary error is retried for about 2 to 4.5 days (120 attempts) instead of
  about 17 minutes, so an SMTP relay that is down for hours no longer loses mail.
- Module `mail`: every mail carries `Auto-Submitted: auto-generated` (RFC 3834).
- Module `mail`: event `mail.delivery_failed` carries `message_id` (the mail log row) and `user_id` instead of the
  recipient address `to`.
- Module `mail`: `autoxide doctor` warns when `AUTOXIDE_MAIL_FROM` is on a `localhost` domain or the SMTP server is
  reached without encryption.
