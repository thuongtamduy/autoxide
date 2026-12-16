- Module `mail`: an SMTP address with a password must use an encrypted connection: `smtps://` or
  `smtp://…?tls=required`. Plain `smtp://user:password@…` and `?tls=opportunistic` (which could send the password
  unencrypted) now stop the server at start-up for `AUTOXIDE_MAIL_SMTP_URL`, are refused when a tenant saves
  `mail.connection.smtp.url`, and a stored one fails to send with `mail.smtp_unreachable`.
