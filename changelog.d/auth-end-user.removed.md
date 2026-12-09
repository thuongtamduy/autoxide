- Module `auth`: sign-in by phone number is gone — `POST /api/v1/auth/phone/codes`, `/phone/login`,
  `/phone-signups`, the `phone_code` method of `POST /api/v1/auth/me/reauth`, the
  `autoxide_auth::api::PhoneCodes` and `AuthExtensions` traits and the `phone_key` column. No SMS code
  sender shipped, so these endpoints always answered 503.
