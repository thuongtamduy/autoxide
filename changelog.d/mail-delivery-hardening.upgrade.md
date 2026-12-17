- Tenants that set `mail.connection.smtp.url` without `mail.connection.smtp.from` must set the sender: their mail now
  fails (`mail.sender_missing`) instead of going out as `AUTOXIDE_MAIL_FROM`.
- Phone recipients of `notifications` in national form (`0912…`) need `AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE`
  (e.g. `84`); without it only international numbers are accepted. Consumers of `mail.delivery_failed` read
  `message_id` / `user_id` instead of `to`.
