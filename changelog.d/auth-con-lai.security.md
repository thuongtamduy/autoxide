- auth: a self-registered account whose email is not confirmed yet can no longer create API keys (REST and MCP),
  like TOTP and passkeys: `403 auth.email_verification_required` until the email is confirmed.
- auth: invitation mails now use the tenant's ordinary mail budget (within its plan limits) instead of the account-mail
  budget, which stays for security mails sent to the account owner (password reset, sign-in link, email verification,
  email-change notice).
