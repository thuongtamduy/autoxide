- Notification recipients and `cc` / `bcc`, `AUTOXIDE_MAIL_RETURN_PATH` and a tenant's `mail.connection.smtp.from`
  follow the same address rule as user accounts and mail recipients: the address as written must pass too, so
  `КОТ@example.com` (Cyrillic, reads as Latin only in capitals) is refused. The list of non-Latin top-level domains
  that exempt such names follows the IANA root zone.
