- Module `notifications`: email of a kind people may turn off carries a one-click unsubscribe (RFC 8058
  `List-Unsubscribe` + `List-Unsubscribe-Post`); the mailbox POSTs `/api/v1/notifications/public/unsubscribe/{token}`,
  which turns that kind's email off for that person. Needs an `https://` `AUTOXIDE_HTTP_PUBLIC_URL`.
- Module `notifications`: `AUTOXIDE_NOTIFICATIONS_PHONE_COUNTRY_CODE` reads phone numbers in national form.
