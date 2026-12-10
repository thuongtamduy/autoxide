- Module `auth`: a change to one's own roles, memberships, a role one holds or a delegation of a role one holds is
  checked against one's lasting permissions read again inside the write, not only against the permissions loaded
  when the request was authenticated.
- Module `auth`: changing the password (every mode, not only "revoke everything") also revokes the approvals given to
  MCP / OAuth clients; their access and refresh tokens stop working at once.
- Module `auth`: a SCIM token whose creator can no longer manage SCIM (`auth.scim.manage`), or whose creator is
  disabled or deleted, is refused with 403 for every request, reads included.
- Module `auth`: on a read-only tenant, SCIM writes, accepting an invitation and creating an account through an outside
  sign-in provider are refused with `tenant_read_only`, also when the tenant is taken from the token rather than the
  request.
- Module `auth`: revoking another person's MCP / OAuth approval (`DELETE /api/v1/auth/oauth-grants/{id}`) needs every
  permission that person has (`auth.target_has_more_permissions`).
- Module `auth`: `PATCH /me`, `DELETE /me/email`, `POST /me/email/verification` and `DELETE /me/role-activations/{id}`
  need a signed-in session; an API key or an app's token gets 403 `auth.session_required`.
- Module `auth`: `POST /me/email` answers 202 also when the new address already has an account (its owner gets a
  notice instead), and an account may ask for at most 5 email changes an hour (429 `auth.email_change_throttled`).
- Module `auth`: a sign-in link bound to another device no longer holds back, for a minute, the link the account's
  owner asks for; an account gets at most 10 sign-in links an hour.
- Kernel: a request whose body is too large to buffer (`AUTOXIDE_HTTP_BODY_LIMIT_BYTES`) is no longer answered with the
  stored response of an earlier request with the same `Idempotency-Key`; it gets 409
  `idempotency_key_used_streamed`.
