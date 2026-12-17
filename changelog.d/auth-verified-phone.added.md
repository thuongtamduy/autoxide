- Module `auth`: an account can have a verified phone number. Its owner adds or changes it with
  `PUT /api/v1/auth/me/phone` (a 6-digit code goes by SMS through the installed SMS provider, valid 10 minutes),
  confirms it with `POST /api/v1/auth/me/phone/confirm`, and removes it with `DELETE /api/v1/auth/me/phone`; MCP
  tools of the same names. Codes are rate-limited per account, per number (in the tenant, and across the server with
  `AUTOXIDE_AUTH_PHONE_CODES_PER_NUMBER`) and per try, and stored only as an HMAC; a failed SMS keeps nothing and
  does not count for the account.
  Administrators read (`auth.users.read` + `auth.read_personal`), set or remove a user's number
  (`/api/v1/auth/users/{id}/phone`). National numbers need `AUTOXIDE_AUTH_PHONE_COUNTRY_CODE`. New events
  `auth.phone_verified` and `auth.phone_removed` (the number hashed in the audit log); the number is part of
  `GET /api/v1/auth/me/export`, removed when the account is locked out or deleted. Other modules read it through
  `autoxide_auth::api::VerifiedPhones`.
