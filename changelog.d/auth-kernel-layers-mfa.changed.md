- Module `auth`, two-step sign-in and passkeys: the TOTP, recovery-code and passkey endpoints (`/api/v1/auth/me/mfa…`,
  `/api/v1/auth/me/passkeys…`, `/api/v1/auth/login/passkey…`, the administrator's MFA reset and passkey removal) and
  their queries now use the kernel's own layers (`#[endpoint]` routes, records through `tenant.db()`, kernel time
  types). The REST API, the MCP tools, the error codes and the schema are unchanged.
