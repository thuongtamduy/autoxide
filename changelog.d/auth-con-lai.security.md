- auth: a self-registered account whose email is not confirmed yet can no longer create or rotate API keys (REST and
  MCP), create service-account keys or approve an OAuth / MCP client, like TOTP, passkeys and outside sign-in links: `403 auth.email_verification_required` until the email is
  confirmed. The check runs before the re-authentication step (also when starting TOTP, a passkey registration or an
  outside sign-in link), so a re-authentication token or passkey answer is not spent on a request that would be
  refused.
- auth: invitation mails now use the tenant's ordinary mail budget (within its plan limits) instead of the account-mail
  budget, which stays for security mails sent to the account owner (password reset, sign-in link, email verification,
  email-change notice).
- auth: creating a SCIM token (`POST /api/v1/auth/scim/tokens`) now needs a recent sign-in (`step_up_required`
  otherwise) and is refused for a self-registered account whose email is not confirmed yet.
