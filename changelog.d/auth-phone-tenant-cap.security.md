- Module `auth`: a tenant sends at most `AUTOXIDE_AUTH_PHONE_CODES_PER_TENANT` (default 200) phone verification codes
  per hour in all, so many accounts asking codes for many numbers cannot run up the SMS bill; past it,
  `PUT /api/v1/auth/me/phone` answers 429 `auth.phone_code_throttled`.
