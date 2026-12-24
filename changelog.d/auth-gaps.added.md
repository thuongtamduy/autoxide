- Module `auth`: exporter `auth.members` (CSV of people, their roles and units). It needs `auth.read_personal` and
  `auth.users.read`, and lists what the caller can see.
- Module `auth`: events `auth.api_key_expiring` (keys of service accounts) and `auth.scim_token_expiring`, recorded once
  before the credential expires.
- Module `auth`: `GET /api/v1/auth/me/identities` returns `by_owner`: whether the person made the link themselves.
