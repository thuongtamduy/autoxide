- Notification recipients and `cc` / `bcc`, mail recipients and `AUTOXIDE_MAIL_RETURN_PATH` follow the same address
  rule as user accounts: the address as written must pass too, so `КОТ@example.com` (Cyrillic, reads as Latin only in
  capitals) is refused. The list of non-Latin top-level domains that exempt such names follows the IANA root zone.
