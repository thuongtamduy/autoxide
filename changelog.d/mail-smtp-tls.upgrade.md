- Module `mail`: if `AUTOXIDE_MAIL_SMTP_URL` (or a tenant's `mail.connection.smtp.url`) is `smtp://user:password@…`
  without `?tls=required`, change it to `smtps://…` or add `?tls=required` before upgrading, or the server does not
  start (tenants' mail fails until they change theirs).
