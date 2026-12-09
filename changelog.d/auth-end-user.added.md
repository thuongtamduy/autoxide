- Module `auth`: `AUTOXIDE_AUTH_ANTISPAM=true` requires a form token from
  `GET /api/v1/antispam/token` (and the ALTCHA solution when `AUTOXIDE_ANTISPAM_CHALLENGE=altcha`) on
  `POST /api/v1/auth/registrations`, `/password-reset`, `/login/link` and, without signing in,
  `/invitations/accept`; each token works once. Off by default; `antispam` in
  `GET /api/v1/kernel/client-config` tells the interface.
